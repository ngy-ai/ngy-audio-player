//! 录音键：把输入设备录到一条新轨上，停下时登记成 take 片段。
//!
//! 落盘、长度、延迟补偿都在引擎侧（`ngy_daw::engine`）；界面只做三件事：
//! 决定录到哪条轨、给个文件名、把结果登记回工程。
//!
//! 循环录音的分圈也在引擎侧：一圈一个文件区段，停下时一起交回来。界面以前靠盯
//! 播放头回绕、停掉会话再重开，每次换圈都丢掉几十毫秒的输入；现在不再插手。

use std::cell::Cell;
use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::*;
use gpui_kit::*;

use ngy_daw::engine::{Punch, RecordedTake};
use ngy_daw::project::{Clip, MAX_RECORD_LATENCY_MS};
use ngy_daw::time::{Frames, frames_to_seconds, seconds_to_frames};

use super::record_recovery::PendingTake;
use super::settings::library_path;
use super::view::PlayerView;

/// 区间末尾之后再多等一会儿才收尾。
///
/// 输入设备交付的样本比播放头晚一个采集缓冲（几毫秒到几十毫秒）：区间末尾一到就
/// 收会话，文件最后那一截还在路上，会永久缺一块。引擎按绝对位置裁剪，所以晚收
/// 并不会多留样本，只是把到齐的样本等回来。
const PUNCH_TAIL: f64 = 0.12;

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

    /// 切换「区间录音」：开着时按录音，只保留标尺上选中的那一段。
    ///
    /// 区间就是标尺选区（拖出来，或用「按标记设区间」拿相邻标记之间的那段）：
    /// 导出、循环、录音共用同一套边界，用户不必记两套。
    pub(super) fn toggle_punch(&mut self, cx: &mut Context<Self>) {
        if self.punch_enabled {
            self.punch_enabled = false;
            self.daw_notice = Some(("区间录音：关（按下录音就整段都留）".into(), Instant::now()));
            cx.notify();
            return;
        }
        let rate = self.project.sample_rate;
        let text = match self.punch_range() {
            Ok((start, end)) => {
                self.punch_enabled = true;
                format!(
                    "区间录音：{:.3} – {:.3} 秒，录到区间末尾自动收尾",
                    frames_to_seconds(start, rate),
                    frames_to_seconds(end, rate)
                )
            }
            Err(cause) => cause.to_string(),
        };
        self.daw_notice = Some((text, Instant::now()));
        cx.notify();
    }

    /// 标尺选区换算成录音区间。没有合法区间时给出中文原因。
    fn punch_range(&self) -> Result<(Frames, Frames), &'static str> {
        self.export_range
            .filter(|(start, end)| start < end)
            .ok_or("区间录音需要先在标尺上拖出一个区间")
    }

    /// 循环录音的区间：开着循环选区就把选区交给引擎，由它按圈切分。
    ///
    /// 引擎切一圈一段、采样精确，界面既不用盯播放头回绕，也不用每圈重开会话。
    fn loop_take_range(&self) -> Option<(Frames, Frames)> {
        if !self.loop_selection {
            return None;
        }
        self.export_range.filter(|(start, end)| start < end)
    }

    /// 录音中的每一拍：区间录音到点就收尾。
    ///
    /// 循环录音不在这里分圈：引擎按样本把输入切成一圈一段，停下来时一起交回。
    /// 区间录音的裁剪同样在引擎里按样本做，这里晚一两拍只是「会话晚点结束」，
    /// 文件长度不受影响。
    pub(super) fn tick_record(&mut self, head: f64, cx: &mut Context<Self>) {
        let Some((_, end)) = self.record_punch else {
            return;
        };
        let rate = self.project.sample_rate;
        // 过了区间末尾就收尾，多等一会儿是让输入缓冲把最后那一截补上
        // （引擎早就不再写盘，所以晚收不会多留样本）。
        if head < frames_to_seconds(end, rate) + PUNCH_TAIL {
            return;
        }
        self.stop_recording(cx);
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
        // 区间录音：区间不对就别开设备，也别动工程。
        let punch = if self.punch_enabled {
            match self.punch_range() {
                Ok(range) => Some(range),
                Err(cause) => {
                    self.daw_notice = Some((cause.into(), Instant::now()));
                    cx.notify();
                    return;
                }
            }
        } else {
            None
        };
        // 循环录音时区间由循环选区说了算：引擎按圈切、停下才一起交回。
        // 这里把区间录音的收尾点让开——否则第一圈末尾界面就把整趟收了。
        let loop_range = self.loop_take_range();
        let punch = if loop_range.is_some() { None } else { punch };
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
        // 播放头已经在区间末尾之外：再录下去一帧都不进文件，先退到区间开头。
        if let Some((start, end)) = punch {
            let rate = self.project.sample_rate;
            if seconds_to_frames(self.daw_position(), rate) >= end {
                self.daw_seek_to(frames_to_seconds(start, rate), cx);
            }
        }
        // 标记里要记的起点：区间录音时文件第一帧是区间开头（播放头已在区间内就是
        // 播放头本身），整段录音就是按下那一刻的播放头。
        let rate = self.project.sample_rate;
        let head = seconds_to_frames(self.daw_position(), rate);
        let start_frame = match punch {
            Some((punch_start, punch_end)) => {
                if head >= punch_end {
                    punch_start
                } else {
                    punch_start.max(head)
                }
            }
            None => head,
        };
        let path = dir.join(format!("take-{}.wav", file_stamp()));
        let Some(engine) = self.daw.as_mut() else {
            return;
        };
        let range = punch.and_then(|(start, end)| Punch::new(start, end));
        match engine.start_recording(track, &path, range, loop_range) {
            Ok(()) => {
                self.record_track = Some(track);
                self.record_punch = punch;
                self.record_new_track = created;
                // 片段要到收尾才登记进工程：先留个标记，进程被杀时下次启动靠它接回。
                self.mark_recording_started(PendingTake {
                    track,
                    track_name: name.clone(),
                    path: path.clone(),
                    start: start_frame,
                });
                self.sync_track_sliders(window, cx);
                // 先让混音器认识这条空轨：录音期间不再发结构更新。
                self.sync_project();
                let hint = match (loop_range, punch) {
                    (Some((start, end)), _) => format!(
                        "循环 {:.3} – {:.3} 秒，每圈一段 take",
                        frames_to_seconds(start, self.project.sample_rate),
                        frames_to_seconds(end, self.project.sample_rate)
                    ),
                    (None, Some((start, end))) => format!(
                        "只留 {:.3} – {:.3} 秒",
                        frames_to_seconds(start, self.project.sample_rate),
                        frames_to_seconds(end, self.project.sample_rate)
                    ),
                    (None, None) => "停止后再登记片段".to_string(),
                };
                self.daw_notice = Some((format!("录音中 · 轨「{name}」· {hint}"), Instant::now()));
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

    /// 停止录音并把这一趟登记成片段（循环录音会一次登记好几条）。
    fn stop_recording(&mut self, cx: &mut Context<Self>) {
        let Some(track) = self.record_track.take() else {
            return;
        };
        // 收尾了就不再是「正在录」：标记留着会让下次启动把停下的录音又捡回来。
        self.clear_recording_marker();
        // 不管这一趟成没成都要清掉：留着会让下一趟以为还在区间录音。
        self.record_punch = None;
        let created = self.record_new_track;
        self.record_new_track = false;
        // 先借出引擎、拿到结果就放手：登记片段要再改整个 View，不能让
        // `self.daw` 的可变借用一直压到 match 结束。
        let result = {
            let Some(engine) = self.daw.as_mut() else {
                self.daw_notice = Some(("音频设备已经关了，录音没法收尾".into(), Instant::now()));
                cx.notify();
                return;
            };
            engine.stop_recording()
        };
        match result {
            Ok(takes) => self.register_recorded_takes(track, created, takes, cx),
            Err(error) => {
                self.daw_notice = Some((format!("录音收尾失败：{error:#}"), Instant::now()));
            }
        }
        cx.notify();
    }

    /// 把引擎交回来的一趟录音登记成工程里的片段。
    ///
    /// 循环录音会一次交回好几段：它们共用同一个文件、`offset` 不同、起点相同，
    /// `add_take` 自动归成一组（最后一段是当前 take）。归组、起点与提示都是纯工程
    /// 改动，拆出来才能在没有音频设备的测试窗口里验「一圈一段」。
    pub(super) fn register_recorded_takes(
        &mut self,
        track: u64,
        created: bool,
        takes: Vec<RecordedTake>,
        cx: &mut Context<Self>,
    ) {
        // 一帧都没录到：区间之外按的录音，或者刚起手就停了。空文件留在工程里
        // 只会变成一条点不动的片段，删掉并说清原因。
        if takes.iter().all(|take| take.file.frames == 0) {
            let path = takes.first().map(|take| take.file.path.as_path());
            self.discard_empty_take(track, created, path);
            cx.notify();
            return;
        }
        // 设备的采集缓冲不进播放头，录进来的素材整体偏晚；按校准值前移起点。
        let offset = self.project.record_offset_frames();
        let mut registered = 0;
        let mut frames = 0;
        let mut played = 0;
        let mut last_id = None;
        for take in takes {
            if take.frames == 0 {
                continue;
            }
            let start = self.project.record_start(take.start);
            let mut clip = Clip::new(take.file.path.clone(), start, take.frames);
            // 循环录音的第 2 圈起都在同一个文件里：靠 offset 指到属于自己的那一截。
            clip.offset = take.offset;
            clip.take = true;
            // 同起点的第二遍起自动归组：老的那条被搁下，新的成为当前 take。
            last_id = self.project.add_take(track, clip);
            frames += take.frames;
            played += take.played;
            registered += 1;
        }
        if registered == 0 {
            self.discard_empty_take(track, created, None);
            cx.notify();
            return;
        }
        self.sync_project();
        let rate = self.project.sample_rate;
        let seconds = frames as f64 / f64::from(rate);
        // 差得多说明磁盘或设备掉队了，如实说一句，别让用户以为录全了。
        let slip = played.saturating_sub(frames) as f64 / f64::from(rate);
        let mut hint = if slip > 0.02 {
            format!("（比应有长度短 {:.0} ms）", slip * 1000.0)
        } else {
            String::new()
        };
        if offset > 0 {
            let ms = offset as f64 * 1000.0 / f64::from(rate);
            hint.push_str(&format!("（已按校准前移 {ms:.0} ms）"));
        }
        if registered > 1 {
            hint.push_str(&format!("，{registered} 圈各一段 take"));
        }
        // 归了组的才提一遍「第几遍」，单条录音不必提醒怎么挑。
        let group = last_id
            .map(|id| self.project.takes_of(id).len())
            .unwrap_or(0);
        if group > 1 {
            hint.push_str(&format!("（第 {group} 遍 take，右键片段可切回其它遍）"));
        }
        self.daw_notice = Some((format!("录音结束：{seconds:.2} 秒{hint}"), Instant::now()));
    }

    /// 一趟录音一帧都没录到：删掉空文件、说清原因，顺手收掉这趟新建的空轨。
    ///
    /// 留着空轨会让工程里多出一条永远出声不了的行，比少这一趟更让人困惑。
    fn discard_empty_take(&mut self, track: u64, created: bool, path: Option<&std::path::Path>) {
        if let Some(path) = path {
            let _ = std::fs::remove_file(path);
        }
        let empty = created
            && self
                .project
                .track(track)
                .is_some_and(|item| item.clips.is_empty());
        if empty {
            self.project.tracks.retain(|item| item.id != track);
            if self.record_armed == Some(track) {
                self.record_armed = None;
            }
            self.sync_project();
        }
        self.daw_notice = Some((
            "这一趟没录到样本（区间之外或刚起手就停），已丢弃".into(),
            Instant::now(),
        ));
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
