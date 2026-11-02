//! 格式转换的端到端测试：真的转一遍，再把结果解码回来核对。
//!
//! 样本来自 `testdata/`（见 README）；没有样本、没装 ffmpeg 时对应断言跳过，
//! 不让测试依赖某台机器的环境。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use ngy_audio_engine::convert::{self, Source, TargetFormat};
use ngy_audio_engine::decode;

fn testdata(name: &str) -> Option<PathBuf> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata")
        .join(name);
    path.is_file().then_some(path)
}

fn scratch_dir(tag: &str) -> PathBuf {
    // 同一个测试二进制里的用例是并行跑的，而 tag 在 Windows 上不区分大小写
    //（"wav" 和 "WAV" 会落到同一个目录），所以再加一个进程内序号兜底，
    // 否则一个用例的 remove_dir_all 会把另一个正在读的产物删掉。
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "ngy-convert-{}-{tag}-{seq}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建临时目录");
    dir
}

/// 整条流读完，返回（采样率, 帧数）。
fn decode_length(path: &Path) -> anyhow::Result<(u32, u64)> {
    let mut decoder = decode::open(path, 48_000)?;
    let rate = decoder.spec().rate;
    let mut frames = 0u64;
    while let Some(chunk) = decoder.next_chunk()? {
        frames += (chunk.len() / 2) as u64;
    }
    Ok((rate, frames))
}

#[test]
fn wav_conversion_keeps_sample_rate_and_length() {
    let Some(input) = testdata("tone.flac") else {
        eprintln!("跳过：没有 testdata/tone.flac");
        return;
    };
    let dir = scratch_dir("wav");
    let source = Source::new(&input, None, "tone", None);
    let output = convert::output_path(&dir, &source, TargetFormat::Wav);
    let cancel = AtomicBool::new(false);
    let mut seen: Vec<Option<f32>> = Vec::new();

    convert::convert(
        &source,
        TargetFormat::Wav,
        &output,
        &cancel,
        &mut |fraction| seen.push(fraction),
    )
    .expect("转成 WAV 失败");

    let (source_rate, source_frames) = decode_length(&input).expect("解码样本失败");
    let (rate, frames) = decode_length(&output).expect("解码结果失败");
    assert_eq!(rate, source_rate, "WAV 应当保持源采样率");
    let diff = (frames as f64 - source_frames as f64).abs() / source_frames as f64;
    assert!(diff < 0.01, "帧数差太多：源 {source_frames}，结果 {frames}");
    assert!(
        seen.last()
            .copied()
            .flatten()
            .is_some_and(|value| value > 0.99),
        "最后一条进度应当到 100%：{seen:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cancelled_conversion_leaves_no_file() {
    let Some(input) = testdata("tone.flac") else {
        eprintln!("跳过：没有 testdata/tone.flac");
        return;
    };
    let dir = scratch_dir("cancel");
    let source = Source::new(&input, None, "tone", None);
    let output = convert::output_path(&dir, &source, TargetFormat::Wav);
    let cancel = AtomicBool::new(true);

    let error = convert::convert(&source, TargetFormat::Wav, &output, &cancel, &mut |_| {})
        .expect_err("取消后不该成功");
    assert!(format!("{error:#}").contains("已取消"), "{error:#}");
    assert!(!output.exists(), "取消后不该留下半成品");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 每个可用的目标格式都真转一遍。
///
/// 覆盖的是「界面列出的每一项都能落地成文件、能被解回来」：编码器名写错、
/// 容器和编码不匹配、参数不被接受，都会在这里暴露，而不是等用户点了才发现。
#[test]
fn every_available_format_converts() {
    let Some(input) = testdata("tone.flac") else {
        eprintln!("跳过：没有 testdata/tone.flac");
        return;
    };

    let mut tested = 0usize;
    for target in TargetFormat::ALL {
        if !target.available() {
            eprintln!("跳过：{} 的编码器不在这台机器的 ffmpeg 里", target.label());
            continue;
        }
        tested += 1;
        let dir = scratch_dir(target.label());
        let source = Source::new(&input, None, "tone", None);
        let output = convert::output_path(&dir, &source, target);
        let cancel = AtomicBool::new(false);
        let mut last = None;

        let result = convert::convert(&source, target, &output, &cancel, &mut |fraction| {
            last = fraction.or(last)
        });
        result.unwrap_or_else(|error| panic!("转成 {} 失败：{error:#}", target.label()));

        let size = std::fs::metadata(&output)
            .unwrap_or_else(|_| panic!("{} 没有生成文件", target.label()))
            .len();
        assert!(size > 1024, "{} 的文件太小：{size} 字节", target.label());

        let (_, frames) = decode_length(&output).expect("解码转换结果失败");
        assert!(frames > 0, "{} 解不出音频", target.label());
        assert!(last.is_some_and(|value| value > 0.99), "进度没有走到头");

        let _ = std::fs::remove_dir_all(&dir);
    }
    assert!(tested > 0, "一个格式都没转成：WAV 不该也跳过");
}

#[test]
fn converting_a_cue_segment_writes_only_that_window() {
    let Some(input) = testdata("demo.mp3") else {
        eprintln!("跳过：没有 testdata/demo.mp3");
        return;
    };
    let dir = scratch_dir("window");
    let window = ngy_audio_engine::meta::TimeWindow {
        start: std::time::Duration::from_secs(2),
        end: std::time::Duration::from_secs(5),
    };
    let source = Source::new(&input, Some(window), "分轨", Some(window.len()));
    let output = convert::output_path(&dir, &source, TargetFormat::Wav);
    let cancel = AtomicBool::new(false);

    convert::convert(&source, TargetFormat::Wav, &output, &cancel, &mut |_| {})
        .expect("转分轨失败");

    let (_, frames) = decode_length(&output).expect("解码分轨结果失败");
    let seconds = frames as f64 / 44_100.0;
    assert!(
        (2.5..=5.5).contains(&seconds),
        "分轨时长应当是 3 秒左右，实际 {seconds:.2} 秒"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cancel_flag_is_checked_after_start() {
    let Some(input) = testdata("long.mp3") else {
        eprintln!("跳过：没有 testdata/long.mp3");
        return;
    };
    let dir = scratch_dir("mid-cancel");
    let source = Source::new(&input, None, "long", None);
    let output = convert::output_path(&dir, &source, TargetFormat::Wav);
    let cancel = AtomicBool::new(false);

    let result = convert::convert(&source, TargetFormat::Wav, &output, &cancel, &mut |_| {
        // 第一块写完就要求取消：等价于用户在转换途中点了取消。
        cancel.store(true, Ordering::Relaxed);
    });
    assert!(result.is_err(), "取消后应当返回错误");
    assert!(!output.exists(), "取消后不该留下半成品");

    let _ = std::fs::remove_dir_all(&dir);
}
