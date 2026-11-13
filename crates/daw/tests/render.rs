//! 离线渲染的端到端用例：真实解码、重采样、混音、写 WAV 全跑一遍。
//!
//! 单元测试盯的是单块行为（长度、进度、取消）；这里验证的是拼起来之后还对不对：
//! 44.1 kHz 素材放进 48 kHz 工程要重采样，多轨要叠在一起，写出来的 WAV 头
//! 要和实际数据长度对上。

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use ngy_audio_engine::decode;
use ngy_audio_engine::export::ExportFormat;
use ngy_daw::engine::{RenderOptions, render, render_samples, render_wav};
use ngy_daw::project::{Clip, EffectKind, EnvelopePoint, Project, segment_ranges};

const RATE: u32 = 48_000;

fn sample(name: &str) -> Option<PathBuf> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata")
        .join(name);
    path.is_file().then_some(path)
}

fn temp_output(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "ngy-daw-render-it-{}-{tag}.wav",
        std::process::id()
    ))
}

fn peak_of(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0f32, |peak, s| peak.max(s.abs()))
}

#[test]
fn renders_two_tracks_at_project_rate() {
    let (Some(tone_wav), Some(tone_flac)) = (sample("tone.wav"), sample("tone.flac")) else {
        eprintln!("跳过：缺少 testdata/tone.wav 或 tone.flac");
        return;
    };

    // 两条轨都来自 44.1 kHz 素材：工程是 48 kHz，混音器必须自己重采样。
    let mut project = Project::new("导出", RATE);
    let first = project.add_track("A");
    project.add_clip(first, Clip::new(tone_wav, 0, RATE as u64));
    let second = project.add_track("B");
    project.add_clip(
        second,
        Clip::new(tone_flac, RATE as u64 / 2, RATE as u64 / 2),
    );

    let output = temp_output("two-tracks");
    render_wav(&project, None, &output, &AtomicBool::new(false), |_| {}).unwrap();

    // 头里写的长度要和实际数据一致：44 字节头 + 每帧 2 声道 × 2 字节。
    let bytes = std::fs::metadata(&output).unwrap().len();
    assert_eq!(
        bytes,
        44 + project.length() * 4,
        "文件长度应当正好等于工程长度"
    );

    let mut decoder = decode::open(&output, RATE).unwrap();
    let spec = decoder.spec();
    assert_eq!(spec.rate, RATE, "导出应当保持工程采样率");
    assert_eq!(spec.channels, 2, "导出固定是立体声");

    let mut samples = Vec::new();
    while let Some(chunk) = decoder.next_chunk().unwrap() {
        samples.extend_from_slice(&chunk);
    }
    assert_eq!(samples.len() / 2, project.length() as usize);

    // 第二条轨 0.5 秒才进来：两段都得有声，说明两个解码器都工作。
    let split = (RATE as usize / 2) * 2;
    assert!(peak_of(&samples[..split]) > 0.01, "前半段应当有声音");
    assert!(peak_of(&samples[split..]) > 0.01, "后半段应当有声音");
    assert!(peak_of(&samples) <= 1.0, "软限幅之后不该越过 0 dBFS");

    let _ = std::fs::remove_file(&output);
}

#[test]
fn independent_track_buffers_sum_correctly() {
    let Some(tone) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };

    let build = |tracks: usize, mute_second: bool| {
        let mut project = Project::new("叠加", RATE);
        for index in 0..tracks {
            let id = project.add_track(format!("轨 {index}"));
            project.add_clip(id, Clip::new(tone.clone(), 0, RATE as u64));
            if index == 1 && mute_second {
                project.track_mut(id).unwrap().mute = true;
            }
        }
        project
    };

    let render_rms = |project: &Project, tag: &str| {
        let output = temp_output(tag);
        render_wav(project, None, &output, &AtomicBool::new(false), |_| {}).unwrap();
        let mut decoder = decode::open(&output, RATE).unwrap();
        let mut samples = Vec::new();
        while let Some(chunk) = decoder.next_chunk().unwrap() {
            samples.extend_from_slice(&chunk);
        }
        let _ = std::fs::remove_file(&output);
        let sum: f32 = samples.iter().map(|sample| sample * sample).sum();
        (sum / samples.len().max(1) as f32).sqrt()
    };

    let single = render_rms(&build(1, false), "sum-single");
    let doubled = render_rms(&build(2, false), "sum-doubled");
    let muted = render_rms(&build(2, true), "sum-muted");

    // 每轨走自己的缓冲再汇总，结果必须和「同一素材叠两遍」一致。
    assert!(
        (doubled / single - 2.0).abs() < 0.01,
        "两轨相同素材应当是单轨的两倍，实际比值 {}",
        doubled / single
    );
    // 静音第二轨后输出要回到单轨水平：静音轨连缓冲都不该填。
    assert!(
        (muted / single - 1.0).abs() < 0.01,
        "静音一轨不该改变其余轨的输出，实际比值 {}",
        muted / single
    );
}

