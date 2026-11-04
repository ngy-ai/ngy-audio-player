//! 工程级单测：片段增删移切、发号、图结构校验。

use super::project::SPLIT_FADE;
use super::*;
use crate::edit::EditOperation;

fn project() -> Project {
    Project::new("测试工程", 48_000)
}

#[test]
fn markers_can_be_renamed_moved_and_removed_by_id() {
    let mut project = project();
    let first = project.add_marker(48_000, "前奏");
    let second = project.add_marker(96_000, "副歌");
    assert_eq!(project.marker(first).unwrap().position, 48_000);
    assert_eq!(project.marker(second).unwrap().display_name(), "副歌");

    assert!(project.rename_marker(first, "主歌"));
    assert!(project.set_marker_position(second, 120_000));
    assert_eq!(project.marker(first).unwrap().name, "主歌");
    assert_eq!(project.marker(second).unwrap().position, 120_000);

    assert!(project.remove_marker(first));
    assert!(project.marker(first).is_none());
    assert_eq!(project.markers.len(), 1);
    // 不存在的 id 只回报 false，不误伤别的标记。
    assert!(!project.rename_marker(first, "不存在"));
    assert!(!project.set_marker_position(first, 0));
    assert!(!project.remove_marker(first));
    assert_eq!(project.marker(second).unwrap().name, "副歌");
}

#[test]
fn markers_have_unique_ids_that_validate() {
    let mut project = project();
    let ids: Vec<u64> = (0..32)
        .map(|index| project.add_marker(index * 1_000, format!("标记 {index}")))
        .collect();
    let unique: std::collections::HashSet<u64> = ids.iter().copied().collect();
    assert_eq!(unique.len(), ids.len(), "标记不能和别的标记撞号");
    project.validate().unwrap();
}

#[test]
fn empty_project_has_no_length() {
    assert_eq!(project().length(), 0);
}

#[test]
fn length_is_the_last_clip_end() {
    let mut project = project();
    let track = project.add_track("轨 1");
    project.add_clip(track, Clip::new("a.wav".into(), 0, 48_000));
    project.add_clip(track, Clip::new("b.wav".into(), 96_000, 24_000));
    assert_eq!(project.length(), 120_000);
}

#[test]
fn zero_length_clips_do_not_count() {
    let mut project = project();
    let track = project.add_track("轨 1");
    project.add_clip(track, Clip::new("a.wav".into(), 0, 0));
    assert_eq!(project.length(), 0);
}

#[test]
fn ids_are_unique_across_tracks_and_clips() {
    let mut project = project();
    let first = project.add_track("轨 1");
    let second = project.add_track("轨 2");
    let clip_a = project
        .add_clip(first, Clip::new("a.wav".into(), 0, 1))
        .unwrap();
    let clip_b = project
        .add_clip(second, Clip::new("b.wav".into(), 0, 1))
        .unwrap();
    let mut ids = vec![first, second, clip_a, clip_b];
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 4);
}

#[test]
fn muted_or_filtered_tracks_are_silent() {
    let mut project = project();
    let first = project.add_track("轨 1");
    let second = project.add_track("轨 2");

    let track = project.track_mut(second).unwrap();
    track.solo = true;
    assert!(project.any_solo());

    assert_eq!(project.track(first).unwrap().gain_factor(true), 0.0);
    assert!(project.track(second).unwrap().gain_factor(true) > 0.0);

    let track = project.track_mut(second).unwrap();
    track.mute = true;
    assert_eq!(track.gain_factor(true), 0.0);

    let track = project.track_mut(first).unwrap();
    track.solo = true;
    track.mute = false;
    assert!(track.gain_factor(false) > 0.0);
}

#[test]
fn move_clip_changes_only_the_start() {
    let mut project = project();
    let track = project.add_track("轨 1");
    let clip_id = project
        .add_clip(track, Clip::new("a.wav".into(), 100, 500))
        .unwrap();

    assert!(project.move_clip(clip_id, 900));
    let clip = &project.track(track).unwrap().clips[0];
    assert_eq!(clip.start, 900);
    assert_eq!(clip.length, 500);
    assert_eq!(project.length(), 1400);

    assert!(!project.move_clip(9999, 0));
}

