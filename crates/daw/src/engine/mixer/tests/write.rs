//! 自动化写入在混音器里的行为：接管期间推子优先、采样取手动值、收笔后回到曲线。
//!
//! 用没有片段的空轨，只关心推子系数与采样值，不碰解码器，也就不依赖 `testdata/`。

use std::sync::Arc;

use ringbuf::traits::Consumer;

use crate::engine::automation_write::channel;
use crate::engine::params::{ParamKey, ParamSnapshot};
use crate::project::{AutomationMode, AutomationPoint, Clip, ParamTarget, Project, fader_factor};
use crate::time::Frames;

use super::super::Mixer;
use super::{BLOCK_FRAMES, write_sine};

const RATE: u32 = 48_000;

fn peak(block: &[f32]) -> f32 {
    block
        .iter()
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()))
}

/// 相邻样本跳变的最大值（只看左声道）。咔哒就是一次大跳变。
fn max_step(samples: &[f32]) -> f32 {
    samples
        .chunks_exact(2)
        .map(|frame| frame[0])
        .collect::<Vec<_>>()
        .windows(2)
        .fold(0.0f32, |worst, pair| worst.max((pair[1] - pair[0]).abs()))
}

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
fn write_values_reads_the_master_fader() {
    // 主总线不是轨道：采样时要走 `master` 那条分支，而不是找不到轨就跳过。
    let mut project = Project::new("写主推子", RATE);
    project.master_mut().gain_db = -6.0;
    let lane = project.add_automation(ParamTarget::master_param("gain"));

    let mut mixer = Mixer::new(&project, 0, Arc::new(ParamSnapshot::new()));
    mixer.set_write_armed(&[lane]);

    let mut values = Vec::new();
    mixer.write_values(&mut values);
    assert_eq!(values, vec![(lane, -6.0)]);
}

