//! 时间线标记：只有一个位置与一个名字，不是零长度片段。
//!
//! 用片段来糊弄标记会带进长度、淡化、增益、叠轨一堆无意义的语义，
//! 导出分段和吸附也会跟着变复杂。

use serde::{Deserialize, Serialize};

use crate::time::Frames;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Marker {
    pub id: u64,
    /// 位置（工程帧）。
    pub position: Frames,
    #[serde(default)]
    pub name: String,
    /// 界面上的颜色，`None` 表示用主题色。
    #[serde(default)]
    pub color: Option<String>,
}

impl Marker {
    pub fn new(id: u64, position: Frames, name: impl Into<String>) -> Self {
        Self {
            id,
            position,
            name: name.into(),
            color: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_defaults_have_no_color_and_empty_name() {
        let json = r#"{"id":4,"position":48000}"#;
        let marker: Marker = serde_json::from_str(json).unwrap();
        assert_eq!(marker.position, 48_000);
        assert!(marker.name.is_empty());
        assert!(marker.color.is_none());
    }
}
