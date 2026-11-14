//! 真实输出设备上的 DAW 传输测试；没有设备或样本时自动跳过。

use std::path::PathBuf;
use std::time::Duration;

use ngy_daw::engine::DawEngine;
use ngy_daw::project::{AutomationMode, AutomationPoint, ParamTarget};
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
    let engine = match DawEngine::new(rate) {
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

#[test]
fn seeking_a_marker_frame_has_zero_error() {
    // E3-1「点标尺上的标记能定位到该帧（误差 0）」在引擎这一侧的保证：
    // 界面把标记的 `position` 直接交给 `seek(frames)`，这里验帧不会被秒换算吃掉。
    let rate = 48_000;
    let sample = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/tone.wav");
    if !sample.exists() {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    }
    let engine = match DawEngine::new(rate) {
        Ok(engine) => engine,
        Err(error) => {
            eprintln!("跳过：没有可用的音频输出设备：{error}");
            return;
        }
    };
    let mut project = Project::new("定位测试", rate);
    let track = project.add_track("A");
    project.add_clip(track, Clip::new(sample, 0, rate as u64 * 10));
    engine.set_project(project);

    for frames in [0, 1, 47_999, 96_000 + 12_345, rate as u64 * 5] {
        engine.seek(frames);
        let mut landed = false;
        for _ in 0..60 {
            if engine.position_frames() == frames {
                landed = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            landed,
            "定位到 {frames} 帧应当零误差，实际 {}",
            engine.position_frames()
        );
    }
    assert_eq!(engine.error(), None, "定位期间不该出错");
}

#[test]
fn the_playing_automation_value_follows_the_curve() {
    // 回读值是混音线程每块写一次的：离线渲染与纯混音器单测都走不到这条路径，
    // 只能靠真实设备验「界面读到的确实是正在走的那个数」。
    let rate = 48_000;
    let sample = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/tone.wav");
    if !sample.exists() {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    }
    let engine = match DawEngine::new(rate) {
        Ok(engine) => engine,
        Err(error) => {
            eprintln!("跳过：没有可用的音频输出设备：{error}");
            return;
        }
    };

    let mut project = Project::new("回读测试", rate);
    let track = project.add_track("A");
    project.add_clip(track, Clip::new(sample, 0, rate as u64 * 10));
    let lane = project.add_automation(ParamTarget::track_param(track, "gain"));
    // 4 秒从 -60 走到 0 dB：起点、斜率都能从读数上看出来。
    project.automation[0].points = vec![
        AutomationPoint::new(0, -60.0),
        AutomationPoint::new(rate as u64 * 4, 0.0),
    ];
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

    let mut seen = Vec::new();
    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(50));
        if let Some((_, value)) = engine
            .automation_values()
            .into_iter()
            .find(|(id, _)| *id == lane)
        {
            seen.push(value);
        }
    }

    assert!(
        seen.len() >= 5,
        "回读值应当每块都在更新，实际只读到 {} 次",
        seen.len()
    );
    // 解码侧本来就跑在「已经听到」的前面（输出缓冲两秒），所以第一个读数不是
    // 曲线起点；能断言的是「它在斜坡上、只往上走、而且盖过了 0 dB 的手动值」。
    let first = seen[0];
    let last = seen.last().copied().unwrap_or_default();
    assert!(
        seen.iter().all(|value| (-60.0..=-1.0).contains(value)),
        "回读值应当落在曲线范围内：{seen:?}"
    );
    assert!(
        last > first + 0.5,
        "一秒的斜坡上读数该往前走，实际 {first} → {last}"
    );
    assert!(
        seen.windows(2).all(|pair| pair[1] >= pair[0] - 0.01),
        "斜坡上的回读值不该回退：{seen:?}"
    );
    assert_eq!(engine.error(), None, "回读期间出现错误");
    engine.pause();
}

#[test]
fn a_fader_move_is_recorded_into_the_lane() {
    // 录制点在混音线程里按块采样，离线渲染走不到这条路径，只能靠真实设备验。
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

    let mut project = Project::new("写入测试", rate);
    let track = project.add_track("A");
    project.add_clip(track, Clip::new(sample, 0, rate as u64 * 10));
    let lane = project.add_automation(ParamTarget::track_param(track, "gain"));
    project.automation[0].mode = AutomationMode::Touch;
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

    engine.set_automation_write(vec![lane]);
    for step in 0..40 {
        engine.set_track_gain(track, -24.0 + step as f32 * 0.3);
        std::thread::sleep(Duration::from_millis(10));
        assert!(engine.is_playing(), "录制期间播放停住了，第 {step} 步");
    }
    engine.set_automation_write(Vec::new());
    std::thread::sleep(Duration::from_millis(50));

    let points = engine.take_automation_writes();
    assert_eq!(
        engine.automation_writes_dropped(),
        0,
        "队列不该在这么短的一段里溢出"
    );
    assert!(
        points.len() >= 3,
        "至少应当录到起点、拐点和终点，实际只有 {} 个",
        points.len()
    );
    assert!(
        points.iter().all(|point| point.lane == lane),
        "点录到了别的曲线上"
    );
    assert!(
        points
            .windows(2)
            .all(|pair| pair[1].position >= pair[0].position),
        "录制点必须按时间递增"
    );

    let first = points.first().unwrap().value;
    let last = points.last().unwrap().value;
    assert!((first - -24.0).abs() < 1.0, "起点应是 -24 dB，实际 {first}");
    assert!(
        (last - -12.3).abs() < 1.0,
        "终点应接近最后一次设置值 -12.3 dB，实际 {last}"
    );
    assert_eq!(engine.error(), None, "录制期间出现错误");
    engine.pause();
}