#[test]
fn an_armed_master_lane_takes_the_fader_over_the_curve() {
    // 接管期间主推子听手动值（-6 dB），松开后回到曲线（-30 dB）。
    let mut project = Project::new("写主推子", RATE);
    project.master_mut().gain_db = -6.0;
    let lane = project.add_automation(ParamTarget::master_param("gain"));
    project.automation[0].mode = AutomationMode::Touch;
    project.automation[0].points = vec![AutomationPoint::new(0, -30.0)];

    let mut mixer = Mixer::new(&project, 0, Arc::new(ParamSnapshot::new()));
    let mut block = Vec::new();
    mixer.mix(&mut block, 64).unwrap();
    assert!(
        (mixer.master.gain() - fader_factor(-30.0)).abs() < 1e-6,
        "没接管时听曲线"
    );

    mixer.set_write_armed(&[lane]);
    mixer.mix(&mut block, 64).unwrap();
    assert!(
        (mixer.master.gain() - fader_factor(-6.0)).abs() < 1e-6,
        "接管之后主推子跟手动值"
    );

    mixer.set_write_armed(&[]);
    mixer.mix(&mut block, 64).unwrap();
    assert!(
        (mixer.master.gain() - fader_factor(-30.0)).abs() < 1e-6,
        "收笔之后必须立刻回到曲线值"
    );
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
fn a_fader_take_records_the_shape_of_the_move() {
    // A2-3 的「Touch 录一段推子动作」：走混音线程真正的那条路
    // （`mix` → `write_values` → `Recorder::record`），只是没有设备。
    let (project, track, lane) = project(-6.0);
    let params = Arc::new(ParamSnapshot::new());
    let mut mixer = Mixer::new(&project, 0, params.clone());
    mixer.set_write_armed(&[lane]);
    let (mut recorder, mut consumer, dropped) = channel(RATE as u64 / 2);

    let steps = [-24.0f32, -18.0, -12.0, -9.0, -6.0];
    let mut out = Vec::new();
    let mut values = Vec::new();
    for (index, value) in steps.iter().enumerate() {
        // 推子每块挪一格：值走快照，绝不重建混音器。
        params.set(ParamKey::track_gain(track), *value);
        mixer.mix(&mut out, BLOCK_FRAMES).unwrap();
        mixer.write_values(&mut values);
        let position = index as Frames * BLOCK_FRAMES as Frames;
        for &(lane_id, recorded) in &values {
            recorder.record(lane_id, position, recorded);
        }
    }
    recorder.finish(lane, steps.len() as Frames * BLOCK_FRAMES as Frames);

    let mut points = Vec::new();
    while let Some(point) = consumer.try_pop() {
        points.push(point);
    }
    assert_eq!(
        dropped.load(std::sync::atomic::Ordering::Relaxed),
        0,
        "这么点数据不该丢，丢帧就说明混音线程跟不上"
    );
    assert_eq!(points.len(), steps.len() + 1, "五步推子 + 收笔补的终点");
    for (index, (point, want)) in points.iter().zip(steps).enumerate() {
        assert_eq!(point.lane, lane, "点录到了别的曲线上");
        assert_eq!(
            point.position,
            index as Frames * BLOCK_FRAMES as Frames,
            "位置要按块起始帧记，不能用墙钟"
        );
        assert!(
            (point.value - want).abs() < 1e-3,
            "第 {index} 步推子在 {want} dB，录到的是 {} dB",
            point.value
        );
    }
    let tail = points.last().unwrap();
    assert_eq!(tail.value, -6.0, "收笔那一点要沿用最后一个值");
}

#[test]
fn a_take_starts_at_the_playhead_not_at_zero() {
    // 写模式从播放头起笔：混音器一开在 2 s，录到的第一个点就落在 2 s 那一块上。
    // `run.rs` 用 `block_start = position` 采样，所以这里按同一口径推位置。
    let (project, track, lane) = project(-6.0);
    let from = RATE as u64 * 2;
    let params = Arc::new(ParamSnapshot::new());
    let mut mixer = Mixer::new(&project, from, params.clone());
    mixer.set_write_armed(&[lane]);
    let (mut recorder, mut consumer, _) = channel(RATE as u64 / 2);

    let mut out = Vec::new();
    let mut values = Vec::new();
    for step in 0..2 {
        params.set(ParamKey::track_gain(track), -12.0 - step as f32);
        mixer.mix(&mut out, BLOCK_FRAMES).unwrap();
        mixer.write_values(&mut values);
        let block_start = mixer.position() - BLOCK_FRAMES as u64;
        for &(lane_id, recorded) in &values {
            recorder.record(lane_id, block_start, recorded);
        }
    }

    let mut points = Vec::new();
    while let Some(point) = consumer.try_pop() {
        points.push(point);
    }
    assert_eq!(points.len(), 2, "两块各一条");
    assert_eq!(
        points[0].position, from,
        "第一个录制点要落在播放头，不能从工程开头算"
    );
    assert_eq!(points[1].position, from + BLOCK_FRAMES as u64);
}

#[test]
fn arming_and_disarming_ramp_instead_of_clicking() {
    // A2-3 的「写入时不爆音」：起录 / 收笔瞬间增益在曲线值与手动值之间整段跳。
    // 100 Hz、0.5 振幅的素材相邻样本只差 ~0.007；直接跳会有 ~0.2 的跳变，听感就是咔哒。
    let source = write_sine("write-ramp", RATE, 100.0, 0.2, 0.5);
    let mut project = Project::new("过渡", RATE);
    let track = project.add_track("轨");
    project.add_clip(track, Clip::new(source.clone(), 0, RATE as u64));
    project.track_mut(track).unwrap().gain_db = 0.0;
    let lane = project.add_automation(ParamTarget::track_param(track, "gain"));
    project.automation[0].mode = AutomationMode::Touch;
    project.automation[0].points = vec![AutomationPoint::new(0, -30.0)];

    let mut mixer = Mixer::new(&project, 0, Arc::new(ParamSnapshot::new()));
    let mut block = Vec::new();
    let mut all = Vec::new();

    // 起录之前：曲线 -30 dB。
    mixer.mix(&mut block, BLOCK_FRAMES).unwrap();
    assert!(peak(&block) < 0.03, "没接管时该按曲线走");
    all.extend_from_slice(&block);

    // 接管：这一块要斜上去。整段连起来看相邻样本差，块的接缝也一起算。
    mixer.set_write_armed(&[lane]);
    mixer.mix(&mut block, BLOCK_FRAMES).unwrap();
    all.extend_from_slice(&block);
    assert!(
        max_step(&all) < 0.05,
        "接管瞬间跳了 {}，听着就是咔哒",
        max_step(&all)
    );

    // 斜坡走完之后稳定在手动值。
    mixer.mix(&mut block, BLOCK_FRAMES).unwrap();
    all.extend_from_slice(&block);
    assert!(peak(&block) > 0.4, "接管之后要走到手动值 0 dB");

    // 收笔：回到曲线值，同样要斜坡下去。
    mixer.set_write_armed(&[]);
    mixer.mix(&mut block, BLOCK_FRAMES).unwrap();
    all.extend_from_slice(&block);
    assert!(
        max_step(&all) < 0.05,
        "放手瞬间跳了 {}，听着就是咔哒",
        max_step(&all)
    );
    mixer.mix(&mut block, BLOCK_FRAMES).unwrap();
    assert!(peak(&block) < 0.03, "收笔之后要回到曲线的 -30 dB");

    let _ = std::fs::remove_file(&source);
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
