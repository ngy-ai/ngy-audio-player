//! 录音键：把输入设备录到一条新轨上，停下时登记成 take 片段。
//!
//! 落盘、长度、延迟补偿都在引擎侧（`ngy_daw::engine`）；界面只做三件事：
//! 决定录到哪条轨、给个文件名、把结果登记回工程。

use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use gpui_kit::*;

use ngy_daw::project::Clip;

use super::settings::library_path;
use super::view::PlayerView;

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

    /// 开始录音：新建一条轨并把输入设备接上去。
    ///
    /// 录到新轨而不是「选中的轨」是因为时间线还没有轨道选择概念；
    /// 猜错轨道比多一条轨难收拾得多。
    fn start_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.daw.is_none() {
            self.daw_notice = Some(("没有可用的音频设备，没法录音".into(), Instant::now()));
            cx.notify();
            return;
        }
        let index = self
            .project
            .tracks
            .iter()
            .filter(|track| !track.is_bus())
            .count()
            + 1;
        let track = self.project.add_track(format!("录音 {index}"));
        // 目录与文件名先算好：`recordings_dir` 借用整份 `self`，不能和
        // 下面 `self.daw` 的可变借用同时活着。
        let dir = self.recordings_dir();
        if let Err(error) = std::fs::create_dir_all(&dir) {
            self.project.tracks.retain(|item| item.id != track);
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
                self.sync_track_sliders(window, cx);
                // 先让混音器认识这条空轨：录音期间不再发结构更新。
                self.sync_project();
                self.daw_notice = Some((
                    format!("录音中 · 轨「录音 {index}」· 停止后再登记片段"),
                    Instant::now(),
                ));
            }
            Err(error) => {
                self.project.tracks.retain(|item| item.id != track);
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
        let Some(engine) = self.daw.as_mut() else {
            self.daw_notice = Some(("音频设备已经关了，录音没法收尾".into(), Instant::now()));
            cx.notify();
            return;
        };
        match engine.stop_recording() {
            Ok(take) => {
                let frames = take.file.frames.max(1);
                let mut clip = Clip::new(take.file.path.clone(), take.start, frames);
                clip.take = true;
                self.project.add_clip(track, clip);
                self.sync_project();
                let rate = self.project.sample_rate;
                let seconds = frames as f64 / f64::from(rate);
                // 差得多说明磁盘或设备掉队了，如实说一句，别让用户以为录全了。
                let slip = take.played.saturating_sub(frames) as f64 / f64::from(rate);
                let hint = if slip > 0.02 {
                    format!("（比播放头短 {:.0} ms）", slip * 1000.0)
                } else {
                    String::new()
                };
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

/// 文件名里的时间戳：同一秒内连按两次也不会互相覆盖。
fn file_stamp() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    format!("{}-{:03}", now.as_secs(), now.subsec_millis())
}
