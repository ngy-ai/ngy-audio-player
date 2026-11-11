//! 多轨工程的自动保存副本与启动恢复。
//!
//! 副本始终是配置目录里的独立 `.ngyproj`，绝不覆盖用户选择的工程文件。

use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_kit::{Context, Window};

use ngy_daw::project::{self, Project};

use super::settings::library_path;
use super::timeline::ViewMode;
use super::view::PlayerView;

const AUTOSAVE_DELAY: Duration = Duration::from_secs(3);
const RETRY_DELAY: Duration = Duration::from_secs(5);

pub(super) struct RecoveryStore {
    path: PathBuf,
}

impl RecoveryStore {
    pub(super) fn system() -> Option<Self> {
        Some(Self {
            path: library_path()?.with_file_name("recovery.ngyproj"),
        })
    }

    #[cfg(test)]
    pub(super) fn at(path: PathBuf) -> Self {
        Self { path }
    }

    /// 副本落在哪儿。诊断面板要把它显示出来，用户才能自己去看/删。
    pub(super) fn path(&self) -> &std::path::Path {
        &self.path
    }

    pub(super) fn load(&self) -> anyhow::Result<Option<Project>> {
        if !self.path.exists() {
            return Ok(None);
        }
        project::load(&self.path).map(Some)
    }

    pub(super) fn save(&self, project: &Project) -> anyhow::Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        project::save(project, &self.path)
    }

    pub(super) fn discard(&self) -> anyhow::Result<()> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

impl PlayerView {
    /// 每次真正的工程编辑都经这里：停止编辑三秒后写一次，避免拖动时连续落盘。
    pub(super) fn schedule_autosave(&mut self) {
        self.project_dirty = true;
        self.project_revision = self.project_revision.saturating_add(1);
        self.autosave_at = Some(Instant::now() + AUTOSAVE_DELAY);
    }

    pub(super) fn autosave_project(&mut self) {
        if !self.project_dirty || self.pending_recovery.is_some() {
            return;
        }
        if self.autosaved_revision == self.project_revision {
            return;
        }
        if self
            .autosave_at
            .is_some_and(|deadline| Instant::now() < deadline)
        {
            return;
        }
        let Some(store) = &self.recovery else {
            return;
        };
        match store.save(&self.project) {
            Ok(()) => {
                self.autosaved_revision = self.project_revision;
                self.autosave_at = None;
            }
            Err(error) => {
                self.autosave_at = Some(Instant::now() + RETRY_DELAY);
                self.daw_notice = Some((
                    format!("自动保存失败：{error:#}；将继续重试。"),
                    Instant::now(),
                ));
            }
        }
    }

    /// 手动保存成功才删除副本；尚未处理的启动副本不能被别的工程保存顺手删掉。
    pub(super) fn clear_recovery_after_save(&mut self) {
        self.project_dirty = false;
        self.autosave_at = None;
        if self.pending_recovery.is_some() {
            return;
        }
        if let Some(store) = &self.recovery
            && let Err(error) = store.discard()
        {
            self.daw_notice = Some((
                format!("工程已保存，但清理恢复副本失败：{error:#}"),
                Instant::now(),
            ));
        }
    }

    /// 换一份工程进来（恢复副本 / 恢复快照 / 从模板新建都走这里）。
    ///
    /// 换工程意味着撤销历史、推子实体、选区全部失效，这些必须一起清；不清的话
    /// 会出现「撤销把旧工程的片段贴到新工程里」这种没法解释的状态。
    pub(super) fn adopt_project(
        &mut self,
        project: Project,
        project_path: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rate_changed = project.sample_rate != self.project.sample_rate;
        self.project = project;
        self.project_path = project_path;
        self.project_dirty = true;
        self.undo.clear();
        self.redo.clear();
        self.track_sliders.clear();
        self.mixer_sliders.clear();
        self.mixer_drag = None;
        self.slot_param_drag = None;
        self.export_range = None;
        self.punch_enabled = false;
        self.loop_selection = false;
        self.loop_sync_pending = false;
        self.seek_pending = None;
        self.schedule_autosave();
        if self.mode == ViewMode::Timeline {
            if rate_changed {
                self.daw = None;
                self.ensure_daw(cx);
            } else if let Some(engine) = &self.daw {
                engine.set_project(self.project.clone());
            }
        }
        self.sync_track_sliders(window, cx);
    }

    pub(super) fn restore_recovery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.pending_recovery.take() else {
            return;
        };
        let rate_changed = project.sample_rate != self.project.sample_rate;
        self.project = project;
        // 恢复的是未保存修改，不能假装它已经写回原来的工程文件。
        self.project_path = None;
        self.project_dirty = true;
        self.undo.clear();
        self.redo.clear();
        self.track_sliders.clear();
        self.export_range = None;
        self.punch_enabled = false;
        self.loop_selection = false;
        self.loop_sync_pending = false;
        self.seek_pending = None;
        self.schedule_autosave();
        if self.mode == ViewMode::Timeline {
            if rate_changed {
                self.daw = None;
                self.ensure_daw(cx);
            } else if let Some(engine) = &self.daw {
                engine.set_project(self.project.clone());
            }
        }
        self.sync_track_sliders(window, cx);
        self.daw_notice = Some((
            "已恢复未保存的工程副本，请用「保存…」另存为工程".into(),
            Instant::now(),
        ));
        // 副本里的素材同样可能已经不在原位；插件也可能没装在这台机器上。
        self.notice_missing_sources(cx);
        self.notice_missing_plugins(cx);
        cx.notify();
    }

    pub(super) fn discard_recovery(&mut self, cx: &mut Context<Self>) {
        self.pending_recovery = None;
        if let Some(store) = &self.recovery
            && let Err(error) = store.discard()
        {
            self.daw_notice = Some((format!("丢弃恢复副本失败：{error:#}"), Instant::now()));
            cx.notify();
            return;
        }
        self.daw_notice = Some(("已丢弃恢复副本".into(), Instant::now()));
        cx.notify();
    }
}

/// 测试存储本身时不需要启动 GPUI；路径由调用方显式隔离。
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_store_round_trips_and_discards() {
        let path =
            std::env::temp_dir().join(format!("ngy-recovery-{}-store.ngyproj", std::process::id()));
        let store = RecoveryStore::at(path.clone());
        let mut project = Project::new("恢复测试", 48_000);
        project.add_track("A");
        store.save(&project).unwrap();
        assert_eq!(store.load().unwrap().unwrap().name, "恢复测试");
        store.discard().unwrap();
        assert!(!path.exists());
    }
}
