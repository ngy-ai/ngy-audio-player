//! 频谱修复的端到端测试：分析 → 涂蒙版 → 重建 → 导出时贴回。
//!
//! 样本全部现场合成：要验证的是「把一段杂音从频谱里拿掉、别的东西不动」，
//! 只有听得到代码自己造的信号才知道答案。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32};
use std::time::Duration;

use ngy_audio_engine::decode;
use ngy_audio_engine::export::{self, ExportFormat, ExportPlan};
use ngy_audio_engine::spectral::{
    Brush, EditSet, Mask, PaintMode, RepairMode, RepairOptions, SpectralConfig, SpectralEdit,
    analyze, decode_frames, render,
};

const RATE: u32 = 48_000;
/// 底下的持续音。
const TONE_HZ: f32 = 440.0;
/// 只在中间一小段响起来的杂音。
const BEEP_HZ: f32 = 3000.0;
const BEEP_START: f32 = 0.8;
const BEEP_END: f32 = 1.2;
const SECONDS: f32 = 2.0;

/// 写一个 16 bit 立体声 WAV。测试直接用引擎自己的解码路径，绕开它反而测不到东西。
fn write_tone(path: &Path) {
    let frames = (RATE as f32 * SECONDS) as usize;
    let mut pcm = Vec::with_capacity(frames);
    for index in 0..frames {
        let seconds = index as f32 / RATE as f32;
        let tone = 0.30 * (std::f32::consts::TAU * TONE_HZ * seconds).sin();
        let beep = if (BEEP_START..BEEP_END).contains(&seconds) {
            0.30 * (std::f32::consts::TAU * BEEP_HZ * seconds).sin()
        } else {
            0.0
        };
        pcm.push(tone + beep);
    }

    let mut bytes = Vec::with_capacity(44 + pcm.len() * 4);
    let data_len = (pcm.len() * 4) as u32;
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&RATE.to_le_bytes());
    bytes.extend_from_slice(&(RATE * 4).to_le_bytes());
    bytes.extend_from_slice(&4u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for sample in &pcm {
        let value = (sample.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
        bytes.extend_from_slice(&value.to_le_bytes());
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    std::fs::write(path, bytes).expect("写入测试 WAV");
}

fn temp_path(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("ngy-spectral-{}-{name}.wav", std::process::id()))
}

/// 一段单声道里某个频率的成分有多强（Goertzel 归一化到幅度）。
fn tone_level(samples: &[f32], hz: f32) -> f32 {
    let mut re = 0.0f64;
    let mut im = 0.0f64;
    for (index, sample) in samples.iter().enumerate() {
        let phase = std::f64::consts::TAU * hz as f64 * index as f64 / RATE as f64;
        re += *sample as f64 * phase.cos();
        im += *sample as f64 * phase.sin();
    }
    ((re * re + im * im).sqrt() / samples.len().max(1) as f64) as f32
}

fn decode_mono(path: &Path) -> Vec<f32> {
    let mut decoder = decode::open(path, RATE).unwrap();
    let mut out = Vec::new();
    while let Some(chunk) = decoder.next_chunk().unwrap() {
        for pair in chunk.chunks_exact(2) {
            out.push((pair[0] + pair[1]) * 0.5);
        }
    }
    out
}

/// 在 `[from, to)` 秒之间取一段，用来量某个频率还剩多少。
fn slice(seconds: &[f32], from: f32, to: f32) -> &[f32] {
    let start = (from * RATE as f32) as usize;
    let end = ((to * RATE as f32) as usize).min(seconds.len());
    &seconds[start..end]
}

fn beepless_mask(grid: &ngy_audio_engine::spectral::Grid) -> Mask {
    let mut mask = Mask::for_grid(grid);
    let center = grid.bin_at(BEEP_HZ);
    let brush = Brush {
        radius_frames: 1.0,
        radius_bins: 5.0,
        feather: 0.0,
        strength: 1.0,
    };
    mask.stroke(
        (grid.frame_at(BEEP_START as f64), center),
        (grid.frame_at(BEEP_END as f64), center),
        brush,
        PaintMode::Paint,
    );
    mask
}

#[test]
fn repair_removes_a_burst_and_keeps_the_note() {
    let path = temp_path("burst");
    write_tone(&path);

    let spectrogram = analyze(
        &path,
        None,
        Some(Duration::from_secs_f32(SECONDS)),
        SpectralConfig::STANDARD,
        &AtomicBool::new(false),
        &AtomicU32::new(0),
    )
    .unwrap();

    let mask = beepless_mask(&spectrogram.grid);
    let edit = render(
        &path,
        None,
        &spectrogram.grid,
        &mask,
        &EditSet::default(),
        &RepairOptions {
            mode: RepairMode::Reconstruct,
            attenuation_db: -60.0,
        },
        &AtomicBool::new(false),
    )
    .unwrap();

    let original = decode_mono(&path);
    let repaired = decode_mono_from_edit(&original, &edit);

    let before_music = tone_level(slice(&original, 0.9, 1.1), BEEP_HZ);
    let after_music = tone_level(slice(&repaired, 0.9, 1.1), BEEP_HZ);
    assert!(
        after_music < before_music * 0.15,
        "杂音没压下去：{before_music} → {after_music}"
    );

    let before_tone = tone_level(slice(&original, 0.9, 1.1), TONE_HZ);
    let after_tone = tone_level(slice(&repaired, 0.9, 1.1), TONE_HZ);
    assert!(
        (after_tone - before_tone).abs() < before_tone * 0.25,
        "底下的持续音被打坏了：{before_tone} → {after_tone}"
    );

    // 蒙版之外必须原样：修复只该动涂过的那一块。
    let outside = tone_level(slice(&repaired, 0.0, 0.3), TONE_HZ);
    let reference = tone_level(slice(&original, 0.0, 0.3), TONE_HZ);
    assert!(
        (outside - reference).abs() < reference * 0.01,
        "蒙版之外被改了：{reference} → {outside}"
    );

    let _ = std::fs::remove_file(&path);
}

/// 把一段编辑贴回整条波形，模拟导出时的行为。
fn decode_mono_from_edit(original: &[f32], edit: &SpectralEdit) -> Vec<f32> {
    let mut out = original.to_vec();
    let start = edit.start as usize;
    for (index, pair) in edit.samples.chunks_exact(2).enumerate() {
        if start + index < out.len() {
            out[start + index] = (pair[0] + pair[1]) * 0.5;
        }
    }
    out
}

#[test]
fn mute_and_attenuate_stay_inside_the_mask() {
    let path = temp_path("mute");
    write_tone(&path);
    let spectrogram = analyze(
        &path,
        None,
        Some(Duration::from_secs_f32(SECONDS)),
        SpectralConfig::STANDARD,
        &AtomicBool::new(false),
        &AtomicU32::new(0),
    )
    .unwrap();
    let mask = beepless_mask(&spectrogram.grid);
    let original = decode_mono(&path);

    for (mode, limit) in [(RepairMode::Mute, 0.02), (RepairMode::Attenuate, 0.05)] {
        let edit = render(
            &path,
            None,
            &spectrogram.grid,
            &mask,
            &EditSet::default(),
            &RepairOptions {
                mode,
                attenuation_db: -60.0,
            },
            &AtomicBool::new(false),
        )
        .unwrap();
        let after = decode_mono_from_edit(&original, &edit);
        let before = tone_level(slice(&original, 0.9, 1.1), BEEP_HZ);
        let now = tone_level(slice(&after, 0.9, 1.1), BEEP_HZ);
        assert!(
            now < before * limit,
            "{} 没把杂音压到 {limit} 以下：{before} → {now}",
            mode.label()
        );
        // 走的是同一条重叠相加，蒙版外的持续音也不该变。
        let tone = tone_level(slice(&after, 0.0, 0.3), TONE_HZ);
        let reference = tone_level(slice(&original, 0.0, 0.3), TONE_HZ);
        assert!((tone - reference).abs() < reference * 0.01);
    }

    let _ = std::fs::remove_file(&path);
}

#[test]
fn export_splices_the_edit_back_at_the_right_frame() {
    let source = temp_path("export-source");
    write_tone(&source);
    let output = temp_path("export-out");

    let rate = RATE as u64;
    let start = rate; // 1.0 s
    let frames = rate / 10; // 0.1 s
    let mut edits = EditSet::new(Duration::ZERO, RATE);
    edits.insert(SpectralEdit::new(start, vec![0.0; (frames * 2) as usize]));

    let plan = ExportPlan {
        source: source.clone(),
        window: None,
        duration: Some(Duration::from_secs_f32(SECONDS)),
        gain_db: 0.0,
        fade_in: 0.0,
        fade_out: 0.0,
        normalize: false,
        target_peak_db: -1.0,
        format: ExportFormat::Wav,
        output: output.clone(),
        edits,
    };
    export::export(&plan, &AtomicBool::new(false), |_| {}).unwrap();

    let exported = decode_mono(&output);
    let silent = slice(&exported, 1.01, 1.09);
    assert!(
        silent.iter().all(|sample| sample.abs() < 1e-4),
        "编辑没有贴到 1.0–1.1 s 上"
    );
    // 幅度 0.3 的正弦在归一化的 Goertzel 里读到 0.15（正负频率各一半）。
    let before = tone_level(slice(&exported, 0.2, 0.6), TONE_HZ);
    assert!(before > 0.1, "编辑以外的内容被削掉了：{before}");

    let _ = std::fs::remove_file(&source);
    let _ = std::fs::remove_file(&output);
}

#[test]
fn real_file_pipeline_stays_finite() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/tone.wav");
    if !path.is_file() {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    }

    let spectrogram = analyze(
        &path,
        None,
        Some(Duration::from_millis(1200)),
        SpectralConfig::STANDARD,
        &AtomicBool::new(false),
        &AtomicU32::new(0),
    )
    .unwrap();
    assert!(spectrogram.frames() > 10, "真实文件的帧数太少");
    assert_eq!(spectrogram.bins(), 1025);

    // 蒙掉 440 Hz 附近 0.3–0.6 s：真实采样率（44.1 kHz）下的坐标换算与重建。
    let grid = spectrogram.grid;
    let mut mask = Mask::for_grid(&grid);
    let bin = grid.bin_at(440.0);
    mask.stroke(
        (grid.frame_at(0.3), bin),
        (grid.frame_at(0.6), bin),
        Brush {
            radius_frames: 2.0,
            radius_bins: 4.0,
            feather: 0.3,
            strength: 1.0,
        },
        PaintMode::Paint,
    );
    let edit = render(
        &path,
        None,
        &grid,
        &mask,
        &EditSet::default(),
        &RepairOptions {
            mode: RepairMode::Mute,
            attenuation_db: -60.0,
        },
        &AtomicBool::new(false),
    )
    .unwrap();

    assert!(!edit.samples.is_empty());
    assert!(
        edit.samples.iter().all(|sample| sample.is_finite()),
        "重建出了 NaN / inf"
    );
    assert!(
        edit.samples.iter().all(|sample| sample.abs() <= 1.5),
        "重建把电平顶爆了"
    );
    // 返回的那一段应该盖住被涂的时间：0.3 s 落在这一段里面。
    let start = edit.start as f64 / grid.rate as f64;
    let end = edit.end() as f64 / grid.rate as f64;
    assert!(
        start <= 0.3 && end >= 0.6,
        "重建区间没盖住蒙版：{start}..{end}"
    );
}

