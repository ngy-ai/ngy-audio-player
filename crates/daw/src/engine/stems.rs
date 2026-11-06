//! 分轨导出：每条音频轨各写一个文件。
//!
//! 口径写死在实现里，界面上也要照这个说：
//!
//! * 默认（[`StemOptions::include_bus`] 为假）导出「推子后、发送前、不含总线」的
//!   信号——这条轨自己的片段经过插入链与推子之后的样本，不带发送量、不带下游
//!   总线的效果与推子、也不带主链。这样各条分轨相加**不等于**整条混音，
//!   这是定义问题，不是 bug。
//! * 勾选「包含总线」时改成「独奏该轨 + 渲染主总线」：下游总线、发送支路、
//!   主插入链与软限幅都会算进去。
//!
//! 实现上不另起一套混音路径，而是给每条轨克隆一份「只看这一条」的工程快照，
//! 再走 [`render_with_gain`]：导出的数值口径与整条混音完全一致，混音器也不用
//! 为导出多一条分支。代价是每条轨都要完整解一遍码，长工程会慢，这是明知的取舍。

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use anyhow::bail;

use ngy_audio_engine::export::ExportFormat;

use super::render::{
    Normalize, RenderOptions, Take, ensure_encoder, measure_gain, render_with_gain, resolve_range,
};
use crate::project::Project;
use crate::time::Frames;

/// 分轨导出的选项。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StemOptions {
    /// 是否把该轨的下游总线与主链一起算进去。
    ///
    /// 关着是「推子后、发送前、不含总线」，开着按「独奏该轨 + 渲染主总线」实现。
    pub include_bus: bool,
}

/// 按轨导出，返回实际写出的文件（顺序与轨道顺序一致）。
///
/// `target` 是用户在保存框里选的文件：它的目录用来放分轨，文件名不用，
/// 每个文件按 `<工程名>_<序号>_<轨名>.<扩展名>` 重新起名。
///
/// 中途失败或被取消时，正在写的那一个文件会被删掉；已经写完的分轨保留——
/// 它们本身是完整的，删掉反而让用户白等。
pub fn render_stems(
    project: &Project,
    range: Option<(Frames, Frames)>,
    target: impl Into<PathBuf>,
    options: RenderOptions,
    cancel: &AtomicBool,
    progress: impl Fn(f32),
) -> anyhow::Result<Vec<PathBuf>> {
    let Some(stems) = options.stems else {
        bail!("没有开启分轨导出；本次只导出一份混音");
    };
    let target = target.into();
    let (start, total) = resolve_range(project, range);
    if total == 0 {
        bail!("没有可导出的内容：工程是空的，或者选区长度为零");
    }
    if options.format != ExportFormat::Wav {
        ensure_encoder(options.format)?;
    }

    // 总线轨不单独出文件：它是子轨的汇总，再导一份就是重复内容。
    // 没有片段的轨、以及选区里没有内容的轨也跳过，否则会写出一堆全零的空文件。
    // 每条分轨长到它自己最后一个片段的结尾，所以各自长度可以不同。
    let sources: Vec<(u64, String, Frames)> = project
        .tracks
        .iter()
        .filter(|track| !track.is_bus() && !track.clips.is_empty())
        .map(|track| (track.id, track.name.clone(), track.end().min(start + total)))
        .filter(|(_, _, end)| *end > start)
        .collect();
    if sources.is_empty() {
        bail!("工程里没有带片段的音频轨，分轨导出没有内容");
    }

    // 归一化只在整条混音上量一次，所有分轨乘同一个增益：
    // 逐轨各自归一化会把相对音量拉平，分轨就没法混回去了。
    let normalized = options.normalize != Normalize::Off;
    let gain = if normalized {
        measure_gain(
            project,
            start,
            total,
            options.normalize,
            None,
            cancel,
            |value| progress(value * 0.5),
        )?
    } else {
        1.0
    };
    // 归一化占了前一半时间，其余时间按条数均分。
    let base = if normalized { 0.5 } else { 0.0 };
    let per_stem = 1.0 / sources.len() as f32;
    let options = RenderOptions {
        // 增益已经算好并直接乘进去了，别再走一遍归一化的测量。
        normalize: Normalize::Off,
        ..options
    };

    let mut written = Vec::with_capacity(sources.len());
    for (ordinal, (id, name, end)) in sources.iter().enumerate() {
        let stem = stem_view(project, *id, stems.include_bus);
        let path = stem_path(&target, &project.name, ordinal + 1, name, options.format);
        let done = ordinal as f32 * per_stem;
        render_with_gain(
            &stem,
            Take {
                start,
                total: end - start,
                gain,
            },
            path.clone(),
            options,
            cancel,
            |value| progress(base + (1.0 - base) * (done + value * per_stem)),
        )?;
        written.push(path);
    }

    progress(1.0);
    Ok(written)
}

