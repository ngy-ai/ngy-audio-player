//! 波形与导出：选区、增益、淡入淡出、峰值归一化，导出成 WAV。
//!
//! 编辑是非破坏性的：源文件不动，处理只发生在导出这一遍。波形来自
//! `ngy_audio_engine::waveform` 的峰值缓存，扫描在后台线程跑。

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState, SliderValue};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use ngy_audio_engine::export::{self, ExportFormat, ExportPlan};
use ngy_audio_engine::meta::{TimeWindow, TrackMeta};
use ngy_audio_engine::waveform::Waveform;

use super::settings::{read_setting, write_setting};
use super::view::PlayerView;

/// 波形画多少根竖条。够看出轮廓，又不至于一帧建几千个元素。
const WAVE_COLUMNS: usize = 220;
const WAVE_HEIGHT: f32 = 96.0;

pub(super) struct EditorPanel {
    /// 批量导出要拿到整个列表，所以留住视图。
    view: WeakEntity<PlayerView>,
    track: Arc<TrackMeta>,
    waveform: Option<Waveform>,
    /// 扫描还在跑：波形区显示占位。
    scanning: bool,
    start: Entity<SliderState>,
    end: Entity<SliderState>,
    gain: Entity<SliderState>,
    fade_in: Entity<SliderState>,
    fade_out: Entity<SliderState>,
    normalize: bool,
    format: ExportFormat,
    /// 导出中 / 导出结果。
    exporting: bool,
    notice: Option<(String, Instant)>,
}

