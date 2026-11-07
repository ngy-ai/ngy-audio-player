//! 工程模板：存下来的模板不含片段，新建出来的工程不带模板文件的路径。
//!
//! 「不继承模板路径」是关键：继承的话第一次按保存就会把模板本身覆盖掉。

use std::path::PathBuf;

use gpui_kit::{AppContext, TestAppContext};

use ngy_daw::project::{self, Clip, Project};

use super::super::templates::write_template;
use super::super::timeline::ViewMode;
use super::harness::window_with_view;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ngy-app-tpl-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建临时目录");
    dir
}

fn recorded_project() -> Project {
    let mut project = Project::new("专辑", 48_000);
    let voice = project.add_track("人声");
    project.add_track("吉他");
    project
        .add_effect(voice, ngy_daw::project::EffectKind::Compressor)
        .unwrap();
    project
        .add_clip(voice, Clip::new("vox.wav".into(), 0, 48_000))
        .unwrap();
    project
}

#[test]
fn a_written_template_keeps_tracks_and_drops_clips() {
    let dir = temp_dir("write");
    let path = write_template(&recorded_project(), &dir, 7).expect("写模板");

    let loaded = project::load(&path).expect("模板要能打开");
    assert_eq!(loaded.tracks.len(), 2, "轨道结构保留");
    assert!(
        loaded.tracks.iter().all(|track| track.clips.is_empty()),
        "模板里不能有片段"
    );
    assert_eq!(loaded.tracks[0].effects.len(), 1, "效果链保留");
}

#[gpui_kit::test]
fn creating_from_a_template_does_not_adopt_the_template_path(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    let dir = temp_dir("create");
    let template_path = write_template(&recorded_project(), &dir, 7).expect("写模板");

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            this.mode = ViewMode::Timeline;
            this.project_path = Some(dir.join("旧工程.ngyproj"));

            this.new_from_template(&template_path, window, cx);

            assert_eq!(this.project.tracks.len(), 2);
            assert!(
                this.project
                    .tracks
                    .iter()
                    .all(|track| track.clips.is_empty())
            );
            assert_eq!(
                this.project_path, None,
                "新建的工程还没有路径，否则保存会覆盖模板"
            );
            assert!(this.project_dirty, "新工程还没保存");
            assert!(this.undo.is_empty(), "换工程要清撤销");
            let (text, _) = this.daw_notice.clone().expect("要提示");
            assert!(text.contains("从模板新建"), "提示不对：{text}");
        })
    })
    .expect("窗口没跑起来");
}

#[gpui_kit::test]
fn a_broken_template_leaves_the_current_project_alone(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    let dir = temp_dir("broken");
    let broken = dir.join("template-bad.ngyproj");
    std::fs::write(&broken, b"{ nope }").expect("写坏模板");

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            this.mode = ViewMode::Timeline;
            let track = this.project.add_track("人声");
            this.project
                .add_clip(track, Clip::new("a.wav".into(), 0, 48_000))
                .expect("轨还在");

            this.new_from_template(&broken, window, cx);

            assert_eq!(this.project.tracks.len(), 1);
            assert_eq!(this.project.tracks[0].clips.len(), 1, "当前工程不能被弄坏");
            let (text, _) = this.daw_notice.clone().expect("要提示");
            assert!(text.contains("打不开"), "提示不对：{text}");
        })
    })
    .expect("窗口没跑起来");
}
