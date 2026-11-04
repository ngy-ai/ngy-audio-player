//! 工程导出：把整条时间线离线混成一个 WAV。
//!
//! 离线渲染不经过输出设备，比实时快得多；混音器与实时播放共用同一套，
//! 所以导出的就是播放时听到的。渲染本身在 `ngy_daw::engine::render_wav`，
//! 边算边写盘、中途失败会删掉半截文件。
//!
//! 进度与取消靠两个原子量：后台线程只管往里写，界面每帧去读，
//! 不为一个百分比加锁。

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Instant;

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::*;
use gpui_kit::*;

use ngy_audio_engine::export::{BitDepth, ExportFormat};
use ngy_daw::engine::{Normalize, RenderOptions};
use ngy_daw::time::{Frames, frames_to_seconds, seconds_to_frames};

use crate::shell;

use super::settings::read_setting;

use super::timeline::ViewMode;
use super::view::PlayerView;

/// 一次正在跑的导出。
pub(super) struct RenderJob {
    /// 0..1 的进度，`f32` 借用 `to_bits` 塞进 `AtomicU32`。
    progress: Arc<AtomicU32>,
    cancel: Arc<AtomicBool>,
}

impl RenderJob {
    pub(super) fn percent(&self) -> f32 {
        f32::from_bits(self.progress.load(Ordering::Relaxed))
    }

    fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl PlayerView {
    /// 「导出工程…」：先弹保存框，再在后台离线渲染。
    pub(super) fn render_project_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog_open.is_some() {
            return;
        }
        if self.render_job.is_some() {
            self.export_notice("已经在导出了，等它跑完".into());
            cx.notify();
            return;
        }
        if self.project.length() == 0 {
            self.export_notice("工程里还没有片段，没有可导出的内容".into());
            cx.notify();
            return;
        }

        self.dialog_open = Some("导出工程");
        let suggested = match self.export_range {
            Some((start, end)) => {
                let rate = self.project.sample_rate;
                format!(
                    "{} {:.2}-{:.2}s.wav",
                    safe_name(&self.project.name),
                    frames_to_seconds(start, rate),
                    frames_to_seconds(end, rate)
                )
            }
            None => format!("{}.wav", safe_name(&self.project.name)),
        };
        let directory = self
            .project_path
            .as_ref()
            .and_then(|path| path.parent())
            .map(Path::to_path_buf);

        cx.spawn_in(window, async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    let mut dialog = rfd::FileDialog::new()
                        .set_title("导出工程")
                        .add_filter("WAV（无损）", &["wav"])
                        .add_filter("FLAC", &["flac"])
                        .add_filter("MP3", &["mp3"])
                        .add_filter("OGG", &["ogg"])
                        .set_file_name(suggested);
                    if let Some(directory) = directory {
                        dialog = dialog.set_directory(directory);
                    }
                    dialog.save_file()
                })
                .await;

            let _ = this.update_in(cx, |this, window, cx| {
                this.dialog_open = None;
                if let Some(path) = picked {
                    this.start_render(path, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 拖动中更新选区。`canvas_left` 与 `current` 都是窗口横坐标：
    /// 按下点也按窗口坐标存着，减掉画布左边缘才是画布内像素。
    pub(super) fn drag_export_range(
        &mut self,
        canvas_left: f32,
        current: f32,
        fine: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(anchor) = self.range_anchor else {
            return;
        };
        self.set_export_range(anchor - canvas_left, current - canvas_left, !fine, cx);
    }

    /// 标尺上的两个横坐标（画布内像素）→ 工程帧区间。拖动中每一帧都会调用。
    pub(super) fn set_export_range(
        &mut self,
        from: f32,
        to: f32,
        snap: bool,
        cx: &mut Context<Self>,
    ) {
        // 吸附点只收集片段首尾；整秒网格由换算函数补上，不必逐秒存一份。
        let boundaries: Vec<Frames> = self
            .project
            .tracks
            .iter()
            .flat_map(|track| track.clips.iter())
            .flat_map(|clip| [clip.start, clip.end()])
            .collect();
        let next = range_from_pixels(
            from,
            to,
            self.timeline_zoom,
            self.project.sample_rate,
            self.project.length(),
            &boundaries,
            snap,
        );
        if next != self.export_range {
            if next.is_some() {
                self.mark_selection_loop_dirty();
            } else {
                self.stop_selection_loop();
            }
        }
        self.export_range = next;
        cx.notify();
    }

    /// 键盘微调选区的一端。`move_end` 为假时调起点，为真时调终点。
    pub(super) fn nudge_export_range(
        &mut self,
        move_end: bool,
        steps: i32,
        cx: &mut Context<Self>,
    ) {
        let Some(range) = self.export_range else {
            return;
        };
        let rate = self.project.sample_rate;
        let next = nudge_range(range, move_end, steps, rate, self.project.length());
        if next == range {
            return;
        }
        self.mark_selection_loop_dirty();
        self.export_range = Some(next);
        self.apply_selection_loop(cx);
        self.export_notice(format!(
            "导出区间：{:.3} – {:.3} 秒",
            frames_to_seconds(next.0, rate),
            frames_to_seconds(next.1, rate)
        ));
        cx.notify();
    }

    pub(super) fn clear_export_range(&mut self, cx: &mut Context<Self>) {
        if self.export_range.take().is_some() {
            self.stop_selection_loop();
            self.export_notice("已清除导出区间".into());
            cx.notify();
        }
    }

    /// 用秒数精确设置两端；没框选时默认填整份工程。
    pub(super) fn open_export_range_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rate = self.project.sample_rate;
        let length = self.project.length();
        if length == 0 {
            self.export_notice("工程里还没有片段，无法设置导出区间".into());
            cx.notify();
            return;
        }
        let (start, end) = self.export_range.unwrap_or((0, length));
        let start_input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(format!("{:.6}", frames_to_seconds(start, rate)))
                .placeholder("起点，例如 1.25")
        });
        let end_input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(format!("{:.6}", frames_to_seconds(end, rate)))
                .placeholder("终点，例如 12.50")
        });
        let focused = Cell::new(false);
        let view = cx.entity().downgrade();