#[test]
fn inserted_effects_reach_the_exported_file() {
    let Some(tone) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };

    let mut project = Project::new("效果导出", RATE);
    let track = project.add_track("A");
    project.add_clip(track, Clip::new(tone, 0, RATE as u64));

    let render_rms = |project: &Project, tag: &str| {
        let output = temp_output(tag);
        render_wav(project, None, &output, &AtomicBool::new(false), |_| {}).unwrap();
        let mut decoder = decode::open(&output, RATE).unwrap();
        let mut samples = Vec::new();
        while let Some(chunk) = decoder.next_chunk().unwrap() {
            samples.extend_from_slice(&chunk);
        }
        let _ = std::fs::remove_file(&output);
        let sum: f32 = samples.iter().map(|sample| sample * sample).sum();
        (sum / samples.len().max(1) as f32).sqrt()
    };

    let plain = render_rms(&project, "fx-plain");

    project.add_effect(track, EffectKind::Eq).unwrap();
    // 素材是 440 Hz，离 500 Hz 那段最近，抬 12 dB 之后电平必须明显上去。
    project.track_mut(track).unwrap().effects[0].params.eq[4] = 12.0;
    let boosted = render_rms(&project, "fx-boosted");

    assert!(
        boosted > plain * 1.12,
        "插入链没有进导出路径：{plain} → {boosted}"
    );
}

#[test]
fn a_clip_envelope_scales_the_rendered_level() {
    let Some(tone) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };

    let mut project = Project::new("包络", RATE);
    let track = project.add_track("A");
    let clip = project
        .add_clip(track, Clip::new(tone, 0, RATE as u64))
        .unwrap();
    // 压低 12 dB：整条混音留在软限幅的透明区，包络才是一条干净的乘法。
    project.track_mut(track).unwrap().gain_db = -12.0;

    let render_samples = |project: &Project, tag: &str| {
        let output = temp_output(tag);
        render_wav(project, None, &output, &AtomicBool::new(false), |_| {}).unwrap();
        let mut decoder = decode::open(&output, RATE).unwrap();
        let mut samples = Vec::new();
        while let Some(chunk) = decoder.next_chunk().unwrap() {
            samples.extend_from_slice(&chunk);
        }
        let _ = std::fs::remove_file(&output);
        samples
    };

    let plain = render_samples(&project, "env-plain");
    project.clip_mut(clip).unwrap().envelope = vec![
        EnvelopePoint::new(0, 1.0),
        EnvelopePoint::new(RATE as u64, 0.0),
    ];
    let ramped = render_samples(&project, "env-ramp");

    // 手算：第 i 帧的系数是 1 - i/N，渲染结果应当是原样乘以它。
    let mut worst = 0.0f32;
    for (index, value) in plain.iter().enumerate() {
        let frame = (index / 2) as f32;
        let gain = (1.0 - frame / RATE as f32).clamp(0.0, 1.0);
        worst = worst.max((value * gain - ramped[index]).abs());
    }
    assert!(worst < 2e-3, "包络与手算对不上：最大偏差 {worst}");

    let quarter = (RATE as usize / 4) * 2;
    assert!(peak_of(&ramped[ramped.len() - quarter..]) < peak_of(&ramped[..quarter]) * 0.3);
}