#[test]
fn clip_can_move_across_tracks() {
    let mut project = project();
    let first = project.add_track("轨 1");
    let second = project.add_track("轨 2");
    let clip_id = project
        .add_clip(first, Clip::new("a.wav".into(), 100, 500))
        .unwrap();

    assert!(project.move_clip_to_track(clip_id, second, 3000));
    assert!(project.track(first).unwrap().clips.is_empty());
    let moved = &project.track(second).unwrap().clips[0];
    assert_eq!(moved.id, clip_id);
    assert_eq!(moved.start, 3000);
    assert_eq!(moved.length, 500);

    // 目标轨不存在时什么都不改，片段不能凭空消失。
    assert!(!project.move_clip_to_track(clip_id, 9999, 0));
    assert_eq!(project.track(second).unwrap().clips.len(), 1);
}

#[test]
fn split_keeps_both_halves_contiguous() {
    let mut project = project();
    let track = project.add_track("轨 1");
    let mut original = Clip::new("a.wav".into(), 1000, 4000);
    original.offset = 200;
    original.fade_in = 100;
    original.fade_out = 100;
    let clip_id = project.add_clip(track, original).unwrap();

    let right_id = project.split_clip(clip_id, 2500).unwrap();
    let clips = &project.track(track).unwrap().clips;
    assert_eq!(clips.len(), 2);

    let left = &clips[0];
    let right = &clips[1];
    assert_eq!(left.start, 1000);
    assert_eq!(left.length, 1500);
    assert_eq!(left.end(), right.start);
    // 右半段接着素材的 1200 帧往下读（200 + 1500）。
    assert_eq!(right.offset, 200 + 1500);
    assert_eq!(right.length, 2500);
    assert_eq!(right.start, 2500);
    assert_eq!(right.id, right_id);

    // 切点两侧各留一小段斜坡，避免硬切的咔嗒声。
    assert_eq!(left.fade_out, SPLIT_FADE);
    assert_eq!(right.fade_in, SPLIT_FADE);
    // 外侧的淡化保留。
    assert_eq!(left.fade_in, 100);
    assert_eq!(right.fade_out, 100);
}

#[test]
fn splitting_an_edited_clip_shares_the_edit_list_and_tiles_the_output() {
    let mut project = project();
    let track = project.add_track("轨 1");
    let mut clip = Clip::new("a.wav".into(), 0, 1000);
    clip.push_edit(EditOperation::Delete {
        start: 100,
        end: 200,
    });
    clip.push_edit(EditOperation::Normalize { target_db: -1.0 });
    let clip_id = project.add_clip(track, clip).unwrap();

    // 编辑后总长 900，在 300 帧处切：两半窗口首尾相接，拼回整段。
    let right_id = project.split_clip(clip_id, 300).unwrap();
    let left = project.clip(clip_id).unwrap();
    let right = project.clip(right_id).unwrap();
    assert_eq!(left.edit_window, Some((0, 300)));
    assert_eq!(right.edit_window, Some((300, 900)));
    assert_eq!(left.edits, right.edits, "两半共用同一份操作列表");
    assert_eq!(left.offset, right.offset, "有编辑时 offset 不能跟着切点走");
    assert_eq!(left.length, 300);
    assert_eq!(right.length, 600);
    assert_eq!(left.end(), right.start);
    assert!(project.validate().is_ok());

    // 切分件不能再叠加样本级编辑，否则窗口坐标会错位。
    let mut right = right.clone();
    assert!(
        !right.push_edit(EditOperation::Gain { db: -3.0 }),
        "窗口化的片段要拒绝追加操作"
    );
    assert_eq!(right.edits.len(), 2);
}

