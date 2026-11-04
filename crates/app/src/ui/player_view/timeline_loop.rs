//! 时间线选区循环：界面开关与选区编辑之间的状态协调。

use std::time::Instant;

use gpui_kit::*;

use ngy_daw::time::{frames_to_seconds, seconds_to_frames};

use super::view::PlayerView;

impl PlayerView {
    /// 选区开始变化时先退出循环，避免拖动过程中每个鼠标事件都重建解码器。
    pub(super) fn stop_selection_loop(&mut self) {
        if !self.loop_selection {
            return;
        }
        self.loop_selection = false;
        self.loop_sync_pending = false;
        self.seek_pending = None;
        if let Some(engine) = &self.daw {
            engine.set_loop(None);
        }
    }

    pub(super) fn mark_selection_loop_dirty(&mut self) {
        if self.loop_selection {
            self.loop_sync_pending = true;
        }
    }

    /// 拖动松手、键盘微调或精确输入后，把新区间一次性发给混音线程。
    pub(super) fn apply_selection_loop(&mut self, cx: &mut Context<Self>) {
        if !self.loop_selection || !self.loop_sync_pending {
            return;
        }
        self.loop_sync_pending = false;
        let rate = self.project.sample_rate;
        let Some((start, end)) = self
            .export_range
            .filter(|(start, end)| start < end && *end <= self.project.length())
        else {
            self.stop_selection_loop();
            cx.notify();
            return;
        };
        if end - start < (u64::from(rate) / 1000).max(1) {
            self.stop_selection_loop();
            self.export_notice("循环区间至少需要 1 毫秒，已退出循环".into());
            cx.notify();
            return;
        }

        let head = seconds_to_frames(self.daw_position(), rate);
        let outside = head < start || head >= end;
        if let Some(engine) = &self.daw {
            engine.set_loop(Some((start, end)));
        }
        self.seek_pending = outside.then_some((frames_to_seconds(start, rate), Instant::now()));
        cx.notify();
    }

    pub(super) fn toggle_selection_loop(&mut self, cx: &mut Context<Self>) {
        if self.loop_selection {
            self.stop_selection_loop();
            self.export_notice("已关闭选区循环".into());
            cx.notify();
            return;
        }

        let rate = self.project.sample_rate;
        let length = self.project.length();
        let Some((start, end)) = self
            .export_range
            .filter(|(start, end)| start < end && *end <= length)
        else {
            self.export_notice("先在标尺上拖出一个区间，再开启循环".into());
            cx.notify();
            return;
        };
        if end - start < (u64::from(rate) / 1000).max(1) {
            self.export_notice("循环区间至少需要 1 毫秒".into());
            cx.notify();
            return;
        }
        let Some(engine) = &self.daw else {
            self.export_notice("没有可用的音频输出设备".into());
            cx.notify();
            return;
        };

        let head = seconds_to_frames(engine.position_seconds(), rate);
        let outside = head < start || head >= end;
        engine.set_loop(Some((start, end)));
        self.loop_selection = true;
        self.loop_sync_pending = false;
        self.seek_pending = outside.then(|| (frames_to_seconds(start, rate), Instant::now()));
        self.export_notice(format!(
            "循环选区：{:.3} – {:.3} 秒；拖动松手后应用新区间",
            frames_to_seconds(start, rate),
            frames_to_seconds(end, rate)
        ));
        cx.notify();
    }
}
