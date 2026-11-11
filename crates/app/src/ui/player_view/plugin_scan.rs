//! CLAP 插件目录：后台扫描、结果缓存，以及「从列表里选一个加到效果槽」。
//!
//! 扫描会跑插件自己的 `init`，可能很慢甚至卡死，所以放 `background_executor`；
//! UI 这边只留一份纯数据清单。缓存命中就不重扫（ADR 0009）：
//! 启动时先读缓存，只有用户显式点「扫描 CLAP 插件…」才真的翻目录。
//!
//! 超时做的是「放弃这次结果」，不是杀线程：Rust 没有安全地强杀线程的手段，
//! 卡死的插件线程只能自己跑完，迟到的结果用 generation 作废。

use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_kit::*;

use ngy_daw::plugin::{PluginCache, PluginInfo, ScanReport, default_plugin_dirs, scan_all};
use ngy_daw::project::{EffectKind, PluginRef};

use super::mixer::SlotOwner;
use super::view::PlayerView;

/// 一次扫描最多等多久。超时后旧缓存仍可用，不影响播放。
pub(super) const SCAN_TIMEOUT: Duration = Duration::from_secs(20);
/// 下拉菜单最多列几个插件。装了几百个插件时不能把菜单撑成一整屏。
pub(super) const MAX_MENU_PLUGINS: usize = 24;

#[derive(Default)]
pub(super) struct PluginCatalog {
    pub(super) plugins: Vec<PluginInfo>,
    /// 打不开的插件文件、缓存写失败等告警，诊断面板也读它。
    pub(super) errors: Vec<String>,
    pub(super) scanning: bool,
    /// 每次开扫 +1；迟到的结果对不上号就丢掉，别覆盖新一轮扫描。
    generation: u64,
    started: Option<Instant>,
    cache_path: Option<PathBuf>,
}

/// 缓存和配置目录里的其它文件放一起。测试里返回 `None`，不碰开发机的真实目录。
fn cache_path() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    super::settings::library_path().map(|path| path.with_file_name("plugins.json"))
}

impl PluginCatalog {
    pub(super) fn system() -> Self {
        Self {
            cache_path: cache_path(),
            ..Default::default()
        }
    }

    /// 启动时读一次缓存。缓存坏了 / 不存在都是空清单，绝不因此拒绝启动。
    pub(super) fn load(&mut self) {
        let Some(path) = &self.cache_path else {
            return;
        };
        self.plugins = PluginCache::load(path).plugins;
    }

    /// 菜单里显示的那一段：按名字排，同名按 id 排，再截断。
    pub(super) fn menu_entries(&self) -> Vec<PluginInfo> {
        let mut entries = self.plugins.clone();
        entries.sort_by(|left, right| {
            left.name
                .cmp(&right.name)
                .then_with(|| left.id.cmp(&right.id))
        });
        entries.truncate(MAX_MENU_PLUGINS);
        entries
    }

    /// 开一轮扫描，返回本轮的编号。
    pub(super) fn begin(&mut self) -> u64 {
        self.generation += 1;
        self.scanning = true;
        self.started = Some(Instant::now());
        self.generation
    }

    /// 回填一次扫描结果。编号对不上（超时作废 / 用户又扫了一轮）就整份丢弃。
    pub(super) fn apply_report(&mut self, report: ScanReport, generation: u64) -> bool {
        if generation != self.generation || !self.scanning {
            return false;
        }
        self.scanning = false;
        self.started = None;
        self.plugins = report.plugins;
        self.errors = report.errors;
        if let Some(path) = &self.cache_path {
            let mut cache = PluginCache::default();
            cache.merge(self.plugins.iter().cloned());
            if let Err(error) = cache.save(path) {
                self.errors.push(format!("保存插件缓存失败：{error}"));
            }
        }
        true
    }

    /// 扫描卡住时放弃这一轮。返回 `true` 表示刚超时，界面据此提示一次。
    pub(super) fn timed_out(&mut self) -> bool {
        self.timed_out_at(Instant::now())
    }

    /// 拆出「按给定时刻判定」这一层：超时逻辑不靠真的等 20 秒来测。
    pub(super) fn timed_out_at(&mut self, now: Instant) -> bool {
        if !self.scanning {
            return false;
        }
        let Some(started) = self.started else {
            return false;
        };
        if now.duration_since(started) < SCAN_TIMEOUT {
            return false;
        }
        self.scanning = false;
        self.started = None;
        self.generation += 1;
        true
    }

