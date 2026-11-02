//! BWF / iXML 元数据读取。
//!
//! 广播素材（`bext`）和现场录音（`iXML`）把制作信息写在 WAV 的附加块里，
//! 普通标签库不会读。播放器至少应该把这些信息显示出来——尤其是 `bext`
//! 的时间参考，它决定了这一条录音在整段素材里的绝对时间。
//!
//! 只读 WAV；其它容器直接返回 `None`，不报错。

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

/// 单个附加块的大小上限。超过就不读：正常 `ixml` 是几 KB，
/// 真遇到几百 MB 的块说明文件坏了，没必要把它读进内存。
const MAX_CHUNK: u64 = 8 * 1024 * 1024;

/// WAV 里读出来的制作元数据。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BroadcastMeta {
    /// `bext` 的 description。
    pub description: Option<String>,
    /// `bext` 的 originator（录制设备 / 作者）。
    pub originator: Option<String>,
    /// `bext` 的时间参考，单位是采样点。要配合采样率换算成秒。
    pub time_reference: Option<u64>,
    /// `iXML` 原文。可能很长，界面只取摘要。
    pub ixml: Option<String>,
}

impl BroadcastMeta {
    pub fn is_empty(&self) -> bool {
        self.description.is_none()
            && self.originator.is_none()
            && self.time_reference.is_none()
            && self.ixml.is_none()
    }

    /// 时间参考换算成秒（需要采样率）。
    pub fn time_reference_seconds(&self, rate: u32) -> Option<f64> {
        let frames = self.time_reference?;
        (rate > 0).then(|| frames as f64 / rate as f64)
    }
}

/// 读一个文件里的广播元数据。非 RIFF/WAVE 返回 `None`。
pub fn read(path: impl AsRef<Path>) -> Option<BroadcastMeta> {
    let file = File::open(path.as_ref()).ok()?;
    let mut reader = BufReader::new(file);

    let mut header = [0u8; 12];
    reader.read_exact(&mut header).ok()?;
    if &header[0..4] != b"RIFF" || &header[8..12] != b"WAVE" {
        return None;
    }

    let mut meta = BroadcastMeta::default();
    loop {
        let mut chunk = [0u8; 8];
        if reader.read_exact(&mut chunk).is_err() {
            break;
        }
        let id = &chunk[0..4];
        let size = u32::from_le_bytes(chunk[4..8].try_into().ok()?) as u64;
        let padded = size + (size & 1);

        if size > MAX_CHUNK {
            reader.seek(SeekFrom::Current(padded as i64)).ok()?;
            continue;
        }

        match id {
            b"bext" => {
                let mut data = vec![0u8; size as usize];
                reader.read_exact(&mut data).ok()?;
                parse_bext(&data, &mut meta);
            }
            b"iXML" => {
                let mut data = vec![0u8; size as usize];
                reader.read_exact(&mut data).ok()?;
                let text = String::from_utf8_lossy(&data);
                let text = text.trim_matches(|c: char| c == '\0' || c.is_whitespace());
                if !text.is_empty() {
                    meta.ixml = Some(text.to_string());
                }
            }
            _ => {
                reader.seek(SeekFrom::Current(padded as i64)).ok()?;
                continue;
            }
        }
        // 奇数字节后面有一字节填充，读过之后要一起跳掉。
        if size & 1 == 1 {
            reader.seek(SeekFrom::Current(1)).ok()?;
        }
    }

    (!meta.is_empty()).then_some(meta)
}

/// `bext` 的固定布局：
/// description[256] originator[32] originator_reference[32] date[10] time[8]
/// time_reference_low u32 time_reference_high u32 …
fn parse_bext(data: &[u8], meta: &mut BroadcastMeta) {
    meta.description = read_field(data, 0, 256);
    meta.originator = read_field(data, 256, 32);
    if data.len() >= 346 {
        let low = u32::from_le_bytes(data[338..342].try_into().unwrap_or([0; 4]));
        let high = u32::from_le_bytes(data[342..346].try_into().unwrap_or([0; 4]));
        let frames = (high as u64) << 32 | low as u64;
        if frames > 0 {
            meta.time_reference = Some(frames);
        }
    }
}

/// 定长字段：截掉结尾的 0 与空白。
fn read_field(data: &[u8], offset: usize, len: usize) -> Option<String> {
    let slice = data.get(offset..offset + len)?;
    let text = String::from_utf8_lossy(slice);
    let text = text.trim_matches(|c: char| c == '\0' || c.is_whitespace());
    (!text.is_empty()).then(|| text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// 造一个只含所需块的最小 WAV，写到临时目录。
    fn tiny_wav(name: &str, chunks: &[(&[u8; 4], Vec<u8>)]) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("ngy-bext-{}-{name}.wav", std::process::id()));
        let mut body = Vec::new();
        for (id, data) in chunks {
            body.extend_from_slice(*id);
            body.extend_from_slice(&(data.len() as u32).to_le_bytes());
            body.extend_from_slice(data);
            if data.len() % 2 == 1 {
                body.push(0);
            }
        }
        let mut file = File::create(&path).unwrap();
        file.write_all(b"RIFF").unwrap();
        file.write_all(&(body.len() as u32 + 4).to_le_bytes())
            .unwrap();
        file.write_all(b"WAVE").unwrap();
        file.write_all(&body).unwrap();
        path
    }

    fn bext(description: &str, originator: &str, time_reference: u64) -> Vec<u8> {
        let mut data = vec![0u8; 602];
        let desc = description.as_bytes();
        data[..desc.len()].copy_from_slice(desc);
        let orig = originator.as_bytes();
        data[256..256 + orig.len()].copy_from_slice(orig);
        let low = (time_reference & 0xFFFF_FFFF) as u32;
        let high = (time_reference >> 32) as u32;
        data[338..342].copy_from_slice(&low.to_le_bytes());
        data[342..346].copy_from_slice(&high.to_le_bytes());
        data
    }

    #[test]
    fn reads_bext_fields() {
        let path = tiny_wav(
            "bext",
            &[(b"bext", bext("现场录音 A", "Sound Devices", 96_000))],
        );
        let meta = read(&path).unwrap();
        assert_eq!(meta.description.as_deref(), Some("现场录音 A"));
        assert_eq!(meta.originator.as_deref(), Some("Sound Devices"));
        assert_eq!(meta.time_reference, Some(96_000));
        assert_eq!(meta.time_reference_seconds(48_000), Some(2.0));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn reads_ixml_text() {
        let xml = b"<BWFXML><PROJECT>Demo</PROJECT></BWFXML>".to_vec();
        let path = tiny_wav("ixml", &[(b"iXML", xml)]);
        let meta = read(&path).unwrap();
        assert!(meta.ixml.unwrap().contains("<PROJECT>Demo</PROJECT>"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn non_riff_file_is_ignored() {
        let path = std::env::temp_dir().join(format!("ngy-bext-{}.txt", std::process::id()));
        std::fs::write(&path, b"not a wav at all").unwrap();
        assert!(read(&path).is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn empty_metadata_is_dropped() {
        let path = tiny_wav("empty", &[(b"data", vec![0u8; 8])]);
        assert!(read(&path).is_none());
        let _ = std::fs::remove_file(&path);
    }
}
