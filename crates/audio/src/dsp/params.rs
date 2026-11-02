//! 效果链参数。
//!
//! 写入方是 UI 线程，读取方是音频回调：全是原子量，回调里不加锁。
//! 每改一个参数就把 `version` 加一，回调据此决定要不要重算滤波器系数——
//! 没必要每块都算 10 个双二阶的系数。

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

/// EQ 段数。界面上是一排竖直推子。
pub const EQ_BANDS: usize = 10;

/// 10 段的中心频率。取整频点，和常见调音台的标注一致。
pub const EQ_FREQUENCIES: [f32; EQ_BANDS] = [
    31.0, 62.0, 125.0, 250.0, 500.0, 1_000.0, 2_000.0, 4_000.0, 8_000.0, 16_000.0,
];

/// EQ 每段的增益范围（dB）。
pub const EQ_RANGE_DB: f32 = 12.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompressorSettings {
    /// 压缩器是否参与处理。默认关：只开 EQ 时不该顺手压一遍。
    pub enabled: bool,
    /// 起控电平（dBFS）。
    pub threshold_db: f32,
    /// 压缩比，1.0 表示不压缩。
    pub ratio: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
    /// 补偿增益（dB）。
    pub makeup_db: f32,
    /// 限幅模式：压缩比视为无穷大、攻击时间压到极短。
    pub limiter: bool,
}

impl Default for CompressorSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            threshold_db: -18.0,
            ratio: 2.0,
            attack_ms: 10.0,
            release_ms: 120.0,
            makeup_db: 0.0,
            limiter: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GateSettings {
    /// 噪声门是否参与处理。
    pub enabled: bool,
    /// 门限（dBFS）：低于它开始衰减。
    pub threshold_db: f32,
    /// 关闭时的衰减量（dB）。0 等于不衰减。
    pub range_db: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
}

impl Default for GateSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            threshold_db: -60.0,
            range_db: 12.0,
            attack_ms: 5.0,
            release_ms: 150.0,
        }
    }
}

/// 一次读出的参数快照。`Copy`：回调里直接搬，不分配。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FxSettings {
    pub enabled: bool,
    pub eq: [f32; EQ_BANDS],
    pub compressor: CompressorSettings,
    pub gate: GateSettings,
    /// 输出成单声道（左右取平均）。
    pub mono: bool,
}

impl Default for FxSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            eq: [0.0; EQ_BANDS],
            compressor: CompressorSettings::default(),
            gate: GateSettings::default(),
            mono: false,
        }
    }
}

/// 共享参数块。
pub struct FxParams {
    enabled: AtomicBool,
    version: AtomicU64,
    eq: [AtomicU32; EQ_BANDS],
    comp_enabled: AtomicBool,
    comp_threshold: AtomicU32,
    comp_ratio: AtomicU32,
    comp_attack: AtomicU32,
    comp_release: AtomicU32,
    comp_makeup: AtomicU32,
    limiter: AtomicBool,
    gate_enabled: AtomicBool,
    gate_threshold: AtomicU32,
    gate_range: AtomicU32,
    gate_attack: AtomicU32,
    gate_release: AtomicU32,
    mono: AtomicBool,
}

impl Default for FxParams {
    fn default() -> Self {
        Self::new()
    }
}

