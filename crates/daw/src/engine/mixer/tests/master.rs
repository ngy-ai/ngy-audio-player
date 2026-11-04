//! 主总线：推子、旁通、软限幅开关，以及主链 EQ。

use super::*;

#[test]
fn master_fader_at_the_bottom_silences_the_output() {
    let Some(source) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let mut project = Project::new("主推子", RATE);
    let track = project.add_track("轨 1");
    project.add_clip(track, Clip::new(source, 0, RATE as u64));
    project.master_mut().gain_db = MIN_GAIN_DB;

    let mixed = mix_all(&project);
    assert!(
        mixed.iter().all(|sample| *sample == 0.0),
        "主推子推到底应当一点声音都没有"
    );
}

#[test]
fn bypassed_master_chain_matches_no_chain() {
    let Some(source) = sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let mut project = Project::new("主链旁通", RATE);
    let track = project.add_track("轨 1");
    project.add_clip(track, Clip::new(source, 0, RATE as u64));
    let plain = mix_all(&project);

    project.add_master_effect(EffectKind::Eq);
    project.add_master_effect(EffectKind::Compressor);
    for slot in &mut project.master_mut().effects {
        slot.enabled = false;
    }
    let bypassed = mix_all(&project);
    assert_eq!(plain, bypassed, "主链全旁通时不该有可闻或可测的差别");
}

#[test]
fn soft_limit_can_be_switched_off() {
    // 两条 0.8 振幅的轨道叠起来是 1.6，限幅关掉就该原样留着。
    let source = write_sine("limit", RATE, 1_000.0, 0.2, 0.8);
    let mut project = Project::new("限幅", RATE);
    for index in 0..2 {
        let track = project.add_track(format!("轨 {index}"));
        project.add_clip(track, Clip::new(source.clone(), 0, RATE as u64 / 4));
    }

    let limited = mix_all(&project);
    let limited_peak = limited.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
    assert!(
        limited_peak <= 1.0,
        "默认软限幅不该让样本越界：{limited_peak}"
    );

    project.master_mut().soft_limit = false;
    let raw = mix_all(&project);
    let raw_peak = raw.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
    assert!(
        raw_peak > 1.2,
        "关掉限幅后应当能看到越过 0 dBFS 的样本，实际峰值 {raw_peak}"
    );
    let _ = std::fs::remove_file(&source);
}

#[test]
fn master_eq_shapes_the_mix() {
    let source = write_sine("master-eq", RATE, 1_000.0, 0.5, 0.25);
    let mut project = Project::new("主链 EQ", RATE);
    let track = project.add_track("轨 1");
    project.add_clip(track, Clip::new(source.clone(), 0, RATE as u64 / 2));
    let plain = mix_all(&project);

    let slot = project.add_master_effect(EffectKind::Eq);
    {
        let slot = project
            .master_mut()
            .effects
            .iter_mut()
            .find(|item| item.id == slot)
            .unwrap();
        slot.params.eq[5] = 6.0;
    }
    let boosted = mix_all(&project);

    let from = (RATE as usize / 10) * 2;
    let gain_db = 20.0 * (rms(&boosted[from..]) / rms(&plain[from..])).log10();
    assert!(
        (gain_db - 6.0).abs() < 0.1,
        "主链 1 kHz 段 +6 dB 没生效，实测 {gain_db} dB"
    );
    let _ = std::fs::remove_file(&source);
}
