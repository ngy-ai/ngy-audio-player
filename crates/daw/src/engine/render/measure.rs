//! 归一化增益测量：空跑一遍混音，量峰值或积分响度。

use std::sync::atomic::AtomicBool;

use ngy_audio_engine::loudness::Meter;

use super::options::Normalize;
use super::writer::render_into;
use crate::project::Project;
use crate::time::Frames;

/// 空跑一遍混音，按 `mode` 量出该乘的增益。整段是静音时原样输出，
/// 别去乘一个无穷大。`ceiling` 是真峰上限（dBTP），撞到就压低增益。
pub(in crate::engine) fn measure_gain(
    project: &Project,
    start: Frames,
    total: Frames,
    mode: Normalize,
    ceiling: Option<f32>,
    cancel: &AtomicBool,
    progress: impl Fn(f32),
) -> anyhow::Result<f32> {
    match mode {
        Normalize::Off => Ok(1.0),
        Normalize::Peak { target_db } => {
            let mut peak = 0.0f32;
            render_into(
                &mut |block| {
                    for sample in block {
                        peak = peak.max(sample.abs());
                    }
                    Ok(())
                },
                project,
                start,
                total,
                1.0,
                None,
                cancel,
                progress,
            )?;
            let gain = gain_from_levels(peak_db(peak), target_db);
            // 峰值模式量的是样本峰值，拿它当真峰的保守上界。
            Ok(apply_ceiling(gain, peak_db(peak), ceiling))
        }
        Normalize::Loudness { target_lufs } => {
            let mut meter = Meter::new(project.sample_rate);
            render_into(
                &mut |block| {
                    // 混音器给的都是整帧的立体声交错样本，两两成对喂给响度表。
                    for frame in block.chunks_exact(2) {
                        meter.push(frame[0], frame[1]);
                    }
                    Ok(())
                },
                project,
                start,
                total,
                1.0,
                None,
                cancel,
                progress,
            )?;
            let reading = meter.reading();
            let gain = gain_from_levels(reading.integrated, target_lufs);
            Ok(apply_ceiling(gain, reading.true_peak, ceiling))
        }
    }
}

/// 响度归一化会把整体抬高，可能顺带把真峰顶过 0 dBTP。测量那一遍的 `Meter`
/// 已经算过真峰了，直接把增益按超出的分贝数压回来，不必再混一遍。
fn apply_ceiling(gain: f32, measured_true_peak_db: f32, ceiling: Option<f32>) -> f32 {
    let Some(ceiling) = ceiling else {
        return gain;
    };
    if gain <= 0.0 || !measured_true_peak_db.is_finite() {
        return gain;
    }
    let projected = measured_true_peak_db + 20.0 * gain.log10();
    if projected <= ceiling {
        return gain;
    }
    (gain * 10f32.powf((ceiling - projected) / 20.0)).clamp(0.0, 64.0)
}

fn peak_db(peak: f32) -> f32 {
    if peak <= 0.0 {
        // 静音：让它落进下面同一个分支，别去取 0 的对数。
        f32::NEG_INFINITY
    } else {
        20.0 * peak.log10()
    }
}

/// 目标值减实测值，换成增益倍数。实测无效（静音）就原样输出。
fn gain_from_levels(measured: f32, target: f32) -> f32 {
    if !measured.is_finite() {
        return 1.0;
    }
    10f32
        .powf((target.clamp(-60.0, 0.0) - measured) / 20.0)
        .clamp(0.0, 64.0)
}
