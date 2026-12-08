//! 每拍的工作：跟播放状态、补扫零交叉、跑后台转换、刷快照。
//!
//! 从 `view` 拆出来：那里留着结构体定义与构造，这里只放"时间到了要做的事"。
//! 拍子间隔由 `tick_span` 决定——混音器开着时跟电平表走，平时走 `TICK`。

use std::time::{Duration, Instant};

use gpui_kit::*;

use ngy_audio_engine::PlaybackState;
use ngy_audio_engine::engine::same_track;
use ngy_daw::time::frames_to_seconds;

use crate::instance;

use super::seek::SEEK_SETTLE_TIMEOUT;
use super::timeline::ViewMode;
use super::view::{METER_TICK, PlayerView, TICK};

impl PlayerView {
    pub(super) fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 下一拍什么时候来，由当前界面决定：混音器开着就要跟电平表。
        let metering = self.mixer_open && self.mode == ViewMode::Timeline;
        self.tick_span.set(if metering { METER_TICK } else { TICK });
        // 转换在后台跑，跟播放无关：先看它有没有结束，别被下面的提前返回挡住。
        self.poll_conversion(cx);
        // 零交叉候选按秒级节奏补扫：解码在后台线程，拖动时只读缓存。
        if Instant::now() >= self.next_crossing_check {
            self.next_crossing_check = Instant::now() + Duration::from_secs(1);
            self.refresh_snap_crossings(cx);
        }
        // 输出错误与默认设备变化都在这里收口，播放列表和时间线共用恢复入口。
        self.recover_devices(cx);
        self.autosave_project();
        self.poll_plugin_scan(cx);
        // 导出进度同样是后台线程写的原子量，只能在这一拍读；导出期间每帧重画一次
        // 工具条上的百分比，代价可以忽略。
        if self.render_job.is_some() || self.collect_job.is_some() {
            cx.notify();
        }
        // 频谱面板的画布尺寸与分析进度都是异步来的，只能靠这一拍去问。
        if self.mode == ViewMode::Spectral {
            self.poll_spectral(cx);
        }

        // 后来又双击了文件：新进程没有开窗口，而是把文件转交到这里。先开文件、
        // 再把窗口提到前台 —— 用户刚做完的动作用户应该马上看见。
        let forwarded = instance::take_requests();
        if !forwarded.is_empty() {
            window.activate_window();
            // 一个请求一批文件：分批打开才不会把两次打开的先后顺序打乱。
            for paths in forwarded {
                if paths.is_empty() {
                    continue;
                }
                self.open_external(paths, window, cx);
            }
        }

