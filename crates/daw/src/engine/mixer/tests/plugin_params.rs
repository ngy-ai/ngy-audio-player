//! 插件参数：快照 → 槽 → 参数事件 → 插件，以及 `clap:<id>` 曲线回放。
//!
//! 用静态测试插件做逐样本断言，不依赖机器上装没装第三方 `.clap`；「听着对」
//! 不算验证。插件自报的延迟不在这一份里测（见 `pdc`），这里把
//! `latency_frames` 置 0，只看参数本身。

use super::*;
use crate::automation::effect as param_names;
use crate::engine::params::ParamKey;
use crate::plugin::tests::gain_plugin;
use crate::project::{AutomationMode, AutomationPoint, ParamTarget, PluginParam};

/// 一个插件槽，参数表与测试插件对得上（下标 0 → gain 参数）。
fn plugin_project(tag: &str) -> (Project, u64, u64) {
    let source = write_sine(tag, RATE, 1_000.0, 0.2, 0.1);
    let mut project = Project::new("插件参数", RATE);
    // 主总线软限幅会把大信号压住，测的就成了限幅而不是插件。
    project.master_mut().soft_limit = false;
    let track = project.add_track("轨 1");
    project.add_clip(track, Clip::new(source, 0, RATE as u64 / 4));
    let slot = project
        .add_effect(
            track,
            EffectKind::Plugin(PluginRef::new("test.clap", "ngy.test.gain", "测试增益")),
        )
        .unwrap();
    let slot_ref = project
        .track_mut(track)
        .unwrap()
        .effects
        .iter_mut()
        .find(|item| item.id == slot)
        .unwrap();
    // 插件自报 128 帧延迟，但测试实例并不真的延迟；不置 0 会让两条路径错位。
    slot_ref.latency_frames = 0;
    slot_ref.plugin_params = vec![PluginParam {
        id: gain_plugin::GAIN_PARAM_ID,
        name: "Gain".into(),
        module: String::new(),
        min: gain_plugin::GAIN_MIN,
        max: gain_plugin::GAIN_MAX,
        default: gain_plugin::DEFAULT_GAIN,
        value: 1.0,
        stepped: false,
        automatable: true,
    }];
    (project, track, slot)
}

/// 建混音器并塞进测试插件实例，空跑几块等重采样器稳定后返回这一段输出。
fn render(project: &Project, params: Arc<ParamSnapshot>, warmup: usize) -> Vec<f32> {
    let mut mixer = Mixer::new(project, 0, params);
    mixer.tracks[0].slots[0].set_test_plugin(gain_plugin::gain_runner(RATE, BLOCK_FRAMES));
    let mut out = Vec::new();
    for _ in 0..warmup {
        mixer.mix(&mut out, BLOCK_FRAMES).unwrap();
    }
    out
}

#[test]
fn a_plugin_parameter_from_the_snapshot_changes_the_signal() {
    let (project, track, slot) = plugin_project("plugin-param-snapshot");
    let params = Arc::new(ParamSnapshot::new());
    let mut mixer = Mixer::new(&project, 0, params.clone());
    mixer.tracks[0].slots[0].set_test_plugin(gain_plugin::gain_runner(RATE, BLOCK_FRAMES));

    let mut out = Vec::new();
    for _ in 0..6 {
        mixer.mix(&mut out, BLOCK_FRAMES).unwrap();
    }
    // 工程里记的是 ×1：混音器建好之后就是原信号。
    let before = rms(&out);

    let builds = build_count();
    params.set(ParamKey::plugin(track, slot, 0), 2.0);
    mixer.mix(&mut out, BLOCK_FRAMES).unwrap();
    let after = rms(&out);

    assert_eq!(build_count(), builds, "改插件参数不该重建混音器");
    let ratio = after / before;
    assert!(
        (ratio - 2.0).abs() < 0.02,
        "插件参数应当把信号放大一倍，实测 {ratio}"
    );
}

#[test]
fn an_out_of_range_value_is_clamped_to_the_plugin_range() {
    let (project, track, slot) = plugin_project("plugin-param-clamp");
    let params = Arc::new(ParamSnapshot::new());
    // 上限是 4.0：推 100 也只能到 4 倍。
    params.set(ParamKey::plugin(track, slot, 0), 100.0);
    let loud = rms(&render(&project, params.clone(), 6));

    params.set(ParamKey::plugin(track, slot, 0), gain_plugin::GAIN_MAX);
    let same = rms(&render(&project, params, 6));
    assert!(
        (loud - same).abs() < 1e-4,
        "越界值要被夹到插件声明的上限：{loud} vs {same}"
    );
}

#[test]
fn only_dirty_slots_are_asked_for_their_state() {
    let (project, _track, _slot) = plugin_project("plugin-state-dirty");
    let mut mixer = Mixer::new(&project, 0, Arc::new(ParamSnapshot::new()));
    mixer.tracks[0].slots[0].set_test_plugin(gain_plugin::gain_runner(RATE, BLOCK_FRAMES));

    // 工程里还没有状态块：建流时先标脏，第一次存盘要把插件的初始状态收下来，
    // 否则用户调过的音色永远进不了工程。
    assert_eq!(mixer.collect_plugin_states().len(), 1);
    // 收过就干净了：没标脏的槽连 `save` 都不该调。
    assert!(
        mixer.collect_plugin_states().is_empty(),
        "没变过的槽不该再问插件要状态"
    );
    // 用户手动挪参数 → 状态又脏了。
    mixer.tracks[0].slots[0].set_plugin_param(0, 3.0);
    let dirty = mixer.collect_plugin_states();
    assert_eq!(dirty.len(), 1, "手动改参数之后要重新导出状态");
    assert_eq!(dirty[0].0, _slot, "按槽 id 回写，界面对得上");
}

#[test]
fn a_clap_named_curve_drives_the_plugin_parameter() {
    let (mut project, track, slot) = plugin_project("plugin-param-curve");
    let manual = rms(&render(&project, Arc::new(ParamSnapshot::new()), 6));

    // 曲线把倍率压到 0.5：同一段素材应该正好减半。
    project.add_automation(ParamTarget::slot_param(
        track,
        slot,
        param_names::plugin_param(gain_plugin::GAIN_PARAM_ID),
    ));
    let lane = project.automation.last_mut().expect("刚加的曲线在");
    lane.mode = AutomationMode::Read;
    lane.points.push(AutomationPoint::new(0, 0.5));

    let automated = rms(&render(&project, Arc::new(ParamSnapshot::new()), 6));
    let ratio = automated / manual;
    assert!(
        (ratio - 0.5).abs() < 0.02,
        "`clap:<id>` 曲线没有生效，实测比例 {ratio}"
    );
}

#[test]
fn a_curve_for_an_unknown_plugin_parameter_is_ignored() {
    let (mut project, track, slot) = plugin_project("plugin-param-unknown");
    let manual = rms(&render(&project, Arc::new(ParamSnapshot::new()), 6));

    // 参数表里没有 id 99：这条曲线认不出来，应当整条跳过，信号不受影响。
    project.add_automation(ParamTarget::slot_param(
        track,
        slot,
        param_names::plugin_param(99),
    ));
    let lane = project.automation.last_mut().expect("刚加的曲线在");
    lane.mode = AutomationMode::Read;
    lane.points.push(AutomationPoint::new(0, 4.0));

    let unchanged = rms(&render(&project, Arc::new(ParamSnapshot::new()), 6));
    assert!(
        (unchanged - manual).abs() < 1e-4,
        "认不出来的曲线不该改动信号"
    );
}
