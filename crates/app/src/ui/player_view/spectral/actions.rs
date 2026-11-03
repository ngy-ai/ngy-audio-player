//! 频谱面板的动作：分析、重建、撤销、试听与导出。
//!
//! 所有重活（解码、FFT、写盘）都在后台线程跑，回到界面只改状态。取消靠
//! `AtomicBool`：关掉面板、换精度、重新分析时，上一轮任务自己会停。

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui_kit::*;

use ngy_audio_engine::export::{self, BitDepth, ExportFormat, ExportPlan, WavSink};
use ngy_audio_engine::meta::TrackMeta;
use ngy_audio_engine::spectral::{self, EditSet, Mask, RepairMode, RepairOptions, SpectralConfig};

use super::value_of;
use super::{SpectralPanel, Step, fresh_notice};
use crate::ui::player_view::view::PlayerView;

impl SpectralPanel {
    /// 起一轮分析。上一轮先取消 —— 两个分析同时往同一个面板写结果没有意义。
    pub(super) fn start_analysis(&mut self, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.progress = Arc::new(AtomicU32::new(0));
        self.shown_progress = 0;
        self.loading = true;
        self.error = None;
        self.spectrogram = None;
        self.mask = Mask::new(0, 1);
        self.history.clear();
        self.redo.clear();
        self.base = None;
        self.base_key = None;
        self.image = None;
        self.image_key = None;
        cx.notify();

        let cancel = self.cancel.clone();
        let progress = self.progress.clone();
        let path = self.track.path.clone();
        let window = self.track.window;
        let duration = self.track.duration;
        let config = self.config;

        let task = cx.background_executor().spawn(async move {
            spectral::analyze(&path, window, duration, config, &cancel, &progress)
        });
        cx.spawn(async move |panel, cx| {
            let result = task.await;
            let _ = panel.update(cx, |panel, cx| panel.finish_analysis(result, cx));
        })
        .detach();
    }

    fn finish_analysis(
        &mut self,
        result: anyhow::Result<spectral::Spectrogram>,
        cx: &mut Context<Self>,
    ) {
        self.loading = false;
        match result {
            Ok(spectrogram) => {
                let rate = spectrogram.grid.rate;
                if self.edits.is_empty() {
                    let origin = self
                        .track
                        .window
                        .map(|window| window.start)
                        .unwrap_or_default();
                    self.edits = EditSet::new(origin, rate);
                }
                self.adopt(spectrogram);
                self.notice = Some(fresh_notice(format!(
                    "已分析：{} 帧 × {} 个频段",
                    self.grid().map(|grid| grid.frames).unwrap_or(0),
                    self.grid().map(|grid| grid.bins()).unwrap_or(0),
                )));
            }
            Err(error) => {
                let text = format!("{error:#}");
                if !text.contains("取消") {
                    self.error = Some(text);
                }
            }
        }
        cx.notify();
    }

    /// 换分析精度：分辨率变了，蒙版得重涂，编辑结果不受影响。
    pub(super) fn set_config(&mut self, config: SpectralConfig, cx: &mut Context<Self>) {
        if self.config == config || self.loading {
            return;
        }
        self.config = config;
        let kept = self.edits.len();
        self.start_analysis(cx);
        if kept > 0 {
            self.notice = Some(fresh_notice(format!("已重新分析；{kept} 处修复结果保留")));
        }
    }

    /// 撤销：涂鸦和「应用修复」在同一个栈里，按发生的先后回退。
    pub(super) fn undo(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(step) = self.history.pop() else {
            return;
        };
        match &step {
            // 撤销一次修复要把原始音频取回来，只能走后台。
            Step::Applied(edit) => {
                let order = edit.order;
                self.redo.push(step);
                self.drop_edit(order, cx);
            }
            _ => {
                self.redo.push(step);
                self.rebuild_mask();
                cx.notify();
            }
        }
    }

