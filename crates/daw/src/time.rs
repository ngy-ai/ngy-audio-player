//! 工程内部只认采样帧。
//!
//! 用浮点秒做内部时钟会累积误差：一段 40 分钟的工程、每次块推进都转一次秒，
//! 到后面自动化包络和音频就会错开，而且这类问题极难复现。所以除了界面显示，
//! 所有位置、长度、偏移一律是 [`Frames`]，换算只在这两个函数里发生。

/// 采样帧数。语义永远是「工程采样率下的帧」，不是源文件的帧。
pub type Frames = u64;

/// 秒 → 帧，四舍五入到最近一帧。
pub fn seconds_to_frames(seconds: f64, rate: u32) -> Frames {
    if rate == 0 || !seconds.is_finite() || seconds <= 0.0 {
        return 0;
    }
    (seconds * rate as f64).round() as Frames
}

/// 帧 → 秒。只在界面显示和导出换算时用。
pub fn frames_to_seconds(frames: Frames, rate: u32) -> f64 {
    if rate == 0 {
        return 0.0;
    }
    frames as f64 / rate as f64
}

/// 帧 → 毫秒，给界面上的时间码用。
pub fn frames_to_ms(frames: Frames, rate: u32) -> u64 {
    if rate == 0 {
        return 0;
    }
    // 先乘 1000 再除，避免先除后乘把精度丢在整数里。
    frames.saturating_mul(1000) / rate as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seconds_round_trip() {
        let rate = 48_000;
        for frames in [0, 1, 479, 48_000, 123_456_789] {
            let seconds = frames_to_seconds(frames, rate);
            assert_eq!(seconds_to_frames(seconds, rate), frames);
        }
    }

    #[test]
    fn negative_and_infinite_are_clamped_to_zero() {
        assert_eq!(seconds_to_frames(-1.0, 48_000), 0);
        assert_eq!(seconds_to_frames(f64::NAN, 48_000), 0);
        assert_eq!(seconds_to_frames(f64::INFINITY, 48_000), 0);
    }

    #[test]
    fn a_second_is_the_sample_rate() {
        assert_eq!(seconds_to_frames(1.0, 44_100), 44_100);
        assert_eq!(frames_to_seconds(48_000, 48_000), 1.0);
        assert_eq!(frames_to_ms(24_000, 48_000), 500);
    }

    #[test]
    fn zero_rate_does_not_divide() {
        assert_eq!(seconds_to_frames(1.0, 0), 0);
        assert_eq!(frames_to_seconds(100, 0), 0.0);
        assert_eq!(frames_to_ms(100, 0), 0);
    }

    #[test]
    fn ms_does_not_overflow_on_huge_projects() {
        // 10 小时的 192k 工程，乘 1000 后仍在 u64 范围内。
        let frames = 192_000u64 * 3600 * 10;
        assert_eq!(frames_to_ms(frames, 192_000), 36_000_000);
    }
}
