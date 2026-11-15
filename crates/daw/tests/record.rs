//! 真机录音：需要可用的输入设备，没有就跳过。
//!
//! 会话本身（写盘、长度、放弃）在 `engine::record` 的单元测试里用合成块验过；
//! 这里验的是真实那条链路：开麦 → 混音线程搬样本 → 落盘 → 长度与播放头对得上。

use std::path::{Path, PathBuf};
use std::time::Duration;

use ngy_audio_engine::decode;
use ngy_daw::engine::{DawEngine, Punch};
use ngy_daw::project::{Clip, Project};

const RATE: u32 = 48_000;

fn temp_path(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "ngy-daw-record-it-{}-{tag}.wav",
        std::process::id()
    ))
}

/// 打不开输出设备就没法验播头，直接跳过。
fn open_engine() -> Option<DawEngine> {
    match DawEngine::new(RATE) {
        Ok(engine) => Some(engine),
        Err(error) => {
            eprintln!("跳过：打不开输出设备（{error:#}）");
            None
        }
    }
}

#[test]
fn three_seconds_of_input_lands_on_disk() {
    let Some(mut engine) = open_engine() else {
        return;
    };
    // 工程里先放一段素材：一是给时间线长度，二是让「录到有内容的轨上」也走过一遍。
    let tone = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/tone.wav");
    if !tone.is_file() {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    }
    let mut project = Project::new("录音", RATE);
    let track = project.add_track("麦克风");
    project.add_clip(track, Clip::new(tone, 0, RATE as u64 * 5));
    engine.set_project(project);
    // 从第 1 秒开始录：录音要跟着播放头走，而不是永远从 0。
    engine.seek(RATE as u64);
    std::thread::sleep(Duration::from_millis(150));

    let path = temp_path("three-secs");
    if let Err(error) = engine.start_recording(track, &path, None, None) {
        eprintln!("跳过：没有可用的输入设备（{error:#}）");
        return;
    }
    assert!(engine.is_recording());
    std::thread::sleep(Duration::from_secs(3));
    let takes = engine.stop_recording().unwrap();
    assert!(!engine.is_recording());
    assert_eq!(takes.len(), 1, "没开循环就只该有一段");
    let take = takes.first().unwrap();

    // 落点就是按下录音时的播放头。
    assert_eq!(take.start, RATE as u64, "片段该放在第 1 秒");

    // 「播放头走了多远」与「写进文件多少帧」是两个独立测出来的数：
    // 前者来自输出设备时钟，后者来自输入设备时钟。这里只兜住「明显不对」
    // （丢帧、时钟漂移、片段被截断），不追求 10 ms 以内。
    //
    // 实测差值 10~20 ms（1~2 个混音块），来自输入设备自己的采集缓冲：
    // cpal 不报这块延迟，宿主既测不出也补不掉。想再准，得让用户量一次回路延迟。
    let played = take.played as f64 / f64::from(RATE);
    let recorded = take.frames as f64 / f64::from(RATE);
    assert_eq!(take.frames, take.file.frames, "只有一段时就是整份文件");
    assert!(
        (played - recorded).abs() < 0.03,
        "播放头走了 {played:.4}s，文件里只有 {recorded:.4}s"
    );
    assert!(recorded > 2.5, "只录到 {recorded:.3}s，太短了");

    // 文件长度与 24 bit 立体声的头对得上，且能被解码回来。
    assert_eq!(
        std::fs::metadata(&take.file.path).unwrap().len(),
        44 + take.file.frames * 6,
        "文件长度应当等于落盘帧数"
    );
    let mut decoder = decode::open(&take.file.path, RATE).unwrap();
    assert_eq!(decoder.spec().rate, RATE);
    assert_eq!(decoder.spec().channels, 2);
    let mut frames = 0;
    while let Some(chunk) = decoder.next_chunk().unwrap() {
        frames += chunk.len() / 2;
    }
    assert_eq!(frames as u64, take.file.frames);

    let _ = std::fs::remove_file(&take.file.path);
}

