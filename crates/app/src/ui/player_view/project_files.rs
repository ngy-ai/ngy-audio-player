//! 工程的存与开：文件选择、脏检查、覆盖确认、打开后的引擎同步。
//!
//! 和 `project_recovery`（异常退出的待恢复列表）、`snapshots`（快照）分开：
//! 这两件都是"打开之后"的事，这里只管把文件读进来 / 写出去。

use std::time::Instant;

use gpui_kit::*;

use super::timeline::ViewMode;
use super::view::PlayerView;

impl PlayerView {
    pub(super) fn save_project_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog_open.is_some() {
            return;
        }
        self.dialog_open = Some("保存工程");

        let suggested = self.project_path.clone();
        cx.spawn_in(window, async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    let mut dialog = rfd::FileDialog::new()
                        .set_title("保存工程")
                        .add_filter("声波工程", &["ngyproj"])
                        .set_file_name("未命名工程.ngyproj");
                    if let Some(directory) = suggested.as_ref().and_then(|path| path.parent()) {
                        dialog = dialog.set_directory(directory);
                    }
                    dialog.save_file()
                })
                .await;

            let _ = this.update_in(cx, |this, _, cx| {
                this.dialog_open = None;
                let Some(path) = picked else {
                    return;
                };
                // 插件实例只在混音线程里，存盘前把状态块取回来写进工程；
                // 取不到（没开引擎 / 插件没实现 state）就保留上一次的状态。
                this.refresh_plugin_states();
                // 工程文件就是一份 JSON，几 KB；同步写不会卡到可感知。
                match ngy_daw::project::save(&this.project, &path) {
                    Ok(()) => {
                        this.project_path = Some(path.clone());
                        this.daw_notice =
                            Some((format!("已保存：{}", path.display()), Instant::now()));
                        this.clear_recovery_after_save();
                    }
                    Err(error) => {
                        this.daw_notice = Some((format!("保存失败：{error:#}"), Instant::now()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn open_project_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog_open.is_some() {
            return;
        }
        self.dialog_open = Some("打开工程");

        cx.spawn_in(window, async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    rfd::FileDialog::new()
                        .set_title("打开工程")
                        .add_filter("声波工程", &["ngyproj"])
                        .pick_file()
                })
                .await;

            let _ = this.update_in(cx, |this, window, cx| {
                this.dialog_open = None;
                let Some(path) = picked else {
                    return;
                };
                match ngy_daw::project::load(&path) {
                    Ok(project) => {
                        // 工程采样率可能和当前混音器不一致，只能换一个引擎。
                        let rate_changed = project.sample_rate != this.project.sample_rate;
                        this.project = project;
                        this.project_path = Some(path);
                        this.project_dirty = false;
                        this.autosave_at = None;
                        // 打开的是另一份工程，之前那份的撤销历史和推子都不该跟过来。
                        this.undo.clear();
                        this.redo.clear();
                        this.track_sliders.clear();
                        this.mixer_sliders.clear();
                        this.mixer_drag = None;
                        this.slot_param_drag = None;
                        if this.mode == ViewMode::Timeline {
                            if rate_changed {
                                this.daw = None;
                                this.ensure_daw(cx);
                            } else if let Some(engine) = &this.daw {
                                engine.set_project(this.project.clone());
                            }
                        }
                        this.sync_track_sliders(window, cx);
                        this.daw_notice = Some(("工程已打开".into(), Instant::now()));
                        // 素材可能被移走了：先说出来，别等播放到那一段才失败。
                        this.notice_missing_sources(cx);
                        this.notice_missing_plugins(cx);
                    }
                    Err(error) => {
                        this.daw_notice = Some((format!("打开失败：{error:#}"), Instant::now()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}
