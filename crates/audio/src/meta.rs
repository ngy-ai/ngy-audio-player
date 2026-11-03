//! 曲目元数据：标题、艺人、专辑、时长、参数，以及内嵌封面。
//!
//! 一律走 lofty：它覆盖 mp3/flac/m4a/ogg/opus/wav/aiff/wv/ape 的标签与封面，
//! 而且读不了标签时**不影响播放**——所以这里所有失败都降级成 `None` / 文件名。

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::broadcast::{self, BroadcastMeta};
use crate::format;

/// 内嵌封面（原始字节，交给 UI 去解码）。
#[derive(Clone)]
pub struct CoverArt {
    pub bytes: Vec<u8>,
    pub mime: String,
}

impl std::fmt::Debug for CoverArt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "CoverArt({} bytes, {})", self.bytes.len(), self.mime)
    }
}

/// 曲目在整轨文件里的时间窗（CUE 分轨）。
///
/// 引擎与解码器对外看到的时间轴始终是「窗口内的 0..len」：分轨的进度条从 0
/// 开始、总时长是这一首的长度，而不是整轨的长度。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimeWindow {
    /// 在文件里的起点。
    pub start: Duration,
    /// 在文件里的终点。
    pub end: Duration,
}

impl TimeWindow {
    pub fn len(&self) -> Duration {
        self.end.saturating_sub(self.start)
    }

    pub fn is_empty(&self) -> bool {
        self.len().is_zero()
    }
}

/// 一首曲子的全部展示信息。
#[derive(Clone, Debug)]
pub struct TrackMeta {
    pub path: PathBuf,
    /// 有值表示这一条是从整轨里切出来的分轨。
    pub window: Option<TimeWindow>,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: Option<Duration>,
    /// 文件修改时间。列表按时间排序用；文件已被删或没权限读时是 `None`。
    pub modified: Option<SystemTime>,
    pub sample_rate: Option<u32>,
    pub channels: Option<u16>,
    pub bit_depth: Option<u8>,
    pub bitrate_kbps: Option<u32>,
    /// 显示用格式名（`FLAC` / `MPEG Audio` …）。
    pub format: String,
    pub cover: Option<CoverArt>,
    /// ReplayGain 曲目增益（dB）。没有标签时为 `None`。
    pub replay_gain_db: Option<f32>,
    /// ReplayGain 曲目峰值（线性幅度），用来避免增益把素材推过 0 dBFS。
    pub replay_peak: Option<f32>,
    /// BWF / iXML 里的制作信息（只有 WAV 可能有）。
    pub broadcast: Option<BroadcastMeta>,
}

impl TrackMeta {
    /// 只从路径构造（标签还没读出来时的占位）。
    ///
    /// 顺手把「艺人 - 标题」文件名拆开：列表在标签读出来之前就能显示得像样，
    /// 而不是一屏 `01 - 某某 - 某某.flac`。
    pub fn placeholder(path: &Path) -> Self {
        let stem = file_stem(path);
        let (artist, title) = match split_artist_title(&stem) {
            Some((artist, title)) => (artist, title),
            None => (String::new(), stem),
        };
        Self {
            path: path.to_path_buf(),
            window: None,
            title,
            artist,
            album: String::new(),
            duration: None,
            modified: modified_time(path),
            sample_rate: None,
            channels: None,
            bit_depth: None,
            bitrate_kbps: None,
            format: format::label_for(path),
            cover: None,
            replay_gain_db: None,
            replay_peak: None,
            broadcast: None,
        }
    }

    /// 占位曲目 + 时间窗：从磁盘恢复列表时用，不读标签。
    pub fn placeholder_window(path: &Path, window: TimeWindow) -> Self {
        let mut meta = Self::placeholder(path);
        meta.window = Some(window);
        meta.duration = Some(window.len());
        meta
    }

    /// 读标签，然后把这条曲目钉在整轨的某一段时间上。
    ///
    /// 时长必须换成窗口长度：整轨的时长写进进度条会让分轨「一打开就播完了」。
    pub fn probe_window(path: &Path, window: TimeWindow) -> Self {
        let mut meta = Self::probe(path);
        meta.window = Some(window);
        meta.duration = Some(window.len());
        meta
    }

