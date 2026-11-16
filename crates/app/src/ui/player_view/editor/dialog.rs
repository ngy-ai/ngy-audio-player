//! 打开面板：先确认要编辑哪首，再让波形扫描在后台跑起来。

use std::time::Instant;

use gpui_kit::component::*;
use gpui_kit::*;

use super::super::view::PlayerView;
use super::panel::EditorPanel;
use super::waveform::WAVE_COLUMNS;

impl PlayerView {
    /// 「文件 → 波形与导出…」。波形扫描在后台跑，面板先出来。
    pub(in crate::ui::player_view) fn open_editor_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(track) = self.playing.clone().or_else(|| {
            self.current_index()
                .and_then(|index| self.active_tracks().get(index).cloned())
        }) else {
            self.notice = Some((
                "先播放或选中一首曲目，再打开波形编辑".into(),
                Instant::now(),
            ));
            cx.notify();
            return;
        };

        let view = cx.entity().downgrade();
        let panel = cx.new(|cx| EditorPanel::new(view, track.clone(), cx));

        let task = {
            let path = track.path.clone();
            let window = track.window;
            let duration = track.duration;
            cx.background_executor().spawn(async move {
                ngy_audio_engine::waveform::scan(&path, window, duration, WAVE_COLUMNS)
            })
        };
        let panel_for_task = panel.clone();
        cx.spawn_in(window, async move |_, cx| {
            let result = task.await;
            let _ = panel_for_task.update_in(cx, |panel, _, cx| match result {
                Ok(waveform) => panel.set_waveform(waveform, cx),
                Err(error) => {
                    panel.scanning = false;
                    panel.notice = Some((format!("波形扫描失败：{error:#}"), Instant::now()));
                    cx.notify();
                }
            });
        })
        .detach();

        window.open_alert_dialog(cx, move |alert, _, _| {
            alert
                .close_button(true)
                .title("波形与导出")
                .ok_text("关闭")
                .child(panel.clone())
        });
    }
}
