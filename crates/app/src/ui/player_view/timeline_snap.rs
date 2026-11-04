//! 时间线拖动的吸附：把工程里的候选位置收集起来，交给 `ngy_daw::snap` 算。
//!
//! 这里只做「从工程取数据 + 换算阈值」这一层，判断逻辑全在纯函数里，
//! 所以吸附规则可以脱离界面单测。
//!
//! 零交叉吸附暂时拿不到波形：候选给空切片，`snap` 会自动降级成不做零交叉。
//! 等波形缓存接进来之后再往这里填。

use ngy_daw::snap::{self, SNAP_PIXELS, SnapContext, SnapResult};
use ngy_daw::time::{Frames, seconds_to_frames};

use super::view::PlayerView;

impl PlayerView {
    /// 拖动中的原始帧 → 吸附后的位置。
    ///
    /// `exclude` 是正在拖的那个片段：不排除的话片段会吸住自己，手一松就弹回原位。
    /// `fine` 为真（按住 `Shift`）时不做吸附，跟选区拖动的手感一致。
    pub(super) fn snap_frame(&self, raw: Frames, exclude: Option<u64>, fine: bool) -> SnapResult {
        self.snap_with(raw, exclude, None, fine)
    }

    /// 拖标记时专用的吸附：把自己从候选里剔掉。
    ///
    /// 少了这一步，正在拖的标记会吸住自己的旧位置，无论往哪儿拖都回原位。
    pub(super) fn snap_marker_frame(&self, raw: Frames, marker_id: u64, fine: bool) -> SnapResult {
        self.snap_with(raw, None, Some(marker_id), fine)
    }

    fn snap_with(
        &self,
        raw: Frames,
        exclude_clip: Option<u64>,
        exclude_marker: Option<u64>,
        fine: bool,
    ) -> SnapResult {
        let edges: Vec<Frames> = self
            .project
            .tracks
            .iter()
            .flat_map(|track| track.clips.iter())
            .filter(|clip| Some(clip.id) != exclude_clip)
            .flat_map(|clip| [clip.start, clip.end()])
            .collect();
        let markers: Vec<Frames> = self
            .project
            .markers
            .iter()
            .filter(|marker| Some(marker.id) != exclude_marker)
            .map(|marker| marker.position)
            .collect();

        let context = SnapContext {
            enabled: self.timeline_snap && !fine,
            markers: &markers,
            clip_edges: &edges,
            playhead: self.playhead_frames(),
            // 工程里的「整秒」是按工程采样率算的，不是按素材。
            second_step: u64::from(self.project.sample_rate),
            zero_crossings: &[],
            threshold: snap::threshold_for(
                SNAP_PIXELS,
                self.timeline_zoom,
                self.project.sample_rate,
            ),
        };
        snap::snap(raw, &context)
    }

    /// 播放头在工程里的帧位置。没有引擎时当作没有播放头。
    pub(super) fn playhead_frames(&self) -> Option<Frames> {
        self.daw
            .as_ref()
            .map(|engine| seconds_to_frames(engine.position_seconds(), self.project.sample_rate))
    }
}
