//! 频谱网格：时间 / 频率坐标的唯一换算处。
//!
//! 分析、蒙版、重建三处必须落在同一张网格上，否则「第 300 帧」在每处指的东西
//! 都不一样，涂上去的笔刷和听到的修复就会错位。所以换算公式只写在这里。

/// 一次频谱编辑的窗参数。
///
/// `hop` 是 `fft` 的 1/4：Hann 窗在这个重叠率下窗平方和恒定，分析与合成
/// 各加一次窗以后仍然能完全重建。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpectralConfig {
    pub fft: usize,
    pub hop: usize,
}

impl SpectralConfig {
    /// 1 s 的时间分辨率 11.6 ms、频率分辨率 23.4 Hz（44.1 kHz 素材）。
    pub const STANDARD: Self = Self {
        fft: 2048,
        hop: 512,
    };
    /// 听得更细、涂得更准，但分析慢一倍、内存多一倍。
    pub const FINE: Self = Self {
        fft: 4096,
        hop: 1024,
    };
    /// 长曲子看全局用，时间分辨率只有 23 ms。
    pub const COARSE: Self = Self {
        fft: 1024,
        hop: 256,
    };

    pub const ALL: [Self; 3] = [Self::COARSE, Self::STANDARD, Self::FINE];

    pub fn label(self) -> &'static str {
        match self.fft {
            1024 => "标准 1024",
            4096 => "精细 4096",
            _ => "推荐 2048",
        }
    }

    pub fn hint(self, rate: u32) -> String {
        let rate = rate.max(1) as f32;
        format!(
            "{:.0} ms / {:.0} Hz",
            self.hop as f32 * 1000.0 / rate,
            rate / self.fft as f32
        )
    }
}

impl Default for SpectralConfig {
    fn default() -> Self {
        Self::STANDARD
    }
}

/// 一条曲目的频谱坐标。
///
/// 帧 `m` 的中心落在样本 `m * hop` 上（以曲目时间窗内第 0 个样本为原点），
/// 窗口覆盖 `[m*hop - fft/2, m*hop + fft/2)`。中心定在整 hop 上，是为了让
/// 「帧 → 秒」是干净的乘法，界面画刻度时不用再补偏移。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grid {
    pub rate: u32,
    pub fft: usize,
    pub hop: usize,
    pub frames: usize,
}

impl Grid {
    pub fn new(rate: u32, config: SpectralConfig, frames: usize) -> Self {
        Self {
            rate: rate.max(1),
            fft: config.fft.max(64),
            hop: config.hop.max(1),
            frames,
        }
    }

    pub fn bins(&self) -> usize {
        self.fft / 2 + 1
    }

    pub fn nyquist(&self) -> f32 {
        self.rate as f32 / 2.0
    }

    pub fn hop_seconds(&self) -> f64 {
        self.hop as f64 / self.rate as f64
    }

    /// 秒 → 连续帧号（可以带小数，涂笔刷时用）。
    pub fn frame_at(&self, seconds: f64) -> f32 {
        (seconds / self.hop_seconds()) as f32
    }

    pub fn time_of(&self, frame: f32) -> f64 {
        frame as f64 * self.hop_seconds()
    }

    pub fn hz_of(&self, bin: f32) -> f32 {
        bin * self.rate as f32 / self.fft as f32
    }

    pub fn bin_at(&self, hz: f32) -> f32 {
        hz * self.fft as f32 / self.rate as f32
    }

    /// 网格覆盖的时长。最后一帧是半截的，不参与时长计算。
    pub fn duration(&self) -> f64 {
        self.frames as f64 * self.hop_seconds()
    }

    pub fn clamp_frame(&self, frame: f32) -> f32 {
        frame.clamp(0.0, (self.frames.saturating_sub(1)) as f32)
    }

    pub fn clamp_bin(&self, bin: f32) -> f32 {
        bin.clamp(0.0, (self.bins() - 1) as f32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_and_frame_are_inverse() {
        let grid = Grid::new(48_000, SpectralConfig::STANDARD, 1000);
        for seconds in [0.0, 0.5, 3.25, 12.0] {
            let frame = grid.frame_at(seconds);
            assert!((grid.time_of(frame) - seconds).abs() < 1e-6);
        }
    }

    #[test]
    fn frequency_axis_spans_nyquist() {
        let grid = Grid::new(44_100, SpectralConfig::STANDARD, 10);
        assert!((grid.hz_of(grid.bins() as f32 - 1.0) - grid.nyquist()).abs() < 1.0);
        assert!((grid.bin_at(1000.0) - grid.fft as f32 * 1000.0 / 44_100.0).abs() < 1e-3);
    }

    #[test]
    fn clamping_keeps_indices_inside_the_grid() {
        let grid = Grid::new(48_000, SpectralConfig::COARSE, 3);
        assert_eq!(grid.clamp_frame(-5.0), 0.0);
        assert_eq!(grid.clamp_frame(99.0), 2.0);
        assert_eq!(grid.clamp_bin(99_999.0), (grid.bins() - 1) as f32);
    }
}
