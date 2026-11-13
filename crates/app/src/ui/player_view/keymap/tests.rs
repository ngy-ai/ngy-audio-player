//! 键位表的纯单测：不建窗口、不碰磁盘。
//!
//! `settings.rs` 在 `cfg(test)` 下不读写真实配置目录，所以落盘那层也拆成了
//! `settings_entries` / `from_settings` 这样的纯函数来验。

use super::table::*;

#[test]
fn default_table_keeps_every_shortcut_that_existed_before() {
    let map = KeyMap::default();

    // 逐条对着原先 render.rs 里的 match 分支核，一个都不能漏。
    let cases: &[(&str, bool, bool, bool, KeyAction)] = &[
        ("z", true, false, false, KeyAction::Undo),
        ("z", true, true, false, KeyAction::Redo),
        ("y", true, false, false, KeyAction::Redo),
        ("space", false, false, false, KeyAction::TogglePlay),
        ("l", false, false, false, KeyAction::ToggleSelectionLoop),
        ("m", false, false, false, KeyAction::AddMarker),
        ("m", false, true, false, KeyAction::AddNamedMarker),
        ("left", false, false, true, KeyAction::NudgeRangeBack),
        ("left", false, true, true, KeyAction::NudgeRangeBackFine),
        ("right", false, false, true, KeyAction::NudgeRangeForward),
        ("right", false, true, true, KeyAction::NudgeRangeForwardFine),
        ("left", false, false, false, KeyAction::SeekBack),
        ("right", false, false, false, KeyAction::SeekForward),
        ("left", true, false, false, KeyAction::SeekBackOneSecond),
        ("right", true, false, false, KeyAction::SeekForwardOneSecond),
        ("up", false, false, false, KeyAction::VolumeUp),
        ("down", false, false, false, KeyAction::VolumeDown),
        ("n", false, false, false, KeyAction::NextTrack),
        ("p", false, false, false, KeyAction::PreviousTrack),
        ("delete", false, false, false, KeyAction::RemoveCurrent),
        ("backspace", false, false, false, KeyAction::RemoveCurrent),
        ("a", false, true, false, KeyAction::SetLoopA),
        ("b", false, true, false, KeyAction::SetLoopB),
    ];
    for (key, ctrl, shift, alt, expected) in cases {
        assert_eq!(
            map.lookup(key, *ctrl, *shift, *alt),
            Some(*expected),
            "{key} ctrl={ctrl} shift={shift} alt={alt} 应当命中 {expected:?}"
        );
    }
    assert_eq!(map.bindings.len(), cases.len(), "默认表条数要和原来一致");
    for action in KeyAction::ALL {
        assert!(!map.chords_for(action).is_empty(), "{action:?} 没绑键位");
    }
}

#[test]
fn every_action_has_a_unique_stable_id() {
    let mut ids = Vec::new();
    for action in KeyAction::ALL {
        let id = action.id();
        assert!(!id.is_empty());
        assert_eq!(KeyAction::from_id(id), Some(action), "{id} 反查不回来");
        ids.push(id);
    }
    let unique: std::collections::HashSet<_> = ids.iter().copied().collect();
    assert_eq!(unique.len(), ids.len(), "id 重复会让设置文件互相覆盖");
    assert!(KeyAction::from_id("not_an_action").is_none());
}

#[test]
fn chord_display_and_parse_round_trip() {
    let chords = [
        Chord::new("space", false, false, false),
        Chord::new("z", true, false, false),
        Chord::new("z", true, true, false),
        Chord::new("left", false, true, true),
    ];
    for chord in &chords {
        let text = chord.display();
        assert_eq!(Chord::parse(&text), Some(chord.clone()), "{text}");
    }
    assert_eq!(Chord::new("Z", true, false, false).display(), "ctrl+z");
    assert_eq!(
        Chord::parse("cmd+z"),
        Some(Chord::new("z", true, false, false))
    );
    assert_eq!(Chord::parse(""), None);
    assert_eq!(Chord::parse("ctrl+"), None);
    assert_eq!(Chord::parse("ctrl+z+q"), None, "两个主键不合法");
}

#[test]
fn parse_chords_splits_dedupes_and_reports_garbage() {
    let chords = parse_chords(" ctrl+shift+z | ctrl+y | ctrl+shift+z | ").expect("合法的一行");
    assert_eq!(chords.len(), 2, "重复键位只留一个");
    assert_eq!(format_chords(&chords), "ctrl+shift+z | ctrl+y");
    assert!(parse_chords("").expect("空行").is_empty());
    assert!(parse_chords("ctrl+z | bad+key+combo").is_err());
}

