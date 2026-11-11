//! 电平表：推子前 / 后的读数、静音清零、削波计数与主总线。

use super::super::meter::MeterBank;
use super::*;

fn amplitude_db(amplitude: f32) -> f32 {
    20.0 * amplitude.max(1e-9).log10()
}

/// 一轨 -6 dBFS 正弦，混一块后读数应当是「推子前 -6 dB、推子后更低」。
#[test]
fn pre_and_post_meters_differ_by_the_fader() {
    let source = write_sine("meter-fader", RATE, 1_000.0, 0.1, 0.5);
    let mut project = Project::new("电平表", RATE);
    let track = project.add_track("轨 1");
    project.add_clip(track, Clip::new(source.clone(), 0, RATE as u64 / 8));
    project.track_mut(track).unwrap().gain_db = -6.0;

    let bank = Arc::new(MeterBank::default());
    let mut mixer = mixer(&project, 0);
    mixer.attach_meters(&bank);
    let mut out = Vec::new();
    mixer.mix(&mut out, BLOCK_FRAMES).unwrap();

    let frame = bank.take();
    let level = frame
        .tracks
        .iter()
        .find(|level| level.track == track)
        .expect("混过的轨必须有读数");
    // 0.5 振幅就是 -6.02 dBFS；512 帧里 1 kHz 已经走过十个整周期，块内必到峰值。
    assert!(
        (amplitude_db(level.pre) - -6.02).abs() < 0.5,
        "推子前应当读到素材本身的电平，实测 {:.2} dB",
        amplitude_db(level.pre)
    );
    assert!(
        (amplitude_db(level.post) - -12.02).abs() < 0.5,
        "推子后要少一个推子量，实测 {:.2} dB",
        amplitude_db(level.post)
    );
    // 主总线量的是真正送出去的那一块，与推子后一致。
    assert!(
        (amplitude_db(frame.master) - -12.02).abs() < 0.5,
        "主总线读数 {:.2} dB",
        amplitude_db(frame.master)
    );
    let _ = std::fs::remove_file(&source);
}

#[test]
fn muting_a_track_drops_its_reading_instead_of_holding_it() {
    let source = write_sine("meter-mute", RATE, 1_000.0, 0.1, 0.5);
    let mut project = Project::new("静音表", RATE);
    let track = project.add_track("轨 1");
    project.add_clip(track, Clip::new(source.clone(), 0, RATE as u64 / 8));

    let bank = Arc::new(MeterBank::default());
    let mut mixer = mixer(&project, 0);
    mixer.attach_meters(&bank);
    let mut out = Vec::new();
    mixer.mix(&mut out, BLOCK_FRAMES).unwrap();
    assert!(
        bank.take().tracks.iter().any(|level| level.pre > 0.1),
        "静音之前应当先有读数"
    );

    project.track_mut(track).unwrap().mute = true;
    assert!(mixer.update_from(&project), "改静音不该重建混音器");
    mixer.mix(&mut out, BLOCK_FRAMES).unwrap();

    let frame = bank.take();
    let level = frame.tracks.iter().find(|level| level.track == track);
    let level = level.expect("静音轨也应当有一条读数");
    assert_eq!(level.pre, 0.0, "静音之后推子前要归零");
    assert_eq!(level.post, 0.0, "静音之后推子后要归零");
    assert_eq!(frame.master, 0.0, "静音轨不该给主总线留电平");
    let _ = std::fs::remove_file(&source);
}

#[test]
fn clipping_counts_on_the_overloaded_block_and_the_soft_limit_saves_the_master() {
    let source = write_sine("meter-clip", RATE, 1_000.0, 0.1, 0.8);
    let mut project = Project::new("削波", RATE);
    let track = project.add_track("轨 1");
    project.add_clip(track, Clip::new(source.clone(), 0, RATE as u64 / 8));
    // 素材 0.8 + 推子 +6 dB → 1.6，推子后越界，推子前没越界。
    project.track_mut(track).unwrap().gain_db = 6.0;

    let bank = Arc::new(MeterBank::default());
    let mut mixer = mixer(&project, 0);
    mixer.attach_meters(&bank);
    let mut out = Vec::new();
    mixer.mix(&mut out, BLOCK_FRAMES).unwrap();

    let frame = bank.take();
    let level = frame
        .tracks
        .iter()
        .find(|level| level.track == track)
        .expect("混过的轨必须有读数");
    assert_eq!(level.pre_clips, 0, "推子前没越界，不该计削波");
    assert!(level.post_clips >= 1, "推子后越界，至少要计一次");
    assert!(
        (amplitude_db(level.post) - 4.08).abs() < 0.5,
        "推子后应当读到放大之后的电平，实测 {:.2} dB",
        amplitude_db(level.post)
    );
    assert_eq!(
        frame.master_clips, 0,
        "软限幅之后不该再有越界样本（这正是限幅存在的理由）"
    );
    assert!(frame.master < 1.0, "主总线峰值应当被限幅压住");
    let _ = std::fs::remove_file(&source);
}

#[test]
fn two_hundred_tracks_with_meters_still_mix_faster_than_realtime() {
    // M1-7 的「200 轨时表更新不引起欠载」：每块每轨只写一次原子量。
    // 混 1 秒的 200 轨工程必须比实时快，否则真机就是持续欠载。
    let source = write_sine("meter-many", RATE, 1_000.0, 0.2, 0.4);
    let mut project = Project::new("200 轨", RATE);
    for index in 0..200 {
        let track = project.add_track(format!("轨 {index}"));
        project.add_clip(track, Clip::new(source.clone(), 0, RATE as u64));
    }

    let bank = Arc::new(MeterBank::default());
    let mut target = mixer(&project, 0);
    target.attach_meters(&bank);
    let mut out = Vec::new();
    let started = std::time::Instant::now();
    for _ in 0..(RATE as usize).div_ceil(BLOCK_FRAMES) {
        target.mix(&mut out, BLOCK_FRAMES).unwrap();
    }
    let elapsed = started.elapsed();

    let frame = bank.take();
    assert_eq!(frame.tracks.len(), 200, "200 条轨都该有读数");
    assert!(
        elapsed.as_secs_f64() < 1.0,
        "200 轨混 1 秒用了 {elapsed:?}，已经慢于实时"
    );
    let _ = std::fs::remove_file(&source);
}

#[test]
fn a_silent_project_reads_zero_everywhere() {
    let project = Project::new("空工程", RATE);
    let bank = Arc::new(MeterBank::default());
    let mut mixer = mixer(&project, 0);
    mixer.attach_meters(&bank);
    let mut out = Vec::new();
    mixer.mix(&mut out, BLOCK_FRAMES).unwrap();

    let frame = bank.take();
    assert!(frame.tracks.is_empty(), "没有轨道就没有读数");
    assert_eq!(frame.master, 0.0);
    assert_eq!(frame.master_clips, 0);
}
