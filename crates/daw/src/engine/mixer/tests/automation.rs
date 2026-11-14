//! 自动化在混音器里的行为：按块求值、曲线换了下一块生效、关掉之后回落到手动值。
//!
//! 只关心推子系数，所以用没有片段的空轨：不碰解码器，也就不依赖 `testdata/`。

use std::sync::Arc;

use crate::engine::params::ParamSnapshot;
use crate::project::{AutomationMode, AutomationPoint, ParamTarget, Project, fader_factor};

use super::super::Mixer;

const RATE: u32 = 48_000;

/// 一条空轨（不放片段）的工程，推子给 `gain_db`。
fn project(gain_db: f32) -> (Project, u64) {
    let mut project = Project::new("自动化", RATE);
    let track = project.add_track("轨");
    project.track_mut(track).unwrap().gain_db = gain_db;
    (project, track)
}

fn mix_once(mixer: &mut Mixer) -> Vec<f32> {
    let mut out = Vec::new();
    mixer.mix(&mut out, 64).unwrap();
    out
}

fn left_gain(mixer: &Mixer) -> f32 {
    mixer.tracks[0].left_gain
}

#[test]
fn a_curve_overrides_the_manual_fader() {
    let (mut project, track) = project(-6.0);
    project.add_automation(ParamTarget::track_param(track, "gain"));
    project.automation[0].points = vec![
        AutomationPoint::new(0, -30.0),
        AutomationPoint::new(RATE as u64, -30.0),
    ];

    let mut mixer = Mixer::new(&project, 0, Arc::new(ParamSnapshot::new()));
    mix_once(&mut mixer);

    let expected = fader_factor(-30.0);
    assert!(
        (left_gain(&mixer) - expected).abs() < 1e-6,
        "自动化应当盖过手动值：期望 {expected}，实际 {}",
        left_gain(&mixer)
    );
}

#[test]
fn new_points_apply_without_rebuilding_the_mixer() {
    let (mut project, track) = project(0.0);
    project.add_automation(ParamTarget::track_param(track, "gain"));
    project.automation[0].points = vec![AutomationPoint::new(0, -12.0)];

    let mut mixer = Mixer::new(&project, 0, Arc::new(ParamSnapshot::new()));
    mix_once(&mut mixer);
    let before = left_gain(&mixer);

    // 只改曲线上的值：结构没变，`update_from` 应当就地接管，不重建解码器。
    project.automation[0].points = vec![AutomationPoint::new(0, -24.0)];
    assert!(mixer.update_from(&project), "改曲线不该要求重建混音器");
    mix_once(&mut mixer);

    assert!(left_gain(&mixer) < before, "新值应当更低");
    let expected = fader_factor(-24.0);
    assert!((left_gain(&mixer) - expected).abs() < 1e-6);
}

#[test]
fn turning_automation_off_restores_the_manual_gain() {
    let (mut project, track) = project(-6.0);
    project.add_automation(ParamTarget::track_param(track, "gain"));
    project.automation[0].points = vec![AutomationPoint::new(0, -30.0)];

    let mut mixer = Mixer::new(&project, 0, Arc::new(ParamSnapshot::new()));
    mix_once(&mut mixer);
    assert!(left_gain(&mixer) < fader_factor(-6.0));

    // 关掉自动化：覆盖值必须立刻清掉，不能停在上一次的求值结果上。
    project.automation[0].mode = AutomationMode::Off;
    assert!(mixer.update_from(&project));
    mix_once(&mut mixer);

    let expected = fader_factor(-6.0);
    assert!(
        (left_gain(&mixer) - expected).abs() < 1e-6,
        "关掉之后应当回到手动值 {expected}，实际 {}",
        left_gain(&mixer)
    );
}

#[test]
fn deleting_the_curve_also_restores_the_manual_gain() {
    let (mut project, track) = project(-6.0);
    project.add_automation(ParamTarget::track_param(track, "gain"));
    project.automation[0].points = vec![AutomationPoint::new(0, -30.0)];

    let mut mixer = Mixer::new(&project, 0, Arc::new(ParamSnapshot::new()));
    mix_once(&mut mixer);

    project.automation.clear();
    assert!(mixer.update_from(&project));
    mix_once(&mut mixer);

    let expected = fader_factor(-6.0);
    assert!((left_gain(&mixer) - expected).abs() < 1e-6);
}

#[test]
fn an_empty_curve_leaves_the_manual_fader_alone() {
    let (mut project, track) = project(-6.0);
    project.add_automation(ParamTarget::track_param(track, "gain"));

    let mut mixer = Mixer::new(&project, 0, Arc::new(ParamSnapshot::new()));
    mix_once(&mut mixer);

    let expected = fader_factor(-6.0);
    assert!((left_gain(&mixer) - expected).abs() < 1e-6);
}

