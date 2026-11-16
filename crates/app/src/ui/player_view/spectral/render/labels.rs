//! 刻度与读数的格式化：时间步长、频率、秒数。
//!
//! 只有格式化，没有布局：工具条、状态行、时间刻度都调同一份，免得三个地方
//! 各自写一套「1.24 kHz / 0:12.3」而对不上。

/// 刻度间隔：挑一个「整数感」的步长，别出现 0.37 秒一格。
pub(crate) fn tick_step(target: f64) -> f64 {
    const STEPS: [f64; 14] = [
        0.01, 0.02, 0.05, 0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0,
    ];
    STEPS
        .into_iter()
        .find(|step| *step >= target)
        .unwrap_or(300.0)
}

/// 频率 → `83 Hz` / `1.24 kHz`。
pub(crate) fn frequency(hz: f32) -> String {
    if hz >= 1_000.0 {
        format!("{:.2} kHz", hz / 1_000.0)
    } else {
        format!("{hz:.0} Hz")
    }
}

/// 秒 → `m:ss.s`。
pub(crate) fn clock(seconds: f64) -> String {
    let seconds = seconds.max(0.0);
    let minutes = (seconds / 60.0).floor() as u64;
    format!("{minutes}:{:04.1}", seconds - minutes as f64 * 60.0)
}
