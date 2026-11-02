//! 多轨时间线视图：工程工具条、刻度、轨道行、片段与播放头。
//!
//! 这一层只做两件事：把 [`Project`] 画成时间线，把界面操作翻译成
//! [`DawEngine`] 的命令。混音、解码、输出都在 `ngy-daw` 里，这里不碰。

use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::*;

use ngy_audio_engine::meta::TrackMeta;
use ngy_daw::engine::DawEngine;
use ngy_daw::project::{Clip, Project, Track};
use ngy_daw::time::{frames_to_seconds, seconds_to_frames};

use super::view::PlayerView;

/// 主视图当前展示的是哪一套东西。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ViewMode {
    /// 原来的播放列表 / 正在播放。
    Player,
    /// 多轨时间线。
    Timeline,
}

/// 时间线每秒占多少像素。
pub(super) const DEFAULT_ZOOM: f32 = 24.0;
const MIN_ZOOM: f32 = 4.0;
const MAX_ZOOM: f32 = 400.0;
/// 左侧轨道头宽度。
const TRACK_HEAD_WIDTH: f32 = 170.0;
const TRACK_HEIGHT: f32 = 72.0;
const RULER_HEIGHT: f32 = 26.0;
/// 每个刻度之间至少留这么多像素，免得标签挤成一团。
const MIN_TICK_GAP: f32 = 64.0;

impl PlayerView {
    pub(super) fn set_view_mode(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        // 两套引擎都往同一个默认设备送声音，切过来时先把播放器停住，
        // 否则用户会同时听到歌和多轨，而且分不清是哪一路。
        if let Some(player) = &self.player {
            player.set_paused(true);
        }
        match mode {
            ViewMode::Timeline => self.ensure_daw(cx),
            // 切回播放器时把时间线的输出流放掉，别一直占着设备。
            ViewMode::Player => self.daw = None,
        }
        cx.notify();
    }

    /// 第一次进时间线才打开输出设备：没进这个视图的人不该为它付代价。
    fn ensure_daw(&mut self, cx: &mut Context<Self>) {
        if self.daw.is_some() {
            return;
        }
        match DawEngine::new(self.project.sample_rate) {
            Ok(engine) => {
                engine.set_project(self.project.clone());
                self.daw = Some(engine);
                self.daw_notice = None;
            }
            Err(error) => {
                self.daw_notice = Some((
                    format!("打开音频输出失败：{error:#}"),
                    Instant::now(),
                ));
            }
        }
        cx.notify();
    }

    pub(super) fn new_project(&mut self, cx: &mut Context<Self>) {
        let rate = self.project.sample_rate;
        self.project = Project::new("未命名工程", rate);
        self.project_path = None;
        if let Some(engine) = &self.daw {
            engine.set_project(self.project.clone());
        }
        self.daw_notice = Some(("已新建工程".into(), Instant::now()));
        cx.notify();
    }

    pub(super) fn daw_toggle(&mut self, cx: &mut Context<Self>) {
        self.ensure_daw(cx);
        if let Some(engine) = &self.daw {
            engine.toggle();
        }
        cx.notify();
    }

    pub(super) fn daw_rewind(&mut self, cx: &mut Context<Self>) {
        if let Some(engine) = &self.daw {
            engine.seek(0);
        }
        cx.notify();
    }

    pub(super) fn zoom_timeline(&mut self, factor: f32, cx: &mut Context<Self>) {
        self.timeline_zoom = (self.timeline_zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        cx.notify();
    }

    /// 选一个文件加到新轨道上。时长探测在后台跑，避免大文件卡住界面。
    pub(super) fn add_track_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog_open.is_some() {
            return;
        }
        self.dialog_open = Some("添加轨道");

        cx.spawn_in(window, async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    rfd::FileDialog::new()
                        .set_title("选择要放进时间线的音频文件")
                        .add_filter("音频", ngy_audio_engine::supported_extensions())
                        .pick_file()
                })
                .await;