#[test]
fn splitting_a_windowed_clip_again_stays_inside_the_window() {
    let mut project = project();
    let track = project.add_track("轨 1");
    let mut clip = Clip::new("a.wav".into(), 0, 1000);
    clip.push_edit(EditOperation::Delete { start: 0, end: 100 });
    let clip_id = project.add_clip(track, clip).unwrap();
    let right_id = project.split_clip(clip_id, 300).unwrap();

    // 右半的窗口是 [300, 900)，再切一刀只能在这个窗口里继续分。
    let tail_id = project.split_clip(right_id, 500).unwrap();
    assert_eq!(
        project.clip(right_id).unwrap().edit_window,
        Some((300, 500))
    );
    assert_eq!(project.clip(tail_id).unwrap().edit_window, Some((500, 900)));
    assert_eq!(project.clip(right_id).unwrap().length, 200);
    assert_eq!(project.clip(tail_id).unwrap().length, 400);
    assert!(project.validate().is_ok());
}

#[test]
fn splitting_a_rate_clip_scales_the_source_offset() {
    let mut project = project();
    let track = project.add_track("轨 1");
    let mut clip = Clip::new("a.wav".into(), 0, 1000);
    clip.set_rate(2.0);
    let clip_id = project.add_clip(track, clip).unwrap();

    let right_id = project.split_clip(clip_id, 200).unwrap();
    let left = project.clip(clip_id).unwrap();
    let right = project.clip(right_id).unwrap();
    assert_eq!(left.length, 200);
    assert_eq!(right.length, 300, "时间线长度按切点分，不是按素材");
    assert_eq!(right.offset, 400, "切点 200 帧 × 2 倍速 = 素材 400 帧");
    assert_eq!(right.rate, 2.0);
    assert!(project.validate().is_ok());
}

#[test]
fn splitting_a_rate_clip_with_edits_scales_the_window() {
    let mut project = project();
    let track = project.add_track("轨 1");
    let mut clip = Clip::new("a.wav".into(), 0, 1000);
    clip.push_edit(EditOperation::Delete {
        start: 100,
        end: 200,
    });
    clip.set_rate(2.0);
    let clip_id = project.add_clip(track, clip).unwrap();
    assert_eq!(project.clip(clip_id).unwrap().length, 450);

    let right_id = project.split_clip(clip_id, 200).unwrap();
    let left = project.clip(clip_id).unwrap();
    let right = project.clip(right_id).unwrap();
    assert_eq!(left.edit_window, Some((0, 400)), "切点 200 帧 × 2 倍速");
    assert_eq!(right.edit_window, Some((400, 900)));
    assert_eq!(left.length, 200);
    assert_eq!(right.length, 250);
    assert!(project.validate().is_ok());
}

#[test]
fn validate_rejects_rate_and_pitch_out_of_range() {
    let mut project = project();
    let track = project.add_track("轨 1");
    let mut clip = Clip::new("a.wav".into(), 0, 1000);
    clip.rate = 0.0;
    project.add_clip(track, clip).unwrap();
    assert!(project.validate().is_err(), "0 倍速必须拒绝");

    let mut project = Project::new("测试工程", 48_000);
    let track = project.add_track("轨 1");
    let mut clip = Clip::new("a.wav".into(), 0, 1000);
    clip.pitch_semitones = 24.0;
    project.add_clip(track, clip).unwrap();
    assert!(project.validate().is_err(), "超过一个八度必须拒绝");
}

#[test]
fn split_fade_never_exceeds_the_shorter_half() {
    let mut project = project();
    let track = project.add_track("轨 1");
    let clip_id = project
        .add_clip(track, Clip::new("a.wav".into(), 0, 100))
        .unwrap();
    project.split_clip(clip_id, 50).unwrap();

    let clips = &project.track(track).unwrap().clips;
    // 50 帧的一半是 25，比 240 短，淡化必须跟着缩。
    assert_eq!(clips[0].fade_out, 25);
    assert_eq!(clips[1].fade_in, 25);
}

#[test]
fn split_clamps_outer_fades_to_each_half() {
    let mut project = project();
    let track = project.add_track("轨 1");
    let mut original = Clip::new("a.wav".into(), 0, 1000);
    // 两端的淡化都盖住了整个片段，切完后各自只能落在自己那半段里。
    original.fade_in = 900;
    original.fade_out = 900;
    let clip_id = project.add_clip(track, original).unwrap();

    project.split_clip(clip_id, 300).unwrap();

    let clips = &project.track(track).unwrap().clips;
    assert_eq!(clips[0].fade_in, 300);
    assert_eq!(clips[1].fade_out, 700);
}

