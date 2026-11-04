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

    /// 界面上显示的名字。没命名时用「标记」，不留一段看不出能点的空白。
    pub fn display_name(&self) -> &str {
        if self.name.is_empty() {
            "标记"
        } else {
            self.name.as_str()
        }
    }
}

/// 相邻标记把工程切成哪些区间（绝对起止帧），供「按标记分段导出」使用。
///
/// 位置无序、重复、落在工程外都是正常的：这里先排序去重，再只保留工程内部的
/// 切点；首段从 0 起，末段到 `length` 止。没有标记时就是整份工程一段。
pub fn segment_ranges(markers: &[Marker], length: Frames) -> Vec<(Frames, Frames)> {
    if length == 0 {
        return Vec::new();
    }
    let mut cuts: Vec<Frames> = markers
        .iter()
        .map(|marker| marker.position)
        .filter(|position| *position > 0 && *position < length)
        .collect();
    cuts.sort_unstable();
    cuts.dedup();

    let mut out = Vec::with_capacity(cuts.len() + 1);
    let mut start = 0;
    for end in cuts {
        out.push((start, end));
        start = end;
    }
    out.push((start, length));
    out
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
        assert_eq!(marker.display_name(), "标记");
    }

    #[test]
    fn a_named_marker_uses_its_name() {
        let marker = Marker::new(1, 0, "副歌");
        assert_eq!(marker.display_name(), "副歌");
    }

    #[test]
    fn segments_are_sorted_deduplicated_and_cover_the_whole_project() {
        let rate = 48_000;
        let markers = [
            Marker::new(1, rate * 4, "第二段"),
            Marker::new(2, rate, "第一段"),
            Marker::new(3, rate, "重复切点"),
            Marker::new(4, rate * 20, "工程外"),
            Marker::new(5, 0, "起点"),
        ];
        assert_eq!(
            segment_ranges(&markers, rate * 10),
            vec![(0, rate), (rate, rate * 4), (rate * 4, rate * 10)]
        );
    }

    #[test]
    fn no_markers_means_one_whole_project_segment() {
        assert_eq!(segment_ranges(&[], 48_000), vec![(0, 48_000)]);
        assert!(segment_ranges(&[], 0).is_empty(), "空工程没有可导出的区间");
    }
}