#[test]
fn a_punch_take_keeps_only_the_range() {
    let Some(mut engine) = open_engine() else {
        return;
    };
    let tone = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/tone.wav");
    if !tone.is_file() {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    }
    let mut project = Project::new("区间录音", RATE);
    let track = project.add_track("麦克风");
    project.add_clip(track, Clip::new(tone, 0, RATE as u64 * 5));
    engine.set_project(project);
    // 从第 0.5 秒起播，区间是 1–3 秒：前半秒是预卷，不该进文件。
    engine.seek(RATE as u64 / 2);
    std::thread::sleep(Duration::from_millis(150));

    let path = temp_path("punch");
    let punch = Punch::new(RATE as u64, RATE as u64 * 3);
    if let Err(error) = engine.start_recording(track, &path, punch, None) {
        eprintln!("跳过：没有可用的输入设备（{error:#}）");
        return;
    }
    // 播到区间末尾之外再多等一秒：多出来的部分不能写进文件。
    std::thread::sleep(Duration::from_secs(4));
    let takes = engine.stop_recording().unwrap();
    let take = takes.first().expect("区间录音只该有一段");

    assert_eq!(
        take.start, RATE as u64,
        "片段该落在区间开头，而不是按下录音的位置"
    );
    assert_eq!(take.played, 2 * RATE as u64, "应有长度按区间算，不算预卷");
    // 播放头走了近 4 秒，文件里只该有区间那 2 秒；差几帧是采集缓冲的边界误差。
    let written = take.frames as i64;
    let expected = 2 * RATE as i64;
    assert!(
        (written - expected).abs() <= 512,
        "区间 2 秒，文件里却有 {} 帧",
        take.frames
    );
    assert_eq!(
        std::fs::metadata(&take.file.path).unwrap().len(),
        44 + take.file.frames * 6,
        "文件长度应当等于区间落盘帧数"
    );

    let _ = std::fs::remove_file(&take.file.path);
}

#[test]
fn a_looped_take_is_cut_into_one_piece_per_lap() {
    // 循环区间 1–2 秒、录 2.4 秒：引擎应当按圈切开，每圈一段、首尾相接。
    let Some(mut engine) = open_engine() else {
        return;
    };
    let tone = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/tone.wav");
    if !tone.is_file() {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    }
    let span = RATE as u64;
    let mut project = Project::new("循环录音", RATE);
    let track = project.add_track("麦克风");
    project.add_clip(track, Clip::new(tone, 0, RATE as u64 * 5));
    engine.set_project(project);
    engine.set_loop(Some((span, 2 * span)));
    engine.seek(span);
    std::thread::sleep(Duration::from_millis(150));

    let path = temp_path("loop");
    if let Err(error) = engine.start_recording(track, &path, None, Some((span, 2 * span))) {
        eprintln!("跳过：没有可用的输入设备（{error:#}）");
        return;
    }
    std::thread::sleep(Duration::from_millis(2_400));
    let takes = engine.stop_recording().unwrap();

    assert!(
        takes.len() >= 3,
        "2.4 秒的 1 秒循环该交出至少 3 段，实际 {}",
        takes.len()
    );
    let mut offset = 0;
    for (index, take) in takes.iter().enumerate() {
        assert_eq!(take.file.path, path, "各圈共用一个文件");
        assert_eq!(take.offset, offset, "offset 要首尾相接");
        offset += take.frames;
        assert!(
            take.start >= span && take.start < 2 * span,
            "第 {} 圈落在了区间外：{}",
            index + 1,
            take.start
        );
        // 中间那些圈必须是整圈：切分按样本做，差一帧都说明有缝。
        let last = index + 1 == takes.len();
        if index > 0 && !last {
            assert_eq!(
                take.frames,
                span,
                "第 {} 圈不是整圈：{} 帧",
                index + 1,
                take.frames
            );
        }
        assert!(take.frames > 0, "第 {} 圈一帧都没录到", index + 1);
    }
    // 文件里就是一整串圈：各圈帧数之和等于文件帧数（差值是队列满时丢的帧，
    // 真丢了说明磁盘跟不上，那是另一回事，这里只兜住「差一整块」）。
    let written: u64 = takes.iter().map(|take| take.frames).sum();
    assert!(
        written.abs_diff(takes[0].file.frames) <= 512,
        "各圈合计 {written} 帧，文件里 {} 帧",
        takes[0].file.frames
    );
    assert!(
        takes.last().is_some_and(|take| take.frames < span),
        "最后一段是没录满的那圈"
    );

    // 文件本身能被解码，帧数与交回的一致。
    let mut decoder = decode::open(&path, RATE).unwrap();
    let mut frames = 0u64;
    while let Some(chunk) = decoder.next_chunk().unwrap() {
        frames += (chunk.len() / 2) as u64;
    }
    assert_eq!(frames, takes[0].file.frames);

    let _ = std::fs::remove_file(&path);
}

#[test]
fn stopping_without_starting_is_an_error() {
    let Some(mut engine) = open_engine() else {
        return;
    };
    let cause = match engine.stop_recording() {
        Ok(takes) => panic!(
            "没在录音却交回了 {} 段、{} 帧",
            takes.len(),
            takes.first().map(|take| take.file.frames).unwrap_or(0)
        ),
        Err(error) => error.to_string(),
    };
    assert!(cause.contains("没有在录音"), "错误信息不对：{cause}");
}