        window.open_alert_dialog(cx, move |alert, window, cx| {
            if !focused.replace(true) {
                start_input.update(cx, |state, cx| {
                    state.select_all(window, cx);
                    state.focus_handle(cx).focus(window, cx);
                });
            }
            alert
                .confirm()
                .close_button(true)
                .title("设置导出区间")
                .description(format!(
                    "输入起点和终点（秒），范围 0 – {:.3}，终点必须晚于起点。",
                    frames_to_seconds(length, rate)
                ))
                .ok_text("应用")
                .cancel_text("取消")
                .child(
                    v_flex()
                        .gap_2()
                        .child(div().text_sm().child("起点（秒）"))
                        .child(Input::new(&start_input))
                        .child(div().text_sm().child("终点（秒）"))
                        .child(Input::new(&end_input)),
                )
                .on_ok({
                    let start_input = start_input.clone();
                    let end_input = end_input.clone();
                    let view = view.clone();
                    move |_, _, cx| {
                        let start = start_input.read(cx).value().trim().to_string();
                        let end = end_input.read(cx).value().trim().to_string();
                        let Some(range) = range_from_seconds(&start, &end, rate, length) else {
                            // 输入无效时保留对话框和原文，用户接着改即可。
                            return false;
                        };
                        if let Some(view) = view.upgrade() {
                            view.update(cx, |this, cx| {
                                this.mark_selection_loop_dirty();
                                this.export_range = Some(range);
                                this.apply_selection_loop(cx);
                                this.export_notice(format!(
                                    "导出区间：{:.3} – {:.3} 秒",
                                    frames_to_seconds(range.0, rate),
                                    frames_to_seconds(range.1, rate)
                                ));
                                cx.notify();
                            });
                        }
                        true
                    }
                })
        });
    }

    /// 取消正在跑的导出。渲染会在下一块停下并删掉半截文件。
    pub(super) fn cancel_render(&mut self, cx: &mut Context<Self>) {
        let Some(job) = &self.render_job else {
            return;
        };
        job.cancel();
        self.export_notice("正在取消导出…".into());
        cx.notify();
    }

    fn start_render(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        // 保存框里可能没写扩展名，也可能写了个不认识的：一律按 WAV 收尾。
        let (path, format) = normalize_target(path);
        if !format.available() {
            self.export_notice(format!(
                "导出 {} 需要 ffmpeg 带 {} 编码器；没装时只能导出 WAV",
                format.label(),
                format.encoder().unwrap_or("对应")
            ));
            return;
        }
        let options = RenderOptions {
            format,
            normalize: self.export_normalize,
            depth: self.export_depth,
        };

        let project = self.project.clone();
        // 选区在渲染开始时定下来：中途改选区只影响下一次导出。
        let range = self.export_range;
        let job = RenderJob {
            progress: Arc::new(AtomicU32::new(0.0f32.to_bits())),
            cancel: Arc::new(AtomicBool::new(false)),
        };
        let progress = job.progress.clone();
        let cancel = job.cancel.clone();
        // 结果回来时区分「取消」和「失败」：两条路都是 `Err`。
        let cancelled = cancel.clone();
        self.render_job = Some(job);

        cx.spawn_in(window, async move |this, cx| {
            let written = path.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    ngy_daw::engine::render(
                        &project,
                        range,
                        written,
                        options,
                        &cancel,
                        move |value| {
                            progress.store(value.to_bits(), Ordering::Relaxed);
                        },
                    )
                })
                .await;

            let _ = this.update_in(cx, |this, _, cx| {
                this.render_job = None;
                let text = match result {
                    Ok(()) => {
                        // 记住成品位置，「定位上次导出的文件」要靠它。
                        this.last_export = Some(path.clone());
                        format!(
                            "已导出 {}{}：{}",
                            format.label(),
                            if options.normalize == Normalize::Off {
                                ""
                            } else {
                                "（归一化）"
                            },
                            path.display()
                        )
                    }
                    Err(_) if cancelled.load(Ordering::Relaxed) => "已取消导出".to_string(),
                    Err(error) => format!("导出失败：{error:#}"),
                };
                this.export_notice(text);
                cx.notify();
            });
        })
        .detach();
    }

    /// 把上次导出的成品加进播放列表并直接播放，回头听一遍。
    pub(super) fn audition_last_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.last_export.clone() else {
            self.export_notice("还没有导出过文件".into());
            cx.notify();
            return;
        };
        if !path.is_file() {
            self.last_export = None;
            self.export_notice(format!("文件已经不在了：{}", path.display()));
            cx.notify();
            return;
        }
        // 切回播放列表：时间线里看不到列表，也不好比较成品和工程的差别。
        if self.mode == ViewMode::Timeline {
            self.set_view_mode(ViewMode::Player, window, cx);
        }
        self.add_paths(vec![path], true, window, cx);
    }

    /// 在文件管理器里定位上次导出的成品。文件被挪走就顺手忘掉它。
    pub(super) fn reveal_last_export(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.last_export.clone() else {
            self.export_notice("还没有导出过文件".into());
            cx.notify();
            return;
        };
        if !path.is_file() {
            self.last_export = None;
            self.export_notice(format!("文件已经不在了：{}", path.display()));
            cx.notify();
            return;
        }
        if let Err(error) = shell::reveal(&path) {
            self.export_notice(format!("打开文件管理器失败：{error:#}"));
            cx.notify();
        }
    }

    /// 导出提示：时间线里挂在时间线的提示条上，播放列表里用通用提示。
    pub(super) fn export_notice(&mut self, text: String) {
        if self.mode == ViewMode::Timeline {
            self.daw_notice = Some((text, Instant::now()));
        } else {
            self.notice = Some((text, Instant::now()));
        }
    }
}

