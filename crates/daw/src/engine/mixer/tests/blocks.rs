//! 块推进与片段：游标、静音、就地更新的判定，外加交叉淡化。

use super::*;

#[test]
fn empty_project_mixes_silence() {
    let project = Project::new("空", RATE);
    let mut mixer = mixer(&project, 0);
    let mut out = Vec::new();
    mixer.mix(&mut out, BLOCK_FRAMES).unwrap();
    assert_eq!(out.len(), BLOCK_FRAMES * 2);
    assert!(out.iter().all(|sample| *sample == 0.0));
    assert_eq!(mixer.position(), BLOCK_FRAMES as u64);
}

#[test]
fn clip_before_its_start_stays_silent() {
    let Some(source) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let mut project = Project::new("测试", RATE);
    let track = project.add_track("轨 1");
    let mut clip = Clip::new(source, RATE as u64, RATE as u64);
    clip.fade_in = 0;
    project.add_clip(track, clip);

    let mut mixer = mixer(&project, 0);
    let mut out = Vec::new();
    mixer.mix(&mut out, BLOCK_FRAMES).unwrap();
    assert!(
        out.iter().all(|sample| *sample == 0.0),
        "片段起点之前不该有声音"
    );
}

#[test]
fn clip_produces_sound_at_its_start() {
    let Some(source) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let mut project = Project::new("测试", RATE);
    let track = project.add_track("轨 1");
    project.add_clip(track, Clip::new(source, 0, RATE as u64));

    let mut mixer = mixer(&project, 0);
    let mut out = Vec::new();
    mixer.mix(&mut out, BLOCK_FRAMES).unwrap();
    let peak = out
        .iter()
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
    assert!(peak > 0.01, "片段起点处应该有声，实际峰值 {peak}");
}

#[test]
fn seek_into_the_middle_skips_the_clip_head() {
    let Some(source) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let mut project = Project::new("测试", RATE);
    let track = project.add_track("轨 1");
    project.add_clip(track, Clip::new(source, 0, RATE as u64));

    let mut mixer = mixer(&project, RATE as u64 / 2);
    let mut out = Vec::new();
    mixer.mix(&mut out, BLOCK_FRAMES).unwrap();
    let peak = out
        .iter()
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
    assert!(peak > 0.01, "片段中段应该有声，实际峰值 {peak}");
}

#[test]
fn muted_track_contributes_nothing() {
    let Some(source) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let mut project = Project::new("测试", RATE);
    let track = project.add_track("轨 1");
    project.add_clip(track, Clip::new(source, 0, RATE as u64));
    project.track_mut(track).unwrap().mute = true;

    let mut mixer = mixer(&project, 0);
    let mut out = Vec::new();
    mixer.mix(&mut out, BLOCK_FRAMES).unwrap();
    assert!(out.iter().all(|sample| *sample == 0.0));
}

#[test]
fn update_from_reuses_streams_when_only_gain_changes() {
    let Some(source) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let mut project = Project::new("测试", RATE);
    let track = project.add_track("轨 1");
    project.add_clip(track, Clip::new(source, 0, RATE as u64));

    let mut mixer = mixer(&project, 0);
    let before = mixer.tracks[0].left_gain;

    project.track_mut(track).unwrap().gain_db = -6.0;
    assert!(mixer.update_from(&project), "只改增益不该触发重建");
    assert!(mixer.tracks[0].left_gain < before, "增益应该变小");
}

#[test]
fn update_from_rejects_clip_moves() {
    let Some(source) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let mut project = Project::new("测试", RATE);
    let track = project.add_track("轨 1");
    let clip_id = project
        .add_clip(track, Clip::new(source, 0, RATE as u64))
        .unwrap();

    let mut mixer = mixer(&project, 0);
    project.move_clip(clip_id, 4_800);
    assert!(
        !mixer.update_from(&project),
        "片段位置变了必须重建，否则解码游标会错位"
    );
}

#[test]
fn single_track_passes_the_source_through_sample_by_sample() {
    let Some(source) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    // 工程率和素材一致，链路里就不会掺进重采样，比对才能是逐样本的。
    let rate = 44_100;
    let mut project = Project::new("直通", rate);
    let track = project.add_track("轨 1");
    project.add_clip(track, Clip::new(source.clone(), 0, rate as u64));

    let mut mixer = mixer(&project, 0);
    let mut out = Vec::new();
    mixer.mix(&mut out, BLOCK_FRAMES).unwrap();

    let mut decoder = ngy_audio_engine::decode::open(&source, rate).unwrap();
    let mut reference = Vec::new();
    while reference.len() < out.len() {
        let Some(chunk) = decoder.next_chunk().unwrap() else {
            break;
        };
        reference.extend_from_slice(&chunk);
    }
    reference.truncate(out.len());
    assert_eq!(reference.len(), out.len(), "参考信号比混音结果短");

    // 这条链上唯一的后处理是主输出软限幅，比对时同样套一遍。
    let expected: Vec<f32> = reference.iter().map(|sample| soft_limit(*sample)).collect();
    for (index, (actual, want)) in out.iter().zip(&expected).enumerate() {
        assert_eq!(actual, want, "第 {index} 个样本被改动");
    }
}