/// 造一份「只看得见这一轨」的工程快照。
fn stem_view(project: &Project, target: u64, include_bus: bool) -> Project {
    let mut view = project.clone();
    for track in &mut view.tracks {
        if track.id == target {
            if include_bus {
                track.solo = true;
            } else {
                // 默认口径：只剩这条轨自己的信号。
                // 发送与下游路由都要拆掉，否则信号会绕到别处的总线上。
                track.sends.clear();
                track.output = None;
            }
        } else if include_bus {
            track.solo = false;
        } else {
            // 别处还留着独奏的话 `audible()` 会把这条轨判成不出声，一起清掉。
            track.mute = true;
            track.solo = false;
        }
    }
    if !include_bus {
        // 主链与主推子不该进分轨：否则每条分轨都被主总线处理过一遍，
        // 再相加就重复处理了。软限幅同理，分轨要保持未削顶的原始幅度。
        view.master.effects.clear();
        view.master.gain_db = 0.0;
        view.master.soft_limit = false;
    }
    view
}

/// 分轨文件名：`<工程名>_<序号>_<轨名>.<扩展名>`，放在用户选的目录里。
fn stem_path(
    target: &Path,
    project_name: &str,
    ordinal: usize,
    track_name: &str,
    format: ExportFormat,
) -> PathBuf {
    let file = format!(
        "{}_{ordinal:02}_{}.{}",
        safe_stem(project_name, "工程"),
        safe_stem(track_name, "轨"),
        format.extension()
    );
    match target.parent() {
        Some(directory) => directory.join(file),
        None => PathBuf::from(file),
    }
}

/// 文件名里替掉两个平台都不认的字符；空名字给一个兜底，别生成以点开头的隐藏文件。
pub(super) fn safe_stem(name: &str, fallback: &str) -> String {
    let trimmed = name.trim();
    let raw = if trimmed.is_empty() {
        fallback
    } else {
        trimmed
    };
    raw.chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> Project {
        let mut project = Project::new("专辑", 48_000);
        let a = project.add_track("人声");
        let b = project.add_track("鼓/bass");
        project.add_clip(a, crate::project::Clip::new("a.wav".into(), 0, 480));
        project.add_clip(b, crate::project::Clip::new("b.wav".into(), 0, 480));
        project
    }

    #[test]
    fn stem_names_carry_project_ordinal_and_track() {
        let target = PathBuf::from("/out/专辑.wav");
        let path = stem_path(&target, "专辑", 2, "鼓/bass", ExportFormat::Wav);
        assert_eq!(path, PathBuf::from("/out/专辑_02_鼓_bass.wav"));
    }

    #[test]
    fn empty_names_fall_back() {
        assert_eq!(safe_stem("   ", "轨"), "轨");
        assert_eq!(safe_stem("a:b*c?", "轨"), "a_b_c_");
        assert_eq!(safe_stem("换\n行", "轨"), "换_行");
    }

    #[test]
    fn default_view_keeps_only_the_target_track() {
        let project = project();
        let target = project.tracks[0].id;
        let view = stem_view(&project, target, false);

        assert!(!view.tracks[0].mute, "目标轨要保持出声");
        assert!(view.tracks[1].mute, "其余轨要静音");
        assert!(view.tracks[0].sends.is_empty(), "发送不参与分轨");
        assert_eq!(view.tracks[0].output, None, "分轨不走下游总线");
        assert!(view.master.effects.is_empty());
        assert!(!view.master.soft_limit, "分轨不该被主总线限幅");
    }

    #[test]
    fn bus_view_solos_exactly_one_track() {
        let project = project();
        let target = project.tracks[1].id;
        let view = stem_view(&project, target, true);

        assert!(view.tracks[1].solo);
        assert!(!view.tracks[0].solo, "别的轨的独奏要清掉");
        assert_eq!(view.master.soft_limit, project.master.soft_limit);
    }

    #[test]
    fn a_muted_track_stays_muted() {
        let mut project = project();
        let target = project.tracks[0].id;
        project.tracks[0].mute = true;

        assert!(stem_view(&project, target, false).tracks[0].mute);
        assert!(
            stem_view(&project, target, true).tracks[0].mute,
            "静音轨导出的是全零，但静音状态本身不改"
        );
    }
}
