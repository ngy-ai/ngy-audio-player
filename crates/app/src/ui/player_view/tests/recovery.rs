use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::{AppContext, Entity, TestAppContext};

use ngy_daw::project::Project;

use super::super::project_recovery::RecoveryStore;
use super::super::view::PlayerView;
use super::harness::Harness;

#[gpui_kit::test]
fn recovery_round_trip_uses_an_isolated_file(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let slot: Rc<RefCell<Option<Entity<PlayerView>>>> = Rc::new(RefCell::new(None));
    let handle = {
        let slot = slot.clone();
        cx.add_window(move |window, cx| {
            let view = cx.new(|cx| PlayerView::new(window, cx));
            *slot.borrow_mut() = Some(view.clone());
            Harness { view }
        })
    };
    let view = slot.borrow().clone().expect("视图没有建出来");
    let path = std::env::temp_dir().join(format!(
        "ngy-app-recovery-{}-roundtrip.ngyproj",
        std::process::id()
    ));

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| {
            view.recovery = Some(RecoveryStore::at(path.clone()));
            view.project = Project::new("正在编辑", 48_000);
            view.schedule_autosave();
            view.autosave_at = Some(Instant::now() - Duration::from_secs(1));
            view.autosave_project();
            assert!(path.exists(), "到期后应写出恢复副本");
            assert_eq!(view.autosaved_revision, view.project_revision);
            assert!(view.autosave_at.is_none());

            let mut recovered = Project::new("崩溃前的工程", 48_000);
            recovered.add_track("未保存轨道");
            view.pending_recovery = Some(recovered);
            view.restore_recovery(window, cx);
            assert_eq!(view.project.name, "崩溃前的工程");
            assert_eq!(view.project.tracks.len(), 1);
            assert!(view.project_dirty);
            assert_eq!(view.project_path, None);
            assert!(view.pending_recovery.is_none());
            assert!(view.undo.is_empty());

            // 模拟手动保存成功：副本才允许删除。
            view.clear_recovery_after_save();
            assert!(!view.project_dirty);
            assert!(!path.exists());
        });
    })
    .unwrap();

    let _ = std::fs::remove_file(path);
}
