//! 导出选项的设置读写：归一化方式与 WAV 位深。
//!
//! 只存模式名，具体的目标电平是固定的一套——把它也存进设置文件，
//! 用户改坏一个数字就会得到「响度 -3 LUFS」这种离谱结果。

use ngy_audio_engine::export::{BITRATES, BitDepth, DEFAULT_BITRATE};
use ngy_daw::engine::{CustomPreset, Dither, Normalize, RenderPreset};

use super::super::settings::read_setting;

/// 归一化方式轮换：关闭 → 峰值 → 响度 → 关闭。
pub(in crate::ui::player_view) fn next_normalize(mode: Normalize) -> Normalize {
    match mode {
        Normalize::Off => Normalize::Peak { target_db: -1.0 },
        Normalize::Peak { .. } => Normalize::Loudness { target_lufs: -14.0 },
        Normalize::Loudness { .. } => Normalize::Off,
    }
}

/// 菜单项的文字：直接把当前状态写在标题里，省得再点开才知道现在是什么。
pub(in crate::ui::player_view) fn normalize_menu_label(mode: Normalize) -> &'static str {
    match mode {
        Normalize::Off => "导出归一化：关闭",
        Normalize::Peak { .. } => "导出归一化：峰值 -1 dBFS",
        Normalize::Loudness { .. } => "导出归一化：响度 -14 LUFS",
    }
}

/// 设置文件里的值。
pub(in crate::ui::player_view) fn normalize_setting(mode: Normalize) -> &'static str {
    match mode {
        Normalize::Off => "off",
        Normalize::Peak { .. } => "peak",
        Normalize::Loudness { .. } => "loudness",
    }
}

/// 启动时读回上次选的归一化方式。认不出来的值退回关闭。
pub(in crate::ui::player_view) fn saved_normalize() -> Normalize {
    match read_setting("daw.export.normalize").as_deref() {
        Some("peak") => Normalize::Peak { target_db: -1.0 },
        Some("loudness") => Normalize::Loudness { target_lufs: -14.0 },
        _ => Normalize::Off,
    }
}

/// 位深轮换：16 bit ↔ 24 bit。只对 WAV 有意义。
pub(in crate::ui::player_view) fn next_depth(depth: BitDepth) -> BitDepth {
    match depth {
        BitDepth::Bits16 => BitDepth::Bits24,
        BitDepth::Bits24 => BitDepth::Bits16,
    }
}

pub(in crate::ui::player_view) fn depth_menu_label(depth: BitDepth) -> &'static str {
    match depth {
        BitDepth::Bits16 => "导出位深（WAV）：16 bit",
        BitDepth::Bits24 => "导出位深（WAV）：24 bit",
    }
}

/// 设置文件里的值。
pub(in crate::ui::player_view) fn depth_setting(depth: BitDepth) -> &'static str {
    match depth {
        BitDepth::Bits16 => "16",
        BitDepth::Bits24 => "24",
    }
}

/// 启动时读回上次选的位深。认不出来的值退回 16 bit。
pub(in crate::ui::player_view) fn saved_depth() -> BitDepth {
    match read_setting("daw.export.depth").as_deref() {
        Some("24") => BitDepth::Bits24,
        _ => BitDepth::Bits16,
    }
}

/// 码率轮换：128 → 192 → 256 → 128。
pub(in crate::ui::player_view) fn next_bitrate(bitrate: u16) -> u16 {
    let index = BITRATES
        .iter()
        .position(|value| *value == bitrate)
        .unwrap_or(1);
    BITRATES[(index + 1) % BITRATES.len()]
}

/// 码率只对按码率编码的格式有意义，标题里写明，省得以为它对 WAV 也生效。
pub(in crate::ui::player_view) fn bitrate_menu_label(bitrate: u16) -> String {
    format!("导出码率（AAC / Opus）：{bitrate} kbps")
}

/// 设置文件里的值。
pub(in crate::ui::player_view) fn bitrate_setting(bitrate: u16) -> &'static str {
    match bitrate {
        128 => "128",
        256 => "256",
        _ => "192",
    }
}

/// 启动时读回上次选的码率。认不出来的值退回默认。
pub(in crate::ui::player_view) fn saved_bitrate() -> u16 {
    match read_setting("daw.export.bitrate").as_deref() {
        Some("128") => 128,
        Some("256") => 256,
        _ => DEFAULT_BITRATE,
    }
}

