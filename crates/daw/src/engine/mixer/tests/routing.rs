//! 总线路由：子轨汇总、嵌套推子、静音传播。

use super::*;

#[test]
fn a_bus_processes_its_children_sum_once() {
    let source = write_sine("bus-once", RATE, 1_000.0, 0.3, 0.3);
    let build = |compressor_per_track: bool| {
        let mut project = Project::new("总线", RATE);
        let bus = project.add_bus("总线");
        let mut tracks = Vec::new();
        for index in 0..2 {
            let track = project.add_track(format!("轨 {index}"));
            project.add_clip(track, Clip::new(source.clone(), 0, RATE as u64 / 4));
            tracks.push(track);
        }
        if compressor_per_track {
            for track in &tracks {
                add_compressor(&mut project, *track);
            }
        } else {
            for track in &tracks {
                project.set_track_output(*track, Some(bus)).unwrap();
            }
            add_compressor(&mut project, bus);
        }
        project
    };

    // 每条子轨各压一次：两个 0.11 相加。
    let per_track = mix_all(&build(true));
    // 总线只压一次：0.6 被压到 ~0.12。
    let per_bus = mix_all(&build(false));

    let from = (RATE as usize / 10) * 2;
    let ratio = rms(&per_bus[from..]) / rms(&per_track[from..]);
    assert!(
        ratio < 0.75,
        "总线应当只处理一次汇总信号，实测比值 {ratio}（接近 1 说明每条子轨各压了一遍）"
    );
    let _ = std::fs::remove_file(&source);
}

#[test]
fn nested_buses_apply_faders_in_order() {
    let Some(source) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };

    // A → B(-6) → C(-6) → 主总线：总衰减应当是 -12 dB。
    let mut nested = Project::new("嵌套", RATE);
    let track = nested.add_track("A");
    nested.add_clip(track, Clip::new(source.clone(), 0, RATE as u64));
    let bus_b = nested.add_bus("B");
    let bus_c = nested.add_bus("C");
    nested.set_track_output(track, Some(bus_b)).unwrap();
    nested.set_track_output(bus_b, Some(bus_c)).unwrap();
    nested.track_mut(bus_b).unwrap().gain_db = -6.0;
    nested.track_mut(bus_c).unwrap().gain_db = -6.0;

    // 平铺对照：一条轨直接 -12 dB。
    let mut flat = Project::new("平铺", RATE);
    let flat_track = flat.add_track("A");
    flat.add_clip(flat_track, Clip::new(source, 0, RATE as u64));
    flat.track_mut(flat_track).unwrap().gain_db = -12.0;

    let nested_out = mix_all(&nested);
    let flat_out = mix_all(&flat);
    let difference_db = 20.0 * (rms(&nested_out) / rms(&flat_out)).log10();
    assert!(
        difference_db.abs() < 0.05,
        "串联推子应当等价于一次 -12 dB，实测差 {difference_db} dB"
    );
}

#[test]
fn three_tracks_into_a_bus_match_a_manual_sum() {
    let Some(source) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };

    // 三条轨（-3 / -6 / -9）进总线 A（-6）：等价于平铺 -9 / -12 / -15。
    let mut routed = Project::new("总线", RATE);
    let bus = routed.add_bus("A");
    for gain in [-3.0f32, -6.0, -9.0] {
        let track = routed.add_track(format!("轨 {gain}"));
        routed.add_clip(track, Clip::new(source.clone(), 0, RATE as u64));
        routed.track_mut(track).unwrap().gain_db = gain;
        routed.set_track_output(track, Some(bus)).unwrap();
    }
    routed.track_mut(bus).unwrap().gain_db = -6.0;

    let mut flat = Project::new("平铺", RATE);
    for gain in [-9.0f32, -12.0, -15.0] {
        let track = flat.add_track(format!("轨 {gain}"));
        flat.add_clip(track, Clip::new(source.clone(), 0, RATE as u64));
        flat.track_mut(track).unwrap().gain_db = gain;
    }

    let routed_out = mix_all(&routed);
    let flat_out = mix_all(&flat);
    let difference_db = 20.0 * (rms(&routed_out) / rms(&flat_out)).log10();
    assert!(
        difference_db.abs() < 0.05,
        "总线增益应当同时作用于所有子轨，实测差 {difference_db} dB"
    );
}

#[test]
fn muting_a_bus_silences_all_its_children() {
    let Some(source) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let mut project = Project::new("总线静音", RATE);
    let bus = project.add_bus("A");
    for index in 0..2 {
        let track = project.add_track(format!("轨 {index}"));
        project.add_clip(track, Clip::new(source.clone(), 0, RATE as u64));
        project.set_track_output(track, Some(bus)).unwrap();
    }
    // 先确认这条链本来是有声的。
    assert!(mix_all(&project).iter().any(|sample| sample.abs() > 0.0));

    project.track_mut(bus).unwrap().mute = true;
    let muted = mix_all(&project);
    assert!(
        muted.iter().all(|sample| *sample == 0.0),
        "总线静音后子轨不该再漏出声音"
    );
}

#[test]
fn a_hundred_tracks_in_ten_levels_mix_without_panicking() {
    let Some(source) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let mut project = Project::new("大工程", RATE);

    // 10 层总线，最外层送主总线。
    let mut levels = Vec::new();
    let mut previous: Option<u64> = None;
    for index in 0..10 {
        let bus = project.add_bus(format!("层 {index}"));
        if let Some(previous) = previous {
            project.set_track_output(bus, Some(previous)).unwrap();
        }
        previous = Some(bus);
        levels.push(bus);
    }

    for index in 0..100 {
        let track = project.add_track(format!("轨 {index}"));
        project.add_clip(track, Clip::new(source.clone(), 0, RATE as u64));
        project
            .set_track_output(track, Some(levels[index % levels.len()]))
            .unwrap();
    }

    let mut mixer = mixer(&project, 0);
    let mut out = Vec::new();
    let started = std::time::Instant::now();
    for _ in 0..64 {
        mixer.mix(&mut out, BLOCK_FRAMES).unwrap();
    }
    let elapsed = started.elapsed();

    assert_eq!(out.len(), BLOCK_FRAMES * 2);
    assert!(out.iter().any(|sample| sample.abs() > 0.0), "应当混出声音");
    assert_eq!(mixer.position(), 64 * BLOCK_FRAMES as u64);
    // 64 块 ≈ 0.68 秒音频；拓扑排序是一次性开销，混音循环里不该有退化。
    assert!(
        elapsed.as_secs_f64() < 2.0,
        "100 轨 10 层混 64 块用了 {elapsed:?}，拓扑处理明显退化了"
    );
}
