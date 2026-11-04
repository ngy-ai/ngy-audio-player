//! 真实输出设备上的 DAW 传输测试；没有设备或样本时自动跳过。

use std::path::PathBuf;
use std::time::Duration;

use ngy_daw::engine::DawEngine;
use ngy_daw::time::{frames_to_seconds, seconds_to_frames};
use ngy_daw::{Clip, Project};

#[test]
fn selection_loop_wraps_without_stopping() {
    let rate = 48_000;
    let sample = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/tone.wav");
    if !sample.exists() {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    }
    let mut engine = match DawEngine::new(rate) {
        Ok(engine) => engine,
        Err(error) => {
            eprintln!("跳过：没有可用的音频输出设备：{error}");
            return;
        }
    };

    let mut project = Project::new("循环测试", rate);
    let track = project.add_track("A");
    project.add_clip(track, Clip::new(sample, 0, seconds_to_frames(1.2, rate)));
    let start = seconds_to_frames(0.2, rate);
    let end = seconds_to_frames(0.5, rate);
    engine.set_project(project);
    engine.set_loop(Some((start, end)));
    engine.seek(start);
    engine.play();

    for _ in 0..100 {
        if engine.is_playing() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(engine.is_playing(), "循环播放没有启动");

    let mut previous = None;
    let mut wrapped = false;
    for _ in 0..60 {
        std::thread::sleep(Duration::from_millis(20));
        let position = engine.position_seconds();
        assert!(
            (frames_to_seconds(start, rate) - 0.02..=frames_to_seconds(end, rate) + 0.02)
                .contains(&position),
            "循环播放头越出选区：{position}"
        );
        if previous.is_some_and(|previous| previous > 0.42 && position < 0.3) {
            wrapped = true;
        }
        previous = Some(position);
    }

    assert!(wrapped, "至少应观察到一次从终点回到起点");
    assert!(engine.is_playing(), "循环不应触发工程结束");
    assert_eq!(engine.error(), None, "循环期间出现解码错误");

    // 模拟设备切换：不重建工程，直接替换输出流，循环仍应继续。
    engine.reopen_output().expect("DAW 重开输出失败");
    for _ in 0..100 {
        if engine.is_playing() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(engine.is_playing(), "重开输出后没有恢复播放");
    for _ in 0..15 {
        std::thread::sleep(Duration::from_millis(20));
        let position = engine.position_seconds();
        assert!(
            (frames_to_seconds(start, rate) - 0.02..=frames_to_seconds(end, rate) + 0.02)
                .contains(&position),
            "恢复后播放头越出循环：{position}"
        );
    }
    assert_eq!(engine.error(), None, "恢复后出现解码错误");
    engine.pause();
}

#[test]
fn dragging_the_fader_never_stalls_playback() {
    let rate = 48_000;
    let sample = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/tone.wav");
    if !sample.exists() {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    }
    let mut engine = match DawEngine::new(rate) {
        Ok(engine) => engine,
        Err(error) => {
            eprintln!("跳过：没有可用的音频输出设备：{error}");
            return;
        }
    };

    let mut project = Project::new("推子测试", rate);
    let track = project.add_track("A");
    // 10 秒足够长，推子写完之前工程不会自然结束。
    project.add_clip(track, Clip::new(sample, 0, rate as u64 * 10));
    engine.set_project(project);
    engine.seek(0);
    engine.play();
    for _ in 0..100 {
        if engine.is_playing() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(engine.is_playing(), "播放没有启动");

    let before = engine.position_seconds();
    // 模拟一次连续拖动：全部走参数快照，不发 SetProject。
    for step in 0..1_000 {
        engine.set_track_gain(track, -24.0 + step as f32 * 0.024);
        engine.set_track_pan(track, step as f32 / 1_000.0);
    }
    std::thread::sleep(Duration::from_millis(100));

    let after = engine.position_seconds();
    assert!(after > before, "拖推子期间播放头停住了：{before} → {after}");
    assert_eq!(engine.error(), None, "拖推子期间出现错误");
    assert!(engine.params_version() > 1, "参数快照没有收到写入");
    engine.pause();
}
