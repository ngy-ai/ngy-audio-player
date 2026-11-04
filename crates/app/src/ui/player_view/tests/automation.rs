//! 自动化模式的界面侧：建曲线、模式切换、撤销，不碰音频。

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::{AppContext, Entity, TestAppContext};

use ngy_daw::automation::PARAM_GAIN;
use ngy_daw::project::AutomationMode;

use super::super::view::PlayerView;
use super::harness::Harness;

#[gpui_kit::test]
fn switching_modes_reuses_one_lane_and_undo_goes_back(cx: &mut TestAppContext) {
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

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            let track = this.project.add_track("A");

            this.set_automation_mode(track, AutomationMode::Touch, cx);
            assert_eq!(this.project.automation.len(), 1, "第一次切模式要建出曲线");
            assert_eq!(
                this.automation_mode(track, PARAM_GAIN),
                AutomationMode::Touch
            );
            assert_eq!(
                this.automation_record_target(track, PARAM_GAIN),
                Some(this.project.automation[0].id),
                "触摸模式要能录"
            );

            this.set_automation_mode(track, AutomationMode::Write, cx);
            assert_eq!(this.project.automation.len(), 1, "同一条参数只该有一条曲线");
            assert_eq!(
                this.automation_mode(track, PARAM_GAIN),
                AutomationMode::Write
            );

            this.set_automation_mode(track, AutomationMode::Read, cx);
            assert_eq!(
                this.automation_record_target(track, PARAM_GAIN),
                None,
                "只读模式不该录"
            );

            this.undo(window, cx);
            assert_eq!(
                this.automation_mode(track, PARAM_GAIN),
                AutomationMode::Write,
                "撤销要退回上一个模式"
            );
        });
    })
    .unwrap();
}