#[test]
fn automation_does_not_grow_the_block_buffer() {
    let (mut project, track) = project(0.0);
    project.add_automation(ParamTarget::track_param(track, "gain"));
    project.automation[0].points = (0..64)
        .map(|index| AutomationPoint::new(index * 512, -60.0 + index as f32))
        .collect();

    let mut mixer = Mixer::new(&project, 0, Arc::new(ParamSnapshot::new()));
    let mut out = Vec::new();
    mixer.mix(&mut out, 64).unwrap();
    let capacity = out.capacity();
    for _ in 0..200 {
        mixer.mix(&mut out, 64).unwrap();
    }
    assert_eq!(
        out.capacity(),
        capacity,
        "自动化求值不该让块缓冲扩容：混音线程里不能每块新申请内存"
    );
}

#[test]
fn an_unknown_parameter_name_is_ignored() {
    // 手改工程写错一个名字：认不出来就按「没写自动化」处理，不要瞎猜。
    let (mut project, track) = project(-6.0);
    let slot = project
        .add_effect(track, crate::project::EffectKind::Eq)
        .unwrap();
    project.add_automation(ParamTarget::slot_param(track, slot, "nonsense"));
    project.automation[0].points = vec![AutomationPoint::new(0, -30.0)];

    let mut mixer = Mixer::new(&project, 0, Arc::new(ParamSnapshot::new()));
    mix_once(&mut mixer);

    let expected = fader_factor(-6.0);
    assert!((left_gain(&mixer) - expected).abs() < 1e-6);
}

#[test]
fn ten_curves_across_twenty_tracks_keep_up_with_realtime() {
    // A2-2 的「10 条曲线 × 20 轨不欠载」：离线把这 10 秒混一遍，
    // 耗时必须落在实时以内。求值每块一次二分，不能把混音拖慢。
    use crate::project::Clip;

    let Some(source) = super::sample("tone.wav") else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let mut project = Project::new("自动化压力", RATE);
    let length = RATE as u64 * 10;
    let mut tracks = Vec::new();
    for index in 0..20 {
        let track = project.add_track(format!("轨 {index}"));
        project.add_clip(track, Clip::new(source.clone(), 0, length));
        tracks.push(track);
    }
    // 十条推子曲线撒在前十条轨上，每条 64 个点（求值走二分）。
    for (index, track) in tracks.iter().take(10).enumerate() {
        let lane = project.add_automation(ParamTarget::track_param(*track, "gain"));
        let lane = project
            .automation
            .iter_mut()
            .find(|item| item.id == lane)
            .unwrap();
        lane.points = (0..64)
            .map(|step| {
                let position = step * (length / 64);
                AutomationPoint::new(position, -60.0 + index as f32 * 6.0 + step as f32 * 0.5)
            })
            .collect();
    }

    let started = std::time::Instant::now();
    let mixed = super::mix_all(&project);
    let elapsed = started.elapsed();

    assert!(mixed.len() / 2 >= length as usize);
    assert!(
        elapsed.as_secs_f64() < 10.0,
        "10 条曲线 × 20 轨混 10 秒用了 {elapsed:?}，已经慢于实时"
    );
}

#[test]
fn the_mixer_publishes_the_value_it_is_playing() {
    // 界面显示「当前回放值」靠这条通道：混到斜坡中点，回读值必须等于同一条曲线
    // 在该块起始帧上的求值结果——界面自己插值是另一回事。
    let (mut project, track) = project(-6.0);
    project.add_automation(ParamTarget::track_param(track, "gain"));
    let lane = project.automation[0].id;
    project.automation[0].points = vec![
        AutomationPoint::new(0, -30.0),
        AutomationPoint::new(RATE as u64, -10.0),
    ];

    let bank = Arc::new(super::super::AutoReadback::default());
    let mut mixer = Mixer::new(&project, 0, Arc::new(ParamSnapshot::new()));
    mixer.attach_readback(bank.clone());

    mix_once(&mut mixer);
    assert_eq!(bank.values(), vec![(lane, -30.0)], "第一块落在曲线起点");

    // 混到中途再看：这一块算的是块起始帧上的值。
    let before = mixer.position();
    mix_once(&mut mixer);
    let expected = crate::automation::value_at(&project.automation[0], before).unwrap();
    let values = bank.values();
    assert_eq!(values.len(), 1);
    assert_eq!(values[0].0, lane);
    assert!(
        (values[0].1 - expected).abs() < 1e-6,
        "回读值应当等于曲线求值：期望 {expected}，实际 {}",
        values[0].1
    );
}

