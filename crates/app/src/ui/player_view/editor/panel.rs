//! 面板状态与派生量：滑块、选区、时长，以及从设置里读回来的导出格式。

use std::sync::Arc;
use std::time::Instant;

use gpui_kit::component::slider::{SliderEvent, SliderState, SliderValue};
use gpui_kit::*;

use ngy_audio_engine::export::ExportFormat;
use ngy_audio_engine::meta::TrackMeta;
use ngy_audio_engine::waveform::Waveform;

use super::super::settings::read_setting;
use super::super::view::PlayerView;

pub(super) struct EditorPanel {
    /// 批量导出要拿到整个列表，所以留住视图。
    pub(super) view: WeakEntity<PlayerView>,
    pub(super) track: Arc<TrackMeta>,
    pub(super) waveform: Option<Waveform>,
    /// 扫描还在跑：波形区显示占位。
    pub(super) scanning: bool,
    pub(super) start: Entity<SliderState>,
    pub(super) end: Entity<SliderState>,
    pub(super) gain: Entity<SliderState>,
    pub(super) fade_in: Entity<SliderState>,
    pub(super) fade_out: Entity<SliderState>,
    pub(super) normalize: bool,
    pub(super) format: ExportFormat,
    /// 导出中 / 导出结果。
    pub(super) exporting: bool,
    pub(super) notice: Option<(String, Instant)>,
}

impl EditorPanel {
    pub(super) fn new(
        view: WeakEntity<PlayerView>,
        track: Arc<TrackMeta>,
        cx: &mut Context<Self>,
    ) -> Self {
        let duration = track
            .duration
            .map(|duration| duration.as_secs_f32())
            .filter(|seconds| *seconds > 0.0)
            .unwrap_or(1.0);

        let start = seconds_slider(cx, 0.0, duration);
        let end = seconds_slider(cx, duration, duration);
        let gain = cx.new(|_| {
            SliderState::new()
                .min(-24.0)
                .max(24.0)
                .step(0.5)
                .default_value(0.0)
        });
        let fade_in = seconds_slider(cx, 0.0, 5.0);
        let fade_out = seconds_slider(cx, 0.0, 5.0);
        // 拖动时重绘：选区高亮和右侧的数值都靠这一帧刷新。
        for state in [&start, &end, &gain, &fade_in, &fade_out] {
            cx.subscribe(state, |_, _, _: &SliderEvent, cx| cx.notify())
                .detach();
        }

        Self {
            view,
            track,
            waveform: None,
            scanning: true,
            start,
            end,
            gain,
            fade_in,
            fade_out,
            normalize: true,
            format: saved_format(),
            exporting: false,
            notice: None,
        }
    }

    pub(super) fn set_waveform(&mut self, waveform: Waveform, cx: &mut Context<Self>) {
        self.waveform = Some(waveform);
        self.scanning = false;
        cx.notify();
    }

    pub(super) fn duration(&self) -> f32 {
        self.track
            .duration
            .map(|duration| duration.as_secs_f32())
            .filter(|seconds| *seconds > 0.0)
            .unwrap_or(1.0)
    }

    pub(super) fn selection(&self, cx: &App) -> (f32, f32) {
        let duration = self.duration();
        let start = value_of(&self.start, cx).clamp(0.0, duration);
        let end = value_of(&self.end, cx).clamp(0.0, duration);
        if start <= end {
            (start, end)
        } else {
            (end, start)
        }
    }
}

pub(super) fn seconds_slider(
    cx: &mut Context<EditorPanel>,
    value: f32,
    max: f32,
) -> Entity<SliderState> {
    cx.new(|_| {
        SliderState::new()
            .min(0.0)
            .max(max.max(0.1))
            .step(0.01)
            .default_value(value)
    })
}

pub(super) fn value_of(state: &Entity<SliderState>, cx: &App) -> f32 {
    match state.read(cx).value() {
        SliderValue::Single(value) => value,
        SliderValue::Range(start, _) => start,
    }
}

/// 上次选的导出格式。认不出来的值退回 WAV。
fn saved_format() -> ExportFormat {
    let extension = read_setting("export.format").unwrap_or_default();
    ExportFormat::ALL
        .into_iter()
        .find(|format| format.extension() == extension)
        .unwrap_or_default()
}
