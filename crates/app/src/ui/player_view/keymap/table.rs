//! 键位表的数据模型：动作、和弦、默认表、查表与冲突检测。
//!
//! 刻意不和 gpui 的类型耦合：这里全是可以就近单测的纯数据，输入事件在
//! `render.rs` 里归一化成四个 bool 再传进来。`ctrl` 同时代表 Windows 的
//! `Ctrl` 与 macOS 的 `Cmd`（gpui 里的 `platform` 修饰键），和原来的判断一致。

use std::collections::{HashMap, HashSet};

/// 能被键位触发的动作。id 会写进设置文件，定下就不要再改。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::ui::player_view) enum KeyAction {
    Undo,
    Redo,
    TogglePlay,
    ToggleSelectionLoop,
    AddMarker,
    AddNamedMarker,
    NudgeRangeBack,
    NudgeRangeBackFine,
    NudgeRangeForward,
    NudgeRangeForwardFine,
    SeekBack,
    SeekForward,
    SeekBackOneSecond,
    SeekForwardOneSecond,
    VolumeUp,
    VolumeDown,
    NextTrack,
    PreviousTrack,
    RemoveCurrent,
    SetLoopA,
    SetLoopB,
}

impl KeyAction {
    pub(in crate::ui::player_view) const ALL: [KeyAction; 21] = [
        KeyAction::Undo,
        KeyAction::Redo,
        KeyAction::TogglePlay,
        KeyAction::ToggleSelectionLoop,
        KeyAction::AddMarker,
        KeyAction::AddNamedMarker,
        KeyAction::NudgeRangeBack,
        KeyAction::NudgeRangeBackFine,
        KeyAction::NudgeRangeForward,
        KeyAction::NudgeRangeForwardFine,
        KeyAction::SeekBack,
        KeyAction::SeekForward,
        KeyAction::SeekBackOneSecond,
        KeyAction::SeekForwardOneSecond,
        KeyAction::VolumeUp,
        KeyAction::VolumeDown,
        KeyAction::NextTrack,
        KeyAction::PreviousTrack,
        KeyAction::RemoveCurrent,
        KeyAction::SetLoopA,
        KeyAction::SetLoopB,
    ];

    pub(in crate::ui::player_view) fn id(self) -> &'static str {
        match self {
            KeyAction::Undo => "undo",
            KeyAction::Redo => "redo",
            KeyAction::TogglePlay => "toggle_play",
            KeyAction::ToggleSelectionLoop => "toggle_selection_loop",
            KeyAction::AddMarker => "add_marker",
            KeyAction::AddNamedMarker => "add_named_marker",
            KeyAction::NudgeRangeBack => "nudge_range_back",
            KeyAction::NudgeRangeBackFine => "nudge_range_back_fine",
            KeyAction::NudgeRangeForward => "nudge_range_forward",
            KeyAction::NudgeRangeForwardFine => "nudge_range_forward_fine",
            KeyAction::SeekBack => "seek_back",
            KeyAction::SeekForward => "seek_forward",
            KeyAction::SeekBackOneSecond => "seek_back_one_second",
            KeyAction::SeekForwardOneSecond => "seek_forward_one_second",
            KeyAction::VolumeUp => "volume_up",
            KeyAction::VolumeDown => "volume_down",
            KeyAction::NextTrack => "next_track",
            KeyAction::PreviousTrack => "previous_track",
            KeyAction::RemoveCurrent => "remove_current",
            KeyAction::SetLoopA => "set_loop_a",
            KeyAction::SetLoopB => "set_loop_b",
        }
    }

    pub(in crate::ui::player_view) fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|action| action.id() == id)
    }

    pub(in crate::ui::player_view) fn label(self) -> &'static str {
        match self {
            KeyAction::Undo => "撤销",
            KeyAction::Redo => "重做",
            KeyAction::TogglePlay => "播放 / 暂停",
            KeyAction::ToggleSelectionLoop => "选区循环开关",
            KeyAction::AddMarker => "播放头打标记",
            KeyAction::AddNamedMarker => "打标记并命名",
            KeyAction::NudgeRangeBack => "选区微调 ←",
            KeyAction::NudgeRangeBackFine => "选区微调 ←（Shift）",
            KeyAction::NudgeRangeForward => "选区微调 →",
            KeyAction::NudgeRangeForwardFine => "选区微调 →（Shift）",
            KeyAction::SeekBack => "后退 5 秒",
            KeyAction::SeekForward => "前进 5 秒",
            KeyAction::SeekBackOneSecond => "后退 1 秒",
            KeyAction::SeekForwardOneSecond => "前进 1 秒",
            KeyAction::VolumeUp => "音量 +5%",
            KeyAction::VolumeDown => "音量 −5%",
            KeyAction::NextTrack => "下一首",
            KeyAction::PreviousTrack => "上一首",
            KeyAction::RemoveCurrent => "移除当前曲目",
            KeyAction::SetLoopA => "设为 A 点",
            KeyAction::SetLoopB => "设为 B 点",
        }
    }
}