#[test]
fn lookup_matches_modifiers_exactly() {
    let map = KeyMap::default();
    // 原来的 match 对 l / space 不检查修饰键，Ctrl+L 也会开循环；查表后不该误触发。
    assert_eq!(map.lookup("l", true, false, false), None);
    assert_eq!(map.lookup("space", false, true, false), None);
    assert_eq!(
        map.lookup("left", false, false, true),
        Some(KeyAction::NudgeRangeBack)
    );
    assert_eq!(
        map.lookup("left", false, false, false),
        Some(KeyAction::SeekBack)
    );
}

#[test]
fn conflicts_are_reported_but_do_not_block_saving() {
    let mut map = KeyMap::default();
    map.set_chords(
        KeyAction::NextTrack,
        vec![Chord::new("space", false, false, false)],
    );

    let conflicts = map.conflicts();
    assert_eq!(conflicts.len(), 1, "space 被两个动作共用");
    assert!(conflicts[0].actions.contains(&KeyAction::TogglePlay));
    assert!(conflicts[0].actions.contains(&KeyAction::NextTrack));
    let marked = map.conflicted_actions();
    assert!(marked.contains(&KeyAction::TogglePlay) && marked.contains(&KeyAction::NextTrack));
    // 不阻止保存：查表仍返回表里先出现的那条，行为确定。
    assert_eq!(
        map.lookup("space", false, false, false),
        Some(KeyAction::TogglePlay)
    );
    assert!(
        KeyMap::default().conflicts().is_empty(),
        "默认表本身不能有冲突"
    );
}

#[test]
fn settings_round_trip_preserves_custom_bindings() {
    let mut map = KeyMap::default();
    map.set_chords(
        KeyAction::TogglePlay,
        vec![Chord::new("k", true, false, true)],
    );
    map.set_chords(KeyAction::NextTrack, Vec::new());

    let entries = map.settings_entries();
    assert_eq!(entries.len(), KeyAction::ALL.len(), "每个动作都要写一行");
    let restored = KeyMap::from_settings(&entries);
    assert_eq!(restored, map);
    assert!(
        restored.chords_for(KeyAction::NextTrack).is_empty(),
        "解绑要能存下来"
    );
    assert_eq!(
        restored.lookup("k", true, false, true),
        Some(KeyAction::TogglePlay)
    );
}

#[test]
fn broken_settings_lines_fall_back_to_defaults() {
    let entries = vec![
        ("daw.keymap.undo".into(), "ctrl+u".into()),
        ("daw.keymap.redo".into(), "ctrl++broken".into()),
        ("daw.keymap.unknown_action".into(), "ctrl+q".into()),
        ("daw.snap".into(), "1".into()),
    ];
    let map = KeyMap::from_settings(&entries);
    assert_eq!(map.lookup("u", true, false, false), Some(KeyAction::Undo));
    assert_eq!(
        map.lookup("z", true, false, false),
        None,
        "改过的动作不再留默认键位"
    );
    assert_eq!(
        map.lookup("z", true, true, false),
        Some(KeyAction::Redo),
        "坏行保留默认"
    );
    assert_eq!(
        map.lookup("space", false, false, false),
        Some(KeyAction::TogglePlay)
    );
}

#[test]
fn resetting_to_default_restores_the_original_chords() {
    let mut custom = KeyMap::default();
    custom.set_chords(
        KeyAction::SeekBack,
        vec![Chord::new("j", false, false, false)],
    );
    assert_eq!(custom.lookup("left", false, false, false), None);

    let reset = KeyMap::default();
    assert_eq!(
        reset.lookup("left", false, false, false),
        Some(KeyAction::SeekBack)
    );
    assert_eq!(reset, KeyMap::default());
}

#[test]
fn json_round_trip_is_stable() {
    let mut map = KeyMap::default();
    map.set_chords(
        KeyAction::VolumeUp,
        vec![Chord::new("=", true, false, false)],
    );
    map.set_chords(
        KeyAction::RemoveCurrent,
        vec![Chord::new("delete", false, false, false)],
    );

    let text = map.to_json().expect("序列化");
    let restored = KeyMap::from_json(&text).expect("反序列化");
    assert_eq!(restored, map);
    assert_eq!(restored.to_json().expect("再序列化"), text, "往返字节一致");
}

#[test]
fn json_import_ignores_unknown_actions_but_rejects_bad_chords() {
    let text = r#"[
        {"action":"toggle_play","chords":["k"]},
        {"action":"from_the_future","chords":["ctrl+q"]}
    ]"#;
    let map = KeyMap::from_json(text).expect("未知动作应当跳过");
    assert_eq!(
        map.lookup("k", false, false, false),
        Some(KeyAction::TogglePlay)
    );
    assert_eq!(map.lookup("space", false, false, false), None);
    assert_eq!(map.lookup("q", true, false, false), None);

    let broken = r#"[{"action":"undo","chords":["ctrl++"]}]"#;
    assert!(KeyMap::from_json(broken).is_err());
    assert!(KeyMap::from_json("not json").is_err());
}
