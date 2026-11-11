//! 一次完整扫描的编排：目录 → 文件 → 插件清单 + 打不开的原因。
//!
//! 这里只做同步、可重入的活儿；放到哪个线程、多久算超时、结果怎么缓存都是
//! 界面层的事（ADR 0009）。返回值全是纯数据，跨线程搬起来不用带任何句柄。

use std::path::PathBuf;

use super::descriptor::PluginInfo;
use super::scan::{describe, scan_paths};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScanReport {
    /// 扫到的插件。按 `(路径, id)` 排序去重，存进缓存时字节稳定。
    pub plugins: Vec<PluginInfo>,
    /// 打不开的文件及中文原因。一个坏插件不能让其它目录的扫描白跑。
    pub errors: Vec<String>,
}

impl ScanReport {
    pub fn is_empty(&self) -> bool {
        self.plugins.is_empty() && self.errors.is_empty()
    }
}

/// 扫描这些目录里的所有 `*.clap`。
///
/// 单个文件失败只记一条：插件目录里混进一个装错的动态库是常事，为此把整次
/// 扫描判失败会让用户一个插件都用不了。
pub fn scan_all(dirs: &[PathBuf]) -> ScanReport {
    let mut report = ScanReport::default();
    for path in scan_paths(dirs) {
        match describe(&path) {
            Ok(infos) => report.plugins.extend(infos),
            Err(error) => report.errors.push(error),
        }
    }
    report
        .plugins
        .sort_by(|left, right| left.identity().cmp(&right.identity()));
    report
        .plugins
        .dedup_by(|left, right| left.identity() == right.identity());
    report
}
