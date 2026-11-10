//! 自动化写入在混音器里的行为：接管期间推子优先、采样取手动值、收笔后回到曲线。
//!
//! 用没有片段的空轨，只关心推子系数与采样值，不碰解码器，也就不依赖 `testdata/`。

use std::sync::Arc;

use crate::engine::params::ParamSnapshot;
use crate::project::{AutomationMode, AutomationPoint, ParamTarget, Project, fader_factor};

use super::super::Mixer;

const RATE: u32 = 48_000;

/// 一条轨 + 一条已开「触摸」的增益曲线，曲线值固定在 -30 dB。
fn project(gain_db: f32) -> (Project, u64, u64) {
    let mut project = Project::new("写入", RATE);
    let track = project.add_track("轨");
    project.track_mut(track).unwrap().gain_db = gain_db;
    let lane = project.add_automation(ParamTarget::track_param(track, "gain"));
    project.automation[0].mode = AutomationMode::Touch;
    project.automation[0].points = vec![AutomationPoint::new(0, -30.0)];
    (project, track, lane)
}

fn mix_once(mixer: &mut Mixer) {
    let mut out = Vec::new();
    mixer.mix(&mut out, 64).unwrap();
}

fn left_gain(mixer: &Mixer) -> f32 {
    mixer.tracks[0].left_gain
}

#[test]
fn an_armed_lane_follows_the_fader_instead_of_the_curve() {
    let (project, _, lane) = project(-6.0);
    let mut mixer = Mixer::new(&project, 0, Arc::new(ParamSnapshot::new()));
    mix_once(&mut mixer);
    assert!(
        (left_gain(&mixer) - fader_factor(-30.0)).abs() < 1e-6,
        "没接管时应当回放曲线"
    );

    mixer.set_write_armed(&[lane]);
    mix_once(&mut mixer);
    assert!(
        (left_gain(&mixer) - fader_factor(-6.0)).abs() < 1e-6,
        "接管之后推子说了算：期望 {}，实际 {}",
        fader_factor(-6.0),
        left_gain(&mixer)
    );
}

#[test]
fn disarming_goes_back_to_the_curve() {
    let (project, _, lane) = project(-6.0);
    let mut mixer = Mixer::new(&project, 0, Arc::new(ParamSnapshot::new()));
    mixer.set_write_armed(&[lane]);
    mix_once(&mut mixer);

    mixer.set_write_armed(&[]);
    mix_once(&mut mixer);
    assert!(
        (left_gain(&mixer) - fader_factor(-30.0)).abs() < 1e-6,
        "收笔之后必须立刻回到曲线值"
    );
}

#[test]
fn write_values_reads_the_manual_fader() {
    let (project, _, lane) = project(-6.0);
    let mut mixer = Mixer::new(&project, 0, Arc::new(ParamSnapshot::new()));
    mixer.set_write_armed(&[lane]);

    let mut values = Vec::new();
    mixer.write_values(&mut values);
    assert_eq!(
        values,
        vec![(lane, -6.0)],
        "采样必须是手动值，不是曲线算出来的 -30 dB"
    );
}

#[test]
fn write_values_follows_a_pan_lane() {
    let (mut project, track, _) = project(0.0);
    project.track_mut(track).unwrap().pan = 0.25;
    let lane = project.add_automation(ParamTarget::track_param(track, "pan"));

    let mut mixer = Mixer::new(&project, 0, Arc::new(ParamSnapshot::new()));
    mixer.set_write_armed(&[lane]);

    let mut values = Vec::new();
    mixer.write_values(&mut values);
    assert_eq!(values, vec![(lane, 0.25)]);
}

#[test]
fn an_armed_lane_without_a_track_reports_nothing() {
    // 曲线指向的轨被删掉、或页面传了一个过期 id：跳过就好，不能在混音线程 panic。
    let (project, _, lane) = project(0.0);
    let mut mixer = Mixer::new(&project, 0, Arc::new(ParamSnapshot::new()));
    mixer.set_write_armed(&[lane, 9_999]);

    let mut values = Vec::new();
    mixer.write_values(&mut values);
    assert_eq!(values.len(), 1);
}

#[test]
fn write_values_reads_a_slot_param() {
    // 槽级曲线录的是槽里的手动值，不是别的槽 / 别的参数的值。
    let (mut project, track, _) = project(0.0);
    let slot = project
        .add_effect(track, crate::project::EffectKind::Eq)
        .unwrap();
    project.track_mut(track).unwrap().effects[0].params.eq[0] = 3.0;
    let lane = project.add_automation(ParamTarget::slot_param(track, slot, "eq.0"));

    let mut mixer = Mixer::new(&project, 0, Arc::new(ParamSnapshot::new()));
    mixer.set_write_armed(&[lane]);

    let mut values = Vec::new();
    mixer.write_values(&mut values);
    assert_eq!(values, vec![(lane, 3.0)]);
}

#[test]
fn an_unknown_param_name_is_not_recorded() {
    // 手改工程写错一个名字：录下来没处放，就当没录，和求值那边一致。
    let (mut project, track, _) = project(0.0);
    let slot = project
        .add_effect(track, crate::project::EffectKind::Eq)
        .unwrap();
    let lane = project.add_automation(ParamTarget::slot_param(track, slot, "nonsense"));

    let mut mixer = Mixer::new(&project, 0, Arc::new(ParamSnapshot::new()));
    mixer.set_write_armed(&[lane]);

    let mut values = Vec::new();
    mixer.write_values(&mut values);
    assert!(values.is_empty());
}
