//! 录音会话：写盘完整性、放弃时清理、建文件失败要早报。
//!
//! 这些用例不需要音频设备：会话只认「别人推过来的块」，和真实输入走同一条路。

use std::path::PathBuf;
use std::time::{Duration, Instant};

use ngy_audio_engine::decode;

use super::*;

const RATE: u32 = 48_000;

fn temp_path(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("ngy-daw-record-{}-{tag}.wav", std::process::id()))
}

fn constant_block(frames: usize, value: f32) -> Vec<f32> {
    let mut block = Vec::with_capacity(frames * 2);
    for frame in 0..frames {
        // 左右反相：能直接看出交错顺序有没有写反。
        block.push(if frame % 2 == 0 { value } else { -value });
        block.push(if frame % 2 == 0 { -value } else { value });
    }
    block
}

/// 等到落盘帧数追到 `target`，超时就报错而不是一直等着。
fn wait_for_written(session: &RecordSession, target: u64) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while session.written() < target {
        assert!(
            Instant::now() < deadline,
            "等了 15 秒只落盘 {} / {target} 帧",
            session.written()
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn a_three_second_take_lands_whole() {
    let path = temp_path("three-secs");
    let mut session = RecordSession::start(7, &path, RATE).unwrap();
    assert_eq!(session.track(), 7);

    let total = RATE as usize * 3;
    // 按半秒一段推，每段推完等写盘线程追上来：队列只有两秒，
    // 一口气推三秒会按设计丢帧，那是压力测试的事，这里要验的是「不丢」。
    let chunk = total / 6;
    for round in 0..6 {
        let mut pushed = 0;
        while pushed < chunk {
            let frames = (chunk - pushed).min(512);
            session.push(&constant_block(frames, 0.25));
            pushed += frames;
        }
        wait_for_written(&session, ((round + 1) * chunk) as u64);
    }
    wait_for_written(&session, total as u64);
    assert_eq!(session.written(), total as u64);
    assert_eq!(session.dropped(), 0, "按节奏推不该丢帧");

    let take = session.finish().unwrap();
    assert_eq!(take.frames, total as u64);
    assert_eq!(take.path, path);

    // 24 bit 立体声：44 字节头 + 每帧 6 字节。
    let bytes = std::fs::metadata(&take.path).unwrap().len();
    assert_eq!(bytes, 44 + total as u64 * 6, "文件长度要正好等于录音长度");

    let mut decoder = decode::open(&take.path, RATE).unwrap();
    let spec = decoder.spec();
    assert_eq!(spec.rate, RATE);
    assert_eq!(spec.channels, 2);
    let mut samples = Vec::new();
    while let Some(chunk) = decoder.next_chunk().unwrap() {
        samples.extend_from_slice(&chunk);
    }
    assert_eq!(samples.len(), total * 2);
    let peak = samples
        .iter()
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
    assert!((peak - 0.25).abs() < 1e-4, "录回来的电平变了：{peak}");
    // 头两帧左右反相：交错顺序没被写错。
    assert!(samples[0] * samples[1] < 0.0, "左右声道写反了");

    let _ = std::fs::remove_file(&take.path);
}

#[test]
fn aborting_leaves_no_file() {
    let path = temp_path("abort");
    let mut session = RecordSession::start(1, &path, RATE).unwrap();
    session.push(&constant_block(1_024, 0.1));
    wait_for_written(&session, 1_024);
    assert!(path.is_file(), "开始录音就该有文件");

    session.abort();
    assert!(!path.exists(), "放弃录音要把半截文件删掉");
}

#[test]
fn a_missing_directory_fails_at_start() {
    let path = std::env::temp_dir()
        .join("ngy-daw-record-missing-dir")
        .join("take.wav");
    let Err(cause) = RecordSession::start(1, &path, RATE) else {
        panic!("目录不存在时不该建出会话");
    };
    let cause = cause.to_string();
    assert!(
        cause.contains("创建文件失败"),
        "应当在按下录音的那一刻就报目录问题：{cause}"
    );
}