    /// 整轨里的一首分轨。文件级标签先读，再用 CUE 里写的标题 / 艺人覆盖：
    /// 整轨文件的标签描述的是整张碟，CUE 里的才是「这首是谁唱的」。
    pub fn from_cue(
        path: &Path,
        window: TimeWindow,
        title: Option<&str>,
        artist: Option<&str>,
    ) -> Self {
        let mut meta = Self::probe_window(path, window);
        if let Some(title) = title.map(str::trim).filter(|title| !title.is_empty()) {
            meta.title = title.to_string();
        }
        if let Some(artist) = artist.map(str::trim).filter(|artist| !artist.is_empty()) {
            meta.artist = artist.to_string();
        }
        meta
    }

    /// 读标签与音频参数。任何一步失败都只是少一点信息，不视为错误。
    pub fn probe(path: &Path) -> Self {
        let mut meta = Self::placeholder(path);
        // BWF / iXML 不在标签里，得自己翻 WAV 的附加块；非 WAV 会立刻返回 None。
        // 放在标签读取之前：即便标签库认不出这个文件，制作信息也该显示出来。
        meta.broadcast = broadcast::read(path);

        let Ok(tagged) = lofty::read_from_path(path) else {
            return meta;
        };

        use lofty::file::{AudioFile as _, TaggedFileExt as _};
        let props = tagged.properties();
        if props.duration() > Duration::ZERO {
            meta.duration = Some(props.duration());
        }
        meta.sample_rate = props.sample_rate();
        meta.channels = props.channels().map(u16::from);
        meta.bit_depth = props.bit_depth();
        meta.bitrate_kbps = props.audio_bitrate().or_else(|| props.overall_bitrate());

        // 有些容器（典型是 WMA / ASF）lofty 拿不到时长，界面上会显示成「—」。
        // 这时问一次 ffprobe：它在后台线程里跑，几十毫秒的进程启动不影响交互。
        if meta.duration.is_none() {
            meta.duration = ffprobe_duration(path);
        }

        if let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) {
            use lofty::tag::Accessor as _;
            if let Some(title) = tag.title().filter(|t| !t.trim().is_empty()) {
                meta.title = title.trim().to_string();
            }
            if let Some(artist) = tag.artist().filter(|t| !t.trim().is_empty()) {
                meta.artist = artist.trim().to_string();
            }
            if let Some(album) = tag.album().filter(|t| !t.trim().is_empty()) {
                meta.album = album.trim().to_string();
            }
            // ReplayGain：曲目级标签优先，没有就退到专辑级。两种都只影响音量，
            // 缺了照常播。
            use lofty::tag::ItemKey;
            meta.replay_gain_db = tag
                .get_string(&ItemKey::ReplayGainTrackGain)
                .or_else(|| tag.get_string(&ItemKey::ReplayGainAlbumGain))
                .and_then(parse_gain_db);
            meta.replay_peak = tag
                .get_string(&ItemKey::ReplayGainTrackPeak)
                .or_else(|| tag.get_string(&ItemKey::ReplayGainAlbumPeak))
                .and_then(parse_peak);

            if let Some(picture) = tag.pictures().first()
                && !picture.data().is_empty()
            {
                meta.cover = Some(CoverArt {
                    bytes: picture.data().to_vec(),
                    mime: picture
                        .mime_type()
                        .map(|mime| mime.as_str().to_string())
                        .unwrap_or_else(|| "image/jpeg".into()),
                });
            }
        }

        meta
    }

    /// ReplayGain 应该乘上去的线性增益。
    ///
    /// 给了峰值就顺手防削波：把增益压到 `1 / peak`，宁可小一点也不要把素材推爆。
    /// 没有标签时返回 `None`，调用方按 1.0 处理。
    pub fn replay_gain_factor(&self) -> Option<f32> {
        let db = self.replay_gain_db?;
        let mut factor = 10f32.powf(db / 20.0);
        if let Some(peak) = self.replay_peak.filter(|peak| *peak > 0.0) {
            factor = factor.min(1.0 / peak);
        }
        // 8 倍（约 +18 dB）以上没有实际意义，标签写错了也不该炸音箱。
        Some(factor.clamp(0.0, 8.0))
    }

    /// 一行显示用：`艺人 — 标题`；没有艺人时只有标题。
    pub fn display_title(&self) -> String {
        if self.artist.is_empty() {
            self.title.clone()
        } else {
            format!("{} — {}", self.artist, self.title)
        }
    }

    /// 副标题：`FLAC · 44.1 kHz · 16 bit · 1000 kbps`，缺的项自动跳过。
    pub fn spec_line(&self) -> String {
        let mut parts = vec![self.format.clone()];
        if let Some(rate) = self.sample_rate {
            parts.push(format!("{:.1} kHz", rate as f32 / 1000.0));
        }
        if let Some(depth) = self.bit_depth {
            parts.push(format!("{depth} bit"));
        }
        if let Some(kbps) = self.bitrate_kbps {
            parts.push(format!("{kbps} kbps"));
        }
        parts.join(" · ")
    }
}

