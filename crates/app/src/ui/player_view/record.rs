//! 录音键：把输入设备录到一条新轨上，停下时登记成 take 片段。
//!
//! 落盘、长度、延迟补偿都在引擎侧（`ngy_daw::engine`）；界面只做三件事：
//! 决定录到哪条轨、给个文件名、把结果登记回工程。

use std::cell::Cell;
use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::*;
use gpui_kit::*;

use ngy_daw::project::{Clip, MAX_RECORD_LATENCY_MS};
use ngy_daw::time::Frames;

use super::settings::library_path;
use super::view::PlayerView;

/// 播放头退回多少秒算「循环绕回了一圈」。
///
/// 正常播放不会倒退，所以这个阈值只要大于一次读位置的抖动就行；
/// 设小了会在选区极短时误判，设大了会漏掉一圈只录几百毫秒的情况。
const WRAP_SLACK: f64 = 0.05;

/// 播放头是不是绕回了一圈。
fn wrapped(previous: f64, head: f64) -> bool {
    head + WRAP_SLACK < previous
}

impl PlayerView {
    /// 录音文件放哪儿：工程旁边优先（跟着工程走），没有工程就放配置目录下。
    ///
    /// 素材池（P6-1）落地后这里会换成「由素材池分配路径」，现在先按最朴素
    /// 的规则放：`<工程目录>/recordings/`。
    fn recordings_dir(&self) -> PathBuf {
        if let Some(parent) = self.project_path.as_ref().and_then(|path| path.parent()) {
            return parent.join("recordings");
        }
        library_path()
            .and_then(|path| path.parent().map(|dir| dir.join("recordings")))
            .unwrap_or_else(|| std::env::temp_dir().join("ngy-recordings"))
    }

