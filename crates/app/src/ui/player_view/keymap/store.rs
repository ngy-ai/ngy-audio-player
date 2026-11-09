//! 键位表的持久化与换机器导入导出。
//!
//! 内部持久化仍走 `settings.txt` 的「一行 key=value」（ADR 0006：纯文本、可手改）；
//! JSON 只用于导入导出，方便整张表拷到另一台机器。`cfg(test)` 下 `settings`
//! 不碰真实磁盘，所以这一层的读写全拆成可单测的纯函数。

use serde::{Deserialize, Serialize};

use super::super::settings;
use super::table::{Chord, KeyAction, KeyMap, format_chords, parse_chords};

const PREFIX: &str = "daw.keymap.";

/// 导出的 JSON 一行一个动作；`action` 用稳定 id，换版本也不会错位。
#[derive(Serialize, Deserialize)]
struct KeymapEntry {
    action: String,
    chords: Vec<String>,
}

impl KeyMap {
    /// 每个动作写一行，包括已经解绑的（空值）——恢复默认才能覆盖掉旧行。
    pub(in crate::ui::player_view) fn settings_entries(&self) -> Vec<(String, String)> {
        KeyAction::ALL
            .iter()
            .map(|action| {
                let chords = self.chords_for(*action);
                (format!("{PREFIX}{}", action.id()), format_chords(&chords))
            })
            .collect()
    }

    /// 读回设置：从默认表起步，只覆盖写过的动作。手改坏了的那一行跳过，
    /// 不至于让整张表失效；启动时不弹错，界面里也照常显示默认值。
    pub(in crate::ui::player_view) fn from_settings(entries: &[(String, String)]) -> Self {
        let mut map = Self::default();
        for (key, value) in entries {
            let Some(id) = key.strip_prefix(PREFIX) else {
                continue;
            };
            let Some(action) = KeyAction::from_id(id) else {
                continue;
            };
            if let Ok(chords) = parse_chords(value) {
                map.set_chords(action, chords);
            }
        }
        map
    }

    pub(in crate::ui::player_view) fn to_json(&self) -> Result<String, String> {
        let entries: Vec<KeymapEntry> = KeyAction::ALL
            .iter()
            .map(|action| KeymapEntry {
                action: action.id().to_string(),
                chords: self
                    .chords_for(*action)
                    .iter()
                    .map(Chord::display)
                    .collect(),
            })
            .collect();
        serde_json::to_string_pretty(&entries).map_err(|error| format!("导出失败：{error}"))
    }

    /// 从默认表起步覆盖：没写进 JSON 的动作继续用默认键位。
    /// JSON 结构不对或某个键位写坏了就直接报错，不静默丢半张表。
    pub(in crate::ui::player_view) fn from_json(text: &str) -> Result<Self, String> {
        let entries: Vec<KeymapEntry> =
            serde_json::from_str(text).map_err(|error| format!("读不了这份键位表：{error}"))?;
        let mut map = Self::default();
        for entry in entries {
            let Some(action) = KeyAction::from_id(&entry.action) else {
                continue;
            };
            let mut chords = Vec::new();
            for text in &entry.chords {
                let chord = Chord::parse(text)
                    .ok_or_else(|| format!("{} 的「{text}」不是有效键位", action.label()))?;
                if !chords.contains(&chord) {
                    chords.push(chord);
                }
            }
            map.set_chords(action, chords);
        }
        Ok(map)
    }
}

pub(in crate::ui::player_view) fn load_keymap() -> KeyMap {
    KeyMap::from_settings(&settings::read_settings())
}

pub(in crate::ui::player_view) fn save_keymap(map: &KeyMap) {
    settings::write_settings(&map.settings_entries());
}