#[test]
fn compressed_formats_go_through_ffmpeg() {
    if !ExportFormat::Flac.available() {
        eprintln!("跳过：本机 ffmpeg 没有 flac 编码器");
        return;
    }
    let Some(tone) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };

    let mut project = Project::new("导出", RATE);
    let track = project.add_track("A");
    project.add_clip(track, Clip::new(tone, 0, RATE as u64));

    let output = temp_output("flac").with_extension("flac");
    render(
        &project,
        None,
        &output,
        RenderOptions {
            format: ExportFormat::Flac,
            ..Default::default()
        },
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();

    let bytes = std::fs::read(&output).unwrap();
    assert!(bytes.len() > 1_000, "导出的 FLAC 太小");
    assert_eq!(&bytes[..4], b"fLaC", "不是 FLAC 文件");
    let _ = std::fs::remove_file(&output);
}

#[test]
fn material_shorter_than_the_clip_leaves_trailing_silence() {
    let Some(tone) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };

    // 素材 1.2 秒，片段却要 2 秒：多出来的部分必须是静音，否则时间线后面的
    // 片段会被前一轨的残留顶掉。
    let mut project = Project::new("留白", RATE);
    let track = project.add_track("A");
    project.add_clip(track, Clip::new(tone, 0, RATE as u64 * 2));
    assert_eq!(project.length(), RATE as u64 * 2);

    let output = temp_output("short-material");
    render_wav(&project, None, &output, &AtomicBool::new(false), |_| {}).unwrap();

    let mut decoder = decode::open(&output, RATE).unwrap();
    let mut samples = Vec::new();
    while let Some(chunk) = decoder.next_chunk().unwrap() {
        samples.extend_from_slice(&chunk);
    }
    assert_eq!(samples.len() / 2, RATE as usize * 2);

    let tail_from = (RATE as f32 * 1.9) as usize * 2;
    assert!(
        peak_of(&samples[tail_from..]) < 1e-4,
        "素材用完之后应当是静音"
    );

    let _ = std::fs::remove_file(&output);
}

#[test]
fn marker_segments_can_drive_ranged_renders() {
    // E3-1 的「分段导出预留」：标记切出来的区间能直接喂给 render 的 range 参数，
    // 不用在内核里再存一份「区间」对象。
    let Some(tone) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let mut project = Project::new("分段", RATE);
    let track = project.add_track("A");
    project.add_clip(track, Clip::new(tone, 0, RATE as u64 * 2));
    project.add_marker(RATE as u64, "中段");
    project.add_marker(RATE as u64 * 3, "工程外");

    let segments = segment_ranges(&project.markers, project.length());
    assert_eq!(
        segments,
        vec![(0, RATE as u64), (RATE as u64, RATE as u64 * 2)]
    );

    for (index, range) in segments.iter().enumerate() {
        let output = temp_output(&format!("segment-{index}"));
        render_wav(
            &project,
            Some(*range),
            &output,
            &AtomicBool::new(false),
            |_| {},
        )
        .unwrap();
        let bytes = std::fs::metadata(&output).unwrap().len();
        assert_eq!(
            bytes,
            44 + (range.1 - range.0) * 4,
            "第 {index} 段的文件长度应当正好是该区间的长度"
        );
        let _ = std::fs::remove_file(&output);
    }
}

#[test]
fn the_same_project_renders_wav_byte_identical_twice() {
    let Some(tone) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };

    let mut project = Project::new("可复现", RATE);
    let track = project.add_track("A");
    project.add_clip(track, Clip::new(tone, 0, RATE as u64));

    // 16 bit 默认加抖动：噪声源必须是固定种子，否则两次导出只差在随机数上。
    let first = temp_output("repeat-a");
    let second = temp_output("repeat-b");
    render_wav(&project, None, &first, &AtomicBool::new(false), |_| {}).unwrap();
    render_wav(&project, None, &second, &AtomicBool::new(false), |_| {}).unwrap();

    let first_bytes = std::fs::read(&first).unwrap();
    let second_bytes = std::fs::read(&second).unwrap();
    assert!(first_bytes.len() > 44, "导出的 WAV 是空的");
    assert_eq!(first_bytes, second_bytes, "同一工程两次导出应当逐字节相同");

    let _ = std::fs::remove_file(&first);
    let _ = std::fs::remove_file(&second);
}