/// 抖动档位轮换：自动 → 始终开 → 关闭。
pub(in crate::ui::player_view) fn next_dither(dither: Dither) -> Dither {
    dither.next()
}

/// 菜单标题里直接写当前档位，省得点开才知道。
pub(in crate::ui::player_view) fn dither_menu_label(dither: Dither) -> String {
    format!("导出抖动：{}", dither.label())
}

/// 设置文件里的值。
pub(in crate::ui::player_view) fn dither_setting(dither: Dither) -> &'static str {
    match dither {
        Dither::Auto => "auto",
        Dither::Off => "off",
        Dither::Always => "always",
    }
}

/// 启动时读回上次选的抖动档位。认不出来的值退回「自动」。
pub(in crate::ui::player_view) fn saved_dither() -> Dither {
    match read_setting("daw.export.dither").as_deref() {
        Some("off") => Dither::Off,
        Some("always") => Dither::Always,
        _ => Dither::Auto,
    }
}

/// 导出预设轮换：手动 → 流媒体 → 播客 → CD → 手动。
pub(in crate::ui::player_view) fn next_preset(preset: RenderPreset) -> RenderPreset {
    preset.next()
}

pub(in crate::ui::player_view) fn preset_menu_label(preset: RenderPreset) -> String {
    format!("导出预设：{}", preset.label())
}

/// 设置文件里的值。自定义预设把整组选项编码成一个字符串。
pub(in crate::ui::player_view) fn preset_setting(preset: RenderPreset) -> String {
    match preset {
        RenderPreset::Manual => "manual".into(),
        RenderPreset::Streaming => "streaming".into(),
        RenderPreset::Podcast => "podcast".into(),
        RenderPreset::Cd => "cd".into(),
        RenderPreset::Custom(custom) => format!("custom:{}", custom.encode()),
    }
}

/// 启动时读回上次选的预设。认不出来或自定义内容坏掉，一律退回手动。
pub(in crate::ui::player_view) fn saved_preset() -> RenderPreset {
    match read_setting("daw.export.preset").as_deref() {
        Some("streaming") => RenderPreset::Streaming,
        Some("podcast") => RenderPreset::Podcast,
        Some("cd") => RenderPreset::Cd,
        Some(text) => text
            .strip_prefix("custom:")
            .and_then(CustomPreset::decode)
            .map(RenderPreset::Custom)
            .unwrap_or_default(),
        None => RenderPreset::Manual,
    }
}

/// 分段导出要不要带上第一个标记之前的头部。默认不带：
/// 那段通常是空白、试音或倒数，单独出一个文件反而要再删。
pub(in crate::ui::player_view) fn saved_segment_head() -> bool {
    read_setting("daw.export.segment-head").as_deref() == Some("1")
}

pub(in crate::ui::player_view) fn segment_head_setting(on: bool) -> &'static str {
    if on { "1" } else { "0" }
}

pub(in crate::ui::player_view) fn segment_head_menu_label(on: bool) -> &'static str {
    if on {
        "分段导出：包含头部"
    } else {
        "分段导出：不含头部"
    }
}

/// 分轨导出开关。默认关：一次写多个文件是少数场景，
/// 留在上次的状态就好，别让用户点一次导出突然多出一堆文件。
pub(in crate::ui::player_view) fn saved_stems() -> bool {
    read_setting("daw.export.stems").as_deref() == Some("1")
}

pub(in crate::ui::player_view) fn stems_setting(on: bool) -> &'static str {
    if on { "1" } else { "0" }
}

pub(in crate::ui::player_view) fn stems_menu_label(on: bool) -> &'static str {
    if on {
        "分轨导出：开启（每轨一个文件）"
    } else {
        "分轨导出：关闭"
    }
}

/// 分轨要不要连带下游总线与主链。默认不连带：
/// 各轨干净地导出来，用户才能自己决定怎么叠、怎么加总线效果。
pub(in crate::ui::player_view) fn saved_stem_bus() -> bool {
    read_setting("daw.export.stem-bus").as_deref() == Some("1")
}

pub(in crate::ui::player_view) fn stem_bus_setting(on: bool) -> &'static str {
    if on { "1" } else { "0" }
}

pub(in crate::ui::player_view) fn stem_bus_menu_label(on: bool) -> &'static str {
    if on {
        "分轨口径：含总线与主链"
    } else {
        "分轨口径：推子后、发送前、不含总线"
    }
}
