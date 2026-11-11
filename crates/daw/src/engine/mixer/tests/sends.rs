//! 发送与侧链：取点位置、同目标相加、检测信号。

use super::*;

/// 建一条「轨道 + 辅助总线」的最小工程，返回 `(工程, 轨道, 辅助总线)`。
fn send_project(source: &std::path::Path) -> (Project, u64, u64) {
    let mut project = Project::new("发送", RATE);
    let track = project.add_track("轨 1");
    project.add_clip(track, Clip::new(source.to_path_buf(), 0, RATE as u64));
    let aux = project.add_bus("混响");
    (project, track, aux)
}

#[test]
fn post_fader_send_goes_silent_when_the_fader_is_down() {
    let Some(source) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let (mut project, track, aux) = send_project(&source);
    project.add_send(track, aux, Some(0.0), false).unwrap();
    // 先确认这条支路本来是有声的（辅助总线直连主总线）。
    assert!(mix_all(&project).iter().any(|value| value.abs() > 0.0));

    project.track_mut(track).unwrap().gain_db = MIN_GAIN_DB;
    let mixed = mix_all(&project);
    assert!(
        mixed.iter().all(|value| *value == 0.0),
        "post-fader 发送跟着推子走，推子到底就不该有信号"
    );
}

#[test]
fn pre_fader_send_survives_a_closed_fader() {
    let Some(source) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let (mut project, track, aux) = send_project(&source);
    project.add_send(track, aux, Some(0.0), true).unwrap();
    project.track_mut(track).unwrap().gain_db = MIN_GAIN_DB;

    let through_send = mix_all(&project);
    let peak = through_send
        .iter()
        .fold(0.0f32, |peak, value| peak.max(value.abs()));
    assert!(peak > 0.01, "pre-fader 发送不该被推子掐掉，实际峰值 {peak}");

    // 0 dB 发送 + 推子前取信号：电平应当和「推子在 0 dB、没有发送」一致。
    let mut reference = Project::new("参照", RATE);
    let track = reference.add_track("轨 1");
    reference.add_clip(track, Clip::new(source, 0, RATE as u64));
    let expected = mix_all(&reference);

    let difference_db = 20.0 * (rms(&through_send) / rms(&expected)).log10();
    assert!(
        difference_db.abs() < 0.1,
        "0 dB 的 pre-fader 发送应当原样送出，实测差 {difference_db} dB"
    );
}

#[test]
fn two_sends_to_the_same_bus_add_up() {
    let Some(source) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let (mut project, track, aux) = send_project(&source);
    project.add_send(track, aux, Some(-12.0), false).unwrap();
    project.add_send(track, aux, Some(-12.0), false).unwrap();
    // 主路由保持静音，只听发送支路。
    project.track_mut(track).unwrap().gain_db = MIN_GAIN_DB;
    // 推子到底会让 post-fader 发送也没有信号，所以这里改成 pre-fader。
    for send in &mut project.track_mut(track).unwrap().sends {
        send.pre_fader = true;
    }
    let doubled = mix_all(&project);

    // 等价于一次 -6 dB 附近（0.2512 × 2 ≈ 0.5024）。
    let expected_db = 20.0 * (2.0f32 * 10f32.powf(-12.0 / 20.0)).log10();
    let (mut reference, track, aux) = send_project(&source);
    reference
        .add_send(track, aux, Some(expected_db), true)
        .unwrap();
    reference.track_mut(track).unwrap().gain_db = MIN_GAIN_DB;
    let single = mix_all(&reference);

    let difference_db = 20.0 * (rms(&doubled) / rms(&single)).log10();
    assert!(
        difference_db.abs() < 0.05,
        "两条 -12 dB 发送应当等于一条 {expected_db} dB，实测差 {difference_db} dB"
    );
}

/// 建一个「A 很响、B 很轻、B 的压缩器可接侧链」的工程。
///
/// A 走一条静音总线：它照样参与运算（于是能当侧链源），但不会混进输出，
/// 这样监听输出就等于 B 自己的电平。
fn sidechain_project(loud: &std::path::Path, quiet: &std::path::Path) -> (Project, u64, u64) {
    let mut project = Project::new("侧链", RATE);
    let a = project.add_track("A");
    project.add_clip(a, Clip::new(loud.to_path_buf(), 0, RATE as u64 / 2));
    let sink = project.add_bus("静音总线");
    project.track_mut(sink).unwrap().mute = true;
    project.set_track_output(a, Some(sink)).unwrap();

    let b = project.add_track("B");
    project.add_clip(b, Clip::new(quiet.to_path_buf(), 0, RATE as u64 / 2));
    let slot = project.add_effect(b, EffectKind::Compressor).unwrap();
    let slot = project
        .track_mut(b)
        .unwrap()
        .effects
        .iter_mut()
        .find(|item| item.id == slot)
        .unwrap();
    slot.params.threshold_db = -24.0;
    slot.params.ratio = 10.0;
    slot.params.attack_ms = 1.0;
    slot.params.release_ms = 50.0;
    (project, a, b)
}