    pub(super) fn toggle_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.record_track.is_some() {
            self.stop_recording(cx);
        } else {
            self.start_recording(window, cx);
        }
    }

    /// 循环录音时每一圈的对齐起点：选区开头。没开循环就返回 `None`，
    /// 让片段落回引擎报的真实起点。
    fn loop_take_start(&self) -> Option<Frames> {
        if !self.loop_selection {
            return None;
        }
        self.export_range.map(|(start, _)| start)
    }

    /// 循环录音：每绕回选区开头就把这一圈封成一个 take，接着录下一圈。
    ///
    /// 判定在这一拍（默认 80 ms）做——回绕在播放头上的表现就是「位置一下子退回去」。
    /// 代价是每圈之间有一个几毫秒到几十毫秒的接缝：比「一圈接一圈录成一条越来越长的
    /// 片段」强得多，但别指望它和硬件直录一样无缝。
    pub(super) fn tick_record_loop(
        &mut self,
        head: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous = self.last_playhead.replace(head);
        if self.record_track.is_none() {
            return;
        }
        let Some(previous) = previous else {
            return;
        };
        if !self.loop_selection || !wrapped(previous, head) {
            return;
        }
        let Some(track) = self.record_track else {
            return;
        };
        // 停这一圈、记完片段后接着录同一条轨：不重新预备的话下一圈会新建一条轨。
        self.record_armed = Some(track);
        self.stop_recording(cx);
        self.start_recording(window, cx);
    }

    /// 切换录音预备轨。输入只有一路，所以同时只能预备一条。
    pub(super) fn toggle_record_arm(&mut self, track_id: u64, cx: &mut Context<Self>) {
        let Some((name, is_bus)) = self
            .project
            .track(track_id)
            .map(|track| (track.name.clone(), track.is_bus()))
        else {
            return;
        };
        if is_bus {
            self.edit_notice("总线没有输入，不能录进去", cx);
            return;
        }
        if self.record_track.is_some() {
            self.edit_notice("正在录音，先停下再改预备轨", cx);
            return;
        }
        self.record_armed = (self.record_armed != Some(track_id)).then_some(track_id);
        let text = match self.record_armed {
            Some(_) => format!("录音预备：轨「{name}」"),
            None => "录音预备：关（下次录音新建一轨）".to_string(),
        };
        self.edit_notice(text, cx);
    }

    /// 开始录音：录进预备轨（R），没有预备轨就新建一条。
    ///
    /// 之所以需要「预备」而不是猜「选中的轨」：时间线没有轨道选择概念，猜错轨道
    /// 比多一条轨难收拾得多。预备轨同时也是重录同一段的入口——同一起点再录一遍
    /// 会自动归成 take。
    fn start_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.daw.is_none() {
            self.daw_notice = Some(("没有可用的音频设备，没法录音".into(), Instant::now()));
            cx.notify();
            return;
        }
        let armed = self
            .record_armed
            .filter(|id| self.project.track(*id).is_some_and(|track| !track.is_bus()));
        let (track, created, name) = match armed {
            Some(track) => {
                let name = self
                    .project
                    .track(track)
                    .map(|item| item.name.clone())
                    .unwrap_or_else(|| "预备轨".into());
                (track, false, name)
            }
            None => {
                let index = self
                    .project
                    .tracks
                    .iter()
                    .filter(|track| !track.is_bus())
                    .count()
                    + 1;
                let name = format!("录音 {index}");
                (self.project.add_track(name.clone()), true, name)
            }
        };
        // 目录与文件名先算好：`recordings_dir` 借用整份 `self`，不能和
        // 下面 `self.daw` 的可变借用同时活着。
        let dir = self.recordings_dir();
        if let Err(error) = std::fs::create_dir_all(&dir) {
            if created {
                self.project.tracks.retain(|item| item.id != track);
            }
            self.daw_notice = Some((
                format!("建不了录音目录 {}：{error}", dir.display()),
                Instant::now(),
            ));
            cx.notify();
            return;
        }
        let path = dir.join(format!("take-{}.wav", file_stamp()));
        let Some(engine) = self.daw.as_mut() else {
            return;
        };
        match engine.start_recording(track, &path) {
            Ok(()) => {
                self.record_track = Some(track);
                // 循环录音时每一圈都对齐到选区开头，同起点的几遍才会归成 take。
                self.record_aligned_start = self.loop_take_start();
                self.sync_track_sliders(window, cx);
                // 先让混音器认识这条空轨：录音期间不再发结构更新。
                self.sync_project();
                self.daw_notice = Some((
                    format!("录音中 · 轨「{name}」· 停止后再登记片段"),
                    Instant::now(),
                ));
            }
            Err(error) => {
                if created {
                    self.project.tracks.retain(|item| item.id != track);
                }
                self.daw_notice = Some((format!("开不了录音：{error:#}"), Instant::now()));
            }
        }
        cx.notify();
    }

    /// 停止录音并把这一段登记成片段（落在开始录音时的播放头位置）。
    fn stop_recording(&mut self, cx: &mut Context<Self>) {
        let Some(track) = self.record_track.take() else {
            return;
        };
        // 不管这一趟成没成都要清掉：留着会让下一趟用上一圈的对齐起点。
        let aligned = self.record_aligned_start.take();
        let Some(engine) = self.daw.as_mut() else {
            self.daw_notice = Some(("音频设备已经关了，录音没法收尾".into(), Instant::now()));
            cx.notify();
            return;
        };
        match engine.stop_recording() {
            Ok(take) => {
                let frames = take.file.frames.max(1);
                // 设备的采集缓冲不进播放头，录进来的素材整体偏晚；按校准值前移起点。
                let offset = self.project.record_offset_frames();
                // 循环录音的第 2 圈起用选区开头当起点：引擎报的是「这一圈真正开始的位置」，
                // 各圈之间差着几十毫秒，不对齐就永远归不到一组。
                let start = self.project.record_start(aligned.unwrap_or(take.start));
                let mut clip = Clip::new(take.file.path.clone(), start, frames);
                clip.take = true;
                // 同起点的第二遍起自动归组：老的那条被搁下，新的成为当前 take。
                let clip_id = self.project.add_take(track, clip);
                self.sync_project();
                let rate = self.project.sample_rate;
                let seconds = frames as f64 / f64::from(rate);
                // 差得多说明磁盘或设备掉队了，如实说一句，别让用户以为录全了。
                let slip = take.played.saturating_sub(frames) as f64 / f64::from(rate);
                let mut hint = if slip > 0.02 {
                    format!("（比播放头短 {:.0} ms）", slip * 1000.0)
                } else {
                    String::new()
                };
                if offset > 0 {
                    let ms = offset as f64 * 1000.0 / f64::from(rate);
                    hint.push_str(&format!("（已按校准前移 {ms:.0} ms）"));
                }
                // 归了组的才提一遍「第几遍」，单条录音不必提醒怎么挑。
                let takes = clip_id
                    .map(|id| self.project.takes_of(id).len())
                    .unwrap_or(0);
                if takes > 1 {
                    hint.push_str(&format!("（第 {takes} 遍 take，右键片段可切回其它遍）"));
                }
                self.daw_notice =
                    Some((format!("录音结束：{seconds:.2} 秒{hint}"), Instant::now()));
            }
            Err(error) => {
                self.daw_notice = Some((format!("录音收尾失败：{error:#}"), Instant::now()));
            }
        }
        cx.notify();
    }
}

