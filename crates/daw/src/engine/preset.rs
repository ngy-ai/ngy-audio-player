//! 导出预设：把已有的导出选项打包成「一键出某种交付」。
//!
//! 预设**不新增 DSP**，只是给 [`RenderOptions`] 填一组值；它也不碰 [`Project`]，
//! 所以在菜单里怎么切都不会改动工程本身。
//!
//! 自定义预设只存设置文件里的几个离散值；序列化和读写设置放在 app 层，
//! 这里只提供纯函数 `encode` / `decode`，方便单测覆盖手改坏掉的设置文件。

use ngy_audio_engine::export::{BitDepth, ExportFormat};

use super::render::{Dither, Normalize, RenderOptions};

/// 一个可保存的自定义预设。格式由保存框决定，所以这里不存 `ExportFormat`。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CustomPreset {
    pub normalize: Normalize,
    pub depth: BitDepth,
    pub dither: Dither,
    pub bitrate_kbps: u16,
    /// `None` 表示沿用工程采样率。
    pub output_rate: Option<u32>,
    /// `None` 表示不限制真峰。
    pub true_peak_ceiling_db: Option<f32>,
}

impl Default for CustomPreset {
    fn default() -> Self {
        Self {
            normalize: Normalize::Off,
            depth: BitDepth::Bits16,
            dither: Dither::Auto,
            bitrate_kbps: 192,
            output_rate: None,
            true_peak_ceiling_db: None,
        }
    }
}

impl CustomPreset {
    pub fn encode(self) -> String {
        let mode = match self.normalize {
            Normalize::Off => "off".to_string(),
            Normalize::Peak { target_db } => format!("peak:{target_db}"),
            Normalize::Loudness { target_lufs } => format!("loud:{target_lufs}"),
        };
        let depth = match self.depth {
            BitDepth::Bits16 => "16",
            BitDepth::Bits24 => "24",
        };
        let dither = match self.dither {
            Dither::Auto => "auto",
            Dither::Off => "off",
            Dither::Always => "always",
        };
        let rate = self.output_rate.unwrap_or(0);
        let ceiling = self
            .true_peak_ceiling_db
            .map(|value| value.to_string())
            .unwrap_or_else(|| "none".into());
        format!(
            "n={mode}|d={depth}|x={dither}|b={}|r={rate}|t={ceiling}",
            self.bitrate_kbps
        )
    }

    /// 认不出来的字段直接判整份无效：宁可退回默认，也不要拿半个预设去导出。
    pub fn decode(text: &str) -> Option<Self> {
        let mut preset = Self::default();
        let mut seen = 0;
        for field in text.split('|') {
            let (key, value) = field.split_once('=')?;
            match key {
                "n" => {
                    let mut parts = value.split(':');
                    preset.normalize = match parts.next()? {
                        "off" => Normalize::Off,
                        "peak" => Normalize::Peak {
                            target_db: parts.next()?.parse().ok()?,
                        },
                        "loud" => Normalize::Loudness {
                            target_lufs: parts.next()?.parse().ok()?,
                        },
                        _ => return None,
                    };
                }
                "d" => {
                    preset.depth = match value {
                        "16" => BitDepth::Bits16,
                        "24" => BitDepth::Bits24,
                        _ => return None,
                    };
                }
                "x" => {
                    preset.dither = match value {
                        "auto" => Dither::Auto,
                        "off" => Dither::Off,
                        "always" => Dither::Always,
                        _ => return None,
                    };
                }
                "b" => preset.bitrate_kbps = value.parse().ok()?,
                "r" => {
                    let rate: u32 = value.parse().ok()?;
                    preset.output_rate = (rate > 0).then_some(rate);
                }
                "t" => {
                    preset.true_peak_ceiling_db = match value {
                        "none" => None,
                        other => Some(other.parse().ok()?),
                    };
                }
                _ => return None,
            }
            seen += 1;
        }
        (seen == 6).then_some(preset)
    }
}

/// 导出预设。`None` 是「手动」，完全沿用界面上的选项。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum RenderPreset {
    #[default]
    Manual,
    Streaming,
    Podcast,
    Cd,
    Custom(CustomPreset),
}

impl RenderPreset {
    pub const ALL: [Self; 4] = [Self::Manual, Self::Streaming, Self::Podcast, Self::Cd];