#[test]
fn the_same_project_renders_ogg_byte_identical_twice() {
    if !ExportFormat::Ogg.available() {
        eprintln!("跳过：本机 ffmpeg 没有 libvorbis 编码器");
        return;
    }
    let Some(tone) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };

    let mut project = Project::new("可复现", RATE);
    let track = project.add_track("A");
    project.add_clip(track, Clip::new(tone, 0, RATE as u64));

    let options = RenderOptions {
        format: ExportFormat::Ogg,
        ..Default::default()
    };
    let first = temp_output("repeat-ogg-a").with_extension("ogg");
    let second = temp_output("repeat-ogg-b").with_extension("ogg");
    let cancel = AtomicBool::new(false);
    render(&project, None, &first, options, &cancel, |_| {}).unwrap();
    render(&project, None, &second, options, &cancel, |_| {}).unwrap();

    let first_bytes = std::fs::read(&first).unwrap();
    let second_bytes = std::fs::read(&second).unwrap();
    assert!(first_bytes.len() > 1_000, "导出的 OGG 太小");
    assert_eq!(
        first_bytes, second_bytes,
        "Ogg 页头不该带随机 bitstream 序列号"
    );

    let _ = std::fs::remove_file(&first);
    let _ = std::fs::remove_file(&second);
}

#[test]
fn opus_export_can_be_decoded_back() {
    if !ExportFormat::Opus.available() {
        eprintln!("跳过：本机 ffmpeg 没有 libopus 编码器");
        return;
    }
    let Some(tone) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };

    let mut project = Project::new("Opus", RATE);
    let track = project.add_track("A");
    project.add_clip(track, Clip::new(tone, 0, RATE as u64));

    // Opus 只认 8/12/16/24/48 kHz：工程就是 48 kHz，正好不用额外重采样。
    let options = RenderOptions {
        format: ExportFormat::Opus,
        bitrate_kbps: 128,
        ..Default::default()
    };
    let output = temp_output("opus").with_extension("opus");
    render(
        &project,
        None,
        &output,
        options,
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();

    // 导出完能被本程序自己解回来，才算真的导出成功。
    let mut decoder = decode::open(&output, RATE).unwrap();
    let mut frames = 0usize;
    while let Some(chunk) = decoder.next_chunk().unwrap() {
        frames += chunk.len() / 2;
    }
    // 编码器有几十毫秒的延迟，不苛求精确到帧。
    assert!(
        frames > RATE as usize * 4 / 5,
        "Opus 只解回 {frames} 帧，不到 0.8 秒"
    );

    let _ = std::fs::remove_file(&output);
}

/// 发送支路也决定整条混音的固定延迟：辅助总线的插入链自报 512 帧延迟时，
/// 渲染要多空跑这 512 帧，结尾一帧都不能少。
#[test]
fn a_latency_declaring_send_bus_does_not_shorten_the_render() {
    let Some(tone) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };

    let mut project = Project::new("发送补偿", RATE);
    let track = project.add_track("干");
    project.add_clip(track, Clip::new(tone, 0, RATE as u64));
    let aux = project.add_bus("辅助");
    project.add_send(track, aux, Some(-6.0), false).unwrap();
    // 真正的延迟由插件自己产生，测试里只把声明的数字写进模型：补偿量照样生效。
    let slot = project.add_effect(aux, EffectKind::Gain).unwrap();
    let slot = project
        .track_mut(aux)
        .unwrap()
        .effects
        .iter_mut()
        .find(|item| item.id == slot)
        .unwrap();
    slot.latency_frames = 512;

    let samples = render_samples(&project, None, &AtomicBool::new(false)).unwrap();
    assert_eq!(
        samples.len() as u64,
        project.length() * 2,
        "渲染长度按工程走，不能被补偿量撑长或截短"
    );
    // 干声从第 0 帧开始：预跑已经把补偿量抵掉了。
    assert!(samples[..200].iter().any(|sample| sample.abs() > 0.01));
    let tail = (project.length() as usize - 200) * 2;
    assert!(
        samples[tail..].iter().any(|sample| sample.abs() > 0.01),
        "素材尾部被补偿吃掉了一截"
    );
}
