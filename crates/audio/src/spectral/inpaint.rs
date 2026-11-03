//! 蒙版区域的插值重建：幅度从四周补，相位按瞬时频率外推。
//!
//! 只做「衰减」不算修复 —— 把一块抠成静音，抠出来的洞照样听得见。真正要做的
//! 是估计出这块**本来应该是什么**：
//!
//! * 幅度：先沿时间在两个最近的干净帧之间插值（咳嗽、鼠标点击这种短洞，底下
//!   的持续音就该这么接上）；整条 bin 都被涂掉时（一段长鸣笛），改沿频率从相邻
//!   bin 借。
//! * 相位：用边界处测到的相位增量按帧外推。相位是听感上的「这个频率还在不在」，
//!   直接把两边帧的相位抄过来，会让重建段听起来像被门限切过。
//!
//! 两个方向都是插值而不是「复制旁边」，所以修复结果里的电平变化是连续的，
//! 不会出现一块补丁似的色块。

use std::f32::consts::{PI, TAU};

/// 低于这个覆盖度就当没涂，省掉一次三角函数。
const EPSILON: f32 = 0.002;
/// 幅度下限（-120 dBFS），避免 log(0) 与重建出静音的除法。
const FLOOR_DB: f32 = -120.0;

/// 按覆盖度把蒙版区域重建进 `re` / `im`（长度都是 `frames * bins`）。
pub(crate) fn reconstruct(
    re: &mut [f32],
    im: &mut [f32],
    frames: usize,
    bins: usize,
    coverage: &[f32],
) {
    if frames == 0 || bins == 0 {
        return;
    }
    let dirty: Vec<bool> = coverage.iter().map(|value| *value > EPSILON).collect();
    if !dirty.iter().any(|value| *value) {
        return;
    }

    let original_re = re.to_vec();
    let original_im = im.to_vec();
    let db_at = |index: usize| {
        20.0 * (original_re[index].hypot(original_im[index]))
            .max(1e-6)
            .log10()
    };

    let magnitude = estimate_magnitudes(&db_at, &dirty, frames, bins);
    let phase = estimate_phases(&original_re, &original_im, &dirty, frames, bins);

    for index in 0..frames * bins {
        let weight = coverage[index];
        if weight <= EPSILON {
            continue;
        }
        let db = magnitude[index].max(FLOOR_DB);
        let amplitude = 10f32.powf(db / 20.0);
        let angle = phase[index];
        let target_re = amplitude * angle.cos();
        let target_im = amplitude * angle.sin();
        // 羽化边按复数插值：幅度和相位一起过渡，边界不会有相位跳变。
        re[index] = original_re[index] * (1.0 - weight) + target_re * weight;
        im[index] = original_im[index] * (1.0 - weight) + target_im * weight;
    }
}

/// 衰减 / 静音：只按覆盖度压幅度，相位保持原样。
///
/// 这是频谱修复里最保守的一种处理，适合「宁可听不见也不要听错」的场合
/// （比如一段无法重建的持续噪音）。
pub(crate) fn attenuate(re: &mut [f32], im: &mut [f32], coverage: &[f32], attenuation_db: f32) {
    let gain = 10f32.powf(attenuation_db.clamp(-120.0, 0.0) / 20.0);
    for index in 0..re.len().min(coverage.len()) {
        let weight = coverage[index];
        if weight <= EPSILON {
            continue;
        }
        // 覆盖度 1 → 完全按 gain 压；羽化边只压一部分。
        let factor = 1.0 - weight * (1.0 - gain);
        re[index] *= factor;
        im[index] *= factor;
    }
}