    /// 重做。涂鸦类靠重放；修复类直接把栈里存着的样本贴回去，不用再跑一遍 FFT。
    pub(super) fn redo(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(step) = self.redo.pop() else {
            return;
        };
        if let Step::Applied(edit) = &step {
            let edit = edit.clone();
            let first = self.grid().map(|grid| edit.start / grid.hop.max(1) as u64);
            if let (Some(first), Some(spectrogram)) = (first, self.spectrogram.as_mut()) {
                spectrogram.update_region(first as usize, edit.start, &edit.samples);
            }
            self.edits.restore(edit);
        }
        self.history.push(step);
        self.rebuild_mask();
        cx.notify();
    }

    pub(super) fn clear_mask(&mut self, cx: &mut Context<Self>) {
        if self.mask.is_empty() {
            return;
        }
        self.push_step(Step::Clear);
        self.mask.clear();
        self.mask_version += 1;
        cx.notify();
    }

    /// 按当前处理方式重建涂过的区域。
    pub(super) fn apply(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(grid) = self.grid().copied() else {
            self.notice = Some(fresh_notice("等分析完成再修复"));
            cx.notify();
            return;
        };
        if self.mask.is_empty() {
            self.notice = Some(fresh_notice("先在频谱上涂一块"));
            cx.notify();
            return;
        }

        let mask = self.mask.clone();
        let edits = self.edits.clone();
        let path = self.track.path.clone();
        let window = self.track.window;
        let options = RepairOptions {
            mode: self.mode,
            attenuation_db: value_of(&self.attenuation, cx),
        };
        let cancel = Arc::new(AtomicBool::new(false));

        self.working = true;
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            spectral::render(&path, window, &grid, &mask, &edits, &options, &cancel)
        });
        cx.spawn(async move |panel, cx| {
            let result = task.await;
            let _ = panel.update(cx, |panel, cx| panel.finish_apply(result, cx));
        })
        .detach();
    }

    fn finish_apply(
        &mut self,
        result: anyhow::Result<spectral::SpectralEdit>,
        cx: &mut Context<Self>,
    ) {
        self.working = false;
        match result {
            Ok(edit) => {
                let hop = self.grid().map(|grid| grid.hop).unwrap_or(1).max(1);
                if let Some(spectrogram) = self.spectrogram.as_mut() {
                    spectrogram.update_region(edit.start as usize / hop, edit.start, &edit.samples);
                }
                // 修完就把蒙版收掉：留着会让人以为这块还没处理。收蒙版这一下记在
                // `Applied` 里，所以撤销这一步时涂鸦会自己回来。
                self.edits.insert(edit.clone());
                self.push_step(Step::Applied(edit));
                self.rebuild_mask();
                self.notice = Some(fresh_notice(format!(
                    "已应用 {}，共 {} 处",
                    self.mode.label(),
                    self.edits.len()
                )));
            }
            Err(error) => {
                let text = format!("{error:#}");
                if !text.contains("取消") {
                    self.notice = Some(fresh_notice(format!("修复失败：{text}")));
                }
            }
        }
        cx.notify();
    }

    /// 摘掉一处修复：把那段从源文件重新解出来，再把**其余**编辑贴回去，最后重算
    /// 这一段的频谱。
    ///
    /// 不能只把编辑层里的删掉了事——频谱图上还留着修好的样子，看着像没撤销。
    pub(super) fn drop_edit(&mut self, order: u64, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(grid) = self.grid().copied() else {
            return;
        };
        let Some(target) = self
            .edits
            .edits()
            .iter()
            .find(|edit| edit.order == order)
            .cloned()
        else {
            return;
        };

        // 先克隆再摘：后台任务失败时编辑层不该已经被改掉。
        let mut remaining = self.edits.clone();
        remaining.remove_order(order);
        let path = self.track.path.clone();
        let tile = self.track.window;
        let rate = grid.rate;
        let (start, end) = (target.start, target.end());

        self.working = true;
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let mut pcm = spectral::decode_frames(&path, tile, rate, start, end)?;
            // 帧号本来就是相对时间窗起点的，这里直接就是偏移。
            remaining.apply(start as i64, &mut pcm);
            anyhow::Ok((start, pcm))
        });
        cx.spawn(async move |panel, cx| {
            let result = task.await;
            let _ = panel.update(cx, |panel, cx| {
                panel.working = false;
                match result {
                    Ok((start, pcm)) => {
                        let hop = panel.grid().map(|grid| grid.hop).unwrap_or(1).max(1) as u64;
                        panel.edits.remove_order(order);
                        if let Some(spectrogram) = panel.spectrogram.as_mut() {
                            spectrogram.update_region((start / hop) as usize, start, &pcm);
                        }
                        // 历史里那一步作废：再按撤销不能去找一段已经不在的修复。
                        // 从列表里直接点 ✕ 时走的也是这里。
                        panel.history.retain(
                            |step| !matches!(step, Step::Applied(edit) if edit.order == order),
                        );
                        panel.redo.clear();
                        panel.rebuild_mask();
                        panel.notice = Some(fresh_notice(format!(
                            "已撤销一处修复，还剩 {} 处",
                            panel.edits.len()
                        )));
                    }
                    Err(error) => {
                        let text = format!("{error:#}");
                        panel.notice = Some(fresh_notice(format!("撤销失败：{text}")));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 局部 A/B：把蒙版前后一小段渲染成「原音 → 修复后」，循环播放。
    ///
    /// 只解码被涂的那几秒，几乎是立刻出声；整轨试听要渲染整首，用来做终检。
    pub(super) fn audition(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
    pub(super) fn preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    /// 导出处理后的整轨（WAV：无损，不会有第二次编码把修好的细节磨掉）。
    pub(super) fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        if self.edits.is_empty() {
            self.notice = Some(fresh_notice("还没有修复结果"));
            cx.notify();
            return;
        }

        let plan = ExportPlan {
            source: self.track.path.clone(),
            window: self.track.window,
            duration: self.track.duration,
            gain_db: 0.0,
            fade_in: 0.0,
            fade_out: 0.0,
            normalize: false,
            target_peak_db: -1.0,
            format: ExportFormat::Wav,
            output: PathBuf::new(),
            edits: self.edits.clone(),
        };
        let name = format!("{}（频谱修复）.wav", file_stem(&self.track));

        self.working = true;
        cx.notify();
        let dialog = cx.background_executor().spawn(async move {
            rfd::FileDialog::new()
                .set_file_name(name)
                .add_filter("WAV", &["wav"])
                .save_file()
        });
        cx.spawn_in(window, async move |panel, cx| {
            let Some(output) = dialog.await else {
                let _ = panel.update_in(cx, |panel, _, cx| {
                    panel.working = false;
                    cx.notify();
                });
                return;
            };
            let plan = ExportPlan {
                output: output.clone(),
                ..plan
            };
            let write = cx
                .background_executor()
                .spawn(async move { export::export(&plan, &AtomicBool::new(false), |_| {}) });
            let result = write.await;
            let _ = panel.update_in(cx, |panel, _, cx| {
                panel.working = false;
                panel.notice = Some(match result {
                    Ok(()) => fresh_notice(format!("已导出：{}", output.display())),
                    Err(error) => fresh_notice(format!("导出失败：{error:#}")),
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn set_mode(&mut self, mode: RepairMode, cx: &mut Context<Self>) {
        self.mode = mode;
        cx.notify();
    }
}

impl PlayerView {
    /// 切到试听副本：先记住原来那首和位置，回来时才能原样接上。
    ///
    /// `resume` 决定从原曲的当前位置接着放（整轨试听）还是从头放（A/B 对比片
    /// 只有几秒，接着原曲位置会直接越界）；`looped` 让它单曲循环。
    pub(super) fn play_preview(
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
        self.preview = Some(super::super::view::PreviewState {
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

/// 临时 WAV 的路径：进程号 + 时间戳，避免两次试听互相覆盖。
fn temp_preview_path() -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "ngy-spectral-preview-{}-{stamp}.wav",
        std::process::id()
    ))
}

fn file_stem(track: &TrackMeta) -> String {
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
        .map(|character| {
            if matches!(
                character,
                '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'
            ) {
                '_'
            } else {
                character
            }
        })
        .collect()
}