impl PlayerView {
    /// 录音延迟校准的输入框。值存工程：同一台机器上所有录音都要按它补偿。
    pub(super) fn open_record_latency_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self.project.record_latency_ms;
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(format!("{current:.1}"))
                .placeholder("毫秒，例如 12")
        });
        let focused = Cell::new(false);
        let view = cx.entity().downgrade();

        window.open_alert_dialog(cx, move |alert, window, cx| {
            if !focused.replace(true) {
                input.update(cx, |state, cx| {
                    state.select_all(window, cx);
                    state.focus_handle(cx).focus(window, cx);
                });
            }
            alert
                .confirm()
                .close_button(true)
                .title("录音延迟校准")
                .description(format!(
                    "把声卡的输出接回输入，量一次「录进来的声音比播放头晚多少」，把毫秒数填在这里。\
                     之后每次录音都会把片段起点前移同样的量；范围 0 到 {MAX_RECORD_LATENCY_MS:.0} ms。"
                ))
                .ok_text("应用")
                .cancel_text("取消")
                .child(Input::new(&input))
                .on_ok({
                    let view = view.clone();
                    let input = input.clone();
                    move |_, _, cx| {
                        let text = input.read(cx).value().trim().to_string();
                        let Ok(value) = text.parse::<f32>() else {
                            return false;
                        };
                        let Some(view) = view.upgrade() else {
                            return true;
                        };
                        let in_range = value.is_finite()
                            && (0.0..=MAX_RECORD_LATENCY_MS).contains(&value);
                        view.update(cx, |this, cx| {
                            this.set_record_latency_ms(value, cx);
                        });
                        // 越界时视图只提示不写，输入框留着让用户就地改。
                        in_range
                    }
                })
        });
    }

    /// 写校准值。越界只提示不写：悄悄钳到边界会让人以为「校准好了」。
    pub(crate) fn set_record_latency_ms(&mut self, ms: f32, cx: &mut Context<Self>) {
        if !ms.is_finite() || !(0.0..=MAX_RECORD_LATENCY_MS).contains(&ms) {
            self.edit_notice(
                format!("录音延迟校准范围 0 到 {MAX_RECORD_LATENCY_MS:.0} ms"),
                cx,
            );
            return;
        }
        if (self.project.record_latency_ms - ms).abs() < 1e-3 {
            return;
        }
        self.push_undo();
        self.project.record_latency_ms = ms;
        self.sync_project();
        self.edit_notice(
            format!("录音延迟校准：{ms:.1} ms（登记片段时起点前移同样的量）"),
            cx,
        );
    }
}

/// 文件名里的时间戳：同一秒内连按两次也不会互相覆盖。
fn file_stamp() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    format!("{}-{:03}", now.as_secs(), now.subsec_millis())
}

#[cfg(test)]
mod tests {
    use super::wrapped;

    #[test]
    fn a_falling_playhead_means_the_loop_wrapped() {
        assert!(wrapped(3.0, 0.0), "整段退回选区开头");
        assert!(wrapped(0.4, 0.1), "短选区绕回也要认出来");
    }

    #[test]
    fn normal_playback_and_jitter_are_not_wraps() {
        assert!(!wrapped(1.0, 1.08), "正常前进");
        assert!(!wrapped(1.0, 1.0), "读数没动");
        assert!(!wrapped(1.0, 0.97), "几十毫秒的抖动不算绕回");
    }
}
