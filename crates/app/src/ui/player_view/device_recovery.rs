//! 输出设备监控与恢复：流错误立即重建，默认设备变化按秒轮询。

use std::time::{Duration, Instant};

use gpui_kit::component::slider::SliderValue;
use gpui_kit::*;

use ngy_audio_engine::engine::same_track;
use ngy_audio_engine::output::OutputMode;
use ngy_audio_engine::{PlaybackState, Player, output};

use super::effects::restore_fx;
use super::view::PlayerView;

const DEVICE_POLL: Duration = Duration::from_secs(1);
const RECOVERY_RETRY: Duration = Duration::from_secs(1);

impl PlayerView {
    pub(super) fn recover_devices(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        if let Some(error) = self
            .player
            .as_ref()
            .and_then(|player| player.take_output_error())
        {
            self.player_recovery = true;
            self.device_error = Some(format!("输出设备错误：{error}；正在自动恢复。"));
        }
        if let Some(error) = self
            .daw
            .as_ref()
            .and_then(|engine| engine.take_output_error())
        {
            self.daw_recovery = true;
            self.daw_notice = Some((format!("输出设备错误：{error}；正在自动恢复。"), now));
        }

        if now >= self.device_probe_at {
            self.device_probe_at = now + DEVICE_POLL;
            if let Some(default) = output::default_device_name() {
                if self
                    .player
                    .as_ref()
                    .is_some_and(|player| player.config().device != default)
                {
                    self.player_recovery = true;
                    self.device_error = Some(format!("默认输出已切换为 {default}，正在跟随。"));
                }
                if self
                    .daw
                    .as_ref()
                    .is_some_and(|engine| engine.config().device != default)
                {
                    self.daw_recovery = true;
                    self.daw_notice =
                        Some((format!("默认输出已切换为 {default}，正在跟随。"), now));
                }
            }
        }

        let needed = self.player_recovery || self.daw_recovery;
        if !needed || self.device_retry_at.is_some_and(|deadline| now < deadline) {
            return;
        }
        self.device_retry_at = Some(now + RECOVERY_RETRY);
        if self.player_recovery {
            self.recover_player(cx);
        }
        if self.daw_recovery {
            self.recover_daw(cx);
        }
        if !self.player_recovery && !self.daw_recovery {
            self.device_retry_at = None;
        }
    }

    fn recover_player(&mut self, cx: &mut Context<Self>) {
        let result = if let Some(player) = self.player.as_mut() {
            player.reopen_output()
        } else {
            Player::new_with_mode(self.output_mode).map(|player| {
                self.restore_new_player(&player, cx);
                self.player = Some(player);
            })
        };
        match result {
            Ok(()) => {
                self.player_recovery = false;
                self.device_error = None;
                self.notice = Some(("输出设备已恢复".into(), Instant::now()));
            }
            Err(error) => {
                self.device_error = Some(format!("输出设备仍不可用：{error:#}；每秒自动重试。"));
            }
        }
    }

    /// 切换输出模式，并当场按新模式重开设备。
    ///
    /// 位置与播放状态由引擎保留（走的是同一条 `reopen_output` 路径，与掉线恢复共用），
    /// 所以这里不需要自己算 seek。独占打不开**不算失败**：引擎已经回退共享，
    /// 这里只把「实际用的模式 + 为什么没用上独占」如实说出来。
    pub(super) fn apply_output_mode(&mut self, mode: OutputMode, cx: &mut Context<Self>) {
        let mut failures: Vec<String> = Vec::new();
        if let Some(player) = self.player.as_mut()
            && let Err(error) = player.set_output_mode(mode)
        {
            failures.push(format!("播放器：{error:#}"));
        }
        if let Some(engine) = self.daw.as_mut()
            && let Err(error) = engine.set_output_mode(mode)
        {
            failures.push(format!("多轨引擎：{error:#}"));
        }
        self.seek_pending = None;

        let text = if failures.is_empty() {
            self.output_mode_notice()
        } else {
            format!("切换输出模式失败：{}", failures.join("；"))
        };
        let now = Instant::now();
        self.notice = Some((text.clone(), now));
        self.daw_notice = Some((text, now));
        cx.notify();
    }

    /// 当前**实际**输出模式的一句话，回退原因照实附上。
    fn output_mode_notice(&self) -> String {
        let config = match (&self.daw, &self.player) {
            (Some(engine), _) => engine.config(),
            (None, Some(player)) => player.config(),
            (None, None) => {
                return format!(
                    "输出模式：{}（没有可用的输出设备）",
                    self.output_mode.label()
                );
            }
        };
        let mut text = format!("输出模式：{}", config.mode.label());
        if let Some(buffer) = config.buffer_ms {
            text.push_str(&format!(" · 设备缓冲 {buffer} ms"));
        }
        if let Some(note) = &config.note {
            text.push_str(&format!(" · {note}"));
        }
        text
    }

    /// 只有启动时就没设备才走这里；正常热恢复在原 Player 内完成，不会重置随机队列。
    fn restore_new_player(&mut self, player: &Player, cx: &App) {
        let volume = match self.volume.read(cx).value() {
            SliderValue::Single(value) => value,
            SliderValue::Range(_, _) => 0.8,
        };
        player.set_volume(volume);
        player.set_replay_gain(self.replay_gain);
        player.set_speed(self.speed);
        player.set_mode(self.mode());
        restore_fx(player);

        let snapshot = self.snapshot.as_ref();
        let position = snapshot.map(|snapshot| snapshot.position).unwrap_or(0.0);
        let resume = snapshot.is_some_and(|snapshot| snapshot.state == PlaybackState::Playing);
        let items = self.playlists[self.active].tracks.clone();
        if let Some(playing) = self.playing.clone()
            && let Some(index) = items.iter().position(|track| same_track(track, &playing))
        {
            player.play(items, index);
            if position > 0.0 {
                player.seek(position);
                self.seek_pending = Some((position, Instant::now()));
            }
            player.set_paused(!resume);
        } else {
            player.set_queue(items);
        }
    }

    fn recover_daw(&mut self, cx: &mut Context<Self>) {
        if self.daw.is_none() {
            self.ensure_daw(cx);
            self.daw_recovery = self.daw.is_none();
            return;
        }
        let result = self.daw.as_mut().map(|engine| engine.reopen_output());
        match result {
            Some(Ok(())) => {
                self.daw_recovery = false;
                self.seek_pending = None;
                self.daw_notice = Some(("输出设备已恢复".into(), Instant::now()));
            }
            Some(Err(error)) => {
                self.daw_notice = Some((
                    format!("输出设备仍不可用：{error:#}；每秒自动重试。"),
                    Instant::now(),
                ));
            }
            None => {}
        }
    }
}
