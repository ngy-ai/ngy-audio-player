//! 时间伸缩（WSOLA）：变速但保持音调。
//!
//! 变速如果靠改重采样比例，音调会跟着变——那是磁带机的效果，不是播放器该有的。
//! 这里用波形相似性叠加：每一帧在原信号里找一个和上一帧尾巴最像的位置，
//! 再用汉宁窗做 50% 叠加。相似性对齐是为了避免叠加处相位抵消（听起来像破音）。
//!
//! 只在解码线程里跑，允许分配；音频回调不碰这里。

/// 一帧的时长（秒）。40 ms 是常见折中：太短听得出颗粒感，太长会把瞬态抹平。
const FRAME_SECONDS: f32 = 0.04;
/// 搜索相似位置的范围，按重叠长度的比例算。
const SEARCH_RATIO: f32 = 0.25;

pub struct TimeStretch {
    channels: usize,
    /// 重叠长度（样本帧），也是每次输出的跳距。
    overlap: usize,
    /// 分析跳距：`overlap * speed`。速度越快，一次跨过的输入越多。
    analysis_hop: usize,
    search: usize,
    /// 还没处理的交错样本；`buffer_start` 之前的部分已经用完了。
    buffer: Vec<f32>,
    buffer_start: usize,
    /// 重叠叠加的累加区，长度 2*overlap。
    acc: Vec<f32>,
    /// 上一帧的后半段（未加窗），用来做相似性对齐。
    prev_tail: Vec<f32>,
    primed: bool,
}

impl TimeStretch {
    /// `speed` 是播放速度：2.0 表示两倍速（输出只有输入的一半长）。
    pub fn new(rate: u32, channels: u16, speed: f32) -> Self {
        let rate = rate.max(8_000) as f32;
        let channels = channels.max(1) as usize;
        let overlap = ((rate * FRAME_SECONDS * 0.5) as usize).max(64);
        let speed = speed.clamp(0.25, 4.0);
        let analysis_hop = ((overlap as f32 * speed).round() as usize).max(1);
        let search = ((overlap as f32 * SEARCH_RATIO) as usize).max(8);
        Self {
            channels,
            overlap,
            analysis_hop,
            search,
            buffer: Vec::new(),
            buffer_start: 0,
            acc: vec![0.0; overlap * 2 * channels],
            prev_tail: Vec::new(),
            primed: false,
        }
    }

    /// 喂一段交错样本，能产的输出追加到 `out`。
    pub fn push(&mut self, input: &[f32], out: &mut Vec<f32>) {
        self.buffer.extend_from_slice(input);
        self.process(out, false);
    }

    /// 收尾：把剩余样本按原样吐出去，不再做对齐。
    pub fn finish(&mut self, out: &mut Vec<f32>) {
        self.process(out, true);
        out.extend_from_slice(&self.buffer[self.buffer_start..]);
        self.buffer.clear();
        self.buffer_start = 0;
        self.prev_tail.clear();
        self.primed = false;
    }

    pub fn reset(&mut self) {
        self.buffer.clear();
        self.buffer_start = 0;
        self.acc.fill(0.0);
        self.prev_tail.clear();
        self.primed = false;
    }

    fn process(&mut self, out: &mut Vec<f32>, flushing: bool) {
        let channels = self.channels;
        let frame = self.overlap * 2;

        loop {
            let available = (self.buffer.len() - self.buffer_start) / channels;
            // 找相似位置要往前看，也得往后看：两侧各留 `search` 个样本。
            let need = if flushing {
                frame
            } else {
                frame + self.search * 2
            };
            if available < need {
                break;
            }

            if !self.primed {
                self.prime(out);
                self.buffer_start += self.analysis_hop * channels;
                self.primed = true;
                continue;
            }

            let offset = if flushing { 0 } else { self.best_offset() };
            let start = (self.buffer_start as isize + offset * channels as isize) as usize;
            let end = start + frame * channels;
            if end > self.buffer.len() {
                break;
            }

            for index in 0..frame * channels {
                let window = hann(index / channels, frame);
                self.acc[index] += self.buffer[start + index] * window;
            }

            out.extend_from_slice(&self.acc[..self.overlap * channels]);
            // 重叠区已经输出，把后半段挪到前面，等下一帧继续叠。
            self.acc.copy_within(self.overlap * channels.., 0);
            self.acc[frame * channels - self.overlap * channels..].fill(0.0);
            self.prev_tail.clear();
            self.prev_tail
                .extend_from_slice(&self.buffer[start + self.overlap * channels..end]);
            self.buffer_start += self.analysis_hop * channels;
        }

        // 已经消费掉的前缀及时释放，长曲子不会越积越多。
        // 留出 `search` 个样本的历史：下一帧还要往前找相似位置。
        let keep = self.search * channels;
        if self.buffer_start > frame * channels * 8 + keep {
            self.buffer.drain(..self.buffer_start - keep);
            self.buffer_start = keep;
        }
    }

