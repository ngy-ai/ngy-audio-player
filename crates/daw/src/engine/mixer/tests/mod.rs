//! 混音器的单元测试：块级推进、重建判定、片段淡化系数。
//!
//! 按主题分文件：这一份是主干（块推进、重建、片段），自动化的行为在 `automation`。

mod automation;

use std::path::Path;
use std::sync::Arc;

use ngy_audio_engine::export::{BitDepth, WavSink};

use crate::engine::BLOCK_FRAMES;
use crate::engine::params::{ParamKey, ParamSnapshot, effect_param};
use crate::project::{Clip, EffectKind, MIN_GAIN_DB, Project};
use crate::time::Frames;

use super::clip::ClipStream;
use super::master::soft_limit;
use super::mixdown::{Mixer, build_count};

const RATE: u32 = 48_000;

fn sample(name: &str) -> Option<std::path::PathBuf> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata")
        .join(name);
    path.is_file().then_some(path)
}

/// 不带参数快照的混音器，多数用例只关心结构。
fn mixer(project: &Project, from: Frames) -> Mixer {
    Mixer::new(project, from, Arc::new(ParamSnapshot::new()))
}

/// 现场生成一个正弦 WAV：拿它做数值断言，比「听着对」可靠。
///
/// `tag` 要各测试自己给：并行跑的用例共用进程 id，光靠频率会撞名。
fn write_sine(tag: &str, rate: u32, freq: f32, seconds: f32, amplitude: f32) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "ngy-daw-{}-sine-{tag}-{}.wav",
        std::process::id(),
        freq as u32
    ));
    let mut sink = WavSink::create(&path, rate, BitDepth::Bits16).unwrap();
    let frames = (rate as f64 * seconds as f64) as usize;
    let mut samples = Vec::with_capacity(frames * 2);
    for index in 0..frames {
        let phase = index as f64 / rate as f64 * freq as f64 * std::f64::consts::TAU;
        let value = (phase.sin() * amplitude as f64) as f32;
        samples.push(value);
        samples.push(value);
    }
    sink.write(&samples).unwrap();
    sink.finish().unwrap();
    path
}

fn mix_all(project: &Project) -> Vec<f32> {
    let mut mixer = mixer(project, 0);
    let mut out = Vec::new();
    let mut all = Vec::new();
    for _ in 0..project.length().div_ceil(BLOCK_FRAMES as u64) {
        mixer.mix(&mut out, BLOCK_FRAMES).unwrap();
        all.extend_from_slice(&out);
    }
    all
}

fn rms(samples: &[f32]) -> f32 {
    (samples.iter().map(|sample| sample * sample).sum::<f32>() / samples.len().max(1) as f32).sqrt()
}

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

/// 给某条轨挂一个压得很明显的压缩器，用来看「处理了几次」。
fn add_compressor(project: &mut Project, track: u64) {
    let slot = project.add_effect(track, EffectKind::Compressor).unwrap();
    let slot = project
        .track_mut(track)
        .unwrap()
        .effects
        .iter_mut()
        .find(|item| item.id == slot)
        .unwrap();
    slot.params.threshold_db = -20.0;
    slot.params.ratio = 20.0;
    slot.params.attack_ms = 1.0;
    slot.params.release_ms = 50.0;
}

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
