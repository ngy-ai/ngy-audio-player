//! 按标记把一条长时间线切成多个文件。
//!
//! 段边界就是相邻标记：第一个标记之前的内容默认是「头部」，勾选包含头部才导出。
//! 段名用标记名，重名自动加序号，免得后一段把前一段覆盖掉。
//!
//! 两种写盘策略按格式自动选：
//!
//! * WAV 先整条混成一份 `f32`，再按帧切片写盘——只解码一遍，长工程快得多，
//!   而且切点天然落在帧边界上，不会左右声道错位。
//! * 压缩格式不能无损切，只能逐段重新编码。归一化增益在整条混音上量一次，
//!   所有段共用，否则每段的音量会各自被拉平。
//!
//! 失败或取消时删掉这一趟可能生成的**所有**文件：留一堆残缺分段比没有更糟。

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::bail;

use ngy_audio_engine::export::{BitDepth, ExportFormat, WavSink};

use super::render::{
    Dither, Normalize, RenderOptions, Take, ensure_encoder, measure_gain, render_into,
    render_with_gain,
};
use super::stems::safe_stem;
use crate::project::Project;
use crate::time::Frames;

/// 一段要导出的区间。`name` 来自起点标记，头部段固定叫「开头」。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    pub start: Frames,
    pub end: Frames,
    pub name: String,
}

/// 分段导出的选项。
#[derive(Clone, Copy, Debug)]
pub struct SegmentOptions {
    pub format: ExportFormat,
    pub depth: BitDepth,
    pub dither: Dither,
    pub bitrate_kbps: u16,
    pub normalize: Normalize,
    /// 是否额外导出第一个标记之前的头部。
    pub include_head: bool,
}

/// 算出这一趟要导哪些段。标记在 0 或工程之外的位置不算切点。
pub fn segment_plan(project: &Project, include_head: bool) -> Vec<Segment> {
    let length = project.length();
    if length == 0 {
        return Vec::new();
    }

    let mut cuts: Vec<(Frames, String)> = project
        .markers
        .iter()
        .filter(|marker| marker.position > 0 && marker.position < length)
        .map(|marker| (marker.position, marker.display_name().to_string()))
        .collect();
    cuts.sort_by_key(|(position, _)| *position);
    cuts.dedup_by_key(|(position, _)| *position);

    // 每段的名字取它**起点**那个标记：最后一截从末标记一直写到工程结尾。
    let mut ends: Vec<Frames> = cuts.iter().map(|(position, _)| *position).collect();
    ends.push(length);

    let mut segments = Vec::with_capacity(ends.len());
    let mut start = 0;
    for (index, end) in ends.iter().enumerate() {
        if index != 0 || include_head {
            let name = if index == 0 {
                "开头".to_string()
            } else {
                cuts[index - 1].1.clone()
            };
            segments.push(Segment {
                start,
                end: *end,
                name,
            });
        }
        start = *end;
    }
    segments
}

/// 段名转文件名，重名自动加 `_2` / `_3`。
pub fn segment_paths(directory: &Path, segments: &[Segment], format: ExportFormat) -> Vec<PathBuf> {
    let mut used: HashSet<String> = HashSet::new();
    segments
        .iter()
        .map(|segment| {
            let base = safe_stem(&segment.name, "段");
            let mut stem = base.clone();
            let mut suffix = 2;
            // Windows 的文件名不区分大小写，去重按小写比较。
            while !used.insert(stem.to_lowercase()) {
                stem = format!("{base}_{suffix}");
                suffix += 1;
            }
            directory.join(format!("{stem}.{}", format.extension()))
        })
        .collect()
}

/// 按标记分段导出，返回实际写出的文件（顺序与段顺序一致）。
///
/// `directory` 是用户在保存框里选的目录；文件名一律由段名生成。
pub fn render_segments(
    project: &Project,
    directory: &Path,
    options: SegmentOptions,
    cancel: &AtomicBool,
    progress: impl Fn(f32),
) -> anyhow::Result<Vec<PathBuf>> {
    let segments = segment_plan(project, options.include_head);
    if segments.is_empty() {
        bail!("工程里没有可导出的分段：先在时间线上打几个标记");
    }
    if options.format != ExportFormat::Wav {
        ensure_encoder(options.format)?;
    }

    let paths = segment_paths(directory, &segments, options.format);
    let mut written: Vec<PathBuf> = Vec::with_capacity(paths.len());
    let result = if options.format == ExportFormat::Wav {
        render_wav_slices(
            project,
            &segments,
            &paths,
            options,
            cancel,
            &progress,
            &mut written,
        )
    } else {
        render_encoded_segments(
            project,
            &segments,
            &paths,
            options,
            cancel,
            &progress,
            &mut written,
        )
    };

    if result.is_err() {
        // 连当前那半截一起删：用户不该在一堆同名文件里挑哪个是完整的。
        for path in &paths {
            let _ = std::fs::remove_file(path);
        }
    } else {
        progress(1.0);
    }
    result?;
    Ok(written)
}

