//! 重建与摘除：把涂过的区域按当前处理方式修一遍，或把某一处修复退回原音。

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use gpui_kit::*;

use ngy_audio_engine::spectral::{self, RepairMode, RepairOptions};

use super::super::{SpectralPanel, Step, fresh_notice, value_of};

impl SpectralPanel {
    pub(in crate::ui::player_view) fn set_mode(
        &mut self,
        mode: RepairMode,
        cx: &mut Context<Self>,
    ) {
        self.mode = mode;
        cx.notify();
    }

    /// 按当前处理方式重建涂过的区域。
    pub(in crate::ui::player_view) fn apply(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(grid) = self.grid().copied() else {
            self.notice = Some(fresh_notice("等分析完成再修复"));
            cx.notify();
            return;
        };
        if self.mask.is_empty() {
            self.notice = Some(fresh_notice("先在频谱上涂一块"));
            cx.notify();
            return;
        }

        let mask = self.mask.clone();
        let edits = self.edits.clone();
        let path = self.track.path.clone();
        let window = self.track.window;
        let options = RepairOptions {
            mode: self.mode,
            attenuation_db: value_of(&self.attenuation, cx),
        };
        let cancel = Arc::new(AtomicBool::new(false));

        self.working = true;
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            spectral::render(&path, window, &grid, &mask, &edits, &options, &cancel)
        });
        cx.spawn(async move |panel, cx| {
            let result = task.await;
            let _ = panel.update(cx, |panel, cx| panel.finish_apply(result, cx));
        })
        .detach();
    }

    fn finish_apply(
        &mut self,
        result: anyhow::Result<spectral::SpectralEdit>,
        cx: &mut Context<Self>,
    ) {
        self.working = false;
        match result {
            Ok(edit) => {
                let hop = self.grid().map(|grid| grid.hop).unwrap_or(1).max(1);
                if let Some(spectrogram) = self.spectrogram.as_mut() {
                    spectrogram.update_region(edit.start as usize / hop, edit.start, &edit.samples);
                }
                // 修完就把蒙版收掉：留着会让人以为这块还没处理。收蒙版这一下记在
                // `Applied` 里，所以撤销这一步时涂鸦会自己回来。
                self.edits.insert(edit.clone());
                self.push_step(Step::Applied(edit));
                self.rebuild_mask();
                self.notice = Some(fresh_notice(format!(
                    "已应用 {}，共 {} 处",
                    self.mode.label(),
                    self.edits.len()
                )));
            }
            Err(error) => {
                let text = format!("{error:#}");
                if !text.contains("取消") {
                    self.notice = Some(fresh_notice(format!("修复失败：{text}")));
                }
            }
        }
        cx.notify();
    }

    /// 摘掉一处修复：把那段从源文件重新解出来，再把**其余**编辑贴回去，最后重算
    /// 这一段的频谱。
    ///
    /// 不能只把编辑层里的删掉了事——频谱图上还留着修好的样子，看着像没撤销。
    pub(in crate::ui::player_view) fn drop_edit(&mut self, order: u64, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(grid) = self.grid().copied() else {
            return;
        };
        let Some(target) = self
            .edits
            .edits()
            .iter()
            .find(|edit| edit.order == order)
            .cloned()
        else {
            return;
        };

        // 先克隆再摘：后台任务失败时编辑层不该已经被改掉。
        let mut remaining = self.edits.clone();
        remaining.remove_order(order);
        let path = self.track.path.clone();
        let tile = self.track.window;
        let rate = grid.rate;
        let (start, end) = (target.start, target.end());

        self.working = true;
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let mut pcm = spectral::decode_frames(&path, tile, rate, start, end)?;
            // 帧号本来就是相对时间窗起点的，这里直接就是偏移。
            remaining.apply(start as i64, &mut pcm);
            anyhow::Ok((start, pcm))
        });
        cx.spawn(async move |panel, cx| {
            let result = task.await;
            let _ = panel.update(cx, |panel, cx| {
                panel.working = false;
                match result {
                    Ok((start, pcm)) => {
                        let hop = panel.grid().map(|grid| grid.hop).unwrap_or(1).max(1) as u64;
                        panel.edits.remove_order(order);
                        if let Some(spectrogram) = panel.spectrogram.as_mut() {
                            spectrogram.update_region((start / hop) as usize, start, &pcm);
                        }
                        // 历史里那一步作废：再按撤销不能去找一段已经不在的修复。
                        // 从列表里直接点 ✕ 时走的也是这里。
                        panel.history.retain(
                            |step| !matches!(step, Step::Applied(edit) if edit.order == order),
                        );
                        panel.redo.clear();
                        panel.rebuild_mask();
                        panel.notice = Some(fresh_notice(format!(
                            "已撤销一处修复，还剩 {} 处",
                            panel.edits.len()
                        )));
                    }
                    Err(error) => {
                        let text = format!("{error:#}");
                        panel.notice = Some(fresh_notice(format!("撤销失败：{text}")));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}