        // 时间线不需要播放器那套快照：位置直接从 `DawEngine` 读，
        // 这里只要定期把界面推一帧，让播放头跟着走。
        if self.mode == ViewMode::Timeline {
            // 自动化写入：写模式的起停与已录点的合并都靠这一拍。
            self.tick_automation_write(cx);
            // 电平表与自动化回放值同理：收起混音器就完全不读，别让混音线程陪着界面跑。
            if self.mixer_open {
                self.tick_mixer_meters(cx);
                self.tick_mixer_automation();
            }
            // 录音中的每一拍：区间录音到点收尾。循环录音的分圈在引擎侧按样本做。
            self.tick_record(
                self.daw
                    .as_ref()
                    .map(|engine| engine.position_seconds())
                    .unwrap_or(0.0),
                cx,
            );
            // 底部进度条也跟当前视图走，别停在播放列表的旧位置上。
            if !self.scrubbing {
                let rate = self.project.sample_rate;
                let total = frames_to_seconds(self.project.length(), rate);
                let mut head = self
                    .daw
                    .as_ref()
                    .map(|engine| engine.position_seconds())
                    .unwrap_or(0.0);
                // 与播放器一样，等混音线程真正落到目标附近再交回真实位置。
                if let Some((target, at)) = self.seek_pending {
                    if (head - target).abs() < 0.25 || at.elapsed() > SEEK_SETTLE_TIMEOUT {
                        self.seek_pending = None;
                    } else {
                        head = target;
                    }
                }
                let ratio = if total > 0.0 {
                    (head / total).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                self.progress.update(cx, |state, cx| {
                    state.set_value(ratio as f32, window, cx);
                });
            }
            cx.notify();
            return;
        }

        let Some(player) = &self.player else {
            return;
        };
        let mut snapshot = player.snapshot();

        // seek 命令发出后，引擎要不了一两百毫秒才会把新位置写回来。在这之前
        // 位置还停在原处：照实显示会让进度条先弹回去、再跳过来，看起来像「拖了没生效」。
        if let Some((target, at)) = self.seek_pending {
            if (snapshot.position - target).abs() < 0.25 || at.elapsed() > SEEK_SETTLE_TIMEOUT {
                self.seek_pending = None;
            } else {
                snapshot.position = target;
            }
        }

        // 标签探测在后台跑，可能比 Load 命令先完成而被引擎丢掉；时长一直为 0
        // 时补一次，别让进度条永远没有比例（拖到头会变成 seek 回 0）。
        if snapshot.duration <= 0.0
            && let Some(track) = self
                .current_index()
                .and_then(|index| self.active_tracks().get(index))
            && track.duration.is_some()
        {
            player.refresh_metadata(track.clone());
        }

        // 频谱：有声音才算，静音时让柱子自己落下去。
        let previous_levels = self.levels.clone();
        let samples = player.spectrum();
        if samples.is_empty() {
            self.levels = self.spectrum.silence().to_vec();
        } else {
            self.levels = self.spectrum.update(&samples).to_vec();
        }
        self.peaks = self.spectrum.peaks().to_vec();
        let levels_changed = previous_levels != self.levels;

        // 歌词高亮跟着播放位置走；只有换了行才需要重绘与滚动。
        let lyric_line = self.lyric_line;
        self.follow_lyrics(snapshot.position);
        let lyric_moved = self.lyric_line != lyric_line;
        // 桌面歌词是另一个窗口，主界面重绘带不动它：每拍单独推一次文字。
        self.sync_desktop_lyrics(cx);

        // 进度滑块：用户没在拖的时候才跟随播放位置。
        if !self.scrubbing {
            let ratio = if snapshot.duration > 0.0 {
                (snapshot.position / snapshot.duration).clamp(0.0, 1.0)
            } else {
                0.0
            };
            self.progress.update(cx, |state, cx| {
                state.set_value(ratio as f32, window, cx);
            });
        }

        // 引擎说在播哪一首就显示哪一首：自动切歌、上一首 / 下一首、点行播放
        // 最后都落到这里。UI 不再自己算下一首，只跟着引擎的权威结果走。
        let playing = snapshot.track.clone();
        let switched = match (&playing, &self.playing) {
            (Some(track), Some(current)) => !same_track(current, track),
            (Some(_), None) => true,
            _ => false,
        };
        if switched && let Some(track) = playing {
            self.playing = Some(track.clone());
            // A/B 点是「这一首」上的位置，换歌之后不该继续切新歌。
            self.reset_ab_loop();
            self.load_cover(&track, cx);
            // 换歌就换歌词：同名 .lrc 自动读，没有就显示空状态。
            self.open_lyrics(&track, cx);
            self.progress.update(cx, |state, cx| {
                state.set_value(0.0, window, cx);
            });
        }

        // 暂停 / 播完 / 空闲时位置不再变化，没必要每 80ms 重建整棵元素树：
        // 列表越长，这次 notify 越贵。播放中照常每 tick 刷新（进度条 + 频谱）。
        let quiet = matches!(
            snapshot.state,
            PlaybackState::Idle | PlaybackState::Paused | PlaybackState::Ended
        );
        let moved = self.snapshot.as_ref().is_none_or(|old| {
            old.state != snapshot.state
                || old.queue_index != snapshot.queue_index
                || old.error != snapshot.error
                || (old.position - snapshot.position).abs() > 0.01
                || (old.duration - snapshot.duration).abs() > 0.01
                || (old.volume - snapshot.volume).abs() > 0.001
        });

        self.snapshot = Some(snapshot);
        if !quiet || moved || levels_changed || lyric_moved {
            cx.notify();
        }
    }
}