#[test]
fn overlapping_clips_report_the_crossfade_span() {
    let mut project = project();
    let track = project.add_track("轨 1");
    let first = project
        .add_clip(track, Clip::new("a.wav".into(), 0, 1000))
        .unwrap();
    let second = project
        .add_clip(track, Clip::new("b.wav".into(), 800, 1000))
        .unwrap();

    let overlaps = project.track(track).unwrap().overlaps();
    assert_eq!(overlaps.len(), 1);
    assert_eq!(overlaps[0].before, first);
    assert_eq!(overlaps[0].after, second);
    assert_eq!(overlaps[0].start, 800);
    assert_eq!(overlaps[0].length, 200);
}

#[test]
fn clips_that_only_touch_do_not_crossfade() {
    let mut project = project();
    let track = project.add_track("轨 1");
    project
        .add_clip(track, Clip::new("a.wav".into(), 0, 1000))
        .unwrap();
    project
        .add_clip(track, Clip::new("b.wav".into(), 1000, 500))
        .unwrap();

    assert!(project.track(track).unwrap().overlaps().is_empty());
}

#[test]
fn a_clip_inside_another_is_clamped_to_its_own_length() {
    let mut project = project();
    let track = project.add_track("轨 1");
    project
        .add_clip(track, Clip::new("a.wav".into(), 0, 4000))
        .unwrap();
    project
        .add_clip(track, Clip::new("b.wav".into(), 500, 1000))
        .unwrap();

    let overlaps = project.track(track).unwrap().overlaps();
    assert_eq!(overlaps.len(), 1);
    // 后段整段都在前段里，重叠长度只能是后段自己的长度。
    assert_eq!(overlaps[0].length, 1000);
}

#[test]
fn split_outside_the_clip_does_nothing() {
    let mut project = project();
    let track = project.add_track("轨 1");
    let clip_id = project
        .add_clip(track, Clip::new("a.wav".into(), 1000, 4000))
        .unwrap();

    assert!(project.split_clip(clip_id, 1000).is_none());
    assert!(project.split_clip(clip_id, 5000).is_none());
    assert!(project.split_clip(clip_id, 0).is_none());
    assert_eq!(project.track(track).unwrap().clips.len(), 1);
}

#[test]
fn split_then_move_keeps_ids_unique() {
    let mut project = project();
    let track = project.add_track("轨 1");
    let clip_id = project
        .add_clip(track, Clip::new("a.wav".into(), 0, 1000))
        .unwrap();
    let right = project.split_clip(clip_id, 400).unwrap();

    assert!(project.move_clip(right, 800));
    let ids: Vec<u64> = project
        .track(track)
        .unwrap()
        .clips
        .iter()
        .map(|c| c.id)
        .collect();
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1]);
}

#[test]
fn repair_ids_moves_the_counter_past_existing_ids() {
    let mut project = project();
    let track = project.add_track("轨 1");
    project.add_clip(track, Clip::new("a.wav".into(), 0, 1));
    project.next_id = 1;
    project.repair_ids();
    let new_id = project.add_track("轨 2");
    assert!(new_id > track);
}

#[test]
fn new_objects_share_the_same_id_space() {
    let mut project = project();
    let track = project.add_track("轨 1");
    let bus = project.add_bus("总线");
    let slot = project
        .add_effect(track, EffectKind::Eq)
        .expect("轨道存在，应当加得上");
    let send = project
        .add_send(track, bus, Some(-6.0), false)
        .expect("轨道存在，应当加得上");
    let marker = project.add_marker(1_000, "标记");
    let lane = project.add_automation(ParamTarget::track_param(track, "gain"));
    let master_slot = project.add_master_effect(EffectKind::Gate);

    let mut ids = vec![track, bus, slot, send, marker, lane, master_slot];
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(
        ids.len(),
        7,
        "效果槽 / 发送 / 标记 / 自动化必须从 take_id 取号"
    );
    assert!(project.validate().is_ok());
}

