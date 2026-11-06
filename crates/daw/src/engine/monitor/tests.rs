//! 软件监听：只认一条监听的轨、增益有硬上限、叠加后不越界。

use super::{gain, mix_into};
use crate::project::Project;

#[test]
fn a_project_without_monitoring_has_no_gain() {
    let mut project = Project::new("监听", 48_000);
    project.add_track("A");
    assert_eq!(gain(&project), None, "默认不监听");
}

#[test]
fn the_first_monitored_track_wins_and_the_rest_are_ignored() {
    let mut project = Project::new("监听", 48_000);
    let first = project.add_track("A");
    let second = project.add_track("B");
    project.track_mut(first).unwrap().monitor = true;
    project.track_mut(first).unwrap().monitor_db = -6.0;
    project.track_mut(second).unwrap().monitor = true;
    project.track_mut(second).unwrap().monitor_db = -30.0;

    let armed = gain(&project).expect("应当有人在监听");
    assert!(
        (armed - 10f32.powf(-6.0 / 20.0)).abs() < 1e-6,
        "输入只有一路，取第一条打开的轨"
    );
}

#[test]
fn a_bus_can_not_monitor_and_the_gain_is_capped_at_zero_db() {
    let mut project = Project::new("监听", 48_000);
    let bus = project.add_bus("总线");
    project.track_mut(bus).unwrap().monitor = true;
    assert_eq!(gain(&project), None, "总线不持有输入，监听它没有意义");

    let track = project.add_track("A");
    project.track_mut(track).unwrap().monitor = true;
    // 手改 JSON 写个 +20 dB 也不该真的放大 10 倍。
    project.track_mut(track).unwrap().monitor_db = 20.0;
    let armed = gain(&project).expect("有人在监听");
    assert!((armed - 1.0).abs() < 1e-6, "监听上限就是 0 dB：{armed}");
}

#[test]
fn pulling_the_monitor_gain_to_the_floor_mutes_the_input() {
    let mut project = Project::new("监听", 48_000);
    let track = project.add_track("A");
    project.track_mut(track).unwrap().monitor = true;
    project.track_mut(track).unwrap().monitor_db = -60.0;
    assert_eq!(gain(&project), None, "拉到下限等于闭麦，不叠任何输入");

    // 差一点点就不是静音：别把「-59.5 dB 很小声」也当成关了。
    project.track_mut(track).unwrap().monitor_db = -59.5;
    assert!(gain(&project).is_some(), "下限之上仍要出一点声");
}

#[test]
fn summing_monitor_clamps_to_full_scale() {
    let mut block = vec![0.8, -0.8, 0.0, 0.2];
    let monitor = vec![0.6, -0.6, 0.5, 0.1];
    mix_into(&mut block, &monitor);
    assert_eq!(block, vec![1.0, -1.0, 0.5, 0.3], "叠完要夹回 ±1");
}

#[test]
fn a_shorter_monitor_block_only_touches_its_own_length() {
    let mut block = vec![0.1, 0.1, 0.1, 0.1];
    mix_into(&mut block, &[0.2, 0.2]);
    assert!((block[0] - 0.3).abs() < 1e-6);
    assert!((block[1] - 0.3).abs() < 1e-6);
    assert_eq!(&block[2..], &[0.1, 0.1], "监听块更短时不该动后面的样本");
}
