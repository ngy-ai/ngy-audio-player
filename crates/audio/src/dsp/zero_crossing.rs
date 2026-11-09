//! 从交错 PCM 里找「正过零」的帧位置。
//!
//! 这是**离线扫描**用的纯函数（时间线吸附的候选），不是实时效果：它会分配一个
//! `Vec`，只在 UI 的后台任务里跑，音频回调与混音线程都不调用它。
//!
//! 取左右声道的平均来判定符号：单取左声道时，反相立体声会把过零点判到错误的
//! 位置；求平均则两边抵消，也更接近「听感上这一下是静音」。

/// 每个帧里信号由「负或零」变成「正」的下标（相对传入样本的起点）。
///
/// `channels` 是交错样本里的声道数，必须是 1 或更大；不足一帧的尾巴忽略。
/// 结果按时间升序，不去重也不加最小间隔——这些策略交给调用方按采样率决定。
pub fn zero_crossings(samples: &[f32], channels: usize) -> Vec<u64> {
    let channels = channels.max(1);
    let frames = samples.len() / channels;
    let mut out = Vec::new();
    let mut previous = 0.0f32;
    for frame in 0..frames {
        let base = frame * channels;
        let value = if channels >= 2 {
            (samples[base] + samples[base + 1]) * 0.5
        } else {
            samples[base]
        };
        if frame > 0 && previous <= 0.0 && value > 0.0 {
            out.push(frame as u64);
        }
        previous = value;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sine_wave_crosses_up_once_per_cycle() {
        let rate = 480;
        let freq = 10.0f64;
        let mut samples = Vec::new();
        for index in 0..rate {
            let phase = index as f64 / rate as f64 * freq * std::f64::consts::TAU;
            let value = phase.sin() as f32;
            samples.push(value);
            samples.push(value);
        }
        let crossings = zero_crossings(&samples, 2);
        assert_eq!(crossings.len(), 10, "1 秒 10 Hz 应当有 10 次正过零");
        for window in crossings.windows(2) {
            let gap = window[1] - window[0];
            assert!((47..=49).contains(&gap), "周期该是 48 帧，实际 {gap}");
        }
    }

    #[test]
    fn silence_and_one_sided_signals_never_cross_up() {
        let silence = vec![0.0f32; 200];
        assert!(zero_crossings(&silence, 2).is_empty());
        let positive = vec![0.5f32; 200];
        assert!(zero_crossings(&positive, 2).is_empty());
        let negative = vec![-0.5f32; 200];
        assert!(zero_crossings(&negative, 2).is_empty());
    }

    #[test]
    fn one_upward_and_one_downward_step() {
        // 交错立体声：-1 → +1 记一次；+1 → -1 不算「正过零」。
        let samples = [-1.0, -1.0, 1.0, 1.0, 1.0, 1.0, -1.0, -1.0];
        assert_eq!(zero_crossings(&samples, 2), vec![1]);
    }

    #[test]
    fn mono_and_short_buffers_are_handled() {
        let mono = [-1.0f32, 0.0, 1.0, 1.0];
        assert_eq!(zero_crossings(&mono, 1), vec![2]);
        assert!(zero_crossings(&[0.5f32], 2).is_empty());
        assert!(zero_crossings(&[], 0).is_empty());
    }
}