#[test]
fn repair_ids_covers_effects_sends_and_markers() {
    let mut project = project();
    let track = project.add_track("轨 1");
    let slot = project.add_effect(track, EffectKind::Compressor).unwrap();
    let marker = project.add_marker(0, "起点");
    project.next_id = 1;
    project.repair_ids();

    assert!(project.add_track("轨 2") > slot.max(marker));
    assert!(project.add_effect(track, EffectKind::Gain).unwrap() > marker);
}

#[test]
fn bus_chain_is_valid() {
    let mut project = project();
    let bus_a = project.add_bus("总线 A");
    let bus_b = project.add_bus("总线 B");
    let track = project.add_track("轨 1");
    project.track_mut(track).unwrap().output = Some(bus_a);
    project.track_mut(bus_a).unwrap().output = Some(bus_b);
    assert!(project.validate().is_ok());
}

#[test]
fn routing_cycle_names_every_bus_in_the_loop() {
    let mut project = project();
    let bus_a = project.add_bus("总线 A");
    let bus_b = project.add_bus("总线 B");
    project.track_mut(bus_a).unwrap().output = Some(bus_b);
    project.track_mut(bus_b).unwrap().output = Some(bus_a);

    let error = project.validate().unwrap_err();
    assert!(error.contains("成环"), "{error}");
    assert!(
        error.contains("总线 A") && error.contains("总线 B"),
        "{error}"
    );
}

#[test]
fn a_bus_sending_to_its_own_upstream_is_a_cycle() {
    let mut project = project();
    let bus_a = project.add_bus("总线 A");
    let bus_b = project.add_bus("总线 B");
    project.track_mut(bus_a).unwrap().output = Some(bus_b);
    // A 已经流进 B，B 再发送回 A 就绕回来了。
    project.add_send(bus_b, bus_a, Some(0.0), false).unwrap();

    let error = project.validate().unwrap_err();
    assert!(error.contains("成环"), "{error}");
}

#[test]
fn send_to_a_missing_track_is_rejected() {
    let mut project = project();
    let track = project.add_track("轨 1");
    project.add_send(track, 9_999, Some(-6.0), false).unwrap();

    let error = project.validate().unwrap_err();
    assert!(error.contains("不存在的轨道"), "{error}");
}

#[test]
fn send_target_must_be_a_bus() {
    let mut project = project();
    let track = project.add_track("轨 1");
    let other = project.add_track("轨 2");
    project.add_send(track, other, Some(-6.0), false).unwrap();

    let error = project.validate().unwrap_err();
    assert!(error.contains("不是总线轨"), "{error}");
}

#[test]
fn set_track_output_rejects_cycles_and_non_buses() {
    let mut project = project();
    let bus_a = project.add_bus("总线 A");
    let bus_b = project.add_bus("总线 B");
    let track = project.add_track("轨 1");

    project.set_track_output(track, Some(bus_a)).unwrap();
    project.set_track_output(bus_a, Some(bus_b)).unwrap();

    // B 再指回 A：绕回来了。
    let error = project.set_track_output(bus_b, Some(bus_a)).unwrap_err();
    assert!(error.contains("绕回来"), "{error}");
    // 拒绝之后工程结构不该被改动。
    assert_eq!(project.track(bus_b).unwrap().output, None);

    let error = project.set_track_output(bus_a, Some(track)).unwrap_err();
    assert!(error.contains("不是总线轨"), "{error}");

    let error = project.set_track_output(bus_a, Some(bus_a)).unwrap_err();
    assert!(error.contains("自己"), "{error}");
}

#[test]
fn deep_nesting_is_rejected() {
    let mut project = project();
    let mut previous = None;
    // 第 0 条总线的链深是 0，每往外接一层 +1；接满 MAX_BUS_DEPTH 层仍然合法。
    for index in 0..=MAX_BUS_DEPTH {
        let bus = project.add_bus(format!("总线 {index}"));
        if let Some(previous) = previous {
            project.set_track_output(bus, Some(previous)).unwrap();
        }
        previous = Some(bus);
    }

    // 再加一层就越界。
    let overflow = project.add_bus("超深总线");
    let error = project.set_track_output(overflow, previous).unwrap_err();
    assert!(error.contains("嵌套"), "{error}");
}

