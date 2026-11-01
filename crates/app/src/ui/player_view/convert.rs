//! 格式转换：文件菜单里的入口、对话框面板、后台任务与进度。
//!
//! 转换本身在 `ngy_audio_engine::convert` 里（不依赖 GPUI）；这里只负责：
//!
//! * 把「当前曲目 / 当前列表」整理成待转列表；
//! * 让用户在所有可编码的格式里挑一个（清单见 `TargetFormat::ALL`）；
//! * 在后台线程逐个转，界面每 120ms 轮询一次进度；
//! * 关掉对话框也不打断转换，完成后主窗口会留一条提示。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use ngy_audio_engine::convert::{self, Source, TargetFormat};
use ngy_audio_engine::meta::TrackMeta;

use super::view::PlayerView;

/// 界面刷新间隔：转换进度没必要每帧重画。
const POLL: Duration = Duration::from_millis(120);

/// 一次转换的共享状态。后台线程写，界面读。
#[derive(Clone, Default)]
pub(super) struct RunState {
    total: usize,
    /// 正在转第几个（从 0 开始）。
    index: usize,
    current: String,
    /// 当前文件的进度；`None` 表示总长未知。
    fraction: Option<f32>,
    /// 已经成功的文件数。
    done: usize,
    failures: Vec<String>,
    finished: bool,
    cancelled: bool,
}

impl RunState {
    /// 完成后的总结，主窗口与面板共用同一句。
    pub(super) fn summary(&self) -> String {
        if self.cancelled {
            return format!(
                "转换已取消：完成 {} 个，失败 {} 个",
                self.done,
                self.failures.len()
            );
        }
        if self.failures.is_empty() {
            format!("转换完成：{} 个文件", self.done)
        } else {
            format!(
                "转换完成：{} 个成功，{} 个失败",
                self.done,
                self.failures.len()
            )
        }
    }
}

/// 正在跑（或刚跑完）的一次转换。
pub(super) struct Job {
    state: Mutex<RunState>,
    cancel: AtomicBool,
}

impl Job {
    fn new(total: usize) -> Self {
        Self {
            state: Mutex::new(RunState {
                total,
                ..Default::default()
            }),
            cancel: AtomicBool::new(false),
        }
    }

    pub(super) fn snapshot(&self) -> RunState {
        self.state
            .lock()
            .map(|state| state.clone())
            .unwrap_or_default()
    }

    fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    fn update(&self, edit: impl FnOnce(&mut RunState)) {
        if let Ok(mut state) = self.state.lock() {
            edit(&mut state);
        }
    }
}

/// 对话框正文。
pub(super) struct Converter {
    /// 主视图：转换结束后要把任务交回去留一条提示。
    view: gpui::WeakEntity<PlayerView>,
    /// 正在播放的曲目；没有在播就是 `None`。
    current: Option<Source>,
    /// 当前列表的全部曲目。
    all: Vec<Source>,
    /// 转换范围：`true` = 当前列表全部。
    scope_all: bool,
    format: TargetFormat,
    dir: PathBuf,
    job: Option<Arc<Job>>,
    /// 原生文件夹对话框已经开着：重复点击不再叠一个。
    picking: bool,
}

impl Converter {
    fn new(
        view: gpui::WeakEntity<PlayerView>,
        current: Option<Source>,
        all: Vec<Source>,
        dir: PathBuf,
    ) -> Self {
        let scope_all = all.len() > 1;
        Self {
            view,
            current,
            all,
            scope_all,
            // 大多数人要的是 MP3；没装 ffmpeg 时退回唯一可用的 WAV。
            format: if TargetFormat::Mp3.available() {
                TargetFormat::Mp3
            } else {
                TargetFormat::Wav
            },
            dir,
            job: None,
            picking: false,
        }
    }

    fn sources(&self) -> Vec<Source> {
        if self.scope_all {
            self.all.clone()
        } else {
            self.current.clone().into_iter().collect()
        }
    }

    fn running(&self) -> bool {
        self.job
            .as_ref()
            .is_some_and(|job| !job.snapshot().finished)
    }

