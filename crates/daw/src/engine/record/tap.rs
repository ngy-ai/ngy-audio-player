//! 录音取样器：把输入设备缓冲里的样本搬进会话，顺便做区间裁剪与按圈切分。
//!
//! 挂在混音线程上（不是音频回调）：输入设备交付的是**设备率**样本，工程率不同就在
//! 这里转一次——这是非实时线程，扩容不会被回调听到。
//!
//! 切分放在这一层，是因为只有它同时握有「自增的工程帧游标」与「循环区间」：按样本
//! 切开之后各圈在文件里首尾相接，圈与圈之间没有缝（见 [`super::LapFold`]）。放在
//! 界面上做只能事后按播放头估边界，做不到采样精确。

use ngy_audio_engine::input::InputProducer;
use ngy_audio_engine::resample::StreamResampler;

use crate::engine::BLOCK_FRAMES;
use crate::engine::RecordedSpan;
use crate::time::Frames;

use super::{LapFold, Punch, PunchTrim, RecordSession};

/// 录音时挂在混音线程上的取样器。
pub(crate) struct RecordTap {
    /// 停止时由混音线程取走收尾（`finish` 要 join 写盘线程，所以不在 tap 里做）。
    pub(crate) session: RecordSession,
    producer: InputProducer,
    resampler: Option<StreamResampler>,
    /// 区间录音的裁剪：只把手伸进区间的那一截写进会话。
    trim: PunchTrim,
    /// 循环录音的按圈折叠：有它时 `trim` 不再参与，区间由循环区间决定。
    fold: Option<LapFold>,
    /// 已经写进文件的帧数。非循环时就是整趟的长度。
    written: Frames,
    input: Vec<f32>,
    converted: Vec<f32>,
}

impl RecordTap {
    /// `origin` 是这一趟第一帧输入对应的工程帧，区间裁剪按它换算绝对位置。
    ///
    /// `loop_range` 有值时按圈折叠：区间录音的 `punch` 不再生效——循环录音留的是
    /// 「一圈」，一圈之外本来就没有样本。
    pub(crate) fn new(
        session: RecordSession,
        producer: InputProducer,
        project_rate: u32,
        punch: Option<Punch>,
        loop_range: Option<(Frames, Frames)>,
        origin: Frames,
    ) -> anyhow::Result<Self> {
        let input_rate = producer.config().rate;
        let resampler = if input_rate == project_rate {
            None
        } else {
            Some(StreamResampler::new(input_rate, project_rate, 2)?)
        };
        let fold = loop_range.and_then(|(start, end)| LapFold::new(start, end, origin));
        let punch = if fold.is_some() { None } else { punch };
        Ok(Self {
            session,
            producer,
            resampler,
            trim: PunchTrim::new(punch, origin),
            fold,
            written: 0,
            input: vec![0.0; BLOCK_FRAMES * 2],
            converted: Vec::new(),
        })
    }

    /// 把设备缓冲里的样本全部搬进会话，顺便按监听增益存一份给输出。
    ///
    /// 每圈都调，别让设备缓冲一直满着。`heard` 由调用方清空——它是这一圈的
    /// 监听信号，下圈要重新攒。
    ///
    /// 区间外的样本照样要取走（不取设备缓冲就会满），只是不写盘：监听也照旧，
    /// 预卷时听得见自己才跟得上。
    pub(crate) fn pump(&mut self, monitor_gain: Option<f32>, heard: &mut Vec<f32>) {
        // 拆开借用：`source` 借的是 `converted` / `input`，同时还要写 `session` 和裁剪器。
        let Self {
            session,
            producer,
            resampler,
            trim,
            fold,
            written,
            input,
            converted,
        } = self;
        loop {
            let read = producer.read(input);
            if read == 0 {
                break;
            }
            let frames = match resampler.as_mut() {
                Some(resampler) => {
                    converted.clear();
                    resampler.process(&input[..read], converted);
                    converted.len() / 2
                }
                None => read / 2,
            };
            let window = match fold.as_mut() {
                Some(fold) => fold.window(frames),
                None => trim.window(frames),
            };
            let source: &[f32] = match resampler {
                Some(_) => converted.as_slice(),
                None => &input[..read],
            };
            if !window.is_empty() {
                session.push(&source[window.start * 2..window.end * 2]);
                if let Some(fold) = fold.as_mut() {
                    // 按圈记数：圈的边界可能正好落在这一块中间。
                    fold.advance(window.len());
                }
                *written += window.len() as Frames;
            }
            if let Some(gain) = monitor_gain {
                heard.extend(source.iter().map(|sample| sample * gain));
            }
        }
    }

    /// 丢掉设备缓冲里还没取的样本。暂停 / 停止之后再取会让旧声音落到新位置。
    pub(crate) fn drain(&mut self) {
        while self.producer.read(&mut self.input) > 0 {}
    }

    /// 交回这一趟切出来的每一段：循环录音一圈一段，否则整趟一段。
    ///
    /// 循环录音的各段共用同一个文件（折叠后首尾相接），靠 `offset` 区分。
    pub(crate) fn parts(&self, fallback_start: Frames, playhead: Frames) -> Vec<RecordedSpan> {
        if let Some(fold) = &self.fold {
            return fold
                .laps()
                .into_iter()
                .map(|lap| RecordedSpan {
                    offset: lap.offset,
                    start: lap.start,
                    frames: lap.frames,
                    // 每圈该有的长度就是录到的长度：切分按样本做，中间没有等待。
                    played: lap.frames,
                })
                .collect();
        }
        let start = self.trim.first_frame().unwrap_or(fallback_start);
        // 区间录音的「应有长度」是区间本身；拿播放头算会把预卷也算进去，
        // 界面据此提示「录缺了」就会误报。
        let end = match self.trim.punch_frames() {
            Some(frames) => start + frames,
            None => playhead,
        };
        vec![RecordedSpan {
            offset: 0,
            start,
            frames: self.written,
            played: end.saturating_sub(start),
        }]
    }
}