    pub fn next(self) -> Self {
        match self {
            Self::Manual => Self::Streaming,
            Self::Streaming => Self::Podcast,
            Self::Podcast => Self::Cd,
            Self::Cd | Self::Custom(_) => Self::Manual,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Manual => "手动",
            Self::Streaming => "流媒体（-14 LUFS / AAC 256）",
            Self::Podcast => "播客（-16 LUFS / MP3 192）",
            Self::Cd => "CD（-9 dBFS / 44.1 kHz / 16 bit）",
            Self::Custom(_) => "自定义",
        }
    }

    pub fn custom(self) -> Option<CustomPreset> {
        match self {
            Self::Custom(preset) => Some(preset),
            _ => None,
        }
    }

    /// 把预设盖到一组选项上。`stems` 是「导出成几份」而不是交付规格，保持原样。
    pub fn apply(self, options: RenderOptions) -> RenderOptions {
        let mut result = match self {
            Self::Manual => options,
            Self::Streaming => RenderOptions {
                format: ExportFormat::Aac,
                normalize: Normalize::Loudness { target_lufs: -14.0 },
                bitrate_kbps: 256,
                true_peak_ceiling_db: Some(-1.0),
                ..options
            },
            Self::Podcast => RenderOptions {
                format: ExportFormat::Mp3,
                normalize: Normalize::Loudness { target_lufs: -16.0 },
                bitrate_kbps: 192,
                true_peak_ceiling_db: Some(-1.0),
                ..options
            },
            Self::Cd => RenderOptions {
                format: ExportFormat::Wav,
                normalize: Normalize::Peak { target_db: -9.0 },
                depth: BitDepth::Bits16,
                dither: Dither::Always,
                output_rate: Some(44_100),
                true_peak_ceiling_db: None,
                ..options
            },
            Self::Custom(preset) => RenderOptions {
                normalize: preset.normalize,
                depth: preset.depth,
                dither: preset.dither,
                bitrate_kbps: preset.bitrate_kbps,
                output_rate: preset.output_rate,
                true_peak_ceiling_db: preset.true_peak_ceiling_db,
                ..options
            },
        };
        // 响度 / 峰值归一化要空跑一遍混音，进度条本来就要分两段；这里没有额外开销。
        result.stems = options.stems;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaming_and_podcast_target_different_loudness() {
        let base = RenderOptions::default();
        let streaming = RenderPreset::Streaming.apply(base);
        assert_eq!(streaming.format, ExportFormat::Aac);
        assert_eq!(
            streaming.normalize,
            Normalize::Loudness { target_lufs: -14.0 }
        );
        assert_eq!(streaming.bitrate_kbps, 256);

        let podcast = RenderPreset::Podcast.apply(base);
        assert_eq!(podcast.format, ExportFormat::Mp3);
        assert_eq!(
            podcast.normalize,
            Normalize::Loudness { target_lufs: -16.0 }
        );
        assert_eq!(podcast.bitrate_kbps, 192);
    }

    #[test]
    fn cd_preset_asks_for_44100_and_dither() {
        let applied = RenderPreset::Cd.apply(RenderOptions::default());
        assert_eq!(applied.format, ExportFormat::Wav);
        assert_eq!(applied.depth, BitDepth::Bits16);
        assert_eq!(applied.dither, Dither::Always);
        assert_eq!(applied.output_rate, Some(44_100));
    }

    #[test]
    fn manual_keeps_the_options_untouched() {
        let base = RenderOptions {
            bitrate_kbps: 128,
            ..Default::default()
        };
        assert_eq!(RenderPreset::Manual.apply(base), base);
    }

    #[test]
    fn custom_preset_round_trips_through_settings_text() {
        let preset = CustomPreset {
            normalize: Normalize::Loudness { target_lufs: -16.0 },
            depth: BitDepth::Bits24,
            dither: Dither::Always,
            bitrate_kbps: 256,
            output_rate: Some(44_100),
            true_peak_ceiling_db: Some(-1.0),
        };
        assert_eq!(CustomPreset::decode(&preset.encode()), Some(preset));
    }

    #[test]
    fn broken_settings_text_falls_back_to_none() {
        assert_eq!(CustomPreset::decode("n=off"), None);
        assert_eq!(
            CustomPreset::decode("n=weird|d=16|x=auto|b=192|r=0|t=none"),
            None
        );
    }
}