/// 每个单元格的目标幅度（dB）。
fn estimate_magnitudes(
    db_at: &impl Fn(usize) -> f32,
    dirty: &[bool],
    frames: usize,
    bins: usize,
) -> Vec<f32> {
    let mut target = vec![f32::NAN; frames * bins];

    // 1. 沿时间插值。
    for bin in 0..bins {
        let mut frame = 0;
        while frame < frames {
            let index = frame * bins + bin;
            if !dirty[index] {
                frame += 1;
                continue;
            }
            let start = frame;
            while frame < frames && dirty[frame * bins + bin] {
                frame += 1;
            }
            let end = frame;

            let left = start.checked_sub(1);
            let right = (end < frames).then_some(end);
            let left_db = left.map(|at| db_at(at * bins + bin));
            let right_db = right.map(|at| db_at(at * bins + bin));

            for at in start..end {
                let db = match (left, left_db, right, right_db) {
                    (Some(left), Some(left_db), Some(right), Some(right_db)) => {
                        let span = (right - left) as f32;
                        let offset = (at - left) as f32;
                        left_db + (right_db - left_db) * (offset / span)
                    }
                    (Some(_), Some(left_db), _, _) => left_db,
                    (_, _, Some(_), Some(right_db)) => right_db,
                    // 这条 bin 在整个区域里都被涂掉了：留给频率方向。
                    _ => continue,
                };
                target[at * bins + bin] = db;
            }
        }
    }

    // 2. 沿频率插值：整条 bin 都被涂掉时，从相邻 bin 借电平。
    let mut row = vec![f32::NAN; bins];
    for frame in 0..frames {
        let mut any = false;
        for (bin, slot) in row.iter_mut().enumerate() {
            let index = frame * bins + bin;
            if dirty[index] {
                *slot = target[index];
                any |= target[index].is_nan();
            } else {
                *slot = db_at(index);
            }
        }
        if !any {
            continue;
        }
        fill_line(&mut row);
        for (bin, value) in row.iter().enumerate() {
            let index = frame * bins + bin;
            if dirty[index] && target[index].is_nan() {
                target[index] = *value;
            }
        }
    }

    for value in target.iter_mut() {
        if value.is_nan() {
            *value = FLOOR_DB;
        }
    }
    target
}

/// 每个单元格的目标相位（弧度）。
fn estimate_phases(re: &[f32], im: &[f32], dirty: &[bool], frames: usize, bins: usize) -> Vec<f32> {
    let phase: Vec<f32> = (0..frames * bins)
        .map(|index| im[index].atan2(re[index]))
        .collect();
    let mut target = vec![f32::NAN; frames * bins];

    // 1. 沿时间按测到的相位增量外推。
    for bin in 0..bins {
        let mut frame = 0;
        while frame < frames {
            let index = frame * bins + bin;
            if !dirty[index] {
                frame += 1;
                continue;
            }
            let start = frame;
            while frame < frames && dirty[frame * bins + bin] {
                frame += 1;
            }
            let end = frame;

            if let Some(left) = start.checked_sub(1) {
                let advance = if left > 0 {
                    wrap(phase[left * bins + bin] - phase[(left - 1) * bins + bin])
                } else {
                    0.0
                };
                for at in start..end {
                    target[at * bins + bin] =
                        phase[left * bins + bin] + (at - left) as f32 * advance;
                }
            } else if end < frames {
                let advance = if end + 1 < frames && !dirty[(end + 1) * bins + bin] {
                    wrap(phase[end * bins + bin] - phase[(end + 1) * bins + bin])
                } else {
                    0.0
                };
                for at in start..end {
                    target[at * bins + bin] = phase[end * bins + bin] - (end - at) as f32 * advance;
                }
            }
        }
    }

    // 2. 整条 bin 都没时间锚点的，抄同一帧里最近的已知相位。
    //    相位不能插值：跨过 ±π 的线性插值会绕远路，听起来是「噗」的一声。
    for frame in 0..frames {
        let base = frame * bins;
        let mut nearest = f32::NAN;
        for bin in 0..bins {
            let index = base + bin;
            if dirty[index] {
                if target[index].is_nan() {
                    target[index] = nearest;
                }
            } else {
                nearest = phase[index];
            }
        }
        nearest = f32::NAN;
        for bin in (0..bins).rev() {
            let index = base + bin;
            if dirty[index] {
                if target[index].is_nan() {
                    target[index] = nearest;
                }
            } else {
                nearest = phase[index];
            }
        }
        for bin in 0..bins {
            let index = base + bin;
            if target[index].is_nan() {
                target[index] = 0.0;
            }
        }
    }

    target
}

