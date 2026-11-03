//! 离线渲染：把整份工程混成一个 16 bit 立体声 WAV。
//!
//! 踩的是实时播放同一套 [`Mixer`]，区别只在时钟——这里自己按块推进，
//! 不必等设备回调，所以能比实时快得多。
//!
//! 边算边写盘，不先攒成 `Vec<f32>`：40 分钟的 48 kHz 立体声工程攒下来就是
//! 900 MB，长工程会平白吃掉半个内存。写盘走 [`WavSink`]，先占位再回填长度。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::bail;

use ngy_audio_engine::export::{ExportFormat, WavSink, transcode};

use super::BLOCK_FRAMES;
use super::mixer::Mixer;
use crate::project::Project;
use crate::time::Frames;

/// 把整份工程渲染成 `format`。WAV 直接写盘；其余格式先渲染成临时 WAV 再交给 ffmpeg。
///
/// `progress` 到 1.0 就表示混音写完了；编码那一段没有进度可报，也不能取消——
/// ffmpeg 子进程要跑完，硬杀只会留下一个打不开的文件。
pub fn render(
    project: &Project,
    output: impl Into<PathBuf>,
    format: ExportFormat,
    cancel: &AtomicBool,
    progress: impl Fn(f32),
) -> anyhow::Result<()> {
    let output = output.into();
    if format == ExportFormat::Wav {
        return render_wav(project, output, cancel, progress);
    }
    // 编码器缺失要早点说，别白渲染一遍再失败。
    if !format.available() {
        let encoder = format.encoder().unwrap_or("编码器");
        bail!(
            "导出 {} 需要 ffmpeg 带 {encoder} 编码器；没装 ffmpeg 时只能用 WAV",
            format.label()
        );
    }

    // 中间文件放临时目录：渲染失败、被取消、编码失败都要删掉。
    let temp = std::env::temp_dir().join(format!(
        "ngy-daw-render-{}-{}.wav",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0)
    ));
    let written = render_wav(project, temp.as_path(), cancel, progress);
    if let Err(error) = written {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }

    let encoded = transcode(&temp, format, &output);
    let _ = std::fs::remove_file(&temp);
    encoded
}

/// 把整份工程渲染到 `output`。`progress` 收到 0..1 的比例。
///
/// 渲染失败或被取消时删掉半截文件：中途停下的结果对用户没有价值，
/// 留着只会让人以为导出成功了。
pub fn render_wav(
    project: &Project,
    output: impl Into<PathBuf>,
    cancel: &AtomicBool,
    progress: impl Fn(f32),
) -> anyhow::Result<()> {
    let total = project.length();
    if total == 0 {
        bail!("工程里还没有片段，没有可导出的内容");
    }

    let mut sink = WavSink::create(output, project.sample_rate)?;
    match render_into(&mut sink, project, total, cancel, progress) {
        Ok(()) => sink.finish(),
        Err(error) => {
            sink.abort();
            Err(error)
        }
    }
}

fn render_into(
    sink: &mut WavSink,
    project: &Project,
    total: Frames,
    cancel: &AtomicBool,
    progress: impl Fn(f32),
) -> anyhow::Result<()> {
    let mut mixer = Mixer::new(project, 0);
    // 复用一个缓冲，别每块都重新分配。
    let mut block = Vec::new();
    let mut written: Frames = 0;

    while written < total {
        if cancel.load(Ordering::Relaxed) {
            bail!("已取消");
        }
        // 最后一块按剩余长度收尾，工程末尾之外不必再补静音。
        let frames = (total - written).min(BLOCK_FRAMES as u64) as usize;
        mixer.mix(&mut block, frames)?;
        sink.write(&block)?;
        written += frames as u64;
        progress((written as f32 / total as f32).clamp(0.0, 1.0));
    }

    progress(1.0);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::Clip;
    use ngy_audio_engine::decode;
    use std::path::{Path, PathBuf};

    const RATE: u32 = 48_000;

    fn sample(name: &str) -> Option<PathBuf> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../testdata")
            .join(name);
        path.is_file().then_some(path)
    }

    fn temp_output(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("ngy-daw-render-{}-{tag}.wav", std::process::id()))
    }

    fn one_second_project() -> Option<Project> {
        let source = sample("tone.wav")?;
        let mut project = Project::new("渲染", RATE);
        let track = project.add_track("轨 1");
        project.add_clip(track, Clip::new(source, 0, RATE as u64));
        Some(project)
    }

    fn decode_all(path: &Path) -> Vec<f32> {
        let mut decoder = decode::open(path, RATE).unwrap();
        let mut out = Vec::new();
        while let Some(chunk) = decoder.next_chunk().unwrap() {
            out.extend_from_slice(&chunk);
        }
        out
    }

    #[test]
    fn renders_project_length_worth_of_audio() {
        let Some(project) = one_second_project() else {
            eprintln!("跳过：缺少 testdata/tone.wav");
            return;
        };
        let output = temp_output("basic");
        render_wav(&project, &output, &AtomicBool::new(false), |_| {}).unwrap();

        let samples = decode_all(&output);
        // 工程长度多少就写多少：末尾不补静音，也不多截一段。
        assert_eq!(samples.len() / 2, RATE as usize, "导出长度应等于工程长度");
        let peak = samples.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
        assert!(peak > 0.01, "导出的文件是静音的，峰值 {peak}");
        let _ = std::fs::remove_file(&output);
    }

    #[test]
    fn progress_runs_to_one() {
        let Some(project) = one_second_project() else {
            eprintln!("跳过：缺少 testdata/tone.wav");
            return;
        };
        let output = temp_output("progress");
        let seen = std::cell::Cell::new(0.0f32);
        render_wav(&project, &output, &AtomicBool::new(false), |value| {
            assert!(value >= seen.get(), "进度不该倒退：{value}");
            seen.set(value);
        })
        .unwrap();
        assert!((seen.get() - 1.0).abs() < f32::EPSILON, "最后应当是 1.0");
        let _ = std::fs::remove_file(&output);
    }

    #[test]
    fn cancel_leaves_no_partial_file() {
        let Some(project) = one_second_project() else {
            eprintln!("跳过：缺少 testdata/tone.wav");
            return;
        };
        let output = temp_output("cancel");
        let cancel = AtomicBool::new(true);
        assert!(render_wav(&project, &output, &cancel, |_| {}).is_err());
        assert!(!output.exists(), "取消后不该留下半截文件");
    }

    #[test]
    fn empty_project_is_an_error_and_writes_nothing() {
        let project = Project::new("空", RATE);
        let output = temp_output("empty");
        assert!(render_wav(&project, &output, &AtomicBool::new(false), |_| {}).is_err());
        assert!(!output.exists());
    }
}
