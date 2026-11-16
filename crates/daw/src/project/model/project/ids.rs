//! 发号器的读数与修补：列出全工程的 id，读盘后把 `next_id` 推到最大值之后。
//!
//! 旧文件或手改过的文件可能让 `next_id` 落后于实际 id，之后新发的号就会撞上
//! 已有对象。加载时修一次，运行期不再检查——发号器是唯一的增量来源。

use super::Project;

impl Project {
    /// 所有对象的 `(说明, id)`，查重与修发号共用。
    pub(super) fn named_ids(&self) -> Vec<(String, u64)> {
        let mut ids = Vec::new();
        for track in &self.tracks {
            ids.push((format!("轨道「{}」", track.name), track.id));
            for clip in &track.clips {
                ids.push((format!("轨道「{}」的片段", track.name), clip.id));
            }
            for slot in &track.effects {
                ids.push((format!("轨道「{}」的效果槽", track.name), slot.id));
            }
            for send in &track.sends {
                ids.push((format!("轨道「{}」的发送", track.name), send.id));
            }
        }
        for slot in &self.master.effects {
            ids.push(("主总线的效果槽".to_string(), slot.id));
        }
        for lane in &self.automation {
            ids.push(("自动化轨".to_string(), lane.id));
        }
        for marker in &self.markers {
            ids.push((format!("标记「{}」", marker.name), marker.id));
        }
        ids
    }

    /// 读盘后修补发号器：旧文件或手改过的文件可能让 `next_id` 落后于实际 id。
    pub(crate) fn repair_ids(&mut self) {
        let max = self
            .named_ids()
            .iter()
            .map(|(_, id)| *id)
            .max()
            .unwrap_or(0);
        if self.next_id <= max {
            self.next_id = max + 1;
        }
    }
}