    pub(super) fn scan_summary(&self) -> String {
        let count = self.plugins.len();
        let warnings = self.errors.len();
        if count == 0 && warnings == 0 {
            "没有扫描到 CLAP 插件（可用 CLAP_PATH 指定插件目录）".to_string()
        } else {
            format!("扫描到 {count} 个 CLAP 插件，{warnings} 条告警")
        }
    }

    /// 测试专用：把缓存指到临时文件，避免写进真实配置目录。
    #[cfg(test)]
    pub(super) fn set_cache_path(&mut self, path: PathBuf) {
        self.cache_path = Some(path);
    }
}

/// 菜单标签：名字 + 厂商，让同名插件能分得开；缺名字时退回 id。
pub(super) fn plugin_label(info: &PluginInfo) -> String {
    let name = if info.name.is_empty() {
        info.id.as_str()
    } else {
        info.name.as_str()
    };
    if info.vendor.is_empty() {
        name.to_string()
    } else {
        format!("{name}（{}）", info.vendor)
    }
}

impl PlayerView {
    /// 显式触发一次扫描。重复点击不会叠第二个任务。
    pub(super) fn scan_plugins(&mut self, cx: &mut Context<Self>) {
        if self.plugin_catalog.scanning {
            return;
        }
        let generation = self.plugin_catalog.begin();
        let dirs = default_plugin_dirs();
        let task = cx
            .background_executor()
            .spawn(async move { scan_all(&dirs) });
        cx.spawn(async move |this, cx| {
            let report = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.plugin_catalog.apply_report(report, generation) {
                    this.edit_notice(this.plugin_catalog.scan_summary(), cx);
                }
            });
        })
        .detach();
        self.edit_notice("正在扫描 CLAP 插件…", cx);
    }

    /// 从菜单里选中的那一项建一个插件槽。
    ///
    /// 按「菜单里的序号」而不是按 id 传给闭包：菜单弹出到点下去之间清单可能被
    /// 新一轮扫描换掉，这里用当前清单重新取一次，取不到就什么都不做。
    pub(super) fn add_plugin_from_catalog(
        &mut self,
        owner: SlotOwner,
        index: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(info) = self.plugin_catalog.menu_entries().into_iter().nth(index) else {
            return;
        };
        let kind = EffectKind::Plugin(PluginRef::new(
            info.path.clone(),
            info.id.clone(),
            info.name.clone(),
        ));
        self.add_mixer_effect(owner, kind, cx);
    }

    /// 每拍检查一次扫描超时；扫描期间持续重画，好在提示里显出「正在扫描」。
    pub(super) fn poll_plugin_scan(&mut self, cx: &mut Context<Self>) {
        if self.plugin_catalog.timed_out() {
            self.edit_notice("扫描 CLAP 插件超时，已放弃本次（仍使用上次的缓存）", cx);
        }
        if self.plugin_catalog.scanning {
            cx.notify();
        }
    }

    /// 打开工程之后给一次提示：插件不在时槽会旁通，不能让用户以为效果还在。
    ///
    /// 追加到现有提示而不是覆盖：素材缺失是同一时刻常见的另一条提示，
    /// 谁后写谁覆盖会让用户只看到一半问题。
    pub(super) fn notice_missing_plugins(&mut self, cx: &mut Context<Self>) {
        let missing = self.missing_plugin_ids();
        if missing.is_empty() {
            return;
        }
        let text = format!(
            "插件缺失：{} 等 {} 个找不到（这些槽已旁通）",
            missing[0],
            missing.len()
        );
        match &mut self.daw_notice {
            Some((existing, _)) => {
                existing.push('；');
                existing.push_str(&text);
            }
            None => self.daw_notice = Some((text, Instant::now())),
        }
        cx.notify();
    }

    /// 工程里用到的插件 id 是否都在清单里。缺了界面要点名，不能静默旁通。
    pub(super) fn missing_plugin_ids(&self) -> Vec<String> {
        let mut missing = Vec::new();
        for slot in self
            .project
            .tracks
            .iter()
            .flat_map(|track| &track.effects)
            .chain(&self.project.master.effects)
        {
            if let Some(reference) = slot.kind.plugin()
                && !self
                    .plugin_catalog
                    .plugins
                    .iter()
                    .any(|info| info.id == reference.id)
            {
                missing.push(reference.label().to_string());
            }
        }
        missing.sort();
        missing.dedup();
        missing
    }
}
