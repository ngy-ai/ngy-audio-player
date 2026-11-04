//! 输出设备监控与恢复：流错误立即重建，默认设备变化按秒轮询。

use std::time::{Duration, Instant};

use gpui_kit::component::slider::SliderValue;
use gpui_kit::*;

use ngy_audio_engine::engine::same_track;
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
            Player::new().map(|player| {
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