/// 文件的修改时间。只 stat 一次，读不到就当作没有，不视为错误。
fn modified_time(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}

/// 用 ffprobe 读时长（秒）。失败就返回 `None`，不影响播放。
fn ffprobe_duration(path: &Path) -> Option<Duration> {
    let probe = crate::decode::ffmpeg::ffprobe_path()?;
    let output = crate::decode::ffmpeg::command(probe)
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=nw=1:nk=1",
        ])
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let seconds: f64 = text.trim().parse().ok()?;
    (seconds.is_finite() && seconds > 0.0).then(|| Duration::from_secs_f64(seconds))
}

/// `-6.32 dB` → -6.32。标签里也常见 `-6.32`、`-6.32dB` 这几种写法。
fn parse_gain_db(text: &str) -> Option<f32> {
    let number = text
        .trim()
        .trim_end_matches(|c: char| c.is_ascii_alphabetic() || c.is_whitespace());
    number.parse::<f32>().ok().filter(|value| value.is_finite())
}

/// `0.987` → 0.987。少数写入器会把单位也塞进来，所以只取第一段。
fn parse_peak(text: &str) -> Option<f32> {
    let number = text.split_whitespace().next()?;
    number.parse::<f32>().ok().filter(|value| *value > 0.0)
}

fn file_stem(path: &Path) -> String {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| "未知曲目".into())
}

/// 从 `艺人 - 标题` / `艺人 – 标题` 里拆出两段；拆不出就返回 `None`。
fn split_artist_title(stem: &str) -> Option<(String, String)> {
    for sep in [" - ", " – ", " — ", "_-_"] {
        if let Some((artist, title)) = stem.split_once(sep) {
            let (artist, title) = (artist.trim(), title.trim());
            if !artist.is_empty() && !title.is_empty() {
                return Some((artist.to_string(), title.to_string()));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_artist_from_stem() {
        assert_eq!(
            split_artist_title("Radiohead - Creep"),
            Some(("Radiohead".into(), "Creep".into()))
        );
        assert_eq!(split_artist_title("没有分隔符"), None);
    }

    #[test]
    fn replay_gain_tag_forms_are_all_read() {
        assert_eq!(parse_gain_db("-6.32 dB"), Some(-6.32));
        assert_eq!(parse_gain_db("+3.00 dB"), Some(3.0));
        assert_eq!(parse_gain_db("-6.32dB"), Some(-6.32));
        assert_eq!(parse_gain_db("不是数字"), None);
        assert_eq!(parse_peak("0.987"), Some(0.987));
        assert_eq!(parse_peak("0.987 dB"), Some(0.987));
    }

    #[test]
    fn replay_gain_is_capped_to_avoid_clipping() {
        let mut meta = TrackMeta::placeholder(Path::new("/music/a.flac"));
        meta.replay_gain_db = Some(6.0);
        let factor = meta.replay_gain_factor().unwrap();
        assert!(
            (factor - 1.9953).abs() < 0.001,
            "+6 dB 应约等于 2 倍：{factor}"
        );

        // +12 dB 本来是 4 倍，峰值 0.5 只允许 2 倍：取小的一边，别推过 0 dBFS。
        meta.replay_gain_db = Some(12.0);
        meta.replay_peak = Some(0.5);
        assert_eq!(meta.replay_gain_factor(), Some(2.0));

        meta.replay_gain_db = None;
        assert_eq!(meta.replay_gain_factor(), None);
    }

    #[test]
    fn placeholder_uses_stem_when_no_tag() {
        let meta = TrackMeta::placeholder(Path::new("/music/Bonobo - Kerala.flac"));
        assert_eq!(meta.artist, "Bonobo");
        assert_eq!(meta.title, "Kerala");
        assert_eq!(meta.format, "FLAC");
    }

    #[test]
    fn placeholder_reads_modified_time_when_file_exists() {
        let dir = std::env::temp_dir().join(format!("ngy-meta-mtime-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("probe.wav");
        std::fs::write(&path, b"RIFF").unwrap();

        assert!(
            TrackMeta::placeholder(&path).modified.is_some(),
            "文件存在时应当读到修改时间"
        );
        assert!(
            TrackMeta::placeholder(&dir.join("missing.wav"))
                .modified
                .is_none(),
            "文件不存在时只是没有时间，不该报错"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