#[test]
fn an_armed_lane_publishes_no_playback_value() {
    // 被写入接管的曲线这一块由推子说话，曲线值没生效：这时回读必须是「没有值」，
    // 界面才会显示手上的那个数，而不是曲线上的旧点。
    let (mut project, track) = project(-6.0);
    project.add_automation(ParamTarget::track_param(track, "gain"));
    let lane = project.automation[0].id;
    project.automation[0].points = vec![AutomationPoint::new(0, -30.0)];

    let bank = Arc::new(super::super::AutoReadback::default());
    let mut mixer = Mixer::new(&project, 0, Arc::new(ParamSnapshot::new()));
    mixer.attach_readback(bank.clone());
    mix_once(&mut mixer);
    assert_eq!(bank.values().len(), 1);

    mixer.set_write_armed(&[lane]);
    mix_once(&mut mixer);
    assert!(bank.values().is_empty(), "接管期间不该有回放值");
}

#[test]
fn switching_automation_off_clears_the_published_value() {
    let (mut project, track) = project(-6.0);
    project.add_automation(ParamTarget::track_param(track, "gain"));
    project.automation[0].points = vec![AutomationPoint::new(0, -30.0)];

    let bank = Arc::new(super::super::AutoReadback::default());
    let mut mixer = Mixer::new(&project, 0, Arc::new(ParamSnapshot::new()));
    mixer.attach_readback(bank.clone());
    mix_once(&mut mixer);
    assert_eq!(bank.values().len(), 1);

    project.automation[0].mode = AutomationMode::Off;
    assert!(mixer.update_from(&project));
    mix_once(&mut mixer);
    assert!(
        bank.values().is_empty(),
        "关掉自动化之后不能停在上一次的读数上"
    );
}

#[test]
fn deleting_the_curve_drops_it_from_the_readback() {
    let (mut project, track) = project(-6.0);
    project.add_automation(ParamTarget::track_param(track, "gain"));
    project.automation[0].points = vec![AutomationPoint::new(0, -30.0)];

    let bank = Arc::new(super::super::AutoReadback::default());
    let mut mixer = Mixer::new(&project, 0, Arc::new(ParamSnapshot::new()));
    mixer.attach_readback(bank.clone());
    mix_once(&mut mixer);
    assert_eq!(bank.values().len(), 1);

    project.automation.clear();
    assert!(mixer.update_from(&project));
    assert!(bank.values().is_empty(), "删掉的曲线立刻从回读结果里消失");
}

#[test]
fn an_empty_curve_publishes_no_playback_value() {
    // 空曲线等于「没写自动化」：参数回落到手动值，界面也不该显示曲线值。
    let (mut project, track) = project(-6.0);
    project.add_automation(ParamTarget::track_param(track, "gain"));

    let bank = Arc::new(super::super::AutoReadback::default());
    let mut mixer = Mixer::new(&project, 0, Arc::new(ParamSnapshot::new()));
    mixer.attach_readback(bank.clone());
    mix_once(&mut mixer);
    assert!(bank.values().is_empty());
}

#[test]
fn a_slot_curve_overrides_the_stored_param_and_restores_it() {
    use crate::project::{EffectKind, db_to_factor};

    let (mut project, track) = project(0.0);
    let slot = project.add_effect(track, EffectKind::Gain).unwrap();
    project.track_mut(track).unwrap().effects[0].params.gain_db = 6.0;
    // 槽级曲线参数名与轨道级同名（`gain`），靠 `slot_id` 区分。
    project.add_automation(ParamTarget::slot_param(track, slot, "gain"));
    project.automation[0].points = vec![AutomationPoint::new(0, -6.0)];

    let mut mixer = Mixer::new(&project, 0, Arc::new(ParamSnapshot::new()));
    mix_once(&mut mixer);
    // 空轨没有信号，直接问槽要处理结果：-6 dB 的曲线要盖过槽里的 +6 dB。
    let (left, _) = mixer.tracks[0].slots[0].process(1.0, 1.0, None);
    let expected = db_to_factor(-6.0);
    assert!(
        (left - expected).abs() < 1e-5,
        "槽参数应当跟着曲线走：期望 {expected}，实际 {left}"
    );

    // 关掉自动化：槽参数回到工程里的手动值，不能停在曲线最后的位置。
    project.automation[0].mode = AutomationMode::Off;
    assert!(mixer.update_from(&project));
    mix_once(&mut mixer);
    let (left, _) = mixer.tracks[0].slots[0].process(1.0, 1.0, None);
    let expected = db_to_factor(6.0);
    assert!(
        (left - expected).abs() < 1e-5,
        "关掉曲线之后要回到手动值 {expected}，实际 {left}"
    );
}
