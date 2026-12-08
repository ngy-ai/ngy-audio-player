//! 构造：开输出设备、读设置、检查恢复副本与中断的录音，最后拉起常驻 tick。

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::*;

use ngy_audio_engine::Player;
use ngy_audio_engine::output::OutputMode;
use ngy_daw::project::Project;
use ngy_daw::time::frames_to_seconds;

use crate::instance;
use crate::shell;
use crate::ui::spectrum::Spectrum;

use super::super::effects;
use super::super::keymap;
use super::super::mixer::MeterDisplay;
use super::super::plugin_scan;
use super::super::project_recovery::RecoveryStore;
use super::super::queue::{PlayMode, Playlist, SortKey};
use super::super::record_recovery;
use super::super::seek::{seek_target, value_value};
use super::super::settings::{initial_shell_status, library_path, read_setting};
use super::super::timeline::{DEFAULT_ZOOM, ViewMode};
use super::super::timeline_export;
use super::state::{PlayerView, SPECTRUM_BANDS, TICK};

impl PlayerView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // 输出模式先读设置：开设备的时候就要知道要不要试独占。
        let output_mode = OutputMode::from_setting(
            read_setting("output.exclusive")
                .unwrap_or_else(|| OutputMode::Shared.to_setting().to_string())
                .as_str(),
        );
        // 没有声卡也要能开界面看列表、读标签，否则用户连问题在哪都看不到。
        let (player, device_error) = match Player::new_with_mode(output_mode) {
            Ok(player) => (Some(player), None),
            Err(error) => {
                eprintln!("[audio] 打开输出设备失败: {error:#}");
                (
                    None,
                    Some(format!(
                        "没有可用的音频输出设备：{error:#}。接入设备后会自动重试。"
                    )),
                )
            }
        };

        // 进度条固定 0..1，用「已播比例」而不是绝对秒数：
        // 这样换歌时不用去改滑块的 max，少一处会不同步的状态。
        //
        // step 必须远小于 1：滑动组件会把值四舍五入到 step 的整数倍。默认的 1.0
        // 在 0..1 区间上只会得到 0 或 1 —— 拖到一半也会直接被吸到开头 / 结尾。
        let progress = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(1.0)
                .step(0.001)
                .default_value(0.0)
        });
        let volume = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(1.0)
                .step(0.001)
                .default_value(0.8)
        });

        // 进度条：拖动过程中只更新数字，松手才真的 seek —— 边拖边 seek 会让
        // 解码线程反复重启，反而卡顿。
        cx.subscribe_in(
            &progress,
            window,
            |this, _, event: &SliderEvent, window, cx| {
                let (value, released) = match event {
                    SliderEvent::Change(value) => (value_value(value), false),
                    SliderEvent::Release(value) => (value_value(value), true),
                };
                let Some(ratio) = value else { return };
                if this.mode == ViewMode::Timeline {
                    let duration =
                        frames_to_seconds(this.project.length(), this.project.sample_rate);
                    if duration <= 0.0 || this.daw.is_none() {
                        this.scrubbing = false;
                        this.seek_pending = None;
                        return;
                    }
                    let target = if ratio.is_finite() {
                        (ratio as f64 * duration).clamp(0.0, duration)
                    } else {
                        0.0
                    };
                    if released {
                        this.daw_seek_to(target, cx);
                    } else {
                        // 只预览，不发命令；松手才重建各轨解码器。
                        this.scrubbing = true;
                        this.seek_pending = Some((target, Instant::now()));
                        cx.notify();
                    }
                    return;
                }
                // 没有在播的曲目、或者时长还没出来时，滑块本来就该是灰的；
                // 这里再守一道，免得叠在上面的键盘 / 无障碍操作把它拨出个假位置。
                if !this.can_seek() {
                    this.scrubbing = false;
                    return;
                }
                let duration = this
                    .snapshot
                    .as_ref()
                    .map(|snapshot| snapshot.duration)
                    .unwrap_or(0.0);
                if released {
                    this.scrubbing = false;
                    let target = seek_target(ratio, duration);
                    if let Some(player) = &this.player {
                        player.seek(target);
                    }
                    // 解码线程处理命令要几十毫秒；这期间 tick 读到的还是旧位置，
                    // 不钉住的话进度条会先弹回去再跳过来。
                    this.seek_pending = Some((target, Instant::now()));
                    if let Some(snapshot) = &mut this.snapshot {
                        snapshot.position = target;
                    }
                } else {
                    this.scrubbing = true;
                    if let Some(snapshot) = &mut this.snapshot {
                        snapshot.position = ratio as f64 * duration;
                    }
                }
                let _ = window;
                cx.notify();
            },
        )
        .detach();

        // 搜索框常驻在歌单头部：边输边过滤，比弹对话框少一次「应用」。
        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索标题、艺人或专辑"));
        cx.subscribe(&search_input, |this, input, event: &InputEvent, cx| {
            if !matches!(event, InputEvent::Change) {
                return;
            }
            let query = input.read(cx).value().trim().to_string();
            if query == this.query {
                return;
            }
            this.query = query;
            this.refresh_view();
            cx.notify();
        })
        .detach();

        cx.subscribe_in(&volume, window, |this, _, event: &SliderEvent, _, cx| {
            let value = match event {
                SliderEvent::Change(value) | SliderEvent::Release(value) => value_value(value),
            };
            if let (Some(value), Some(player)) = (value, &this.player) {
                player.set_volume(value);
                cx.notify();
            }
        })
        .detach();

        let focus = cx.focus_handle();
        window.focus(&focus, cx);

        let dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );

        let player_recovery = player.is_none();
        let now = Instant::now();
        let recovery = RecoveryStore::system();
        let mut pending_recovery = None;
        let mut recovery_notice = None;
        if let Some(store) = &recovery {
            match store.load() {
                Ok(Some(project)) => {
                    pending_recovery = Some(project);
                    recovery_notice = Some((
                        "发现上次未保存的工程副本，请到多轨视图选择恢复或丢弃".into(),
                        now,
                    ));
                }
                Ok(None) => {}
                Err(error) => {
                    recovery_notice =
                        Some((format!("恢复副本读取失败：{error:#}；原文件已保留"), now));
                }
            }
        }
        let take_marker = record_recovery::marker_path();
        let pending_take = record_recovery::startup_pending_take(take_marker.clone());
        // 启动时只读缓存，不扫盘：插件的 init 可能卡住，不该拖慢开窗口。
        let mut plugin_catalog = plugin_scan::PluginCatalog::system();
        plugin_catalog.load();
        let mut this = Self {
            player,
            device_error,
            player_recovery,
            daw_recovery: false,
            device_retry_at: player_recovery.then_some(now),
            device_probe_at: now + Duration::from_secs(1),
            playlists: vec![Playlist::new(1, "歌单 1".into())],
            active: 0,
            playing: None,
            // 编号只增不减：删掉「歌单 2」再新建，不会冒出一个同名的歌单。
            next_playlist_id: 2,
            snapshot: None,
            progress,
            volume,
            search_input,
            scrubbing: false,
            seek_pending: None,
            spectrum: Spectrum::new(SPECTRUM_BANDS),
            levels: vec![0.0; SPECTRUM_BANDS],
            peaks: vec![0.0; SPECTRUM_BANDS],
            cover: None,
            cover_for: None,
            lyrics: None,
            lyrics_for: None,
            lyric_line: None,
            lyrics_scroll: ScrollHandle::new(),
            lyrics_seq: 0,
            desktop_lyrics: None,
            desktop_lyrics_window: None,
            play_mode: PlayMode::All,
            queue: Vec::new(),
            view: Vec::new(),
            batch: None,
            queue_open: false,
            queue_scroll: UniformListScrollHandle::new(),
            sort: SortKey::Manual,
            sort_desc: false,
            now_playing_open: false,
            query: String::new(),
            has_ffmpeg: ngy_audio_engine::has_ffmpeg(),
            dark,
            notice: recovery_notice,
            dialog_open: None,
            library_path: library_path(),
            convert_job: None,
            shell_status: initial_shell_status(),
            auto_maintain: read_setting("auto-maintain").is_none_or(|value| value != "0"),
            replay_gain: read_setting("replay-gain").is_none_or(|value| value != "0"),
            speed: read_setting("speed")
                .and_then(|value| value.parse::<f32>().ok())
                .map(|speed| speed.clamp(0.25, 4.0))
                .unwrap_or(1.0),
            ab_start: None,
            ab_end: None,
            focus,
            mode: ViewMode::Player,
            spectral: None,
            spectral_edits: Vec::new(),
            preview: None,
            daw: None,
            project: Project::new("未命名工程", Project::default_rate()),
            project_path: None,
            project_dirty: false,
            project_revision: 0,
            autosaved_revision: 0,
            autosave_at: None,
            recovery,
            pending_recovery,
            timeline_zoom: DEFAULT_ZOOM,
            timeline_drop_x: Rc::new(Cell::new(0.0)),
            timeline_fade_x: Rc::new(Cell::new(None)),
            daw_notice: pending_take.as_ref().map(|_| {
                (
                    "发现上次被打断的录音，已录部分可在多轨视图接回".to_string(),
                    now,
                )
            }),
            render_job: None,
            collect_job: None,
            plugin_catalog,
            keymap: keymap::load_keymap(),
            snap_crossings: Default::default(),
            next_crossing_check: Instant::now(),
            record_track: None,
            record_armed: None,
            punch_enabled: false,
            record_punch: None,
            record_new_track: false,
            pending_take,
            take_marker,
            export_range: None,
            loop_selection: false,
            loop_sync_pending: false,
            export_normalize: timeline_export::saved_normalize(),
            export_depth: timeline_export::saved_depth(),
            export_bitrate: timeline_export::saved_bitrate(),
            export_segment_head: timeline_export::saved_segment_head(),
            render_preset: timeline_export::saved_preset(),
            export_stems: timeline_export::saved_stems(),
            stem_include_bus: timeline_export::saved_stem_bus(),
            // 吸附默认开：绝大多数拖动都该对齐，关掉要走菜单。
            timeline_snap: read_setting("daw.snap").as_deref() != Some("0"),
            output_mode,
            export_dither: timeline_export::saved_dither(),
            last_export: None,
            range_anchor: None,
            undo: Vec::new(),
            redo: Vec::new(),
            automation_write: None,
            automation_open: HashSet::new(),
            automation_selected: None,
            automation_context: None,
            selected_marker: None,
            marker_context_frame: None,
            timeline_scroll: ScrollHandle::new(),
            timeline_vscroll: ScrollHandle::new(),
            track_sliders: HashMap::new(),
            mixer_open: false,
            mixer_sliders: HashMap::new(),
            mixer_master_gain: None,
            mixer_drag: None,
            slot_param_drag: None,
            mixer_scroll: ScrollHandle::new(),
            mixer_meter: MeterDisplay::default(),
            mixer_auto: HashMap::new(),
            tick_span: Rc::new(Cell::new(TICK)),
        };

        // 设置是在构造完之后才读到的，这里把开关同步给引擎。
        if let Some(player) = &this.player {
            player.set_replay_gain(this.replay_gain);
            player.set_speed(this.speed);
            effects::restore_fx(player);
        }

        // 程序被挪过位置（换了构建产物目录）之后，注册表里写的还是旧路径：
        // 那样双击音频文件什么都不会发生，比没登记更难查。
        if let Some(Err(error)) = this.auto_maintain.then(shell::maintain) {
            eprintln!("[shell] 维护文件关联失败: {error:#}");
        }

        // 上次退出时的播放列表先回来。
        this.restore_library(cx);

        // 双击文件 / 资源管理器交来的参数（`ngy-audio-player a.mp3 b.flac`）：
        // 只进播放列表，不进「我的歌单」，并立刻播放新来的第一首。
        let args = instance::launch_files();
        if !args.is_empty() {
            this.open_external(args, window, cx);
        }

        // 用户去系统设置里改完默认程序、再切回来时，按钮上的状态要跟着变。
        // Windows 不会通知我们「关联变了」，只能靠窗口激活回调补读一次。
        cx.observe_window_activation(window, |this, _window, cx| {
            if cfg!(test) {
                return;
            }
            let status = shell::status();
            if status != this.shell_status {
                this.shell_status = status;
                cx.notify();
            }
        })
        .detach();

        // 唯一一个常驻任务：定时读引擎状态、推动进度条、喂频谱。
        // 默认 80ms 一次：比一帧慢，但足够让进度条与柱子看起来是连续的；
        // 混音器展开时 `tick` 会把间隔压到 [`METER_TICK`]。
        let span = this.tick_span.clone();
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(span.get()).await;
                if this
                    .update_in(cx, |this, window, cx| this.tick(window, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        this
    }
}
