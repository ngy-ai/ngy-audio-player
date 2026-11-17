//! 对话框绘制：范围、格式、目录、按钮、进度与结果。

use std::path::Path;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use ngy_audio_engine::convert::TargetFormat;

use super::job::RunState;
use super::panel::Converter;

impl Render for Converter {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let running = self.running();
        let snapshot = self.job.as_ref().map(|job| job.snapshot());

        v_flex()
            .gap_4()
            .when(self.sources().is_empty(), |this| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child("当前列表里还没有曲目，先打开一些文件再转换。"),
                )
            })
            .child(self.render_scope(running, cx))
            .child(self.render_formats(running, cx))
            .child(self.render_dir(running, cx))
            .child(self.render_actions(running, cx))
            .children(self.render_status(snapshot, cx))
    }
}

impl Converter {
    /// 一行小标题 + 内容。
    fn section(title: &'static str, cx: &Context<Self>, content: impl IntoElement) -> AnyElement {
        v_flex()
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(title),
            )
            .child(content)
            .into_any_element()
    }

    fn render_scope(&self, running: bool, cx: &mut Context<Self>) -> AnyElement {
        let current = self.current.is_some();
        let total = self.all.len();
        let chips = h_flex()
            .gap_2()
            .child(
                chip(
                    "convert-scope-current",
                    "当前曲目",
                    !self.scope_all,
                    current,
                )
                .disabled(running || !current)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.scope_all = false;
                    cx.notify();
                })),
            )
            .child(
                chip(
                    "convert-scope-all",
                    format!("列表全部 {total} 首"),
                    self.scope_all,
                    total > 0,
                )
                .disabled(running || total == 0)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.scope_all = true;
                    cx.notify();
                })),
            );
        Self::section("转哪些", cx, chips)
    }

    fn render_formats(&self, running: bool, cx: &mut Context<Self>) -> AnyElement {
        // 目标格式有十几种，一行放不下：换行排，别让后面的被裁掉。
        let chips = h_flex()
            .gap_2()
            .flex_wrap()
            .children(TargetFormat::ALL.iter().map(|target| {
                let target = *target;
                chip(
                    format_id(target),
                    target.label(),
                    self.format == target,
                    target.available(),
                )
                .disabled(running || !target.available())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.format = target;
                    cx.notify();
                }))
            }));

        let note = if self.format.available() {
            format!("{} · {}", self.format.label(), self.format.note())
        } else if ngy_audio_engine::has_ffmpeg() {
            // 有 ffmpeg 但缺编码器：发行版裁剪过，说清楚缺的是哪一个。
            format!(
                "{} 需要 ffmpeg 的 {} 编码器，当前这个 ffmpeg 不带",
                self.format.label(),
                self.format.encoder().unwrap_or("-")
            )
        } else {
            format!("{} 需要 ffmpeg，当前装不到", self.format.label())
        };
        let missing_ffmpeg = !ngy_audio_engine::has_ffmpeg();

        v_flex()
            .gap_2()
            .child(Self::section("转成", cx, chips))
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(note),
            )
            .when(missing_ffmpeg, |this| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child("没有找到 ffmpeg：只能转成 WAV，其它格式装上 ffmpeg 后可用。"),
                )
            })
            .into_any_element()
    }

    fn render_dir(&self, running: bool, cx: &mut Context<Self>) -> AnyElement {
        let row = h_flex()
            .gap_2()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(self.dir.display().to_string()),
            )
            .child(
                Button::new("convert-pick-dir")
                    .small()
                    .outline()
                    .label("选择…")
                    .disabled(running)
                    .on_click(cx.listener(|this, _, window, cx| this.pick_dir(window, cx))),
            );
        Self::section("输出到", cx, row)
    }

    fn render_actions(&self, running: bool, cx: &mut Context<Self>) -> AnyElement {
        let has_sources = !self.sources().is_empty();
        let finished = self.job.as_ref().is_some_and(|job| job.snapshot().finished);

        h_flex()
            .gap_2()
            .child(
                Button::new("convert-start")
                    .small()
                    .with_variant(ButtonVariant::Primary)
                    .label(if finished {
                        "再转一次"
                    } else {
                        "开始转换"
                    })
                    .disabled(running || !has_sources)
                    .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
            )
            .when(running, |row| {
                row.child(
                    Button::new("convert-cancel")
                        .small()
                        .outline()
                        .with_variant(ButtonVariant::Danger)
                        .label("取消")
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(job) = &this.job {
                                job.cancel();
                            }
                            cx.notify();
                        })),
                )
            })
            .when(finished, |row| {
                row.child(
                    Button::new("convert-open-dir")
                        .small()
                        .outline()
                        .label("打开输出目录")
                        .on_click(cx.listener(|this, _, _, _| open_folder(&this.dir))),
                )
            })
            .into_any_element()
    }

    /// 进度与结果。没有任务时给一句「不会改原文件」的说明。
    fn render_status(
        &self,
        snapshot: Option<RunState>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let snapshot = snapshot?;
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let danger = theme.danger;
        let primary = theme.primary;

        if !snapshot.finished {
            return Some(
                v_flex()
                    .gap_2()
                    .child(
                        Progress::new("convert-progress").value(snapshot.fraction.unwrap_or(0.0)),
                    )
                    .child(div().text_xs().text_color(muted).child(format!(
                        "正在转换 {}/{} · {}",
                        snapshot.index + 1,
                        snapshot.total,
                        snapshot.current
                    )))
                    .into_any_element(),
            );
        }

        let color = if snapshot.failures.is_empty() {
            primary
        } else {
            danger
        };
        let rest = snapshot.failures.len().saturating_sub(3);
        Some(
            v_flex()
                .gap_1()
                .child(div().text_sm().text_color(color).child(snapshot.summary()))
                .children(
                    snapshot
                        .failures
                        .iter()
                        .take(3)
                        .map(|failure| div().text_xs().text_color(danger).child(failure.clone())),
                )
                .when(rest > 0, |this| {
                    this.child(
                        div()
                            .text_xs()
                            .text_color(danger)
                            .child(format!("…还有 {rest} 个失败")),
                    )
                })
                .into_any_element(),
        )
    }
}

fn chip(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    selected: bool,
    enabled: bool,
) -> Button {
    Button::new(id.into())
        .small()
        .label(label)
        .when(selected, |button| {
            button.with_variant(ButtonVariant::Primary)
        })
        .when(!selected, |button| button.outline())
        .disabled(!enabled)
}

fn format_id(target: TargetFormat) -> String {
    format!("convert-format-{}", target.extension())
}

/// 在文件管理器里打开输出目录。
fn open_folder(dir: &Path) {
    #[cfg(windows)]
    let mut command = {
        let mut command = std::process::Command::new("explorer");
        command.arg(dir);
        command
    };
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut command = std::process::Command::new("open");
        command.arg(dir);
        command
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut command = {
        let mut command = std::process::Command::new("xdg-open");
        command.arg(dir);
        command
    };
    if let Err(error) = command.spawn() {
        eprintln!("[convert] 打开输出目录失败: {error}");
    }
}
