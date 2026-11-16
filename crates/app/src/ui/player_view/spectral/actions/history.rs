//! 撤销栈上的三个动作：撤销、重做、清空涂鸦。
//!
//! 涂鸦和「应用修复」共用一个栈，按发生的先后回退；重做对修复类直接贴回样本，
//! 不再跑一遍 FFT。

use gpui_kit::*;

use super::super::{SpectralPanel, Step};

impl SpectralPanel {
    /// 撤销：涂鸦和「应用修复」在同一个栈里，按发生的先后回退。
    pub(in crate::ui::player_view) fn undo(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(step) = self.history.pop() else {
            return;
        };
        match &step {
            // 撤销一次修复要把原始音频取回来，只能走后台。
            Step::Applied(edit) => {
                let order = edit.order;
                self.redo.push(step);
                self.drop_edit(order, cx);
            }
            _ => {
                self.redo.push(step);
                self.rebuild_mask();
                cx.notify();
            }
        }
    }

    /// 重做。涂鸦类靠重放；修复类直接把栈里存着的样本贴回去，不用再跑一遍 FFT。
    pub(in crate::ui::player_view) fn redo(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(step) = self.redo.pop() else {
            return;
        };
        if let Step::Applied(edit) = &step {
            let edit = edit.clone();
            let first = self.grid().map(|grid| edit.start / grid.hop.max(1) as u64);
            if let (Some(first), Some(spectrogram)) = (first, self.spectrogram.as_mut()) {
                spectrogram.update_region(first as usize, edit.start, &edit.samples);
            }
            self.edits.restore(edit);
        }
        self.history.push(step);
        self.rebuild_mask();
        cx.notify();
    }

    pub(in crate::ui::player_view) fn clear_mask(&mut self, cx: &mut Context<Self>) {
        if self.mask.is_empty() {
            return;
        }
        self.push_step(Step::Clear);
        self.mask.clear();
        self.mask_version += 1;
        cx.notify();
    }
}