/// 一行里的 NaN 用两侧最近的有效值线性插值补上。
fn fill_line(row: &mut [f32]) {
    let mut index = 0;
    while index < row.len() {
        if !row[index].is_nan() {
            index += 1;
            continue;
        }
        let start = index;
        while index < row.len() && row[index].is_nan() {
            index += 1;
        }
        let end = index;
        let left = start.checked_sub(1).map(|at| row[at]);
        let right = (end < row.len()).then(|| row[end]);
        let span = (end - start + 1) as f32;
        for (offset, slot) in row[start..end].iter_mut().enumerate() {
            *slot = match (left, right) {
                (Some(left), Some(right)) => left + (right - left) * ((offset + 1) as f32 / span),
                (Some(left), None) => left,
                (None, Some(right)) => right,
                (None, None) => f32::NAN,
            };
        }
    }
}

/// 把相位差折进 (-π, π]，即「绕过一圈的最短路径」。
fn wrap(value: f32) -> f32 {
    let turns = (value / TAU).round();
    let wrapped = value - turns * TAU;
    if wrapped > PI {
        wrapped - TAU
    } else if wrapped < -PI {
        wrapped + TAU
    } else {
        wrapped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapping_takes_the_short_way_round() {
        assert!((wrap(0.1) - 0.1).abs() < 1e-6);
        assert!((wrap(TAU - 0.1) + 0.1).abs() < 1e-5);
        assert!((wrap(-TAU + 0.1) - 0.1).abs() < 1e-5);
    }

    #[test]
    fn a_full_bin_gap_borrows_from_neighbouring_bins() {
        let frames = 5;
        let bins = 5;
        let mut re = vec![0f32; frames * bins];
        let mut im = vec![0f32; frames * bins];
        // 左右邻居有电平，中间整条 bin 被涂掉。
        for frame in 0..frames {
            re[frame * bins + 1] = 0.5;
            re[frame * bins + 3] = 0.5;
        }
        let mut coverage = vec![0f32; frames * bins];
        for frame in 0..frames {
            coverage[frame * bins + 2] = 1.0;
        }

        reconstruct(&mut re, &mut im, frames, bins, &coverage);
        for frame in 0..frames {
            let amplitude = re[frame * bins + 2].hypot(im[frame * bins + 2]);
            assert!(
                (amplitude - 0.5).abs() < 0.05,
                "第 {frame} 帧的补值应落在两侧之间：{amplitude}"
            );
        }
    }

    #[test]
    fn a_short_hole_is_interpolated_in_time() {
        let frames = 5;
        let bins = 3;
        let mut re = vec![0f32; frames * bins];
        let mut im = vec![0f32; frames * bins];
        // 第 2 个 bin：两端 0.25 与 1.0，中间两帧被涂掉。
        for (frame, value) in [(0, 0.25f32), (1, 0.25), (4, 1.0)] {
            re[frame * bins + 2] = value;
        }
        let mut coverage = vec![0f32; frames * bins];
        coverage[2 * bins + 2] = 1.0;
        coverage[3 * bins + 2] = 1.0;

        reconstruct(&mut re, &mut im, frames, bins, &coverage);
        let middle = re[3 * bins + 2].hypot(im[3 * bins + 2]);
        // 0.25 与 1.0 之间（dB 域插值），不该是 0，也不该直接抄某一端。
        assert!(middle > 0.3 && middle < 0.95, "插值结果 {middle}");
    }

    #[test]
    fn attenuation_respects_coverage() {
        let mut re = vec![1.0f32; 3];
        let mut im = vec![0.0f32; 3];
        attenuate(&mut re, &mut im, &[0.0, 0.5, 1.0], -60.0);
        assert!((re[0] - 1.0).abs() < 1e-6);
        assert!(re[1] > 0.4 && re[1] < 0.6);
        assert!(re[2] < 0.01);
    }
}
