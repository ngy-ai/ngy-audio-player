//! 导出流程的单元测试：头部回填、量化与抖动、淡入淡出、修复与真实转码。

use super::*;
use std::path::{Path, PathBuf};

fn sample(name: &str) -> Option<PathBuf> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata")
        .join(name);
    path.is_file().then_some(path)
}

fn decode_all(path: &Path) -> Vec<f32> {
    let mut decoder = decode::open(path, 48_000).unwrap();
    let mut out = Vec::new();
    while let Some(chunk) = decoder.next_chunk().unwrap() {
        out.extend_from_slice(&chunk);
    }
    out
}

#[test]
fn fade_in_starts_from_silence() {
    assert_eq!(fade_factor(0, 100, 10, 0), 0.0);
    assert!((fade_factor(5, 100, 10, 0) - 0.5).abs() < 1e-6);
    assert_eq!(fade_factor(50, 100, 10, 0), 1.0);
}

#[test]
fn fade_out_ends_at_silence() {
    assert_eq!(fade_factor(99, 100, 0, 10), 0.1);
    assert_eq!(fade_factor(100, 100, 0, 10), 0.0);
    assert_eq!(fade_factor(10, 100, 0, 10), 1.0);
}

#[test]
fn bitrate_args_only_apply_to_bitrate_formats() {
    let aac = ExportFormat::Aac.codec_args(192);
    assert!(aac.iter().any(|arg| arg == "-b:a"), "{aac:?}");
    assert!(aac.iter().any(|arg| arg == "192k"), "{aac:?}");

    // 设置文件是可以手改的，离谱的数字要夹回合理范围再交给 ffmpeg。
    let opus = ExportFormat::Opus.codec_args(9_999);
    assert!(opus.iter().any(|arg| arg == "512k"), "{opus:?}");

    let mp3 = ExportFormat::Mp3.codec_args(192);
    assert!(mp3.iter().any(|arg| arg == "192k"), "{mp3:?}");

    // 无损与质量档的格式不该带上码率参数。
    for target in [ExportFormat::Flac, ExportFormat::Ogg] {
        let args = target.codec_args(192);
        assert!(
            !args.iter().any(|arg| arg == "-b:a"),
            "{target:?}: {args:?}"
        );
    }
}

#[test]
fn every_export_format_has_a_distinct_extension() {
    let mut extensions: Vec<&str> = ExportFormat::ALL
        .iter()
        .map(|target| target.extension())
        .collect();
    let count = extensions.len();
    extensions.sort_unstable();
    extensions.dedup();
    assert_eq!(extensions.len(), count, "导出格式的扩展名撞了");
}

#[test]
fn dither_keeps_digital_silence_silent() {
    // 分轨导出靠这条：静音轨的文件要逐样本为 0，而不是 ±1 LSB 的噪声。
    let path = std::env::temp_dir().join(format!("ngy-export-silence-{}.wav", std::process::id()));
    let mut sink = WavSink::create(&path, 48_000, BitDepth::Bits16)
        .unwrap()
        .with_dither(true);
    sink.write(&vec![0.0; 960]).unwrap();
    sink.finish().unwrap();

    let samples = decode_all(&path);
    assert!(
        samples.iter().all(|sample| *sample == 0.0),
        "静音不该被抖动填成噪声"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn export_applies_gain_and_fades() {
    let Some(source) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let output =
        std::env::temp_dir().join(format!("ngy-export-{}-{}.wav", std::process::id(), "gain"));
    let plan = ExportPlan {
        source,
        window: None,
        duration: Some(Duration::from_millis(1200)),
        gain_db: 0.0,
        fade_in: 0.2,
        fade_out: 0.2,
        normalize: true,
        target_peak_db: -3.0,
        format: ExportFormat::Wav,
        output: output.clone(),
        edits: EditSet::default(),
    };
    export_wav(&plan, &AtomicBool::new(false), |_| {}).unwrap();

    let samples = decode_all(&output);
    assert!(samples.len() > 1_000, "导出的文件是空的");
    // 开头 20ms 应该接近静音，中间应该接近 -3 dBFS。
    assert!(samples[..100].iter().all(|sample| sample.abs() < 0.1));
    let peak = samples.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
    assert!(
        (peak - 0.708).abs() < 0.05,
        "归一化后峰值应约 -3 dBFS：{peak}"
    );
    let _ = std::fs::remove_file(&output);
}

#[test]
fn cancel_leaves_no_partial_file() {
    let Some(source) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let output = std::env::temp_dir().join(format!(
        "ngy-export-{}-{}.wav",
        std::process::id(),
        "cancel"
    ));
    let plan = ExportPlan {
        source,
        window: None,
        duration: Some(Duration::from_millis(1200)),
        gain_db: 0.0,
        fade_in: 0.0,
        fade_out: 0.0,
        normalize: false,
        target_peak_db: -1.0,
        format: ExportFormat::Wav,
        output: output.clone(),
        edits: EditSet::default(),
    };
    let cancel = AtomicBool::new(true);
    assert!(export_wav(&plan, &cancel, |_| {}).is_err());
    assert!(!output.exists(), "取消后不该留下半截文件");
}

#[test]
fn repair_wav_rebuilds_the_length_of_a_crashed_take() {
    let path = std::env::temp_dir().join(format!("ngy-export-repair-{}.wav", std::process::id()));
    {
        let mut sink = WavSink::create(&path, 48_000, BitDepth::Bits24).unwrap();
        // 4 帧：不调 finish 就离开作用域，头里的长度留在占位 0，
        // 和进程被杀时留下的半截录音一模一样。
        sink.write(&[0.25; 8]).unwrap();
    }
    assert_eq!(repair_wav(&path).unwrap(), 4, "按文件字节数应能算出 4 帧");

    let bytes = std::fs::read(&path).unwrap();
    let data_len = u32::from_le_bytes([bytes[40], bytes[41], bytes[42], bytes[43]]);
    assert_eq!(data_len, 4 * 6, "24 bit 立体声每帧 6 字节");

    // 修好头以后解码器才认这段素材。
    let samples = decode_all(&path);
    assert_eq!(samples.len(), 8, "4 帧立体声 = 8 个交错样本");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn repair_wav_rejects_files_it_did_not_write() {
    let path = std::env::temp_dir().join(format!("ngy-export-broken-{}.wav", std::process::id()));
    std::fs::write(&path, b"not a wav at all, just bytes").unwrap();
    assert!(repair_wav(&path).is_err(), "不是 44 字节 PCM 头就要报错");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn flac_export_goes_through_ffmpeg() {
    if !ExportFormat::Flac.available() {
        eprintln!("跳过：本机 ffmpeg 没有 flac 编码器");
        return;
    }
    let Some(source) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let output =
        std::env::temp_dir().join(format!("ngy-export-{}-{}.flac", std::process::id(), "flac"));
    let plan = ExportPlan {
        source,
        window: None,
        duration: Some(Duration::from_millis(1200)),
        gain_db: 0.0,
        fade_in: 0.0,
        fade_out: 0.0,
        normalize: false,
        target_peak_db: -1.0,
        format: ExportFormat::Flac,
        output: output.clone(),
        edits: EditSet::default(),
    };
    export(&plan, &AtomicBool::new(false), |_| {}).unwrap();

    let bytes = std::fs::read(&output).unwrap();
    assert!(bytes.len() > 1_000, "导出的 FLAC 太小");
    assert_eq!(&bytes[..4], b"fLaC", "不是 FLAC 文件");
    let _ = std::fs::remove_file(&output);
}
