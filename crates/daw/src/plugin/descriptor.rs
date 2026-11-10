//! 扫描结果的描述信息。
//!
//! 这是**可序列化的快照**，进配置目录的缓存文件；`clack_host` 的句柄、工厂、
//! 实例一概不进这里。理由：扫描在独立线程里做，结果回来之后那个线程就没了，
//! 界面拿到的是纯数据，而不是一个必须留在原线程上的动态库句柄。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// 一个 CLAP 插件。
///
/// 一个 `.clap` 里可能有好几个插件，所以身份是 `(path, id)` 这一对，
/// 不是路径本身：`PluginRef::id` 就是这里的 `id`。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginInfo {
    /// 动态库（或 macOS bundle）路径。缓存里存绝对路径，换机器后按「缺失」处理。
    pub path: PathBuf,
    /// 插件自己报的唯一 id，例如 `com.u-he.diva`。
    pub id: String,
    /// 显示名，只用于界面；插件不在时也能写出「缺的是哪一个」。
    pub name: String,
    #[serde(default)]
    pub vendor: String,
    #[serde(default)]
    pub version: String,
}

impl PluginInfo {
    pub fn new(path: PathBuf, id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            path,
            id: id.into(),
            name: name.into(),
            vendor: String::new(),
            version: String::new(),
        }
    }

    /// 排序与去重都按这一对来：同一路径下的两个插件不能互相覆盖，
    /// 同一插件从两个搜索目录里被找到也只留一份。
    pub(crate) fn identity(&self) -> (&Path, &str) {
        (&self.path, &self.id)
    }
}