/// 指针离吸附点在这个像素距离内才吸过去；换算成时间后随缩放变化。
const RANGE_SNAP_PIXELS: f32 = 8.0;

/// 标尺上的两个横坐标 → 工程帧区间。
///
/// 先换算成帧再夹住工程长度：夹在像素上会让放大后的选区对不上刻度。
/// 拖一下就几十像素，短于 50 ms 的区间没有意义，直接当作没选。
fn range_from_pixels(
    from: f32,
    to: f32,
    zoom: f32,
    rate: u32,
    length: Frames,
    boundaries: &[Frames],
    snap: bool,
) -> Option<(Frames, Frames)> {
    let zoom = zoom.max(1.0);
    let mut start = seconds_to_frames((from.min(to).max(0.0) / zoom) as f64, rate);
    let mut end = seconds_to_frames((from.max(to).max(0.0) / zoom) as f64, rate);
    if snap {
        start = snap_frame(start, zoom, rate, boundaries);
        end = snap_frame(end, zoom, rate, boundaries);
    }
    let end = end.min(length);
    let start = start.min(end);
    (end.saturating_sub(start) >= rate as u64 / 20).then_some((start, end))
}

/// 在最近整秒与片段边界里找吸附点，距离相同则保持迭代顺序也没关系。
fn snap_frame(frames: Frames, zoom: f32, rate: u32, boundaries: &[Frames]) -> Frames {
    let tolerance = seconds_to_frames((RANGE_SNAP_PIXELS / zoom.max(1.0)) as f64, rate);
    let whole_second = seconds_to_frames(frames_to_seconds(frames, rate).round(), rate);
    boundaries
        .iter()
        .copied()
        .chain(std::iter::once(whole_second))
        .filter(|point| point.abs_diff(frames) <= tolerance)
        .min_by_key(|point| point.abs_diff(frames))
        .unwrap_or(frames)
}