/// WAV：整条混一次 → 按帧切片，只量化一次。
#[allow(clippy::too_many_arguments)]
fn render_wav_slices(
    project: &Project,
    segments: &[Segment],
    paths: &[PathBuf],
    options: SegmentOptions,
    cancel: &AtomicBool,
    progress: &impl Fn(f32),
    written: &mut Vec<PathBuf>,
) -> anyhow::Result<()> {
    let total = project.length();
    // 归一化在整条混音上量一次，所有段共用同一个增益。
    let gain = measure_gain(
        project,
        0,
        total,
        options.normalize,
        None,
        cancel,
        |value| progress(value * 0.1),
    )?;

    let mut samples: Vec<f32> = Vec::with_capacity((total as usize).saturating_mul(2));
    render_into(
        &mut |block: &[f32]| {
            samples.extend_from_slice(block);
            Ok(())
        },
        project,
        0,
        total,
        gain,
        None,
        cancel,
        |value| progress(0.1 + value * 0.7),
    )?;

    let base = 0.8;
    let per = 0.2 / segments.len() as f32;
    for (index, (segment, path)) in segments.iter().zip(paths).enumerate() {
        if cancel.load(Ordering::Relaxed) {
            bail!("已取消");
        }
        // 2 声道交错：帧号 ×2 就是样本下标，切点必然落在帧边界上。
        let from = (segment.start as usize * 2).min(samples.len());
        let to = (segment.end as usize * 2).min(samples.len()).max(from);
        let mut sink = WavSink::create(path.clone(), project.sample_rate, options.depth)?
            .with_dither(options.dither.enabled_for(options.depth));
        sink.write(&samples[from..to])?;
        sink.finish()?;
        written.push(path.clone());
        progress(base + per * (index + 1) as f32);
    }
    Ok(())
}

/// 压缩格式：不能无损切，只能逐段重新编码。
#[allow(clippy::too_many_arguments)]
fn render_encoded_segments(
    project: &Project,
    segments: &[Segment],
    paths: &[PathBuf],
    options: SegmentOptions,
    cancel: &AtomicBool,
    progress: &impl Fn(f32),
    written: &mut Vec<PathBuf>,
) -> anyhow::Result<()> {
    let gain = measure_gain(
        project,
        0,
        project.length(),
        options.normalize,
        None,
        cancel,
        |value| progress(value * 0.1),
    )?;
    // 增益已经定好，逐段走 `render_with_gain`，别让每段再量一遍。
    let render_options = RenderOptions {
        format: options.format,
        normalize: Normalize::Off,
        depth: options.depth,
        dither: options.dither,
        bitrate_kbps: options.bitrate_kbps,
        output_rate: None,
        true_peak_ceiling_db: None,
        stems: None,
    };

    let base = 0.1;
    let per = (1.0 - base) / segments.len() as f32;
    for (index, (segment, path)) in segments.iter().zip(paths).enumerate() {
        if cancel.load(Ordering::Relaxed) {
            bail!("已取消");
        }
        render_with_gain(
            project,
            Take {
                start: segment.start,
                total: segment.end - segment.start,
                gain,
            },
            path.clone(),
            render_options,
            cancel,
            |value| progress(base + per * (index as f32 + value)),
        )?;
        written.push(path.clone());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::Clip;

    const RATE: u64 = 48_000;

    fn book() -> Project {
        let mut project = Project::new("有声书", RATE as u32);
        let track = project.add_track("A");
        project.add_clip(track, Clip::new("tone.wav".into(), 0, RATE * 10));
        project.add_marker(RATE * 2, "第一章");
        project.add_marker(RATE * 5, "第二章");
        project.add_marker(RATE * 8, "第三章");
        project
    }

    #[test]
    fn three_markers_make_three_segments() {
        let project = book();
        let segments = segment_plan(&project, false);
        assert_eq!(segments.len(), 3);
        assert_eq!(segments[0].start, RATE * 2);
        assert_eq!(segments[0].name, "第一章");
        assert_eq!(segments[2].end, project.length());
        let total: u64 = segments
            .iter()
            .map(|segment| segment.end - segment.start)
            .sum();
        assert_eq!(
            total,
            project.length() - RATE * 2,
            "丢掉头部后，总长应当等于中间区间之和"
        );
    }

    #[test]
    fn including_the_head_adds_one_segment() {
        let project = book();
        let segments = segment_plan(&project, true);
        assert_eq!(segments.len(), 4);
        assert_eq!(segments[0].start, 0);
        assert_eq!(segments[0].name, "开头");
        let total: u64 = segments
            .iter()
            .map(|segment| segment.end - segment.start)
            .sum();
        assert_eq!(total, project.length());
    }

    #[test]
    fn markers_outside_the_project_are_not_cuts() {
        let mut project = book();
        project.add_marker(0, "零点");
        project.add_marker(RATE * 99, "界外");
        assert_eq!(segment_plan(&project, false).len(), 3);
    }

    #[test]
    fn duplicate_names_get_numeric_suffixes() {
        let segments = vec![
            Segment {
                start: 0,
                end: 1,
                name: "章".into(),
            },
            Segment {
                start: 1,
                end: 2,
                name: "章".into(),
            },
            Segment {
                start: 2,
                end: 3,
                name: "章".into(),
            },
            Segment {
                start: 3,
                end: 4,
                name: "尾声".into(),
            },
        ];
        let paths = segment_paths(Path::new("/out"), &segments, ExportFormat::Wav);
        let names: Vec<String> = paths
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["章.wav", "章_2.wav", "章_3.wav", "尾声.wav"]);
    }
}
