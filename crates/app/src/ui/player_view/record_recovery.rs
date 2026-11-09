//! 录音中断后的拾回：开录时留一份标记，进程被杀后下次启动按它把已录部分接回来。
//!
//! 录音的 WAV 从按下那一刻就在写，但片段要到收尾才登记进工程；进程被杀时工程
//! （包括自动保存的副本）里没有这条片段，盘上的文件就成了没人认领的孤儿。标记里
//! 只放「这条片段该落在哪条轨、起点在哪」，长度启动时按文件实际字节数算——
//! 中途被杀的那一截头里还没有长度。

use std::path::{Path, PathBuf};
use std::time::Instant;

use gpui_kit::{Context, Window};

use ngy_daw::engine::{RecordedFile, RecordedTake};
use ngy_daw::time::Frames;

use super::settings::library_path;
use super::view::PlayerView;

/// 一次录音开始时的现场。字段只记登记片段需要的东西，与引擎实现无关。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct PendingTake {
    /// 这一趟落在哪条轨。轨可能只存在于恢复副本里，找不到时按 `track_name` 重建。
    pub(super) track: u64,
    pub(super) track_name: String,
    pub(super) path: PathBuf,
    /// 引擎开始录音的工程帧。
    pub(super) start: Frames,
    /// 循环录音这一圈的对齐起点（选区开头）。
    pub(super) aligned: Option<Frames>,
    /// 区间录音保留的区间。
    pub(super) punch: Option<(Frames, Frames)>,
}

impl PendingTake {
    /// 标记跟着配置目录走：录音文件可以跟着工程移动，标记不能——
    /// 它描述的是「这台机器上刚被打断的那一趟」。
    fn marker_path() -> Option<PathBuf> {
        Some(library_path()?.with_file_name("pending-take.json"))
    }

    /// 开录时同步写一次。文件只有几百字节，不值得为它起线程。
    fn save(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, serde_json::to_string_pretty(self)?)?;
        Ok(())
    }

    fn load(path: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(path).ok()?;
        serde_json::from_str(&text).ok()
    }
}

/// 启动时读一次标记。内容坏掉就删掉：留着只会每次启动都读一遍、还每次都恢复不了。
pub(super) fn startup_pending_take(marker: Option<PathBuf>) -> Option<PendingTake> {
    let path = marker?;
    match PendingTake::load(&path) {
        Some(take) => Some(take),
        None => {
            let _ = std::fs::remove_file(&path);
            None
        }
    }
}

impl PlayerView {
    /// 开录前留标记。写不进去不影响录音，只是崩了捡不回来，所以只提示不拦。
    pub(super) fn mark_recording_started(&mut self, take: PendingTake) {
        let Some(marker) = self.take_marker.clone() else {
            return;
        };
        if let Err(error) = take.save(&marker) {
            self.daw_notice = Some((
                format!("录音标记写不进去（{error:#}）：这次崩溃后无法恢复已录部分"),
                Instant::now(),
            ));
        }
    }

    /// 收尾时清标记。正常停下、空录音、出错都一样清：标记只描述「正在录」。
    pub(super) fn clear_recording_marker(&mut self) {
        let Some(marker) = &self.take_marker else {
            return;
        };
        let _ = std::fs::remove_file(marker);
    }

    /// 把上次被打断的录音接回工程：修好文件头、按真实长度登记成片段。
    pub(super) fn recover_pending_take(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pending) = self.pending_take.take() else {
            return;
        };
        self.clear_recording_marker();
        match ngy_audio_engine::export::repair_wav(&pending.path) {
            Ok(0) => {
                // 只建了头就被杀：没有可恢复的声音，留着只会变成一条点不动的片段。
                let _ = std::fs::remove_file(&pending.path);
                self.daw_notice = Some((
                    "上次的录音还没落盘就被打断了，没有可恢复的内容".into(),
                    Instant::now(),
                ));
            }
            Ok(frames) => {
                let track = match self.project.track(pending.track) {
                    Some(track) if !track.is_bus() => pending.track,
                    // 恢复副本被丢弃、或者换了工程：原轨 id 已经没意义，按名字重建一条。
                    _ => {
                        let name = if pending.track_name.is_empty() {
                            "录音".to_string()
                        } else {
                            pending.track_name.clone()
                        };
                        self.project.add_track(name)
                    }
                };
                self.push_undo();
                let take = RecordedTake {
                    file: RecordedFile {
                        path: pending.path,
                        frames,
                    },
                    start: pending.start,
                    played: frames,
                };
                self.register_recorded_take(track, true, pending.aligned, pending.punch, take, cx);
                self.sync_track_sliders(window, cx);
                let seconds = frames as f64 / f64::from(self.project.sample_rate.max(1));
                self.daw_notice = Some((
                    format!("已接回中断的录音：{seconds:.2} 秒（长度按文件实际内容补的）"),
                    Instant::now(),
                ));
            }
            Err(error) => {
                // 修不了就不登记：片段引用了播不出来的文件比少一条片段更难解释。
                self.daw_notice = Some((
                    format!(
                        "恢复中断的录音失败：{error:#}；文件仍保留在 {}",
                        pending.path.display()
                    ),
                    Instant::now(),
                ));
            }
        }
        cx.notify();
    }

    /// 丢弃恢复标记。录音文件留着：删音频是不可逆的，让用户自己去删。
    pub(super) fn discard_pending_take(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = self.pending_take.take() else {
            return;
        };
        self.clear_recording_marker();
        self.daw_notice = Some((
            format!(
                "已丢弃中断录音的恢复标记；文件仍保留在 {}",
                pending.path.display()
            ),
            Instant::now(),
        ));
        cx.notify();
    }
}

/// 标记文件的默认位置。单元的隔离路径由视图字段给定，这里只给正式运行用。
pub(super) fn marker_path() -> Option<PathBuf> {
    PendingTake::marker_path()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_marker(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "ngy-pending-take-{}-{name}.json",
            std::process::id()
        ))
    }

    fn take(path: &str) -> PendingTake {
        PendingTake {
            track: 7,
            track_name: "人声".into(),
            path: PathBuf::from(path),
            start: 48_000,
            aligned: Some(0),
            punch: Some((0, 96_000)),
        }
    }

    #[test]
    fn a_marker_round_trips_and_is_cleared_afterwards() {
        let marker = temp_marker("roundtrip");
        let pending = take("take-1.wav");
        pending.save(&marker).unwrap();

        let loaded = startup_pending_take(Some(marker.clone())).expect("标记要能读回来");
        assert_eq!(loaded.track, 7);
        assert_eq!(loaded.track_name, "人声");
        assert_eq!(loaded.start, 48_000);
        assert_eq!(loaded.aligned, Some(0));
        assert_eq!(loaded.punch, Some((0, 96_000)));

        std::fs::remove_file(&marker).unwrap();
        assert!(startup_pending_take(Some(marker)).is_none());
    }

    #[test]
    fn a_broken_marker_is_dropped_instead_of_retried_forever() {
        let marker = temp_marker("broken");
        std::fs::write(&marker, "{ 这不是 JSON").unwrap();
        assert!(startup_pending_take(Some(marker.clone())).is_none());
        assert!(!marker.exists(), "坏标记该被删掉，不然每次启动都白读");
    }
}
