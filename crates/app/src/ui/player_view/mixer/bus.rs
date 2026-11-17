//! 主总线通道条，以及「总线 / 音频轨」的配色区分。
//!
//! 主总线不是 `Track`：它不可删除、不参与路由，所以单独画一条固定在右侧的
//! 通道条。控件与普通通道条同一套，只是少了声像与输出目标。

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::slider::Slider;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use ngy_daw::automation::PARAM_GAIN;
use ngy_daw::project::{AutomationMode, MASTER_OWNER};

use super::super::menu::{MenuAction, menu_item};
use super::super::view::PlayerView;
use super::auto_values::fader_captions;
use super::{FADER_HEIGHT, ROW_HEIGHT, STRIP_WIDTH, SlotOwner, slider_number};

/// 通道条底色：总线比音频轨深一档，再配主色描边，一眼能分出「这条只是汇总」。
pub(super) fn strip_background(is_bus: bool, muted: Hsla, primary: Hsla) -> Hsla {
    if is_bus {
        primary.opacity(0.1)
    } else {
        muted.opacity(0.16)
    }
}

impl PlayerView {
    pub(super) fn render_master_strip(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let primary = theme.primary;
        let muted_foreground = theme.muted_foreground;
        let foreground = theme.foreground;

        let gain_value = self
            .mixer_master_gain
            .as_ref()
            .and_then(|state| slider_number(&state.read(cx).value()))
            .unwrap_or(self.project.master.gain_db);
        // 主推子的自动化回放值单起一行：主总线一动影响整条混音，更该看得见。
        let (gain_text, auto_gain) = fader_captions(
            gain_value,
            self.automation_playing_value(MASTER_OWNER, 0, PARAM_GAIN),
        );
        let soft_limit = self.project.master.soft_limit;
        let fader = self
            .mixer_master_gain
            .as_ref()
            .map(|state| {
                Slider::new(state)
                    .vertical()
                    .h(px(FADER_HEIGHT))
                    .into_any_element()
            })
            .unwrap_or_else(|| div().h(px(FADER_HEIGHT)).into_any_element());

        // 主推子的自动化：轨道头有的那套右键菜单，主总线也有一份。
        // 窄条上塞不下按钮（112 宽），右键是唯一不挤坏布局的入口。
        let automation_mode = self.automation_mode(MASTER_OWNER, PARAM_GAIN);
        let automation_open = self.automation_open.contains(&MASTER_OWNER);

        v_flex()
            .id("daw-mixer-master")
            .test_support()
            .w(px(STRIP_WIDTH))
            .flex_none()
            .h_full()
            .px_1()
            .py_1()
            .gap_1()
            .rounded_md()
            .border_1()
            .border_color(primary)
            .bg(strip_background(true, theme.muted, primary))
            .context_menu({
                let view = cx.entity().downgrade();
                move |menu, _, _| {
                    menu.item(menu_item(
                        &view,
                        MenuAction::SetAutomationMode(MASTER_OWNER, AutomationMode::Off),
                        "主推子自动化：关",
                        None,
                        automation_mode == AutomationMode::Off,
                    ))
                    .item(menu_item(
                        &view,
                        MenuAction::SetAutomationMode(MASTER_OWNER, AutomationMode::Read),
                        "主推子自动化：读",
                        None,
                        automation_mode == AutomationMode::Read,
                    ))
                    .item(menu_item(
                        &view,
                        MenuAction::SetAutomationMode(MASTER_OWNER, AutomationMode::Touch),
                        "主推子自动化：触摸（拖推子时写）",
                        None,
                        automation_mode == AutomationMode::Touch,
                    ))
                    .item(menu_item(
                        &view,
                        MenuAction::SetAutomationMode(MASTER_OWNER, AutomationMode::Latch),
                        "主推子自动化：锁存（碰一下之后一直写）",
                        None,
                        automation_mode == AutomationMode::Latch,
                    ))
                    .item(menu_item(
                        &view,
                        MenuAction::SetAutomationMode(MASTER_OWNER, AutomationMode::Write),
                        "主推子自动化：写（播放中一直写）",
                        None,
                        automation_mode == AutomationMode::Write,
                    ))
                    .item(menu_item(
                        &view,
                        MenuAction::ToggleAutomationLane(MASTER_OWNER),
                        "显示 / 隐藏自动化曲线",
                        None,
                        automation_open,
                    ))
                }
            })
            .child(
                h_flex()
                    .h(px(16.0))
                    .w_full()
                    .gap_1()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(primary)
                            .child("主总线"),
                    )
                    // 轨道总数在面板标题栏里有，这里不再挤一遍：112 宽的条塞两段文字
                    // 会在右边被裁掉半个字。
                    .child(div().text_xs().text_color(muted_foreground).child("主控")),
            )
            .child(
                v_flex()
                    .id("daw-mixer-master-chain")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .gap_1()
                    .overflow_y_scroll()
                    .child(self.render_mixer_slots(SlotOwner::Master, cx)),
            )
            .child(
                h_flex()
                    .w_full()
                    .justify_center()
                    .items_start()
                    .gap(px(6.0))
                    .child(self.render_mixer_meter(None, cx))
                    .child(
                        v_flex()
                            .items_center()
                            .gap_1()
                            .child(fader)
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(muted_foreground)
                                    .child(gain_text),
                            )
                            .when_some(auto_gain, |this, text| {
                                this.child(
                                    div()
                                        .id("daw-mixer-auto-gain:master")
                                        .test_support()
                                        .text_xs()
                                        .text_color(primary)
                                        .child(text),
                                )
                            }),
                    ),
            )
            .child(
                h_flex()
                    .h(px(ROW_HEIGHT))
                    .w_full()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(muted_foreground)
                            .child("软限幅"),
                    )
                    .child(
                        Switch::new("daw-mixer-soft-limit")
                            .checked(soft_limit)
                            .on_click(cx.listener(|this, _, _, cx| {
                                let next = !this.project.master.soft_limit;
                                this.set_master_soft_limit(next, cx);
                            })),
                    ),
            )
            .child(
                h_flex()
                    .h(px(ROW_HEIGHT))
                    .w_full()
                    .items_center()
                    .gap_1()
                    .child(div().text_xs().text_color(muted_foreground).child("输出"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(foreground)
                            .child(
                                self.daw
                                    .as_ref()
                                    .map(|engine| format!("{} Hz", engine.config().rate))
                                    .unwrap_or_else(|| "未打开输出".to_string()),
                            ),
                    ),
            )
            .child(
                // 归零每次都是一步可撤销的编辑，不跟推子的拖动语义混在一起。
                div().w_full().child(
                    Button::new("daw-mixer-master-reset")
                        .small()
                        .compact()
                        .ghost()
                        .label("推子归零")
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this.project.master.gain_db == 0.0 {
                                return;
                            }
                            this.push_undo();
                            this.project.master_mut().gain_db = 0.0;
                            this.sync_project();
                            if let Some(state) = this.mixer_master_gain.clone() {
                                state.update(cx, |state, cx| state.set_value(0.0, window, cx));
                            }
                            cx.notify();
                        })),
                ),
            )
            .into_any_element()
    }
}
