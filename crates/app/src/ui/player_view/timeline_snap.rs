//! 时间线拖动的吸附：把工程里的候选位置收集起来，交给 `ngy_daw::snap` 算。
//!
//! 这里只做「从工程取数据 + 换算阈值」这一层，判断逻辑全在纯函数里，
//! 所以吸附规则可以脱离界面单测。
//!
//! 零交叉候选来自 [`CrossingCache`]：素材解码在 UI 后台任务里做，结果按素材缓存，
//! 拖动时只借用一张已经算好的工程帧表。没加载完 / 解码失败时自动降级为空切片，
//! `snap` 会当成「没有零交叉」，其它吸附目标照常工作。

use std::path::PathBuf;

use gpui_kit::*;

use ngy_daw::project::Project;
use ngy_daw::snap::{self, SNAP_PIXELS, SnapContext, SnapResult};
use ngy_daw::snap_crossings;
use ngy_daw::time::{Frames, seconds_to_frames};

use super::timeline::ViewMode;
use super::view::PlayerView;

/// 素材键：路径 + 工程采样率。同一素材被多个片段引用时只扫一次。
pub(super) type SourceKey = (PathBuf, u32);
/// 最多缓存这么多素材的过零点，超出丢最早扫的那份（够覆盖一次编辑会话）。
const MAX_SOURCES: usize = 32;

/// 零交叉候选缓存。`all` 是当前工程所有片段映射后的绝对帧，`snap_with` 只读它。
#[derive(Default)]
pub(super) struct CrossingCache {
    sources: Vec<(SourceKey, Vec<Frames>)>,
    all: Vec<Frames>,
    in_flight: bool,
}

impl CrossingCache {
    pub(super) fn all(&self) -> &[Frames] {
        &self.all
    }

    fn in_flight(&self) -> bool {
        self.in_flight
    }

    fn mark_in_flight(&mut self) {
        self.in_flight = true;
    }

    fn find(&self, key: &SourceKey) -> Option<&[Frames]> {
        self.sources
            .iter()
            .find(|(known, _)| known == key)
            .map(|(_, crossings)| crossings.as_slice())
    }

    /// 按当前工程重建绝对帧表，并返回还没扫过的素材。
    ///
    /// 每次工程变更都会调：片段挪了 / 删了，即使素材扫描结果没变，`all` 也得重算；
    /// 这一步是纯内存映射，不做 IO，拖动路径上不会卡。
    fn refresh(&mut self, project: &Project) -> Vec<SourceKey> {
        let mut missing: Vec<SourceKey> = Vec::new();
        let mut all = Vec::new();
        for clip in project
            .tracks
            .iter()
            .flat_map(|track| &track.clips)
            .filter(|clip| clip.plays())
        {
            let key = (clip.source.clone(), project.sample_rate);
            match self.find(&key) {
                Some(crossings) => {
                    all.extend(snap_crossings::project_crossings(clip, crossings));
                }
                None => {
                    if !missing.contains(&key) {
                        missing.push(key);
                    }
                }
            }
        }
        all.sort_unstable();
        all.dedup();
        self.all = all;
        missing
    }

    /// 后台扫描回来：失败的素材记一条空结果，避免每次工程变更都重试解码。
    pub(super) fn apply(
        &mut self,
        results: Vec<(SourceKey, anyhow::Result<Vec<Frames>>)>,
        project: &Project,
    ) {
        self.in_flight = false;
        for (key, result) in results {
            let crossings = result.unwrap_or_default();
            if self.sources.len() >= MAX_SOURCES {
                self.sources.remove(0);
            }
            self.sources.push((key, crossings));
        }
        let _ = self.refresh(project);
    }
}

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
            zero_crossings: self.snap_crossings.all(),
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

    /// 工程变更后补扫零交叉。解码放后台线程，回来只替换缓存里的 `Vec`，
    /// 拖动路径上既不做 IO 也不会被旧任务覆盖（结果按素材键存，不按工程快照）。
    pub(super) fn refresh_snap_crossings(&mut self, cx: &mut Context<Self>) {
        if self.mode != ViewMode::Timeline || !self.timeline_snap {
            return;
        }
        let missing = self.snap_crossings.refresh(&self.project);
        if missing.is_empty() || self.snap_crossings.in_flight() {
            return;
        }
        self.snap_crossings.mark_in_flight();
        let task = cx.background_executor().spawn(async move {
            missing
                .into_iter()
                .map(|(path, rate)| {
                    let scanned = snap_crossings::scan_source(&path, rate);
                    ((path, rate), scanned)
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let results = task.await;
            let _ = this.update(cx, |this, cx| {
                this.snap_crossings.apply(results, &this.project);
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    // `use super::*` 会把 gpui 的 `test` 宏带进来；这里要的是标准库的 #[test]。
    use core::prelude::v1::test;

    use ngy_daw::project::{Clip, Project};

    use super::*;

    const RATE: u32 = 48_000;

    fn project_with(path: &str) -> (Project, u64) {
        let mut project = Project::new("吸附", RATE);
        let track = project.add_track("人声");
        let clip = project
            .add_clip(track, Clip::new(path.into(), 0, u64::from(RATE) * 2))
            .expect("轨还在");
        (project, clip)
    }

    #[test]
    fn refresh_maps_loaded_crossings_and_stops_asking_for_them() {
        let (project, _) = project_with("a.wav");
        let key: SourceKey = ("a.wav".into(), RATE);
        let mut cache = CrossingCache::default();

        assert_eq!(
            cache.refresh(&project),
            vec![key.clone()],
            "没扫过的素材要报出来"
        );
        assert!(cache.all().is_empty(), "没加载时自动降级为空");

        cache.apply(vec![(key, Ok(vec![100, 200]))], &project);
        assert_eq!(cache.all(), &[100u64, 200]);
        assert!(cache.refresh(&project).is_empty(), "扫过就不再重复报");
    }

    #[test]
    fn a_failed_scan_is_cached_as_empty_and_not_retried() {
        let (project, _) = project_with("missing.wav");
        let key: SourceKey = ("missing.wav".into(), RATE);
        let mut cache = CrossingCache::default();
        cache.apply(vec![(key, Err(anyhow::anyhow!("打不开")))], &project);

        assert!(cache.all().is_empty());
        assert!(
            cache.refresh(&project).is_empty(),
            "失败的素材不该每次工程变更都重试解码"
        );
    }

    #[test]
    fn moving_a_clip_rebuilds_the_absolute_candidates() {
        let (mut project, clip) = project_with("a.wav");
        let key: SourceKey = ("a.wav".into(), RATE);
        let mut cache = CrossingCache::default();
        cache.apply(vec![(key, Ok(vec![100]))], &project);
        assert_eq!(cache.all(), &[100u64]);

        project.clip_mut(clip).expect("片段还在").start = 1_000;
        cache.refresh(&project);
        assert_eq!(cache.all(), &[1_100u64], "片段挪了，绝对帧要跟着挪");
    }

    #[test]
    fn the_cache_keeps_a_bounded_number_of_sources() {
        let mut cache = CrossingCache::default();
        let empty = Project::new("空", RATE);
        for index in 0..MAX_SOURCES + 5 {
            let key: SourceKey = (format!("source-{index}.wav").into(), RATE);
            cache.apply(vec![(key, Ok(vec![index as u64]))], &empty);
        }
        assert!(cache.sources.len() <= MAX_SOURCES, "不能无限攒素材扫描结果");
    }
}
