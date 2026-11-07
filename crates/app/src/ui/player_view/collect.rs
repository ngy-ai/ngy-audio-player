//! 收集素材：把工程引用到的文件复制进 `<工程名>.assets/`，让工程目录自包含。
//!
//! 复制同步做：一个工程的素材通常也就几十个文件，比「点一下没反应」的异步反馈
//! 更快收场。等真的遇到几百个素材的工程，再换成后台线程 + 进度条。

use std::time::Instant;

use gpui_kit::*;

use ngy_daw::project;

use super::view::PlayerView;

impl PlayerView {
    pub(super) fn collect_sources(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project_path) = self.project_path.clone() else {
            self.edit_notice("先把工程保存到磁盘，再收集素材", cx);
            return;
        };
        let project_dir = project_path.parent().map(|dir| dir.to_path_buf());

        let mut candidate = self.project.clone();
        let report = match project::collect(&mut candidate, &project_path) {
            Ok(report) => report,
            Err(error) => {
                self.daw_notice = Some((format!("收集素材失败：{error:#}"), Instant::now()));
                cx.notify();
                return;
            }
        };

        // `collect` 写下的是相对路径（那是存盘用的形式）；内存里始终要绝对路径，
        // 否则解码就得看当前工作目录，换个启动方式就找不到文件了。
        if let Some(dir) = project_dir.as_deref() {
            project::resolve(&mut candidate, dir);
        }

        if report.copied > 0 {
            self.push_undo();
            self.project = candidate;
            self.sync_project();
            self.sync_track_sliders(window, cx);
        }

        let folder = report
            .dir
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| report.dir.display().to_string());
        let mut text = if report.copied > 0 {
            format!("已收集 {} 个素材到「{folder}」", report.copied)
        } else if report.reused > 0 {
            format!("素材已经都在「{folder}」里了")
        } else {
            "没有可收集的素材".to_string()
        };
        if report.copied > 0 && report.reused > 0 {
            text.push_str(&format!("（{} 个本来就在）", report.reused));
        }
        if !report.missing.is_empty() {
            text.push_str(&format!(
                "；{} 个素材找不到，先用「重新定位素材…」指回去",
                report.missing.len()
            ));
        }
        if report.copied > 0 {
            text.push_str("（记得保存工程）");
        }
        self.edit_notice(text, cx);
    }
}
