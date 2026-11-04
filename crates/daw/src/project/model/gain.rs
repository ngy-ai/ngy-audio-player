//! 增益与声像的换算。dB 只在界面与工程文件的边界出现，混音一律用线性系数。

/// 增益的合法范围，导入与界面都按这个夹取。
pub const MIN_GAIN_DB: f32 = -60.0;
pub const MAX_GAIN_DB: f32 = 24.0;

pub fn db_to_factor(db: f32) -> f32 {
    10f32.powf(db.clamp(MIN_GAIN_DB, MAX_GAIN_DB) / 20.0)
}

/// 推子增益：推到底（≤ [`MIN_GAIN_DB`]）视为 -∞，也就是没有信号。
///
/// 直接 `db_to_factor` 在 -60 dB 还剩 0.001，听着是「很轻」而不是「没有」。
/// 调音台的推子到底就是 -∞，这里按后者处理；片段增益、效果增益不受影响，
/// 那些量按 dB 精确换算。
pub fn fader_factor(db: f32) -> f32 {
    if db <= MIN_GAIN_DB {
        return 0.0;
    }
    db_to_factor(db)
}

/// 立体声平衡。返回 `(左, 右)`。
///
/// 用平衡而不是等功率声像：音频轨本身已经是立体声，居中时应该原样通过，
/// 等功率会让「没动过声像」的轨平白低 3 dB。
pub fn balance_gains(pan: f32) -> (f32, f32) {
    let pan = pan.clamp(-1.0, 1.0);
    let left = if pan > 0.0 { 1.0 - pan } else { 1.0 };
    let right = if pan < 0.0 { 1.0 + pan } else { 1.0 };
    (left, right)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_db_is_unity_gain() {
        assert!((db_to_factor(0.0) - 1.0).abs() < 1e-6);
        assert!(db_to_factor(-6.0) < 1.0);
        assert!(db_to_factor(6.0) > 1.0);
    }

    #[test]
    fn balance_centre_passes_both_channels() {
        assert_eq!(balance_gains(0.0), (1.0, 1.0));
        assert_eq!(balance_gains(-1.0), (1.0, 0.0));
        assert_eq!(balance_gains(1.0), (0.0, 1.0));
        let (left, right) = balance_gains(0.5);
        assert!((left - 0.5).abs() < 1e-6);
        assert_eq!(right, 1.0);
    }
}
