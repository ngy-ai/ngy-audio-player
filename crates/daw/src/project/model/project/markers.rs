//! 时间线标记：打点、改名、改位置、删除。
//!
//! 标记只有位置与名字，**不是片段**——不要用「零长度片段」糊弄：那会进
//! 片段查找、交叉淡化、导出的选遍逻辑，多出一堆本来不存在的语义。
//! 标记与片段 / 曲线共用一套发号器，id 全工程唯一。

use super::Project;
use crate::project::Marker;
use crate::time::Frames;

impl Project {
    /// 在 `position` 打一个标记。
    pub fn add_marker(&mut self, position: Frames, name: impl Into<String>) -> u64 {
        let id = self.take_id();
        self.markers.push(Marker::new(id, position, name));
        id
    }

    /// 按 id 找标记。标记和片段 / 曲线共用一套发号器，全工程唯一。
    pub fn marker(&self, id: u64) -> Option<&Marker> {
        self.markers.iter().find(|marker| marker.id == id)
    }

    pub fn marker_mut(&mut self, id: u64) -> Option<&mut Marker> {
        self.markers.iter_mut().find(|marker| marker.id == id)
    }

    /// 删标记。`false` 表示 id 不存在，界面据此决定要不要压撤销栈。
    pub fn remove_marker(&mut self, id: u64) -> bool {
        let Some(index) = self.markers.iter().position(|marker| marker.id == id) else {
            return false;
        };
        self.markers.remove(index);
        true
    }

    /// 改名。空名字是合法的，等同「未命名」，界面会显示「标记」。
    pub fn rename_marker(&mut self, id: u64, name: impl Into<String>) -> bool {
        let Some(marker) = self.marker_mut(id) else {
            return false;
        };
        marker.name = name.into();
        true
    }

    /// 改位置。一律用工程帧；越界由界面在像素换算那层夹住。
    pub fn set_marker_position(&mut self, id: u64, position: Frames) -> bool {
        let Some(marker) = self.marker_mut(id) else {
            return false;
        };
        marker.position = position;
        true
    }
}