impl EditorPanel {
    fn new(view: WeakEntity<PlayerView>, track: Arc<TrackMeta>, cx: &mut Context<Self>) -> Self {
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

    fn set_waveform(&mut self, waveform: Waveform, cx: &mut Context<Self>) {
        self.waveform = Some(waveform);
        self.scanning = false;
        cx.notify();
    }

    fn duration(&self) -> f32 {
        self.track
            .duration
            .map(|duration| duration.as_secs_f32())
            .filter(|seconds| *seconds > 0.0)
            .unwrap_or(1.0)
    }

    fn selection(&self, cx: &App) -> (f32, f32) {
        let duration = self.duration();
        let start = value_of(&self.start, cx).clamp(0.0, duration);
        let end = value_of(&self.end, cx).clamp(0.0, duration);
        if start <= end {
            (start, end)
        } else {
            (end, start)
        }
    }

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

    fn render_waveform(&self, cx: &App) -> AnyElement {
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

    fn value_row(
        &self,
        label: &'static str,
        state: &Entity<SliderState>,
        unit: &'static str,
        cx: &App,
        muted: impl Into<Hsla>,
    ) -> AnyElement {
        let value = value_of(state, cx);
        h_flex()
            .gap_2()
            .items_center()
            .child(
                div()
                    .w(px(64.0))
                    .text_xs()
                    .text_color(muted.into())
                    .child(label),
            )
            .child(div().flex_1().child(Slider::new(state)))
            .child(
                div()
                    .w(px(64.0))
                    .text_xs()
                    .text_right()
                    .child(format!("{value:.2} {unit}")),
            )
            .into_any_element()
    }

    /// 导出：先弹保存框，再在后台解码写文件。
    fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.exporting {
            return;
        }
        let (start, end) = self.selection(cx);
        if end - start < 0.02 {
            self.notice = Some(("选区太短了，至少 20 毫秒".into(), Instant::now()));
            cx.notify();
            return;
        }

        let plan = ExportPlan {
            source: self.track.path.clone(),
            window: self.window_for(start, end),
            duration: self.track.duration,
            gain_db: value_of(&self.gain, cx),
            fade_in: value_of(&self.fade_in, cx),
            fade_out: value_of(&self.fade_out, cx),
            normalize: self.normalize,
            target_peak_db: -1.0,
            format: self.format,
            output: PathBuf::new(),
            edits: Default::default(),
        };
        let suggested = suggested_name(&self.track, start, end, self.format);
        let format = self.format;

        self.exporting = true;
        cx.notify();

        let task = cx.background_executor().spawn(async move {
            rfd::FileDialog::new()
                .set_file_name(suggested)
                .add_filter(format.label(), &[format.extension()])
                .save_file()
        });

        cx.spawn_in(window, async move |panel, cx| {
            let Some(path) = task.await else {
                let _ = panel.update_in(cx, |panel, _, cx| {
                    panel.exporting = false;
                    cx.notify();
                });
                return;
            };
            let plan = ExportPlan {
                output: path.clone(),
                ..plan
            };
            let write = cx
                .background_executor()
                .spawn(async move { export::export(&plan, &AtomicBool::new(false), |_| {}) });
            let result = write.await;
            let _ = panel.update_in(cx, |panel, _, cx| {
                panel.exporting = false;
                panel.notice = Some(match result {
                    Ok(()) => (format!("已导出：{}", path.display()), Instant::now()),
                    Err(error) => (format!("导出失败：{error:#}"), Instant::now()),
                });
                cx.notify();
            });
        })
        .detach();
    }

    /// 批量导出：整张列表按当前增益 / 归一化设置各导一份 WAV。
    ///
    /// 批量不做淡入淡出、也不套选区——整首整首地处理，结果才好预期。
    fn export_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.exporting {
            return;
        }
        let Some(view) = self.view.upgrade() else {
            return;
        };
        let tracks = view.update(cx, |view, _| view.active_tracks().to_vec());
        if tracks.is_empty() {
            self.notice = Some(("当前列表是空的".into(), Instant::now()));
            cx.notify();
            return;
        }

        let gain_db = value_of(&self.gain, cx);
        let normalize = self.normalize;
        let format = self.format;
        self.exporting = true;
        cx.notify();

        let task = cx
            .background_executor()
            .spawn(async move { rfd::FileDialog::new().pick_folder() });

        cx.spawn_in(window, async move |panel, cx| {
            let Some(folder) = task.await else {
                let _ = panel.update_in(cx, |panel, _, cx| {
                    panel.exporting = false;
                    cx.notify();
                });
                return;
            };

            let mut done = 0usize;
            let mut failures = Vec::new();
            for (index, track) in tracks.into_iter().enumerate() {
                let plan = ExportPlan {
                    source: track.path.clone(),
                    window: track.window,
                    duration: track.duration,
                    gain_db,
                    fade_in: 0.0,
                    fade_out: 0.0,
                    normalize,
                    target_peak_db: -1.0,
                    format,
                    output: folder.join(format!(
                        "{:02} {}.{}",
                        index + 1,
                        safe_stem(&track),
                        format.extension()
                    )),
                    edits: Default::default(),
                };
                let write = cx
                    .background_executor()
                    .spawn(async move { export::export(&plan, &AtomicBool::new(false), |_| {}) });
                match write.await {
                    Ok(()) => done += 1,
                    Err(error) => failures.push(format!("{}{error:#}", track.title)),
                }
            }

            let _ = panel.update_in(cx, |panel, _, cx| {
                panel.exporting = false;
                let text = if failures.is_empty() {
                    format!("已导出 {done} 首到 {}", folder.display())
                } else {
                    format!(
                        "导出 {done} 首，失败 {} 首：{}",
                        failures.len(),
                        failures.join("；")
                    )
                };
                panel.notice = Some((text, Instant::now()));
                cx.notify();
            });
        })
        .detach();
    }

    /// 选区就是导出窗口；整首导出时不带窗口，省一层时间换算。
    fn window_for(&self, start: f32, end: f32) -> Option<TimeWindow> {
        let duration = self.duration();
        if start <= 0.001 && end >= duration - 0.001 {
            return None;
        }
        Some(TimeWindow {
            start: std::time::Duration::from_secs_f32(start.max(0.0)),
            end: std::time::Duration::from_secs_f32(end.clamp(0.0, duration)),
        })
    }
}