#[test]
fn mixing_a_thousand_blocks_does_not_allocate() {
    let Some(source) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let mut project = Project::new("测试", RATE);
    let track = project.add_track("轨 1");
    project.add_clip(track, Clip::new(source, 0, RATE as u64));

    let mut mixer = mixer(&project, 0);
    let mut out = Vec::new();
    mixer.mix(&mut out, BLOCK_FRAMES).unwrap();

    let track_capacity: Vec<usize> = mixer.tracks.iter().map(|t| t.buffer.capacity()).collect();
    let out_capacity = out.capacity();
    for _ in 0..1_000 {
        mixer.mix(&mut out, BLOCK_FRAMES).unwrap();
    }

    let after: Vec<usize> = mixer.tracks.iter().map(|t| t.buffer.capacity()).collect();
    assert_eq!(after, track_capacity, "轨道缓冲在 mix 里重新分配了");
    assert_eq!(out.capacity(), out_capacity, "输出缓冲在 mix 里重新分配了");
    assert_eq!(out.len(), BLOCK_FRAMES * 2);
}

#[test]
fn muted_track_keeps_its_buffer_empty_and_leaves_others_alone() {
    let Some(source) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let build = |mute_second: bool| {
        let mut project = Project::new("测试", RATE);
        let first = project.add_track("轨 1");
        let second = project.add_track("轨 2");
        project.add_clip(first, Clip::new(source.clone(), 0, RATE as u64));
        project.add_clip(second, Clip::new(source.clone(), 0, RATE as u64));
        if mute_second {
            project.track_mut(second).unwrap().mute = true;
        }
        project
    };

    let solo_project = {
        let mut project = build(false);
        project.tracks.truncate(1);
        project
    };
    let mut solo_mixer = mixer(&solo_project, 0);
    let mut solo_out = Vec::new();
    solo_mixer.mix(&mut solo_out, BLOCK_FRAMES).unwrap();

    let muted = build(true);
    let mut mixer = mixer(&muted, 0);
    let mut out = Vec::new();
    mixer.mix(&mut out, BLOCK_FRAMES).unwrap();

    assert!(
        mixer.tracks[1].buffer.is_empty(),
        "静音轨不该填缓冲，白白吃解码开销"
    );
    assert_eq!(out, solo_out, "静音一轨不该影响另一轨的输出");
}

#[test]
fn update_from_rejects_track_count_changes() {
    let project = Project::new("测试", RATE);
    let mut mixer = mixer(&project, 0);

    let mut bigger = project.clone();
    bigger.add_track("新轨");
    assert!(!mixer.update_from(&bigger));
}

#[test]
fn crossfade_in_rises_as_a_quarter_sine() {
    let clip = Clip::new("a.wav".into(), 0, 1000);
    let stream = ClipStream::new(&clip, RATE, 0, 1000, 0);

    assert!(stream.crossfade_gain(0).abs() < 1e-6, "起点应当静音");
    // 中点：sin(45°) ≈ 0.7071，两段功率加起来才恒定。
    assert!((stream.crossfade_gain(500) - 0.707_106_77).abs() < 1e-4);
    assert!(stream.crossfade_gain(999) > 0.999, "快到末端应当接近满音量");
}

#[test]
fn crossfade_out_falls_to_silence_at_the_end() {
    let clip = Clip::new("a.wav".into(), 0, 1000);
    let stream = ClipStream::new(&clip, RATE, 0, 0, 1000);

    assert!(stream.crossfade_gain(0) > 0.999);
    assert!((stream.crossfade_gain(500) - 0.707_106_77).abs() < 1e-4);
    assert!(stream.crossfade_gain(1000).abs() < 1e-6);
}

#[test]
fn the_fade_curve_does_not_touch_crossfades() {
    // 重叠区固定等功率：换了手设曲线，自动交叉的系数也不该动。
    let mut clip = Clip::new("a.wav".into(), 0, 1000);
    clip.fade_curve = FadeCurve::SCurve;
    let stream = ClipStream::new(&clip, RATE, 0, 500, 500);

    assert!(stream.crossfade_gain(0).abs() < 1e-6);
    assert!((stream.crossfade_gain(250) - 0.707_106_77).abs() < 1e-4);
    assert_eq!(clip.fade_factor(250), 1.0, "曲线只管手设的淡化");
}

#[test]
fn mix_path_has_no_locks_or_blocking_receives() {
    // 混音路径上出现锁或阻塞读就说明设计走样了，扫源码兜底：
    // 这几条规则没法靠类型系统保证，只能挡住最明显的写法。
    for source in [
        include_str!("../mixdown.rs"),
        include_str!("../track.rs"),
        include_str!("../clip.rs"),
        include_str!("../effect.rs"),
        include_str!("../../params.rs"),
    ] {
        for banned in ["Mutex", "RwLock", "recv(", ".lock("] {
            assert!(!source.contains(banned), "混音路径里出现了 {banned}");
        }
    }
}