#[test]
fn bus_tracks_refuse_clips() {
    let mut project = project();
    let bus = project.add_bus("总线");
    assert!(
        project
            .add_clip(bus, Clip::new("a.wav".into(), 0, 100))
            .is_none(),
        "总线轨只汇总子轨，放片段进去没有语义"
    );

    let track = project.add_track("轨 1");
    let clip = project
        .add_clip(track, Clip::new("a.wav".into(), 0, 100))
        .unwrap();
    assert!(!project.move_clip_to_track(clip, bus, 0));
    assert_eq!(project.track(track).unwrap().clips.len(), 1);
}

#[test]
fn bus_with_clips_fails_validation() {
    let mut project = project();
    let bus = project.add_bus("总线");
    // 绕过 add_clip 直接把片段塞进去，模拟手改过的工程文件。
    project.track_mut(bus).unwrap().clips.push({
        let mut clip = Clip::new("a.wav".into(), 0, 100);
        clip.id = 99;
        clip
    });

    let error = project.validate().unwrap_err();
    assert!(error.contains("不能持有片段"), "{error}");
}

#[test]
fn soloing_a_routed_track_keeps_its_bus_audible() {
    let mut project = project();
    let bus = project.add_bus("总线");
    let track = project.add_track("轨 1");
    let other = project.add_track("轨 2");
    project.set_track_output(track, Some(bus)).unwrap();
    project.track_mut(track).unwrap().solo = true;

    let audible = project.audible();
    let index = |id: u64| {
        project
            .tracks
            .iter()
            .position(|item| item.id == id)
            .unwrap()
    };
    assert!(audible[index(track)], "独奏的轨当然出声");
    assert!(audible[index(bus)], "子轨独奏，它经过的总线也得放行");
    assert!(!audible[index(other)], "没独奏的轨要静音");
}

#[test]
fn soloing_a_bus_keeps_its_children_audible() {
    let mut project = project();
    let bus = project.add_bus("总线");
    let first = project.add_track("轨 1");
    let second = project.add_track("轨 2");
    let outsider = project.add_track("轨 3");
    project.set_track_output(first, Some(bus)).unwrap();
    project.set_track_output(second, Some(bus)).unwrap();
    project.track_mut(bus).unwrap().solo = true;

    let audible = project.audible();
    let index = |id: u64| {
        project
            .tracks
            .iter()
            .position(|item| item.id == id)
            .unwrap()
    };
    assert!(audible[index(first)] && audible[index(second)]);
    assert!(!audible[index(outsider)]);
}

#[test]
fn muted_tracks_stay_silent_even_when_soloed() {
    let mut project = project();
    let track = project.add_track("轨 1");
    {
        let track = project.track_mut(track).unwrap();
        track.solo = true;
        track.mute = true;
    }
    assert!(!project.audible()[0], "静音优先于独奏");
}

#[test]
fn sidechain_targets_must_exist_and_not_be_self() {
    let mut project = project();
    let track = project.add_track("轨 1");
    let slot = project.add_effect(track, EffectKind::Compressor).unwrap();
    let set_sidechain = |project: &mut Project, source: Option<u64>| {
        project
            .track_mut(track)
            .unwrap()
            .effects
            .iter_mut()
            .find(|item| item.id == slot)
            .unwrap()
            .params
            .sidechain = source;
    };

    set_sidechain(&mut project, Some(track));
    let error = project.validate().unwrap_err();
    assert!(error.contains("不能指向自己"), "{error}");

    set_sidechain(&mut project, Some(9_999));
    let error = project.validate().unwrap_err();
    assert!(error.contains("侧链源"), "{error}");

    // 指到另一条轨就合法。
    let other = project.add_track("轨 2");
    set_sidechain(&mut project, Some(other));
    assert!(project.validate().is_ok());
}

#[test]
fn sidechains_that_point_at_each_other_are_a_cycle() {
    let mut project = project();
    let first = project.add_track("轨 1");
    let second = project.add_track("轨 2");
    let slot_a = project.add_effect(first, EffectKind::Compressor).unwrap();
    let slot_b = project.add_effect(second, EffectKind::Compressor).unwrap();
    for (track, slot, source) in [(first, slot_a, second), (second, slot_b, first)] {
        project
            .track_mut(track)
            .unwrap()
            .effects
            .iter_mut()
            .find(|item| item.id == slot)
            .unwrap()
            .params
            .sidechain = Some(source);
    }

    let error = project.validate().unwrap_err();
    assert!(error.contains("成环"), "{error}");
}