#[test]
fn a_sidechain_ducks_the_target_while_the_source_plays() {
    let loud = write_sine("sc-loud", RATE, 1_000.0, 0.5, 0.8);
    let quiet = write_sine("sc-quiet", RATE, 440.0, 0.5, 0.05);

    let (mut project, source, target) = sidechain_project(&loud, &quiet);
    let plain = mix_all(&project);

    let slot = project.track(target).unwrap().effects[0].id;
    let slot = project
        .track_mut(target)
        .unwrap()
        .effects
        .iter_mut()
        .find(|item| item.id == slot)
        .unwrap();
    slot.params.sidechain = Some(source);

    let ducked = mix_all(&project);
    let from = (RATE as usize / 10) * 2;
    let gain_db = 20.0 * (rms(&ducked[from..]) / rms(&plain[from..])).log10();
    assert!(
        gain_db < -6.0,
        "A 响起时 B 应当被明显压下去，实测 {gain_db} dB"
    );
    let _ = std::fs::remove_file(&loud);
    let _ = std::fs::remove_file(&quiet);
}

#[test]
fn a_muted_sidechain_source_does_not_leave_the_compressor_closed() {
    let loud = write_sine("sc-muted-loud", RATE, 1_000.0, 0.5, 0.8);
    let quiet = write_sine("sc-muted-quiet", RATE, 440.0, 0.5, 0.05);

    let (mut project, source, target) = sidechain_project(&loud, &quiet);
    let plain = mix_all(&project);
    let slot = project.track(target).unwrap().effects[0].id;
    let slot = project
        .track_mut(target)
        .unwrap()
        .effects
        .iter_mut()
        .find(|item| item.id == slot)
        .unwrap();
    slot.params.sidechain = Some(source);
    // 源被静音：检测信号按「无信号」处理，B 不该一直被压着。
    project.track_mut(source).unwrap().mute = true;

    let mixed = mix_all(&project);
    let from = (RATE as usize / 10) * 2;
    let gain_db = 20.0 * (rms(&mixed[from..]) / rms(&plain[from..])).log10();
    assert!(
        gain_db.abs() < 1.0,
        "侧链源静音时应当回到未压缩状态，实测 {gain_db} dB"
    );
    let _ = std::fs::remove_file(&loud);
    let _ = std::fs::remove_file(&quiet);
}

#[test]
fn a_send_whose_target_is_gone_is_dropped_instead_of_panicking() {
    // 加载时 `validate` 会把这种工程拦下；能走到混音器的是「编辑中途目标刚被删」，
    // 那时候正在播的东西不能因为一条悬空发送就整段停掉。
    let Some(source) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let (mut project, track, aux) = send_project(&source);
    project.add_send(track, aux, Some(0.0), false).unwrap();
    // 删掉辅助总线，发送还指着它。
    project.tracks.retain(|item| item.id != aux);
    project.track_mut(track).unwrap().sends[0].target = 9_999;
    let mixed = mix_all(&project);

    let mut plain = Project::new("参照", RATE);
    let plain_track = plain.add_track("轨 1");
    plain.add_clip(plain_track, Clip::new(source, 0, RATE as u64));
    assert_eq!(
        mixed,
        mix_all(&plain),
        "悬空发送应当整条丢掉，输出与没接发送一致"
    );
}

#[test]
fn twenty_tracks_with_three_effects_keep_up_with_realtime() {
    let Some(source) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let mut project = Project::new("压力", RATE);
    for index in 0..20 {
        let track = project.add_track(format!("轨 {index}"));
        project.add_clip(track, Clip::new(source.clone(), 0, RATE as u64 * 10));
        project.add_effect(track, EffectKind::Eq).unwrap();
        project.add_effect(track, EffectKind::Compressor).unwrap();
        project.add_effect(track, EffectKind::Gate).unwrap();
    }

    let started = std::time::Instant::now();
    let mixed = mix_all(&project);
    let elapsed = started.elapsed();

    // 混音按整块推进，最后一块会略微越过工程末尾。
    assert!(mixed.len() / 2 >= RATE as usize * 10);
    assert!(
        elapsed.as_secs_f64() < 10.0,
        "20 轨 × 3 效果混 10 秒用了 {elapsed:?}，已经慢于实时"
    );
}