/// A/B 试听和「撤销一处修复」都靠它把原音取回来，长度和位置必须准。
#[test]
fn decode_frames_returns_exactly_the_requested_span() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/tone.wav");
    if !path.is_file() {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    }
    let rate = decode::open_range(&path, 48_000, None).unwrap().spec().rate;

    let pcm = decode_frames(&path, None, rate, 4_000, 14_000).unwrap();
    assert_eq!(pcm.len(), 10_000 * 2, "取样长度不对");
    assert!(pcm.iter().any(|sample| sample.abs() > 0.01), "解出来是静音");

    // 起点不同，听到的内容也不同：位置真的生效了。
    let later = decode_frames(&path, None, rate, 14_000, 24_000).unwrap();
    assert_eq!(later.len(), pcm.len());
    assert_ne!(pcm, later, "换起点结果一样，说明偏移没生效");

    // 空区间直接给空。
    assert!(
        decode_frames(&path, None, rate, 5_000, 5_000)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn cancelled_repair_stops_early() {
    let path = temp_path("cancel");
    write_tone(&path);
    let spectrogram = analyze(
        &path,
        None,
        Some(Duration::from_secs_f32(SECONDS)),
        SpectralConfig::STANDARD,
        &AtomicBool::new(false),
        &AtomicU32::new(0),
    )
    .unwrap();
    let mask = beepless_mask(&spectrogram.grid);

    let error = render(
        &path,
        None,
        &spectrogram.grid,
        &mask,
        &EditSet::default(),
        &RepairOptions::default(),
        &AtomicBool::new(true),
    )
    .unwrap_err();
    assert!(format!("{error:#}").contains("取消"));

    let _ = std::fs::remove_file(&path);
}
