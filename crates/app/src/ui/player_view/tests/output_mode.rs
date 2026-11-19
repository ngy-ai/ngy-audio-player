//! 输出模式开关（X7-1）：走的是菜单动作，界面记「请求的模式」，
//! 提示里说的是「实际用的模式」—— 独占打不开就如实说回退了共享。

use gpui_kit::{AppContext, TestAppContext};

use ngy_audio_engine::output::OutputMode;

use super::super::menu::MenuAction;
use super::harness::window_with_view;

#[gpui_kit::test]
fn toggling_exclusive_flips_the_mode_and_says_what_happened(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            assert_eq!(this.output_mode, OutputMode::Shared, "默认是共享模式");

            this.run_menu_action(MenuAction::ToggleExclusiveOutput, window, cx);
            assert_eq!(
                this.output_mode,
                OutputMode::Exclusive,
                "点一次菜单应该切到独占"
            );
            let (text, _) = this.notice.clone().expect("切换后要给一句提示");
            assert!(text.contains("输出模式"), "提示要说清模式：{text}");

            // 提示里报的必须是**实际**模式：这台机器上独占可能开得起来，
            // 也可能被驱动挡回来；两种都得如实说，不能一律写「已独占」。
            let actual = this.player.as_ref().map(|player| player.config().mode);
            match actual {
                Some(mode) => {
                    assert!(text.contains(mode.label()), "提示要说实际模式：{text}");
                    if mode == OutputMode::Shared {
                        assert!(text.contains("独占输出没打开"), "回退要给原因：{text}");
                    }
                }
                // 没有可用输出设备时，如实说没有设备。
                None => assert!(text.contains("没有可用的输出设备"), "{text}"),
            }

            this.run_menu_action(MenuAction::ToggleExclusiveOutput, window, cx);
            assert_eq!(this.output_mode, OutputMode::Shared, "再点一次切回共享");
        })
    })
    .expect("窗口没跑起来");
}