    /// 选输出目录：rfd 是阻塞的，必须去后台开。
    fn pick_dir(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.picking {
            return;
        }
        self.picking = true;
        let dialog = rfd::FileDialog::new()
            .set_title("选择输出文件夹")
            .set_parent(window);
        let task = cx
            .background_executor()
            .spawn(async move { dialog.pick_folder() });
        cx.spawn_in(window, async move |this, cx| {
            let picked = task.await;
            let _ = this.update_in(cx, |this, _, cx| {
                this.picking = false;
                if let Some(dir) = picked {
                    this.dir = dir;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        if self.running() {
            return;
        }
        let sources = self.sources();
        if sources.is_empty() {
            return;
        }

        let dir = self.dir.clone();
        let target = self.format;
        let job = Arc::new(Job::new(sources.len()));
        self.job = Some(job.clone());
        // 交一份给主视图：对话框关掉之后，转换完成仍能在主窗口报一声。
        if let Some(view) = self.view.upgrade() {
            view.update(cx, |view, _| view.convert_job = Some(job.clone()));
        }

        let worker = job.clone();
        cx.background_executor()
            .spawn(async move {
                for (index, source) in sources.iter().enumerate() {
                    if worker.cancelled() {
                        worker.update(|state| state.cancelled = true);
                        break;
                    }
                    worker.update(|state| {
                        state.index = index;
                        state.current = source.display_name();
                        state.fraction = None;
                    });

                    let output = convert::output_path(&dir, source, target);
                    let result = convert::convert(
                        source,
                        target,
                        &output,
                        &worker.cancel,
                        &mut |fraction| {
                            worker.update(|state| state.fraction = fraction);
                        },
                    );

                    match result {
                        Ok(()) => worker.update(|state| state.done += 1),
                        Err(error) => {
                            if worker.cancelled() {
                                worker.update(|state| state.cancelled = true);
                                break;
                            }
                            worker.update(|state| {
                                state
                                    .failures
                                    .push(format!("{}：{error:#}", source.display_name()))
                            });
                        }
                    }
                }
                worker.update(|state| state.finished = true);
            })
            .detach();

        // 轮询到结束为止：面板自己重画，主窗口在 `tick` 里补一条完成提示。
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                let finished = this.update(cx, |this, cx| {
                    cx.notify();
                    this.job.as_ref().is_none_or(|job| job.snapshot().finished)
                });
                if !matches!(finished, Ok(false)) {
                    break;
                }
            }
        })
        .detach();
    }
}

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

impl PlayerView {
    /// 文件菜单的「格式转换…」。
    pub(super) fn open_convert_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.playing.as_ref().map(|track| source_of(track));
        let all: Vec<Source> = self
            .active_tracks()
            .iter()
            .map(|track| source_of(track))
            .collect();
        // 默认输出到源文件旁边：最符合「转完就在手边」的预期。
        let dir = current
            .as_ref()
            .or_else(|| all.first())
            .and_then(|source| source.path.parent())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());

        let view = cx.entity().downgrade();
        let panel = cx.new(|_| Converter::new(view, current, all, dir));
        window.open_alert_dialog(cx, move |alert, _, _| {
            alert
                .close_button(true)
                .title("格式转换")
                .ok_text("关闭")
                .child(panel.clone())
        });
    }

    /// 每次 `tick` 看一眼转换是否结束：结束就在主窗口留一条提示。
    pub(super) fn poll_conversion(&mut self, cx: &mut Context<Self>) {
        let Some(job) = self.convert_job.clone() else {
            return;
        };
        let state = job.snapshot();
        if !state.finished {
            return;
        }
        self.convert_job = None;
        self.notice = Some((state.summary(), Instant::now()));
        cx.notify();
    }
}

/// 曲目 → 待转文件。整轨用文件名，分轨用 CUE 里的标题。
fn source_of(track: &TrackMeta) -> Source {
    let name = if track.window.is_some() {
        track.title.clone()
    } else {
        String::new()
    };
    Source::new(&track.path, track.window, name, track.duration)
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
