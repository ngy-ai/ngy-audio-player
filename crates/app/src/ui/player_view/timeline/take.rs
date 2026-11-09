//! 切换 take 与分段选遍（comping）。
//!
//! 同组 take 在时间线上完全重合，所以只画当前那条；换一条是结构变化，
//! 走整份 `SetProject`，混音器会重建这一轨的解码器，不会拖着上一遍的尾音。
//! 输出缓冲里还压着旧波形，所以引擎会在切换点做 5 ms 淡出 / 淡入再把新
//! take 接上，避免交界处咔一声。
//!
//! 拼版只存「哪一段用哪一遍」的区间，声音由 `Project::audible_clips` 展开成
//! 普通片段；界面仍是一条整段，右键菜单里把标尺选区指给某条 take 即可。

use gpui_kit::*;
use ngy_daw::time::frames_to_seconds;

use super::super::view::PlayerView;

impl PlayerView {
    /// 切到同组里的另一条 take。
    pub(crate) fn activate_take(&mut self, clip_id: u64, cx: &mut Context<Self>) {
        let Some(clip) = self.project.clip(clip_id) else {
            return;
        };
        if clip.take_group.is_none() {
            self.edit_notice("这条片段不在 take 组里，没有别的遍可切", cx);
            return;
        }
        if clip.take_active {
            return;
        }

        self.push_undo();
        if !self.project.set_active_take(clip_id) {
            return;
        }
        // 切换后同组顺序不变，用列表下标当「第几遍」就够了。
        let index = self
            .project
            .takes_of(clip_id)
            .iter()
            .position(|other| other.id == clip_id)
            .map(|position| position + 1)
            .unwrap_or(1);
        self.sync_active_take();
        self.edit_notice(format!("切到 Take {index}"), cx);
    }

    /// 把标尺选区指定给某条 take：这一段用这一遍，其余仍听当前 take。
    pub(crate) fn assign_comp_take(&mut self, take_id: u64, cx: &mut Context<Self>) {
        let Some((start, end)) = self.export_range else {
            self.edit_notice("先在标尺上拖出选区，再指定用哪一遍", cx);
            return;
        };
        let Some(clip) = self.project.clip(take_id) else {
            return;
        };
        let Some(group) = clip.take_group else {
            self.edit_notice("这条片段不在 take 组里，拼不了", cx);
            return;
        };
        // 先在副本上验一次：失败就不压撤销，免得留一个什么都没改的撤销点。
        let mut probe = self.project.clone();
        if let Err(reason) = probe.set_comp_segment(group, start, end, take_id) {
            self.edit_notice(reason, cx);
            return;
        }
        self.push_undo();
        self.project
            .set_comp_segment(group, start, end, take_id)
            .expect("副本刚验过");
        let index = self
            .project
            .takes_of(take_id)
            .iter()
            .position(|other| other.id == take_id)
            .map(|position| position + 1)
            .unwrap_or(1);
        let rate = self.project.sample_rate;
        self.sync_project();
        self.edit_notice(
            format!(
                "已把 {:.2}–{:.2} 秒给 Take {index}",
                frames_to_seconds(start, rate),
                frames_to_seconds(end, rate)
            ),
            cx,
        );
    }

    /// 清掉整组拼版，退回「当前 take 整段播放」。
    pub(crate) fn clear_comp(&mut self, group: u64, cx: &mut Context<Self>) {
        if !self.project.has_comp(group) {
            return;
        }
        self.push_undo();
        self.project.clear_comp(group);
        self.sync_project();
        self.edit_notice("已清除拼版，恢复为当前 take 整段播放", cx);
    }
}
