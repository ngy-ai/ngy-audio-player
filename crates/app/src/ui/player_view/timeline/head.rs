//! 左侧固定列：轨道名、静音 / 独奏按钮，以及增益与声像推子。

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::slider::Slider;
use gpui_kit::component::*;
use gpui_kit::*;

use ngy_daw::automation::PARAM_GAIN;
use ngy_daw::project::{AutomationMode, MASTER_OWNER};

use super::super::menu::{MenuAction, menu_item};
use super::super::timeline_edit::pan_label;
use super::super::view::PlayerView;
use super::metrics::{RULER_HEIGHT, TRACK_HEAD_WIDTH, TRACK_HEIGHT};

impl PlayerView {
    /// 横向滚动时轨道头不跟着动，否则滚远了就认不出轨。
    pub(super) fn render_track_heads(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let border = theme.border;
        let muted = theme.muted;
        let foreground = theme.foreground;
        let muted_foreground = theme.muted_foreground;

        // 高度由轨道数量撑开；外层纵向滚动负责显示超出视口的部分。
        let mut column = v_flex().w(px(TRACK_HEAD_WIDTH)).flex_none();
        // 和右侧标尺同高，保证第一行轨道对齐。
        column = column.child(
            div()
                .h(px(RULER_HEIGHT))
                .border_b_1()
                .border_color(border)
                .bg(muted.opacity(0.2)),
        );
        // 标尺下面还有一条标记带，左列也要插同高的一行，否则两列整体错开。
        column = column.child(self.render_marker_head(cx));

        for track in &self.project.tracks {
            let track_id = track.id;
            let gain_text = format!("{:+.1}", track.gain_db);
            let pan_text = pan_label(track.pan);
            let mute_active = track.mute;
            let solo_active = track.solo;
            let automation_mode = self.automation_mode(track_id, PARAM_GAIN);
            let automation_open = self.automation_open.contains(&track_id);

            // 推子是按轨道创建的 `Entity`；条目还没补齐时先放空占位，
            // 等 `sync_track_sliders` 跑过就有了。
            let sliders = self.track_sliders.get(&track_id);
            let gain_slider = sliders
                .map(|sliders| Slider::new(&sliders.gain).into_any_element())
                .unwrap_or_else(|| div().into_any_element());
            let pan_slider = sliders
                .map(|sliders| Slider::new(&sliders.pan).into_any_element())
                .unwrap_or_else(|| div().into_any_element());

            let mute = {
                let button = Button::new(format!("daw-mute:{track_id}"))
                    .small()
                    .compact()
                    .label("M")
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.toggle_track_mute(track_id, cx)),
                    );
                if mute_active {
                    button.primary()
                } else {
                    button.ghost()
                }
            };
            let solo = {
                let button = Button::new(format!("daw-solo:{track_id}"))
                    .small()
                    .compact()
                    .label("S")
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.toggle_track_solo(track_id, cx)),
                    );
                if solo_active {
                    button.primary()
                } else {
                    button.ghost()
                }
            };

            let auto = {
                let button =
                    Button::new(format!("daw-auto-toggle:{track_id}"))
                        .small()
                        .compact()
                        .label("A")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_automation_lane(track_id, cx)
                        }));
                if automation_open {
                    button.primary()
                } else {
                    button.ghost()
                }
            };

            let record = {
                let button = Button::new(format!("daw-arm:{track_id}"))
                    .small()
                    .compact()
                    .label("R")
                    .tooltip("录音预备：按录音键直接录进这条轨；同一起点再录一遍会归成 take")
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.toggle_record_arm(track_id, cx)),
                    );
                if self.record_armed == Some(track_id) {
                    button.primary()
                } else {
                    button.ghost()
                }
            };

            column = column.child(
                v_flex()
                    .id(format!("daw-track-head:{track_id}"))
                    .test_support()
                    .h(px(TRACK_HEIGHT))
                    .px_2()
                    .py_1()
                    .justify_center()
                    .gap_1()
                    .border_b_1()
                    .border_color(border)
                    .bg(muted.opacity(0.18))
                    .context_menu({
                        let view = cx.entity().downgrade();
                        move |menu, _, _| {
                            menu.item(menu_item(
                                &view,
                                MenuAction::ResetTrackGain(track_id),
                                "增益归零",
                                None,
                                false,
                            ))
                            .separator()
                            // 增益自动化：读回放曲线，触摸在拖推子时写，写模式播放中一直写。
                            .item(menu_item(
                                &view,
                                MenuAction::SetAutomationMode(track_id, AutomationMode::Off),
                                "增益自动化：关",
                                None,
                                automation_mode == AutomationMode::Off,
                            ))
                            .item(menu_item(
                                &view,
                                MenuAction::SetAutomationMode(track_id, AutomationMode::Read),
                                "增益自动化：读",
                                None,
                                automation_mode == AutomationMode::Read,
                            ))
                            .item(menu_item(
                                &view,
                                MenuAction::SetAutomationMode(track_id, AutomationMode::Touch),
                                "增益自动化：触摸（拖推子时写）",
                                None,
                                automation_mode == AutomationMode::Touch,
                            ))
                            .item(menu_item(
                                &view,
                                MenuAction::SetAutomationMode(track_id, AutomationMode::Latch),
                                "增益自动化：锁存（碰一下之后一直写）",
                                None,
                                automation_mode == AutomationMode::Latch,
                            ))
                            .item(menu_item(
                                &view,
                                MenuAction::SetAutomationMode(track_id, AutomationMode::Write),
                                "增益自动化：写（播放中一直写）",
                                None,
                                automation_mode == AutomationMode::Write,
                            ))
                            .item(menu_item(
                                &view,
                                MenuAction::ToggleAutomationLane(track_id),
                                "显示 / 隐藏自动化曲线",
                                None,
                                automation_open,
                            ))
                            .separator()
                            .item(menu_item(
                                &view,
                                MenuAction::RemoveTimelineTrack(track_id),
                                "删除轨道",
                                Some(IconName::Trash),
                                false,
                            ))
                        }
                    })
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .text_color(foreground)
                                    .child(track.name.clone()),
                            )
                            .child(record)
                            .child(auto)
                            .child(mute)
                            .child(solo),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .w(px(40.0))
                                    .text_xs()
                                    .text_color(muted_foreground)
                                    .child(gain_text),
                            )
                            .child(div().flex_1().min_w_0().child(gain_slider)),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .w(px(40.0))
                                    .text_xs()
                                    .text_color(muted_foreground)
                                    .child(pan_text),
                            )
                            .child(div().flex_1().min_w_0().child(pan_slider)),
                    ),
            );

            // 右侧画布按同样的顺序插子轨道行，两列才逐行对齐。
            if automation_open {
                for lane_id in self.automation_row_lanes(track_id) {
                    column = column.child(self.render_automation_head(track_id, lane_id, cx));
                }
            }
        }

        // 主总线的曲线行排在所有轨道之后。它没有轨道行，只有曲线行——
        // 右侧画布在同一位置插同高的行，两列才不会从这里开始错位。
        let master_open = self.automation_open.contains(&MASTER_OWNER);
        if master_open {
            for lane_id in self.automation_row_lanes(MASTER_OWNER) {
                column = column.child(self.render_automation_head(MASTER_OWNER, lane_id, cx));
            }
        }

        // 没有轨道时给一句提示，而不是一片空白。主总线曲线已经占了一行时不插：
        // 右列没有对应的行，插进去两列就从这里开始错行。
        if self.project.tracks.is_empty() && !master_open {
            column = column.child(
                div()
                    .h(px(TRACK_HEIGHT))
                    .px_3()
                    .py_3()
                    .text_xs()
                    .text_color(muted_foreground)
                    .child("还没有轨道。点上面的「添加轨道…」。"),
            );
        }

        column.into_any_element()
    }
}