impl Render for EditorPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let border = theme.border;
        let duration = self.duration();

        let waveform = self.render_waveform(cx);

        let controls = v_flex()
            .gap_1()
            .child(self.value_row("起点", &self.start, "s", cx, muted))
            .child(self.value_row("终点", &self.end, "s", cx, muted))
            .child(self.value_row("增益", &self.gain, "dB", cx, muted))
            .child(self.value_row("淡入", &self.fade_in, "s", cx, muted))
            .child(self.value_row("淡出", &self.fade_out, "s", cx, muted));

        let normalize = self.normalize;
        let exporting = self.exporting;
        let format = self.format;
        let ffmpeg_missing = ExportFormat::ALL
            .iter()
            .any(|item| item.encoder().is_some() && !item.available());
        let notice = self.notice.as_ref().map(|(text, _)| text.clone());

        v_flex()
            .w_full()
            .gap_3()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.track.display_title()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(format!("时长 {duration:.2} s")),
                    ),
            )
            .child(waveform)
            .child(controls)
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(div().text_sm().child("峰值归一化到 -1 dBFS"))
                    .child(Switch::new("editor-normalize").checked(normalize).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.normalize = !normalize;
                            cx.notify();
                        }),
                    )),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().text_xs().text_color(muted).child("导出格式"))
                    .children(ExportFormat::ALL.into_iter().map(|item| {
                        chip(
                            format!("editor-format-{}", item.extension()),
                            item.label(),
                            item == format,
                            item.available() && !exporting,
                        )
                        .when(item == format, |button| {
                            button.with_variant(ButtonVariant::Primary)
                        })
                        .when(item != format, |button| button.outline())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.format = item;
                            write_setting("export.format", item.extension());
                            cx.notify();
                        }))
                    }))
                    .children(ffmpeg_missing.then(|| {
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child("非 WAV 需要系统 ffmpeg")
                    })),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .pt_2()
                    .border_t_1()
                    .border_color(border)
                    .child(
                        Button::new("editor-export")
                            .primary()
                            .label(if exporting {
                                "导出中…".to_string()
                            } else {
                                format!("导出选区 {}…", format.label())
                            })
                            .disabled(exporting)
                            .on_click(cx.listener(|this, _, window, cx| this.export(window, cx))),
                    )
                    .child(
                        Button::new("editor-export-all")
                            .ghost()
                            .label("批量导出列表…")
                            .disabled(exporting)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.export_all(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("editor-all")
                            .ghost()
                            .label("全选")
                            .on_click(cx.listener(|this, _, window, cx| {
                                let duration = this.duration();
                                this.start.update(cx, |state, cx| {
                                    state.set_value(0.0, window, cx);
                                });
                                this.end.update(cx, |state, cx| {
                                    state.set_value(duration, window, cx);
                                });
                                cx.notify();
                            })),
                    )
                    .child(div().flex_1())
                    .children(notice.map(|text| {
                        div()
                            .text_xs()
                            .text_color(muted)
                            .max_w(px(280.0))
                            .child(text)
                    })),
            )
    }
}

/// 格式小按钮：和格式转换面板的样式保持一致。
fn chip(id: String, label: &'static str, selected: bool, enabled: bool) -> Button {
    Button::new(id)
        .small()
        .label(label)
        .when(selected, |button| {
            button.with_variant(ButtonVariant::Primary)
        })
        .disabled(!enabled)
}

fn seconds_slider(cx: &mut Context<EditorPanel>, value: f32, max: f32) -> Entity<SliderState> {
    cx.new(|_| {
        SliderState::new()
            .min(0.0)
            .max(max.max(0.1))
            .step(0.01)
            .default_value(value)
    })
}

fn value_of(state: &Entity<SliderState>, cx: &App) -> f32 {
    match state.read(cx).value() {
        SliderValue::Single(value) => value,
        SliderValue::Range(start, _) => start,
    }
}

/// 批量导出用的文件名：标题优先，去掉 Windows 不认的字符。
fn safe_stem(track: &TrackMeta) -> String {
    let raw = if track.title.is_empty() {
        track
            .path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("track")
            .to_string()
    } else {
        track.title.clone()
    };
    raw.chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect()
}

/// 默认文件名：原文件名 + 选区时间，避免导完覆盖原曲。
fn suggested_name(track: &TrackMeta, start: f32, end: f32, format: ExportFormat) -> String {
    let stem = track
        .path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("export");
    format!("{stem} {start:.2}-{end:.2}.{}", format.extension())
}

/// 上次选的导出格式。认不出来的值退回 WAV。
fn saved_format() -> ExportFormat {
    let extension = read_setting("export.format").unwrap_or_default();
    ExportFormat::ALL
        .into_iter()
        .find(|format| format.extension() == extension)
        .unwrap_or_default()
}

impl PlayerView {
    /// 「文件 → 波形与导出…」。波形扫描在后台跑，面板先出来。
    pub(super) fn open_editor_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