/// 键盘一次移动 10 ms；最终仍按工程帧取整，并至少保留一帧选区。
fn nudge_range(
    range: (Frames, Frames),
    move_end: bool,
    steps: i32,
    rate: u32,
    length: Frames,
) -> (Frames, Frames) {
    let step = (0.01 * rate as f64).round().max(1.0) as Frames;
    let (start, end) = range;
    if move_end {
        (start, nudge_frame(end, steps, step, start + 1, length))
    } else {
        (nudge_frame(start, steps, step, 0, end - 1), end)
    }
}

/// 用饱和运算处理长按和大步数，不让帧数下溢或越过指定边界。
fn nudge_frame(value: Frames, steps: i32, step: Frames, min: Frames, max: Frames) -> Frames {
    let distance = step.saturating_mul(u64::from(steps.unsigned_abs()));
    if steps < 0 {
        value.saturating_sub(distance).max(min)
    } else {
        value.saturating_add(distance).min(max)
    }
}

/// 精确输入先按帧量化，再检查顺序和工程边界；无效输入由调用方留在对话框里改。
fn range_from_seconds(
    start: &str,
    end: &str,
    rate: u32,
    length: Frames,
) -> Option<(Frames, Frames)> {
    let start = start.trim().parse::<f64>().ok()?;
    let end = end.trim().parse::<f64>().ok()?;
    if !start.is_finite() || !end.is_finite() || start < 0.0 || end <= start {
        return None;
    }
    let start = seconds_to_frames(start, rate);
    let end = seconds_to_frames(end, rate);
    (start < end && end <= length).then_some((start, end))
}

/// 归一化方式轮换：关闭 → 峰值 → 响度 → 关闭。
pub(super) fn next_normalize(mode: Normalize) -> Normalize {
    match mode {
        Normalize::Off => Normalize::Peak { target_db: -1.0 },
        Normalize::Peak { .. } => Normalize::Loudness { target_lufs: -14.0 },
        Normalize::Loudness { .. } => Normalize::Off,
    }
}

/// 菜单项的文字：直接把当前状态写在标题里，省得再点开才知道现在是什么。
pub(super) fn normalize_menu_label(mode: Normalize) -> &'static str {
    match mode {
        Normalize::Off => "导出归一化：关闭",
        Normalize::Peak { .. } => "导出归一化：峰值 -1 dBFS",
        Normalize::Loudness { .. } => "导出归一化：响度 -14 LUFS",
    }
}

/// 设置文件里的值。只存模式名，目标电平是固定的一套。
pub(super) fn normalize_setting(mode: Normalize) -> &'static str {
    match mode {
        Normalize::Off => "off",
        Normalize::Peak { .. } => "peak",
        Normalize::Loudness { .. } => "loudness",
    }
}

/// 启动时读回上次选的归一化方式。认不出来的值退回关闭。
pub(super) fn saved_normalize() -> Normalize {
    match read_setting("daw.export.normalize").as_deref() {
        Some("peak") => Normalize::Peak { target_db: -1.0 },
        Some("loudness") => Normalize::Loudness { target_lufs: -14.0 },
        _ => Normalize::Off,
    }
}

/// 位深轮换：16 bit ↔ 24 bit。只对 WAV 有意义。
pub(super) fn next_depth(depth: BitDepth) -> BitDepth {
    match depth {
        BitDepth::Bits16 => BitDepth::Bits24,
        BitDepth::Bits24 => BitDepth::Bits16,
    }
}

pub(super) fn depth_menu_label(depth: BitDepth) -> &'static str {
    match depth {
        BitDepth::Bits16 => "导出位深（WAV）：16 bit",
        BitDepth::Bits24 => "导出位深（WAV）：24 bit",
    }
}

/// 设置文件里的值。
pub(super) fn depth_setting(depth: BitDepth) -> &'static str {
    match depth {
        BitDepth::Bits16 => "16",
        BitDepth::Bits24 => "24",
    }
}

/// 启动时读回上次选的位深。认不出来的值退回 16 bit。
pub(super) fn saved_depth() -> BitDepth {
    match read_setting("daw.export.depth").as_deref() {
        Some("24") => BitDepth::Bits24,
        _ => BitDepth::Bits16,
    }
}

