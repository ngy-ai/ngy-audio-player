//! 参数快照：连续改值不重建混音器，只重算系数。

use super::*;

#[test]
fn a_thousand_gain_changes_do_not_rebuild_the_mixer() {
    let Some(source) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let mut project = Project::new("测试", RATE);
    let track = project.add_track("轨 1");
    project.add_clip(track, Clip::new(source, 0, RATE as u64));

    let params = Arc::new(ParamSnapshot::new());
    let mut mixer = Mixer::new(&project, 0, params.clone());
    let builds = build_count();
    let mut out = Vec::new();

    for step in 0..1_000 {
        // 模拟拖推子：只写快照，绝不发 SetProject。
        params.set(ParamKey::track_gain(track), -24.0 + step as f32 * 0.024);
        mixer.mix(&mut out, BLOCK_FRAMES).unwrap();
    }

    assert_eq!(build_count(), builds, "改增益不该重建混音器");
    let last = -24.0 + 999.0 * 0.024;
    let want = 10f32.powf(last / 20.0);
    assert!(
        (mixer.tracks[0].left_gain - want).abs() < 1e-4,
        "推子系数没跟上快照：{} vs {want}",
        mixer.tracks[0].left_gain
    );
}

#[test]
fn param_changes_only_recompute_coefficients() {
    let Some(source) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let mut project = Project::new("测试", RATE);
    let track = project.add_track("轨 1");
    project.add_clip(track, Clip::new(source, 0, RATE as u64));

    let params = Arc::new(ParamSnapshot::new());
    let mut mixer = Mixer::new(&project, 0, params.clone());
    let mut out = Vec::new();
    mixer.mix(&mut out, BLOCK_FRAMES).unwrap();
    assert!(
        mixer.tracks[0].clips[0].has_decoder(),
        "第一块应当开了解码器"
    );

    let builds = build_count();
    // 声像和增益一起改，混音器只该重算系数。
    params.set(ParamKey::track_pan(track), -1.0);
    params.set(ParamKey::track_gain(track), -6.0);
    mixer.mix(&mut out, BLOCK_FRAMES).unwrap();

    assert_eq!(build_count(), builds);
    assert!(
        mixer.tracks[0].clips[0].has_decoder(),
        "改参数不该把解码器关掉重开"
    );
    assert_eq!(
        mixer.tracks[0].right_gain, 0.0,
        "声像打到最左，右声道应当为零"
    );
    assert!(mixer.tracks[0].left_gain > 0.0);
}
