//! 软件监听：录音时把输入按监听增益叠到输出上。
//!
//! 硬件直接监听（声卡内部零延迟回放）我们控制不了，也不做设备控制；
//! 这里只做软件这一路。软件监听必然晚于真实声音——输入设备缓冲 + 一个混音块，
//! 界面要如实标注延迟，不要假装零延迟。

use crate::project::{MAX_MONITOR_DB, MIN_GAIN_DB, Project};

/// 哪条轨在监听、以及它的线性增益。
///
/// 输入只有一路，所以只认第一条打开监听的音频轨：同时开两条也不会听到两遍。
pub(super) fn gain(project: &Project) -> Option<f32> {
    let track = project
        .tracks
        .iter()
        .find(|track| track.monitor && !track.is_bus())?;
    // 上限写死在 0 dB：软件监听串回麦克风就会啸叫，给再多余地只是让它更容易叫。
    let db = track.monitor_db.clamp(MIN_GAIN_DB, MAX_MONITOR_DB);
    // 拉到下限就是静音。返回 `None` 而不是 -60 dB 的系数：闭麦要真的一个样本都不叠，
    // 否则用户以为关了，耳机里还有一层几乎听不见的底噪。
    if db <= MIN_GAIN_DB {
        return None;
    }
    Some(10f32.powf(db / 20.0))
}

/// 把监听信号叠进输出块，并把结果夹回 ±1。
///
/// 输出块已经过主总线的限幅器，监听是在限幅之后才进来的：叠完必须自己夹一次，
/// 否则监听自己就能把设备推出量程。
pub(super) fn mix_into(block: &mut [f32], monitor: &[f32]) {
    for (out, heard) in block.iter_mut().zip(monitor) {
        *out = (*out + *heard).clamp(-1.0, 1.0);
    }
}

#[cfg(test)]
mod tests;
