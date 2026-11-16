//! 波形区：把峰值缓存按显示列数重采样，再画成一排竖条。

use gpui_kit::component::*;
use gpui_kit::*;

use super::panel::EditorPanel;

/// 波形画多少根竖条。够看出轮廓，又不至于一帧建几千个元素。
pub(super) const WAVE_COLUMNS: usize = 220;
const WAVE_HEIGHT: f32 = 96.0;

impl EditorPanel {
    /// 把波形按显示列数重采样成「每列峰值」。
    fn columns(&self) -> Vec<f32> {
        let Some(waveform) = &self.waveform else {
            return vec![0.0; WAVE_COLUMNS];
        };
        let buckets = &waveform.buckets;
        if buckets.is_empty() {
            return vec![0.0; WAVE_COLUMNS];
        }
        (0..WAVE_COLUMNS)
            .map(|column| {
                let start = column * buckets.len() / WAVE_COLUMNS;
                let end = (((column + 1) * buckets.len() / WAVE_COLUMNS).max(start + 1))
                    .min(buckets.len());
                buckets[start..end]
                    .iter()
                    .map(|bucket| bucket.peak)
                    .fold(0.0f32, f32::max)
            })
            .collect()
    }

    pub(super) fn render_waveform(&self, cx: &App) -> AnyElement {
        if self.scanning {
            return div()
                .h(px(WAVE_HEIGHT))
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .bg(cx.theme().muted)
                .text_xs()
                .child("正在扫描波形…")
                .into_any_element();
        }

        let theme = cx.theme();
        let primary = theme.primary;
        let idle = theme.muted_foreground.opacity(0.45);
        let (start, end) = self.selection(cx);
        let duration = self.duration().max(0.001);
        let from = (start / duration).clamp(0.0, 1.0);
        let to = (end / duration).clamp(0.0, 1.0);

        h_flex()
            .h(px(WAVE_HEIGHT))
            .w_full()
            .items_center()
            .gap(px(1.0))
            .children(
                self.columns()
                    .into_iter()
                    .enumerate()
                    .map(|(column, peak)| {
                        let ratio = column as f32 / WAVE_COLUMNS as f32;
                        let inside = ratio >= from && ratio <= to;
                        let height = (peak.sqrt() * WAVE_HEIGHT).max(1.0);
                        div().flex_1().h(px(height)).rounded(px(1.0)).bg(if inside {
                            primary
                        } else {
                            idle
                        })
                    }),
            )
            .into_any_element()
    }
}
