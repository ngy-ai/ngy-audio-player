//! 扫描结果缓存（配置目录里的一个 JSON）。
//!
//! ADR 0009：命中缓存之后启动不再重扫。缓存只是加速手段，不是真相——
//! 文件坏了 / 插件被卸了都按「缓存为空」处理，重扫一遍即可，绝不因此拒绝启动。

use std::ffi::OsString;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::descriptor::PluginInfo;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PluginCache {
    #[serde(default)]
    pub plugins: Vec<PluginInfo>,
}

impl PluginCache {
    /// 读缓存。文件不存在或内容坏了都返回空缓存，并让调用方去重扫。
    pub fn load(path: &Path) -> Self {
        let Ok(bytes) = std::fs::read(path) else {
            return Self::default();
        };
        let Ok(cache) = serde_json::from_slice::<Self>(&bytes) else {
            return Self::default();
        };
        let mut cache = cache;
        cache.sort_unique();
        cache
    }

    /// 先写同目录临时文件再改名：写到一半被打断不会留下半份 JSON。
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let mut to_write = self.clone();
        to_write.sort_unique();
        let json = serde_json::to_vec_pretty(&to_write)
            .map_err(|error| std::io::Error::other(format!("序列化插件缓存失败：{error}")))?;
        let mut temp: OsString = path.as_os_str().to_owned();
        temp.push(".tmp");
        let temp = std::path::PathBuf::from(temp);
        std::fs::write(&temp, &json)?;
        match std::fs::rename(&temp, path) {
            Ok(()) => Ok(()),
            Err(error) => {
                let _ = std::fs::remove_file(&temp);
                Err(error)
            }
        }
    }

    /// 按插件 id 定位。工程里存的是 id，不是路径：换机器后路径变了，
    /// 但插件还是那一个，重扫出的新路径应该能接上。
    pub fn find(&self, id: &str) -> Option<&PluginInfo> {
        self.plugins.iter().find(|info| info.id == id)
    }

    /// 合并一次扫描的结果：同一 `(路径, id)` 只留一份，结果有序，存→读→存字节一致。
    pub fn merge(&mut self, entries: impl IntoIterator<Item = PluginInfo>) {
        self.plugins.extend(entries);
        self.sort_unique();
    }

    /// 丢掉某个文件扫出来的所有条目：文件删除 / 打不开之后别再把它报给界面。
    pub fn forget_path(&mut self, path: &Path) {
        self.plugins.retain(|info| info.path != path);
    }

    fn sort_unique(&mut self) {
        self.plugins
            .sort_by(|left, right| left.identity().cmp(&right.identity()));
        self.plugins
            .dedup_by(|left, right| left.identity() == right.identity());
    }
}
