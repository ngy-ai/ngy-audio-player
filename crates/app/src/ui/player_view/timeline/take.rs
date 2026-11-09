//! 切换 take：同一段内容的第几遍录音。
//!
//! 同组 take 在时间线上完全重合，所以只画当前那条；换一条是结构变化，
//! 走整份 `SetProject`，混音器会重建这一轨的解码器，不会拖着上一遍的尾音。
//! 输出缓冲里还压着旧波形，所以引擎会在切换点做 5 ms 淡出 / 淡入再把新
//! take 接上，避免交界处咔一声。

use gpui_kit::*;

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
}