/// 保存框给的路径 → 目标格式。扩展名认不出来就当 WAV，并补上 `.wav`。
fn normalize_target(path: PathBuf) -> (PathBuf, ExportFormat) {
    let known = path
        .extension()
        .and_then(|extension| extension.to_str())
        .and_then(|extension| {
            ExportFormat::ALL
                .into_iter()
                .find(|format| format.extension().eq_ignore_ascii_case(extension))
        });
    match known {
        Some(format) => (path, format),
        None => {
            let format = ExportFormat::Wav;
            (path.with_extension(format.extension()), format)
        }
    }
}

/// 默认文件名用工程名，替掉 Windows 不认的字符。
fn safe_name(name: &str) -> String {
    let trimmed = name.trim();
    let raw = if trimmed.is_empty() {
        "工程"
    } else {
        trimmed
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

#[cfg(test)]
mod tests {
    use super::*;
    // `super::*` 把 gpui 的 `test` 属性也带了进来，会盖掉 std 的 `#[test]`。
    use core::prelude::v1::test;

    #[test]
    fn target_format_follows_the_extension() {
        for format in ExportFormat::ALL {
            let path = PathBuf::from("mix").with_extension(format.extension());
            assert_eq!(normalize_target(path).1, format);
        }
    }

    #[test]
    fn unknown_extension_falls_back_to_wav() {
        let (path, format) = normalize_target(PathBuf::from("mix.xyz"));
        assert_eq!(format, ExportFormat::Wav);
        assert_eq!(path, PathBuf::from("mix.wav"), "认不出的扩展名要换成 .wav");
    }

    #[test]
    fn missing_extension_gets_one() {
        let (path, format) = normalize_target(PathBuf::from("mix"));
        assert_eq!(format, ExportFormat::Wav);
        assert_eq!(path, PathBuf::from("mix.wav"));
    }

    #[test]
    fn dragged_pixels_become_a_frame_range() {
        // 24 px/秒、48 kHz：240 像素 = 10 秒，480 像素 = 20 秒。
        assert_eq!(
            range_from_pixels(240.0, 480.0, 24.0, 48_000, 48_000 * 30, &[], false),
            Some((480_000, 960_000))
        );
    }

    #[test]
    fn backwards_drag_is_normalized() {
        assert_eq!(
            range_from_pixels(480.0, 240.0, 24.0, 48_000, 48_000 * 30, &[], false),
            Some((480_000, 960_000))
        );
    }

    #[test]
    fn tiny_drags_select_nothing() {
        assert_eq!(
            range_from_pixels(10.0, 10.5, 24.0, 48_000, 48_000, &[], false),
            None
        );
        assert_eq!(
            range_from_pixels(240.0, 480.0, 24.0, 48_000, 0, &[], false),
            None
        );
    }

    #[test]
    fn range_is_clamped_to_the_project() {
        let length = 48_000;
        assert_eq!(
            range_from_pixels(0.0, 2400.0, 24.0, 48_000, length, &[], false),
            Some((0, length)),
            "拖到工程末尾之外要截住"
        );
    }

    #[test]
    fn drag_endpoints_snap_to_whole_seconds() {
        assert_eq!(
            range_from_pixels(50.0, 242.0, 24.0, 48_000, 48_000 * 30, &[], true),
            Some((96_000, 480_000)),
            "两个落点距整秒都只有 2 像素"
        );
    }

    #[test]
    fn drag_endpoints_snap_to_clip_boundaries() {
        let boundaries = [60_000, 504_000]; // 1.25 秒与 10.5 秒。
        assert_eq!(
            range_from_pixels(33.0, 249.0, 24.0, 48_000, 48_000 * 30, &boundaries, true,),
            Some((60_000, 504_000)),
            "片段边界比整秒更近时应当吸附到片段"
        );
    }

    #[test]
    fn fine_drag_keeps_subsecond_positions() {
        let boundaries = [60_000, 504_000];
        assert_eq!(
            range_from_pixels(33.0, 249.0, 24.0, 48_000, 48_000 * 30, &boundaries, false,),
            Some((66_000, 498_000))
        );
    }

    #[test]
    fn exact_seconds_become_a_frame_range() {
        assert_eq!(
            range_from_seconds(" 1.25 ", "12.5", 48_000, 48_000 * 30),
            Some((60_000, 600_000))
        );
    }

    #[test]
    fn invalid_exact_ranges_are_rejected() {
        let length = 48_000 * 30;
        for (start, end) in [
            ("", "1"),
            ("nope", "1"),
            ("NaN", "1"),
            ("-1", "1"),
            ("2", "2"),
            ("3", "2"),
            ("0", "31"),
            ("0", "0.000001"),
        ] {
            assert_eq!(
                range_from_seconds(start, end, 48_000, length),
                None,
                "不该接受区间 {start} – {end}"
            );
        }
    }
}
