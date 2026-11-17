//! 对话框的状态与派生量：转哪些、转成什么、输出到哪。

use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::*;

use ngy_audio_engine::convert::{Source, TargetFormat};

use super::super::view::PlayerView;
use super::job::Job;

/// 对话框正文。
pub(super) struct Converter {
    /// 主视图：转换结束后要把任务交回去留一条提示。
    pub(super) view: gpui::WeakEntity<PlayerView>,
    /// 正在播放的曲目；没有在播就是 `None`。
    pub(super) current: Option<Source>,
    /// 当前列表的全部曲目。
    pub(super) all: Vec<Source>,
    /// 转换范围：`true` = 当前列表全部。
    pub(super) scope_all: bool,
    pub(super) format: TargetFormat,
    pub(super) dir: PathBuf,
    pub(super) job: Option<Arc<Job>>,
    /// 原生文件夹对话框已经开着：重复点击不再叠一个。
    pub(super) picking: bool,
}

impl Converter {
    pub(super) fn new(
        view: gpui::WeakEntity<PlayerView>,
        current: Option<Source>,
        all: Vec<Source>,
        dir: PathBuf,
    ) -> Self {
        let scope_all = all.len() > 1;
        Self {
            view,
            current,
            all,
            scope_all,
            // 大多数人要的是 MP3；没装 ffmpeg 时退回唯一可用的 WAV。
            format: if TargetFormat::Mp3.available() {
                TargetFormat::Mp3
            } else {
                TargetFormat::Wav
            },
            dir,
            job: None,
            picking: false,
        }
    }

    pub(super) fn sources(&self) -> Vec<Source> {
        if self.scope_all {
            self.all.clone()
        } else {
            self.current.clone().into_iter().collect()
        }
    }

    pub(super) fn running(&self) -> bool {
        self.job
            .as_ref()
            .is_some_and(|job| !job.snapshot().finished)
    }
}