/// 一个键位：主键名 + 三个我们关心的修饰键。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(in crate::ui::player_view) struct Chord {
    pub(in crate::ui::player_view) key: String,
    pub(in crate::ui::player_view) ctrl: bool,
    pub(in crate::ui::player_view) shift: bool,
    pub(in crate::ui::player_view) alt: bool,
}

impl Chord {
    pub(in crate::ui::player_view) fn new(key: &str, ctrl: bool, shift: bool, alt: bool) -> Self {
        Self {
            key: key.to_ascii_lowercase(),
            ctrl,
            shift,
            alt,
        }
    }

    /// `ctrl+shift+z` / `alt+left` / `space`。修饰名顺序固定，写回设置文件时字节稳定。
    pub(in crate::ui::player_view) fn display(&self) -> String {
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("ctrl");
        }
        if self.shift {
            parts.push("shift");
        }
        if self.alt {
            parts.push("alt");
        }
        parts.push(&self.key);
        parts.join("+")
    }

    /// 解析一个键位；`+` 分隔修饰名，最后一段是主键。空串 / 空键都算没写。
    pub(in crate::ui::player_view) fn parse(text: &str) -> Option<Self> {
        let mut ctrl = false;
        let mut shift = false;
        let mut alt = false;
        // 主键用拥有的 String：修饰名小写化产生的临时值活不到函数末尾。
        let mut key = String::new();
        for part in text.trim().split('+') {
            let part = part.trim();
            if part.is_empty() {
                return None;
            }
            let lower = part.to_ascii_lowercase();
            match lower.as_str() {
                "ctrl" | "control" | "cmd" => ctrl = true,
                "shift" => shift = true,
                "alt" => alt = true,
                other => {
                    if !key.is_empty() {
                        return None;
                    }
                    key = other.to_string();
                }
            }
        }
        if key.is_empty() {
            return None;
        }
        Some(Self::new(&key, ctrl, shift, alt))
    }
}

/// 一行输入框里的多个键位用 `|` 分隔。整行为空 = 该动作不绑定。
pub(in crate::ui::player_view) fn parse_chords(text: &str) -> Result<Vec<Chord>, String> {
    let mut chords = Vec::new();
    for part in text.split('|') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        match Chord::parse(part) {
            Some(chord) => {
                if !chords.contains(&chord) {
                    chords.push(chord);
                }
            }
            None => return Err(format!("「{part}」不是有效的键位")),
        }
    }
    Ok(chords)
}

pub(in crate::ui::player_view) fn format_chords(chords: &[Chord]) -> String {
    chords
        .iter()
        .map(Chord::display)
        .collect::<Vec<_>>()
        .join(" | ")
}

/// 一个动作可以绑多个键位（例如重做同时支持 Ctrl+Shift+Z 与 Ctrl+Y）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::ui::player_view) struct Binding {
    pub(in crate::ui::player_view) action: KeyAction,
    pub(in crate::ui::player_view) chord: Chord,
}

fn bind(action: KeyAction, key: &str, ctrl: bool, shift: bool, alt: bool) -> Binding {
    Binding {
        action,
        chord: Chord::new(key, ctrl, shift, alt),
    }
}