    /// 开头：直接吐第一段，后半段加窗留在累加区，等下一帧补成完整的窗。
    fn prime(&mut self, out: &mut Vec<f32>) {
        let channels = self.channels;
        let frame = self.overlap * 2;
        let overlap_samples = self.overlap * channels;
        let start = self.buffer_start;
        out.extend_from_slice(&self.buffer[start..start + overlap_samples]);
        for index in 0..overlap_samples {
            let window = hann(self.overlap + index / channels, frame);
            self.acc[index] = self.buffer[start + overlap_samples + index] * window;
        }
        self.prev_tail.clear();
        self.prev_tail
            .extend_from_slice(&self.buffer[start + overlap_samples..start + frame * channels]);
    }

    /// 在 ±search 范围内找一段和上一帧尾巴最像的输入，返回相对偏移（样本帧）。
    ///
    /// 用单声道混合的思路算相关，两个声道共用同一个偏移——分别找会让声像漂移。
    fn best_offset(&self) -> isize {
        let channels = self.channels;
        let overlap_samples = self.overlap * channels;
        let reference = &self.prev_tail[..overlap_samples.min(self.prev_tail.len())];
        if reference.is_empty() {
            return 0;
        }

        let search = self.search as isize;
        let mut best = 0isize;
        let mut best_score = f32::MIN;
        let mut offset = -search;
        while offset <= search {
            let start = (self.buffer_start as isize + offset * channels as isize) as usize;
            let mut score = 0.0f32;
            let mut index = 0;
            // 每隔 2 个样本取一点：精度够用，代价减半。
            while index < reference.len() {
                score += reference[index] * self.buffer[start + index];
                index += 2 * channels;
            }
            if score > best_score {
                best_score = score;
                best = offset;
            }
            offset += 2;
        }
        best
    }
}

/// 汉宁窗。位置是帧内第几个样本帧。
fn hann(index: usize, frame: usize) -> f32 {
    let phase = index as f32 / frame as f32;
    (std::f32::consts::PI * phase).sin().powi(2)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, seconds: f32, frequency: f32) -> Vec<f32> {
        let frames = (rate as f32 * seconds) as usize;
        let mut out = Vec::with_capacity(frames * 2);
        for index in 0..frames {
            let phase = std::f32::consts::TAU * frequency * index as f32 / rate as f32;
            let sample = phase.sin() * 0.5;
            out.push(sample);
            out.push(sample);
        }
        out
    }

    fn zero_crossings(samples: &[f32]) -> usize {
        samples
            .windows(2)
            .filter(|pair| pair[0] <= 0.0 && pair[1] > 0.0)
            .count()
    }

    #[test]
    fn speed_one_is_transparent() {
        let rate = 48_000;
        let input = sine(rate, 0.5, 440.0);
        let mut stretch = TimeStretch::new(rate, 2, 1.0);
        let mut out = Vec::new();
        stretch.push(&input, &mut out);
        stretch.finish(&mut out);
        let skip = 4_000;
        let window = 20_000;
        let error: f32 = input[skip..skip + window]
            .iter()
            .zip(&out[skip..skip + window])
            .map(|(a, b)| (a - b).abs())
            .sum::<f32>()
            / window as f32;
        assert!(error < 0.01, "1 倍速应当是透明的，平均误差 {error:.4}");
    }

    #[test]
    fn speed_two_halves_the_length() {
        let rate = 48_000;
        let input = sine(rate, 1.0, 440.0);
        let mut stretch = TimeStretch::new(rate, 2, 2.0);
        let mut out = Vec::new();
        for chunk in input.chunks(2048) {
            stretch.push(chunk, &mut out);
        }
        stretch.finish(&mut out);
        let frames = out.len() / 2;
        let expected = rate as usize / 2;
        let error = (frames as f32 - expected as f32).abs() / expected as f32;
        assert!(error < 0.05, "两倍速应剩一半长度，实际 {frames} 帧");
    }

    #[test]
    fn pitch_is_preserved() {
        let rate = 48_000;
        let input = sine(rate, 1.0, 440.0);
        let mut stretch = TimeStretch::new(rate, 2, 2.0);
        let mut out = Vec::new();
        for chunk in input.chunks(2048) {
            stretch.push(chunk, &mut out);
        }
        stretch.finish(&mut out);

        // 取中间稳定段，数正过零次数：音调没变，每秒过零次数就该一样。
        let left: Vec<f32> = out.chunks_exact(2).map(|frame| frame[0]).collect();
        let middle = &left[left.len() / 4..left.len() * 3 / 4];
        let crossings = zero_crossings(middle) as f32;
        let seconds = middle.len() as f32 / rate as f32;
        let frequency = crossings / seconds;
        assert!(
            (frequency - 440.0).abs() < 40.0,
            "两倍速后音调应仍是 440 Hz 左右，实际 {frequency:.1}"
        );
    }

    #[test]
    fn speed_less_than_one_stretches() {
        let rate = 48_000;
        let input = sine(rate, 1.0, 220.0);
        let mut stretch = TimeStretch::new(rate, 2, 0.5);
        let mut out = Vec::new();
        for chunk in input.chunks(2048) {
            stretch.push(chunk, &mut out);
        }
        stretch.finish(&mut out);
        let frames = out.len() / 2;
        assert!(
            frames > rate as usize * 3 / 2,
            "0.5 倍速应明显变长，实际 {frames} 帧"
        );
    }
}