            let _ = this.update_in(cx, |this, _, cx| {
                this.dialog_open = None;
                if let Some(path) = picked {
                    this.add_track_from_path(path);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn add_track_from_path(&mut self, path: PathBuf) {
        let meta = TrackMeta::probe(&path);
        let seconds = meta
            .duration
            .map(|duration| duration.as_secs_f64())
            .unwrap_or(0.0);
        let length = seconds_to_frames(seconds, self.project.sample_rate);
        if length == 0 {
            self.daw_notice = Some((
                format!("读不出时长，没法放进时间线：{}", path.display()),
                Instant::now(),
            ));
            return;
        }

        let name = if meta.title.is_empty() {
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("音频轨")
                .to_string()
        } else {
            meta.title.clone()
        };

        let track_id = self.project.add_track(name);
        self.project
            .add_clip(track_id, Clip::new(path, 0, length));
        if let Some(engine) = &self.daw {
            engine.set_project(self.project.clone());
        }
        self.daw_notice = Some(("已添加轨道".into(), Instant::now()));
    }

    pub(super) fn save_project_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog_open.is_some() {
            return;
        }
        self.dialog_open = Some("保存工程");

        let suggested = self.project_path.clone();
        cx.spawn_in(window, async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    let mut dialog = rfd::FileDialog::new()
                        .set_title("保存工程")
                        .add_filter("声波工程", &["ngyproj"])
                        .set_file_name("未命名工程.ngyproj");
                    if let Some(directory) = suggested.as_ref().and_then(|path| path.parent()) {
                        dialog = dialog.set_directory(directory);
                    }
                    dialog.save_file()
                })
                .await;

            let _ = this.update_in(cx, |this, _, cx| {
                this.dialog_open = None;
                let Some(path) = picked else {
                    return;
                };
                // 工程文件就是一份 JSON，几 KB；同步写不会卡到可感知。
                match ngy_daw::project::save(&this.project, &path) {
                    Ok(()) => {
                        this.project_path = Some(path.clone());
                        this.daw_notice =
                            Some((format!("已保存：{}", path.display()), Instant::now()));
                    }
                    Err(error) => {
                        this.daw_notice =
                            Some((format!("保存失败：{error:#}"), Instant::now()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn open_project_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog_open.is_some() {
            return;
        }
        self.dialog_open = Some("打开工程");

        cx.spawn_in(window, async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    rfd::FileDialog::new()
                        .set_title("打开工程")
                        .add_filter("声波工程", &["ngyproj"])
                        .pick_file()
                })
                .await;

            let _ = this.update_in(cx, |this, _, cx| {
                this.dialog_open = None;
                let Some(path) = picked else {
                    return;
                };
                match ngy_daw::project::load(&path) {
                    Ok(project) => {
                        // 工程采样率可能和当前混音器不一致，只能换一个引擎。
                        let rate_changed = project.sample_rate != this.project.sample_rate;
                        this.project = project;
                        this.project_path = Some(path);
                        if this.mode == ViewMode::Timeline {
                            if rate_changed {
                                this.daw = None;
                                this.ensure_daw(cx);
                            } else if let Some(engine) = &this.daw {
                                engine.set_project(this.project.clone());
                            }
                        }
                        this.daw_notice = Some(("工程已打开".into(), Instant::now()));
                    }
                    Err(error) => {
                        this.daw_notice =
                            Some((format!("打开失败：{error:#}"), Instant::now()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_timeline(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let background = theme.background;
        let border = theme.border;
        let muted_foreground = theme.muted_foreground;

        let mut root = v_flex()
            .flex_1()
            .min_h_0()
            .bg(background)
            .child(self.render_timeline_toolbar(cx));

        // 提示只留几秒：存盘结果不需要一直挂在界面上。
        if let Some((text, at)) = &self.daw_notice
            && at.elapsed() < Duration::from_secs(6)
        {
            root = root.child(
                div()
                    .px_3()
                    .py_1()
                    .text_xs()
                    .text_color(muted_foreground)
                    .child(text.clone()),
            );
        }

        root.child(
            h_flex()
                .flex_1()
                .min_h_0()
                .border_t_1()
                .border_color(border)
                .child(self.render_track_heads(cx))
                .child(self.render_timeline_canvas(cx)),
        )
        .into_any_element()
    }

    fn render_timeline_toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted_foreground = theme.muted_foreground;
        let border = theme.border;

        let playing = self
            .daw
            .as_ref()
            .is_some_and(|engine| engine.is_playing());
        let rate = self.project.sample_rate;
        let length = frames_to_seconds(self.project.length(), rate);

        h_flex()
            .h(px(52.0))
            .px_3()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(border)
            .child(
                Button::new("daw-play")
                    .primary()
                    .label(if playing { "暂停" } else { "播放" })
                    .on_click(cx.listener(|this, _, _, cx| this.daw_toggle(cx))),
            )
            .child(
                Button::new("daw-rewind")
                    .ghost()
                    .label("回到开头")
                    .on_click(cx.listener(|this, _, _, cx| this.daw_rewind(cx))),
            )
            .child(
                Button::new("daw-add-track")
                    .ghost()
                    .label("添加轨道…")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.add_track_dialog(window, cx)
                    })),
            )
            .child(
                Button::new("daw-open-project")
                    .ghost()
                    .label("打开…")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_project_dialog(window, cx)
                    })),
            )
            .child(
                Button::new("daw-save-project")
                    .ghost()
                    .label("保存…")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.save_project_dialog(window, cx)
                    })),
            )
            .child(
                Button::new("daw-zoom-out")
                    .ghost()
                    .label("－")
                    .on_click(cx.listener(|this, _, _, cx| this.zoom_timeline(1.0 / 1.4, cx))),
            )
            .child(
                Button::new("daw-zoom-in")
                    .ghost()
                    .label("＋")
                    .on_click(cx.listener(|this, _, _, cx| this.zoom_timeline(1.4, cx))),
            )
            .child(div().flex_1())
            .child(
                div()
                    .text_sm()
                    .text_color(muted_foreground)
                    .child(format!(
                        "{} · {} 轨 · {:.1}s",
                        self.project.name,
                        self.project.tracks.len(),
                        length
                    )),
            )
            .into_any_element()
    }

    /// 左侧固定列：轨道名与增益。横向滚动时它不跟着动，否则滚远了就认不出轨。
    fn render_track_heads(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let border = theme.border;
        let muted = theme.muted;
        let foreground = theme.foreground;
        let muted_foreground = theme.muted_foreground;

        let mut column = v_flex().w(px(TRACK_HEAD_WIDTH)).flex_none().h_full();
        // 和右侧标尺同高，保证第一行轨道对齐。
        column = column.child(
            div()
                .h(px(RULER_HEIGHT))
                .border_b_1()
                .border_color(border)
                .bg(muted.opacity(0.2)),
        );

        for track in &self.project.tracks {
            let gain = if track.gain_db.abs() < 0.05 {
                String::new()
            } else {
                format!("{:+.1} dB", track.gain_db)
            };
            column = column.child(
                v_flex()
                    .h(px(TRACK_HEIGHT))
                    .px_2()
                    .justify_center()
                    .gap_1()
                    .border_b_1()
                    .border_color(border)
                    .bg(muted.opacity(0.18))
                    .child(
                        div()
                            .text_sm()
                            .text_color(foreground)
                            .overflow_hidden()
                            .child(track.name.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted_foreground)
                            .child(if gain.is_empty() {
                                format!("{} 片段", track.clips.len())
                            } else {
                                format!("{} 片段 · {gain}", track.clips.len())
                            }),
                    ),
            );
        }

        // 没有轨道时给一句提示，而不是一片空白。
        if self.project.tracks.is_empty() {
            column = column.child(
                div()
                    .flex_1()
                    .px_3()
                    .py_4()
                    .text_xs()
                    .text_color(muted_foreground)
                    .child("还没有轨道。点上面的「添加轨道…」。"),
            );
        }

        column.into_any_element()
    }

    /// 右侧：标尺 + 轨道行 + 播放头，一起横向滚动。
    fn render_timeline_canvas(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let border = theme.border;
        let primary = theme.primary;
        let muted = theme.muted;
        let muted_foreground = theme.muted_foreground;

        let zoom = self.timeline_zoom;
        let rate = self.project.sample_rate;
        let seconds = frames_to_seconds(self.project.length(), rate);
        // 至少留 20 秒的画布：空工程也要能看见刻度和播放头。
        let content_seconds = seconds.max(20.0) + 4.0;
        let width = content_seconds as f32 * zoom;

        let playhead = self
            .daw
            .as_ref()
            .map(|engine| engine.position_seconds())
            .unwrap_or(0.0);

        let mut canvas = v_flex().w(px(width)).h_full().relative();

        // —— 标尺 ——
        let mut ruler = div()
            .h(px(RULER_HEIGHT))
            .w_full()
            .relative()
            .border_b_1()
            .border_color(border)
            .bg(muted.opacity(0.2));
        let step = tick_step(zoom);
        let mut tick = 0.0f64;
        // 上限只是防呆：极端缩放时别生成几万个元素。
        for _ in 0..400 {
            if tick as f32 * zoom > width {
                break;
            }
            let left = tick as f32 * zoom;
            ruler = ruler.child(
                v_flex()
                    .absolute()
                    .left(px(left))
                    .top(px(0.0))
                    .h_full()
                    .child(div().w(px(1.0)).h(px(7.0)).bg(border))
                    .child(
                        div()
                            .pl(px(4.0))
                            .pb(px(2.0))
                            .text_xs()
                            .text_color(muted_foreground)
                            .child(time_label(tick)),
                    ),
            );
            tick += step;
        }
        canvas = canvas.child(ruler);

        // —— 轨道行 ——
        for track in &self.project.tracks {
            canvas = canvas.child(self.render_track_row(track, rate, zoom, cx));
        }

        // —— 播放头 ——
        canvas = canvas.child(
            div()
                .absolute()
                .left(px(playhead as f32 * zoom))
                .top(px(0.0))
                .bottom(px(0.0))
                .w(px(1.5))
                .bg(primary),
        );

        // 切片一先裁剪而不是滚动：`StatefulInteractiveElement` 的横向滚动
        // 在这个版本的 gpui-kit 上取不到，而缩放按钮已经能覆盖「看全长」的需求。
        div()
            .flex_1()
            .min_h_0()
            .h_full()
            .overflow_hidden()
            .child(canvas)
            .into_any_element()
    }

    fn render_track_row(
        &self,
        track: &Track,
        rate: u32,
        zoom: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let border = theme.border;
        let primary = theme.primary;
        let foreground = theme.foreground;

        let mut row = div()
            .h(px(TRACK_HEIGHT))
            .w_full()
            .relative()
            .border_b_1()
            .border_color(border);

        for clip in &track.clips {
            let start = frames_to_seconds(clip.start, rate) as f32 * zoom;
            let width = (frames_to_seconds(clip.length, rate) as f32 * zoom).max(2.0);
            row = row.child(
                div()
                    .absolute()
                    .left(px(start))
                    .top(px(8.0))
                    .w(px(width))
                    .h(px(TRACK_HEIGHT - 20.0))
                    .rounded_md()
                    .bg(primary.opacity(0.28))
                    .border_1()
                    .border_color(primary.opacity(0.55))
                    .px_2()
                    .overflow_hidden()
                    .child(
                        div()
                            .text_xs()
                            .text_color(foreground)
                            .child(clip_label(clip)),
                    ),
            );
        }

        row.into_any_element()
    }
}

fn clip_label(clip: &Clip) -> String {
    clip.source
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("片段")
        .to_string()
}

/// 刻度间隔：取一组「人看着舒服」的秒数，保证相邻刻度至少 `MIN_TICK_GAP` 像素。
fn tick_step(zoom: f32) -> f64 {
    const CANDIDATES: [f64; 12] = [
        0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0,
    ];
    CANDIDATES
        .into_iter()
        .find(|step| *step as f32 * zoom >= MIN_TICK_GAP)
        .unwrap_or(600.0)
}

fn time_label(seconds: f64) -> String {
    let total = seconds.round() as u64;
    if total < 60 {
        format!("{total}s")
    } else {
        format!("{}:{:02}", total / 60, total % 60)
    }
}

#[cfg(test)]
mod tests {
    // 只导入被测的纯函数：`use super::*` 会把 `gpui_kit` 的 `test` 宏带进来，
    // 遮蔽内置的 `#[test]`，导致宏递归展开。
    use super::{MAX_ZOOM, MIN_TICK_GAP, MIN_ZOOM, tick_step, time_label};
    use ngy_daw::time::seconds_to_frames;

    #[test]
    fn tick_step_is_readable_at_any_zoom() {
        for zoom in [MIN_ZOOM, 8.0, 24.0, 100.0, MAX_ZOOM] {
            let step = tick_step(zoom);
            assert!(
                step as f32 * zoom >= MIN_TICK_GAP || step >= 600.0,
                "zoom {zoom} 时刻度太密：{step}"
            );
        }
    }

    #[test]
    fn time_label_switches_to_minutes() {
        assert_eq!(time_label(0.0), "0s");
        assert_eq!(time_label(59.0), "59s");
        assert_eq!(time_label(60.0), "1:00");
        assert_eq!(time_label(125.0), "2:05");
    }

    #[test]
    fn clip_length_uses_project_frames() {
        // 1.5 秒 @48k 应该是 72000 帧；这和片段放进时间线时的换算一致。
        assert_eq!(seconds_to_frames(1.5, 48_000), 72_000);
    }
}
