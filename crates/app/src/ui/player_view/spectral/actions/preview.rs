//! 试听：局部 A/B 对比、整轨渲染试听，以及切到试听副本 / 切回来的播放器动作。
//!
//! 试听一律先渲染成临时 WAV 再交给播放器放，不另开一条直通路径——`export`
//! 与实时播放本来就共用同一份渲染，试听听到的就是最终会写出去的东西。

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use gpui_kit::*;

use ngy_audio_engine::export::{self, BitDepth, ExportFormat, ExportPlan, WavSink};
use ngy_audio_engine::meta::TrackMeta;
use ngy_audio_engine::spectral::{self, RepairOptions};

use super::super::{SpectralPanel, fresh_notice, value_of};
use super::paths::temp_preview_path;
use crate::ui::player_view::view::{PlayerView, PreviewState};

impl SpectralPanel {
    /// 局部 A/B：把蒙版前后一小段渲染成「原音 → 修复后」，循环播放。
    ///
    /// 只解码被涂的那几秒，几乎是立刻出声；整轨试听要渲染整首，用来做终检。
    pub(in crate::ui::player_view) fn audition(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.working {
            return;
        }
        let Some(grid) = self.grid().copied() else {
            self.notice = Some(fresh_notice("等分析完成再试听"));
            cx.notify();
            return;
        };
        let Some(bounds) = self.mask.bounds() else {
            self.notice = Some(fresh_notice("先涂一块要听的区域"));
            cx.notify();
            return;
        };

        // 前后各留 0.75 秒上下文：只听涂掉的那几十毫秒，判断不了接缝是否自然。
        let duration = self.duration();
        let span_start = (grid.time_of(bounds.frame_start as f32) - 0.75).max(0.0);
        let span_end = (grid.time_of(bounds.frame_end as f32) + 0.75).min(duration);
        let rate = grid.rate;
        let start_sample = (span_start * rate as f64).round() as u64;
        let end_sample = (span_end * rate as f64).round() as u64;
        if end_sample <= start_sample + rate as u64 / 50 {
            self.notice = Some(fresh_notice("这块太短了，先放大一点再听"));
            cx.notify();
            return;
        }

        let path = self.track.path.clone();
        let tile = self.track.window;
        let edits = self.edits.clone();
        let mask = self.mask.clone();
        let options = RepairOptions {
            mode: self.mode,
            attenuation_db: value_of(&self.attenuation, cx),
        };
        let cancel = self.cancel.clone();
        let output = temp_preview_path();
        if let Some(old) = self.preview.replace(output.clone()) {
            let _ = std::fs::remove_file(old);
        }
        let title = self.track.title.clone();
        let view = self.view.clone();

        self.working = true;
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            // 先按当前设置修一遍（还没进编辑层），再和原音拼成一段循环素材。
            let edit = spectral::render(&path, tile, &grid, &mask, &edits, &options, &cancel)?;

            let original = spectral::decode_frames(&path, tile, rate, start_sample, end_sample)?;
            let mut fixed = original.clone();
            edits.apply(start_sample as i64, &mut fixed);
            // 把这次的重建结果贴回「修复后」那一份。按重叠区间搬，别假定它一定
            // 落在取回来的这段里面（边界上可能早一两帧）。
            let begin = edit.start.max(start_sample);
            let finish = edit.end().min(start_sample + (fixed.len() / 2) as u64);
            if begin < finish {
                let source = ((begin - edit.start) * 2) as usize;
                let target = ((begin - start_sample) * 2) as usize;
                let count = ((finish - begin) * 2) as usize;
                fixed[target..target + count]
                    .copy_from_slice(&edit.samples[source..source + count]);
            }

            // 两段之间插一小段静音，循环播放时耳朵能立刻分出「这是另一遍」。
            let gap = vec![0.0f32; (rate as f64 * 0.2) as usize * 2];
            let mut sink = WavSink::create(&output, rate, BitDepth::Bits16)?;
            sink.write(&original)?;
            sink.write(&gap)?;
            sink.write(&fixed)?;
            sink.write(&gap)?;
            sink.finish()?;

            let seconds = (original.len() + fixed.len() + gap.len() * 2) as f64 / 2.0 / rate as f64;
            anyhow::Ok((output, seconds))
        });
        cx.spawn_in(window, async move |panel, cx| {
            let result = task.await;
            let _ = panel.update_in(cx, |panel, _, cx| {
                panel.working = false;
                match result {
                    Ok((path, seconds)) => {
                        let mut track = TrackMeta::placeholder(&path);
                        track.title = format!("{title}（A/B 对比）");
                        track.artist = "先原音，再修复后".into();
                        track.duration = Some(Duration::from_secs_f64(seconds));
                        let track = Arc::new(track);
                        if let Some(view) = view.upgrade() {
                            view.update(cx, |view, cx| view.play_preview(track, false, true, cx));
                        }
                        panel.notice =
                            Some(fresh_notice("循环对比：先原音、再修复后（还没写进编辑层）"));
                    }
                    Err(error) => {
                        panel.notice = Some(fresh_notice(format!("对比试听失败：{error:#}")));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 试听：把整曲渲染成临时 WAV，再交给播放器放。切回原曲由
    /// [`PlayerView::stop_preview`] 负责。
    pub(in crate::ui::player_view) fn preview(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.working {
            return;
        }
        if self.edits.is_empty() {
            self.notice = Some(fresh_notice("还没有修复结果"));
            cx.notify();
            return;
        }
        let Some(_grid) = self.grid() else {
            return;
        };

        let path = temp_preview_path();
        if let Some(old) = self.preview.replace(path.clone()) {
            let _ = std::fs::remove_file(old);
        }
        let plan = ExportPlan {
            source: self.track.path.clone(),
            window: self.track.window,
            duration: self.track.duration,
            gain_db: 0.0,
            fade_in: 0.0,
            fade_out: 0.0,
            // 试听不做归一化：要听的是修复本身，不是电平变化。
            normalize: false,
            target_peak_db: -1.0,
            format: ExportFormat::Wav,
            output: path.clone(),
            edits: self.edits.clone(),
        };
        let title = self.track.title.clone();
        let duration = self.track.duration;
        let view = self.view.clone();

        self.working = true;
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { export::export(&plan, &AtomicBool::new(false), |_| {}) });
        cx.spawn_in(window, async move |panel, cx| {
            let result = task.await;
            let _ = panel.update_in(cx, |panel, _, cx| {
                panel.working = false;
                match result {
                    Ok(()) => {
                        let mut track = TrackMeta::placeholder(&path);
                        track.title = format!("{title}（频谱预览）");
                        track.artist = "频谱修复".into();
                        track.duration = duration;
                        let track = Arc::new(track);
                        if let Some(view) = view.upgrade() {
                            view.update(cx, |view, cx| view.play_preview(track, true, false, cx));
                        }
                    }
                    Err(error) => {
                        panel.notice = Some(fresh_notice(format!("试听渲染失败：{error:#}")));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl PlayerView {
    /// 切到试听副本：先记住原来那首和位置，回来时才能原样接上。
    ///
    /// `resume` 决定从原曲的当前位置接着放（整轨试听）还是从头放（A/B 对比片
    /// 只有几秒，接着原曲位置会直接越界）；`looped` 让它单曲循环。
    pub(in crate::ui::player_view) fn play_preview(
        &mut self,
        track: Arc<TrackMeta>,
        resume: bool,
        looped: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(player) = &self.player else {
            return;
        };
        let original = self.playing.clone().unwrap_or_else(|| track.clone());
        let position = self
            .snapshot
            .as_ref()
            .map(|state| state.position)
            .unwrap_or(0.0);

        player.play(vec![track.clone()], 0);
        player.set_mode(if looped {
            ngy_audio_engine::QueueMode {
                repeat: ngy_audio_engine::Repeat::One,
                shuffle: false,
            }
        } else {
            self.mode()
        });
        if resume {
            player.seek(position);
        }
        self.playing = Some(track.clone());
        self.preview = Some(PreviewState {
            path: track.path.clone(),
            original,
            position,
        });
        cx.notify();
    }

    /// 丢掉试听副本，把列表和位置接回去。
    pub(crate) fn stop_preview(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.preview.take() else {
            return;
        };
        if let Some(player) = &self.player {
            let tracks = self.active_tracks().to_vec();
            if let Some(index) = tracks
                .iter()
                .position(|track| ngy_audio_engine::engine::same_track(track, &state.original))
            {
                player.play(tracks, index);
                player.seek(state.position);
            } else {
                player.stop();
            }
            // A/B 对比会临时把队列改成单曲循环，这里恢复用户自己的播放方式。
            player.set_mode(self.mode());
        }
        self.playing = Some(state.original);
        let _ = std::fs::remove_file(&state.path);
        cx.notify();
    }
}