/// 默认表：逐条覆盖 `render.rs` 原先的所有按键分支，一个都不能少。
fn default_bindings() -> Vec<Binding> {
    use KeyAction::*;
    vec![
        bind(Undo, "z", true, false, false),
        bind(Redo, "z", true, true, false),
        bind(Redo, "y", true, false, false),
        bind(TogglePlay, "space", false, false, false),
        bind(ToggleSelectionLoop, "l", false, false, false),
        bind(AddMarker, "m", false, false, false),
        bind(AddNamedMarker, "m", false, true, false),
        bind(NudgeRangeBack, "left", false, false, true),
        bind(NudgeRangeBackFine, "left", false, true, true),
        bind(NudgeRangeForward, "right", false, false, true),
        bind(NudgeRangeForwardFine, "right", false, true, true),
        bind(SeekBack, "left", false, false, false),
        bind(SeekForward, "right", false, false, false),
        bind(SeekBackOneSecond, "left", true, false, false),
        bind(SeekForwardOneSecond, "right", true, false, false),
        bind(VolumeUp, "up", false, false, false),
        bind(VolumeDown, "down", false, false, false),
        bind(NextTrack, "n", false, false, false),
        bind(PreviousTrack, "p", false, false, false),
        bind(RemoveCurrent, "delete", false, false, false),
        bind(RemoveCurrent, "backspace", false, false, false),
        bind(SetLoopA, "a", false, true, false),
        bind(SetLoopB, "b", false, true, false),
    ]
}

/// 同一个键位被绑给了两个及以上不同动作。冲突不阻止保存，只是界面标红。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::ui::player_view) struct Conflict {
    pub(in crate::ui::player_view) chord: Chord,
    pub(in crate::ui::player_view) actions: Vec<KeyAction>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::ui::player_view) struct KeyMap {
    pub(in crate::ui::player_view) bindings: Vec<Binding>,
}

impl Default for KeyMap {
    fn default() -> Self {
        Self {
            bindings: default_bindings(),
        }
    }
}

impl KeyMap {
    /// 按表里顺序返回某个动作的所有键位。
    pub(in crate::ui::player_view) fn chords_for(&self, action: KeyAction) -> Vec<Chord> {
        self.bindings
            .iter()
            .filter(|binding| binding.action == action)
            .map(|binding| binding.chord.clone())
            .collect()
    }

    /// 整体替换某个动作的键位（空 = 解绑）。
    ///
    /// 替换完按 `KeyAction::ALL` 稳定排序：不管是从默认表改一格、按设置文件逐行
    /// 覆盖，还是从 JSON 导入，得到的表顺序都一样，存→读→存才不会字节漂移。
    pub(in crate::ui::player_view) fn set_chords(&mut self, action: KeyAction, chords: Vec<Chord>) {
        self.bindings.retain(|binding| binding.action != action);
        self.bindings
            .extend(chords.into_iter().map(|chord| Binding { action, chord }));
        self.bindings.sort_by_key(|binding| {
            KeyAction::ALL
                .iter()
                .position(|known| *known == binding.action)
                .unwrap_or(usize::MAX)
        });
    }

    /// 精确匹配修饰键：原先把 `Ctrl+L` 也当成循环开关，查表后不再误触发。
    /// 同一个键位有冲突时取表里第一条，冲突由 [`Self::conflicts`] 单独报出来。
    pub(in crate::ui::player_view) fn lookup(
        &self,
        key: &str,
        ctrl: bool,
        shift: bool,
        alt: bool,
    ) -> Option<KeyAction> {
        let key = key.to_ascii_lowercase();
        self.bindings
            .iter()
            .find(|binding| {
                let chord = &binding.chord;
                chord.key == key && chord.ctrl == ctrl && chord.shift == shift && chord.alt == alt
            })
            .map(|binding| binding.action)
    }

    pub(in crate::ui::player_view) fn conflicts(&self) -> Vec<Conflict> {
        let mut by_chord: HashMap<&Chord, Vec<KeyAction>> = HashMap::new();
        for binding in &self.bindings {
            let actions = by_chord.entry(&binding.chord).or_default();
            if !actions.contains(&binding.action) {
                actions.push(binding.action);
            }
        }
        let mut conflicts: Vec<Conflict> = by_chord
            .into_iter()
            .filter(|(_, actions)| actions.len() > 1)
            .map(|(chord, actions)| Conflict {
                chord: chord.clone(),
                actions,
            })
            .collect();
        conflicts.sort_by_key(|conflict| conflict.chord.display());
        conflicts
    }

    pub(in crate::ui::player_view) fn conflicted_actions(&self) -> HashSet<KeyAction> {
        self.conflicts()
            .into_iter()
            .flat_map(|conflict| conflict.actions)
            .collect()
    }
}
