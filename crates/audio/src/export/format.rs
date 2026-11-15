//! 导出格式与位深：界面下拉框、ffmpeg 参数、能不能用，都从这儿取。
//!
//! 单独成文件是因为这张表同时被界面、`encode` 的流式编码器和导出本体用到，
//! 混在导出流程里谁都得往下翻两百行。

use crate::decode::ffmpeg;

use super::CHANNELS;

/// WAV 导出的位深。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BitDepth {
    #[default]
    Bits16,
    /// 母带常用：16 bit 的量化底噪在安静段听得出来。
    Bits24,
}

impl BitDepth {
    pub const ALL: [Self; 2] = [Self::Bits16, Self::Bits24];

    pub fn bits(self) -> u16 {
        match self {
            Self::Bits16 => 16,
            Self::Bits24 => 24,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Bits16 => "16 bit",
            Self::Bits24 => "24 bit",
        }
    }

    /// 一帧（2 声道）占的字节数。
    pub fn frame_bytes(self) -> u64 {
        (CHANNELS as u64) * u64::from(self.bits()) / 8
    }
}

/// 可选的编码码率（kbps）。只对按码率编码的格式（AAC / Opus）有意义。
pub const BITRATES: [u16; 3] = [128, 192, 256];

/// 默认码率。192 kbps 在 AAC / Opus 上都是「听不出明显损失」的常用档。
pub const DEFAULT_BITRATE: u16 = 192;

/// 导出目标格式。
///
/// WAV 由本程序直接写；其余格式交给系统 ffmpeg 编码——自己实现 FLAC / MP3
/// 编码器是另一个量级的工程，而 ffmpeg 已经是本项目的可选依赖。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExportFormat {
    #[default]
    Wav,
    Flac,
    Mp3,
    Ogg,
    Aac,
    Opus,
}

impl ExportFormat {
    pub const ALL: [Self; 6] = [
        Self::Wav,
        Self::Flac,
        Self::Mp3,
        Self::Ogg,
        Self::Aac,
        Self::Opus,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Wav => "WAV",
            Self::Flac => "FLAC",
            Self::Mp3 => "MP3",
            Self::Ogg => "OGG",
            Self::Aac => "AAC",
            Self::Opus => "OPUS",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Wav => "wav",
            Self::Flac => "flac",
            Self::Mp3 => "mp3",
            Self::Ogg => "ogg",
            Self::Aac => "aac",
            Self::Opus => "opus",
        }
    }

    /// 需要的 ffmpeg 编码器。WAV 不需要外部编码器。
    pub fn encoder(self) -> Option<&'static str> {
        match self {
            Self::Wav => None,
            Self::Flac => Some("flac"),
            Self::Mp3 => Some("libmp3lame"),
            Self::Ogg => Some("libvorbis"),
            Self::Aac => Some("aac"),
            Self::Opus => Some("libopus"),
        }
    }

    /// 这个格式是不是靠码率（而不是质量档 / 无损）决定体积。
    ///
    /// MP3 也在这里：播客预设要明确的 192 kbps，VBR 质量档给不出这个保证。
    pub fn uses_bitrate(self) -> bool {
        matches!(self, Self::Mp3 | Self::Aac | Self::Opus)
    }

    /// 这台机器现在能不能导出这个格式。
    pub fn available(self) -> bool {
        match self.encoder() {
            None => true,
            Some(encoder) => ffmpeg::available() && ffmpeg::has_encoder(encoder),
        }
    }

    /// 交给 ffmpeg 的编码参数。`encode` 模块的流式编码器也用它，保持两边一致。
    ///
    /// `bitrate_kbps` 只在 [`Self::uses_bitrate`] 的格式上生效，其余格式忽略它。
    pub(crate) fn codec_args(self, bitrate_kbps: u16) -> Vec<String> {
        let mut args: Vec<String> = match self {
            Self::Wav => Vec::new(),
            Self::Flac => ["-c:a", "flac", "-compression_level", "5"]
                .map(str::to_string)
                .to_vec(),
            Self::Mp3 => ["-c:a", "libmp3lame"].map(str::to_string).to_vec(),
            // Ogg 的页头带一个随机 bitstream 序列号，同一份输入编两次字节就不同了。
            // `bitexact` 让它用固定值，导出才能复现（同一工程两次导出结果一致）。
            Self::Ogg => ["-c:a", "libvorbis", "-q:a", "6", "-fflags", "+bitexact"]
                .map(str::to_string)
                .to_vec(),
            Self::Aac => vec!["-c:a".into(), "aac".into()],
            Self::Opus => vec!["-c:a".into(), "libopus".into()],
        };
        if self.uses_bitrate() {
            // 设置文件是可以手改的，别让一个离谱的数字变成 ffmpeg 的报错。
            args.push("-b:a".into());
            args.push(format!("{}k", bitrate_kbps.clamp(64, 512)));
        }
        args
    }
}