#[test]
fn automation_pointing_at_a_missing_slot_is_rejected() {
    let mut project = project();
    let track = project.add_track("轨 1");
    project.add_automation(ParamTarget::slot_param(track, 9_999, "gain"));

    let error = project.validate().unwrap_err();
    assert!(error.contains("效果槽"), "{error}");
}

#[test]
fn automation_points_must_be_sorted() {
    let mut project = project();
    let track = project.add_track("轨 1");
    let lane = project.add_automation(ParamTarget::track_param(track, "gain"));
    let lane = project
        .automation
        .iter_mut()
        .find(|item| item.id == lane)
        .unwrap();
    lane.points.push(AutomationPoint::new(100, 0.0));
    lane.points.push(AutomationPoint::new(50, -6.0));

    let error = project.validate().unwrap_err();
    assert!(error.contains("排序"), "{error}");
}

#[test]
fn removing_a_slot_drops_the_automation_that_pointed_at_it() {
    let mut project = project();
    let track = project.add_track("轨 1");
    let slot = project.add_effect(track, EffectKind::Eq).unwrap();
    project.add_automation(ParamTarget::slot_param(track, slot, "eq.0"));
    let kept = project.add_automation(ParamTarget::track_param(track, "gain"));

    let removed = project.remove_effect(track, slot).expect("槽存在");
    assert_eq!(removed, 1, "指向该槽的自动化轨应当被一并清掉");
    assert_eq!(project.automation.len(), 1);
    assert_eq!(
        project.automation[0].id, kept,
        "轨道级参数的自动化不该被误删"
    );
    assert!(
        project.validate().is_ok(),
        "清掉悬空的自动化之后工程应当仍然有效"
    );
    assert!(
        project.remove_effect(track, slot).is_none(),
        "重复删除同一个槽返回 None"
    );
}

#[test]
fn splitting_a_clip_shares_the_envelope_across_the_cut() {
    let mut project = project();
    let track = project.add_track("轨 1");
    let clip = project
        .add_clip(track, Clip::new("a.wav".into(), 0, 1000))
        .unwrap();
    project.clip_mut(clip).unwrap().envelope =
        vec![EnvelopePoint::new(0, 1.0), EnvelopePoint::new(1000, 0.0)];

    let right = project.split_clip(clip, 400).expect("切点落在片段内");

    let left = project.clip(clip).unwrap();
    assert_eq!(left.length, 400);
    assert_eq!(
        left.envelope.last().unwrap().position,
        400,
        "左段末尾要补上切点"
    );

    let right = project.clip(right).unwrap();
    assert_eq!(right.length, 600);
    assert_eq!(
        right.envelope.first().unwrap().position,
        0,
        "右段从切点重新算位置"
    );
    assert_eq!(right.envelope.last().unwrap().position, 600);

    // 切点两侧的值必须相同（0.6），否则切完立刻跳一下。
    let left_edge = left.envelope_factor(400);
    assert!((left_edge - 0.6).abs() < 1e-6, "实际 {left_edge}");
    assert!((right.envelope_factor(0) - left_edge).abs() < 1e-6);
}

#[test]
fn removing_an_effect_keeps_other_automation_on_the_same_track() {
    let mut project = project();
    let track = project.add_track("轨 1");
    let first = project.add_effect(track, EffectKind::Eq).unwrap();
    let second = project.add_effect(track, EffectKind::Compressor).unwrap();
    project.add_automation(ParamTarget::slot_param(track, first, "eq.0"));
    project.add_automation(ParamTarget::slot_param(track, second, "comp.threshold"));

    assert_eq!(project.remove_effect(track, first), Some(1));
    assert_eq!(project.automation.len(), 1);
    assert_eq!(
        project.automation[0].target.slot_id, second,
        "只清指向被删槽的那一条"
    );
}