impl FxParams {
    pub fn new() -> Self {
        let compressor = CompressorSettings::default();
        let gate = GateSettings::default();
        Self {
            enabled: AtomicBool::new(false),
            version: AtomicU64::new(0),
            eq: std::array::from_fn(|_| AtomicU32::new(0.0f32.to_bits())),
            comp_enabled: AtomicBool::new(compressor.enabled),
            comp_threshold: AtomicU32::new(compressor.threshold_db.to_bits()),
            comp_ratio: AtomicU32::new(compressor.ratio.to_bits()),
            comp_attack: AtomicU32::new(compressor.attack_ms.to_bits()),
            comp_release: AtomicU32::new(compressor.release_ms.to_bits()),
            comp_makeup: AtomicU32::new(compressor.makeup_db.to_bits()),
            limiter: AtomicBool::new(compressor.limiter),
            gate_enabled: AtomicBool::new(gate.enabled),
            gate_threshold: AtomicU32::new(gate.threshold_db.to_bits()),
            gate_range: AtomicU32::new(gate.range_db.to_bits()),
            gate_attack: AtomicU32::new(gate.attack_ms.to_bits()),
            gate_release: AtomicU32::new(gate.release_ms.to_bits()),
            mono: AtomicBool::new(false),
        }
    }

    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Relaxed)
    }

    fn bump(&self) {
        self.version.fetch_add(1, Ordering::Relaxed);
    }

    /// 当前参数快照。回调每块最多读一次。
    pub fn settings(&self) -> FxSettings {
        let mut eq = [0.0f32; EQ_BANDS];
        for (slot, value) in eq.iter_mut().zip(self.eq.iter()) {
            *slot = f32::from_bits(value.load(Ordering::Relaxed));
        }
        FxSettings {
            enabled: self.enabled.load(Ordering::Relaxed),
            eq,
            compressor: CompressorSettings {
                enabled: self.comp_enabled.load(Ordering::Relaxed),
                threshold_db: f32::from_bits(self.comp_threshold.load(Ordering::Relaxed)),
                ratio: f32::from_bits(self.comp_ratio.load(Ordering::Relaxed)),
                attack_ms: f32::from_bits(self.comp_attack.load(Ordering::Relaxed)),
                release_ms: f32::from_bits(self.comp_release.load(Ordering::Relaxed)),
                makeup_db: f32::from_bits(self.comp_makeup.load(Ordering::Relaxed)),
                limiter: self.limiter.load(Ordering::Relaxed),
            },
            gate: GateSettings {
                enabled: self.gate_enabled.load(Ordering::Relaxed),
                threshold_db: f32::from_bits(self.gate_threshold.load(Ordering::Relaxed)),
                range_db: f32::from_bits(self.gate_range.load(Ordering::Relaxed)),
                attack_ms: f32::from_bits(self.gate_attack.load(Ordering::Relaxed)),
                release_ms: f32::from_bits(self.gate_release.load(Ordering::Relaxed)),
            },
            mono: self.mono.load(Ordering::Relaxed),
        }
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
        self.bump();
    }

    pub fn set_eq_gain(&self, band: usize, gain_db: f32) {
        if let Some(slot) = self.eq.get(band) {
            slot.store(
                gain_db.clamp(-EQ_RANGE_DB, EQ_RANGE_DB).to_bits(),
                Ordering::Relaxed,
            );
            self.bump();
        }
    }

    pub fn set_compressor_enabled(&self, enabled: bool) {
        self.comp_enabled.store(enabled, Ordering::Relaxed);
        self.bump();
    }

    pub fn set_gate_enabled(&self, enabled: bool) {
        self.gate_enabled.store(enabled, Ordering::Relaxed);
        self.bump();
    }

    pub fn set_compressor_threshold(&self, db: f32) {
        self.comp_threshold
            .store(db.clamp(-60.0, 0.0).to_bits(), Ordering::Relaxed);
        self.bump();
    }

    pub fn set_compressor_ratio(&self, ratio: f32) {
        self.comp_ratio
            .store(ratio.clamp(1.0, 20.0).to_bits(), Ordering::Relaxed);
        self.bump();
    }

    pub fn set_compressor_makeup(&self, db: f32) {
        self.comp_makeup
            .store(db.clamp(0.0, 24.0).to_bits(), Ordering::Relaxed);
        self.bump();
    }

    pub fn set_limiter(&self, limiter: bool) {
        self.limiter.store(limiter, Ordering::Relaxed);
        self.bump();
    }

    pub fn set_gate_threshold(&self, db: f32) {
        self.gate_threshold
            .store(db.clamp(-80.0, 0.0).to_bits(), Ordering::Relaxed);
        self.bump();
    }

    pub fn set_gate_range(&self, db: f32) {
        self.gate_range
            .store(db.clamp(0.0, 60.0).to_bits(), Ordering::Relaxed);
        self.bump();
    }

    pub fn set_mono(&self, mono: bool) {
        self.mono.store(mono, Ordering::Relaxed);
        self.bump();
    }

    /// 参数是不是都被重置了（默认值 + 关闭）。界面据此显示「未启用」。
    pub fn is_default(&self) -> bool {
        let settings = self.settings();
        !settings.enabled
            && settings.eq.iter().all(|gain| *gain == 0.0)
            && settings.compressor == CompressorSettings::default()
            && settings.gate == GateSettings::default()
            && !settings.mono
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_bumps_on_every_change() {
        let params = FxParams::new();
        let before = params.version();
        params.set_enabled(true);
        params.set_eq_gain(0, 3.0);
        params.set_mono(true);
        assert!(params.version() > before + 2);
    }

    #[test]
    fn values_are_clamped() {
        let params = FxParams::new();
        params.set_eq_gain(0, 100.0);
        assert_eq!(params.settings().eq[0], EQ_RANGE_DB);
        params.set_compressor_ratio(0.1);
        assert_eq!(params.settings().compressor.ratio, 1.0);
        params.set_gate_range(-5.0);
        assert_eq!(params.settings().gate.range_db, 0.0);
    }

    #[test]
    fn unknown_band_is_ignored() {
        let params = FxParams::new();
        params.set_eq_gain(EQ_BANDS + 3, 6.0);
        assert!(params.is_default());
    }
}
