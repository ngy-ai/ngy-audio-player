//! 插入链：槽顺序、旁通逐位一致、参数经快照下发。

use super::*;

#[test]
fn eq_slot_boosts_the_level_by_the_band_gain() {
    let source = write_sine("eq", RATE, 1_000.0, 1.0, 0.25);
    let mut project = Project::new("EQ", RATE);
    let track = project.add_track("轨 1");
    project.add_clip(track, Clip::new(source.clone(), 0, RATE as u64));

    let plain = mix_all(&project);
    project.add_effect(track, EffectKind::Eq).unwrap();
    // 第 5 段的中心频率正好是 1 kHz。
    project.track_mut(track).unwrap().effects[0].params.eq[5] = 6.0;
    let boosted = mix_all(&project);

    // 跳过前 0.1 秒：滤波器起振段不是稳态。
    let from = (RATE as usize / 10) * 2;
    let gain_db = 20.0 * (rms(&boosted[from..]) / rms(&plain[from..])).log10();
    assert!(
        (gain_db - 6.0).abs() < 0.1,
        "1 kHz 段 +6 dB 应原样体现，实测 {gain_db} dB"
    );
    let _ = std::fs::remove_file(&source);
}

#[test]
fn swapping_two_slots_changes_the_output() {
    let source = write_sine("order", RATE, 1_000.0, 0.5, 0.4);
    let mut project = Project::new("顺序", RATE);
    let track = project.add_track("轨 1");
    project.add_clip(track, Clip::new(source.clone(), 0, RATE as u64 / 2));
    project.add_effect(track, EffectKind::Compressor).unwrap();
    project.add_effect(track, EffectKind::Eq).unwrap();
    {
        let effects = &mut project.track_mut(track).unwrap().effects;
        effects[0].params.threshold_db = -20.0;
        effects[0].params.ratio = 10.0;
        effects[0].params.attack_ms = 1.0;
        effects[1].params.eq[5] = 9.0;
    }

    // 先压后推：压缩器看到的是原始电平。
    let compressed_first = mix_all(&project);
    project.track_mut(track).unwrap().effects.swap(0, 1);
    // 先推后压：压缩器看到的是被抬过的电平，压得更狠。
    let boosted_first = mix_all(&project);

    let from = (RATE as usize / 10) * 2;
    let difference_db =
        20.0 * (rms(&boosted_first[from..]) / rms(&compressed_first[from..])).log10();
    assert!(
        difference_db.abs() > 1.0,
        "交换顺序后输出应当明显不同，实测差 {difference_db} dB"
    );
    let _ = std::fs::remove_file(&source);
}

#[test]
fn bypassed_slots_are_bit_exact() {
    let Some(source) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let mut project = Project::new("旁通", RATE);
    let track = project.add_track("轨 1");
    project.add_clip(track, Clip::new(source, 0, RATE as u64));
    let plain = mix_all(&project);

    project.add_effect(track, EffectKind::Eq).unwrap();
    project.add_effect(track, EffectKind::Compressor).unwrap();
    project.add_effect(track, EffectKind::Gain).unwrap();
    for slot in &mut project.track_mut(track).unwrap().effects {
        slot.enabled = false;
    }
    let bypassed = mix_all(&project);

    assert_eq!(plain, bypassed, "全旁通时不该多走一圈浮点");
}

#[test]
fn a_plugin_slot_without_a_host_is_transparent() {
    // 插件槽还没接宿主（M1-9 的下一步）：信号必须原样过去，不能悄悄吃掉一段，
    // 也不能在混音线程里逐块分配。宿主接进来的第一件事就是替换这条断言。
    let source = write_sine("plugin-slot", RATE, 440.0, 0.5, 0.5);
    let mut project = Project::new("插件槽", RATE);
    let track = project.add_track("轨 1");
    project.add_clip(track, Clip::new(source.clone(), 0, RATE as u64 / 2));

    let plain = mix_all(&project);
    let blocks = project.length().div_ceil(BLOCK_FRAMES as u64) as usize;
    assert_eq!(plain.len(), blocks * BLOCK_FRAMES * 2, "每块固定填满块长");
    let peak = plain
        .iter()
        .fold(0.0f32, |max, sample| max.max(sample.abs()));
    assert!(
        peak > 0.3 && peak <= 1.0,
        "正弦峰值应在合理范围，实测 {peak}"
    );
    let channel_diff = plain
        .chunks_exact(2)
        .map(|pair| (pair[0] - pair[1]).abs())
        .fold(0.0f32, f32::max);
    assert!(
        channel_diff < 1e-4,
        "单声道素材复制到左右，差 {channel_diff}"
    );

    project
        .add_effect(
            track,
            EffectKind::Plugin(PluginRef::new("missing.clap", "com.example.fx", "混响")),
        )
        .unwrap();
    let with_slot = mix_all(&project);
    assert_eq!(with_slot, plain, "插件不在时输出必须逐样本不变");
    assert_eq!(with_slot.len(), plain.len(), "长度不受插件槽影响");
    assert_eq!(rms(&with_slot), rms(&plain));
    let _ = std::fs::remove_file(&source);
}

#[test]
fn effect_params_reach_the_slot_through_the_snapshot() {
    let Some(source) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let mut project = Project::new("效果参数", RATE);
    let track = project.add_track("轨 1");
    project.add_clip(track, Clip::new(source, 0, RATE as u64));
    project.add_effect(track, EffectKind::Gain).unwrap();
    let slot = project.track(track).unwrap().effects[0].id;

    let params = Arc::new(ParamSnapshot::new());
    let mut mixer = Mixer::new(&project, 0, params.clone());
    let builds = build_count();
    let mut out = Vec::new();

    // 先空跑几块：重采样器起步的那几毫秒电平还不稳，不能拿来比。
    for _ in 0..4 {
        mixer.mix(&mut out, BLOCK_FRAMES).unwrap();
    }
    // 增益槽在 0 dB 时乘 1.0，输出就是原信号。
    let before = rms(&out);

    params.set(ParamKey::effect(track, slot, effect_param::GAIN), -20.0);
    mixer.mix(&mut out, BLOCK_FRAMES).unwrap();
    let after = rms(&out);

    assert_eq!(build_count(), builds, "改效果参数不该重建混音器");
    let ratio_db = 20.0 * (after / before).log10();
    assert!(
        (ratio_db + 20.0).abs() < 0.2,
        "增益应当降 20 dB，实测 {ratio_db} dB"
    );
}
