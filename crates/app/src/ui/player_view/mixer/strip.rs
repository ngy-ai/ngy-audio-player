//! 一条通道条：音频轨与总线轨共用这套控件，只在配色与角标上区分。
//!
//! 自上而下的顺序就是信号流向：输入 → 插入槽 → 发送 → 推子 → 声像 →
//! 表头 → 输出目标。中间那段（插入槽 + 发送）自己纵向滚动，
//! 槽再多也不会把推子挤出面板。

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::slider::Slider;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use ngy_daw::automation::{PARAM_GAIN, PARAM_PAN};
use ngy_daw::project::{EffectKind, EffectSlot, Track, TrackKind};

use super::super::plugin_scan::plugin_label;
use super::super::view::PlayerView;
use super::auto_values::{fader_captions, pan_caption};
use super::bus::strip_background;
use super::{
    FADER_HEIGHT, ROW_GAP, ROW_HEIGHT, STRIP_WIDTH, SlotOwner, mixer_menu_item, slider_number,
};

impl PlayerView {
    pub(super) fn render_mixer_strip(&self, track: &Track, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let border = theme.border;
        let muted = theme.muted;
        let foreground = theme.foreground;
        let muted_foreground = theme.muted_foreground;
        let primary = theme.primary;

        let track_id = track.id;
        let is_bus = track.is_bus();
        let owner = SlotOwner::Track(track_id);

        let (gain_value, pan_value) = self
            .mixer_sliders
            .get(&track_id)
            .map(|sliders| {
                (
                    slider_number(&sliders.gain.read(cx).value()).unwrap_or(track.gain_db),
                    slider_number(&sliders.pan.read(cx).value()).unwrap_or(track.pan),
                )
            })
            .unwrap_or((track.gain_db, track.pan));
        // 自动化在回放时，推子停在手动值上，真正在走的电平单起一行写出来。
        let (gain_text, auto_gain) = fader_captions(
            gain_value,
            self.automation_playing_value(track_id, 0, PARAM_GAIN),
        );
        let pan_text = pan_caption(
            pan_value,
            self.automation_playing_value(track_id, 0, PARAM_PAN),
        );

        // 输入 / 路由：音频轨看片段，总线轨看汇进来的子轨。
        let input_text = match track.kind {
            TrackKind::Audio => format!("片段 {}", track.clips.len()),
            TrackKind::Bus => format!("子轨 {}", self.bus_children(track_id)),
        };

        let gain_slider = self
            .mixer_sliders
            .get(&track_id)
            .map(|sliders| {
                Slider::new(&sliders.gain)
                    .vertical()
                    .h(px(FADER_HEIGHT))
                    .into_any_element()
            })
            .unwrap_or_else(|| div().h(px(FADER_HEIGHT)).into_any_element());
        let pan_slider = self
            .mixer_sliders
            .get(&track_id)
            .map(|sliders| Slider::new(&sliders.pan).into_any_element())
            .unwrap_or_else(|| div().into_any_element());

        let mute_active = track.mute;
        let solo_active = track.solo;

        let mut root = v_flex()
            .id(format!("daw-mixer-strip:{track_id}"))
            .test_support()
            .w(px(STRIP_WIDTH))
            .flex_none()
            .h_full()
            .px_1()
            .py_1()
            .gap_1()
            .rounded_md()
            .border_1()
            .border_color(if is_bus {
                primary.opacity(0.55)
            } else {
                border
            })
            .bg(strip_background(is_bus, muted, primary));

        // 名称 + 类型角标。
        root = root.child(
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
                        .text_color(if is_bus { primary } else { foreground })
                        .child(track.name.clone()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(if is_bus { primary } else { muted_foreground })
                        .child(if is_bus { "总线" } else { "音频" }),
                ),
        );

        root = root.child(
            h_flex()
                .h(px(14.0))
                .w_full()
                .gap_1()
                .items_center()
                .child(div().text_xs().text_color(muted_foreground).child("输入"))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(foreground)
                        .child(input_text),
                ),
        );

        // 插入槽与发送：槽多了自己滚，不动推子的位置。
        root = root.child(
            v_flex()
                .id(format!("daw-mixer-chain:{track_id}"))
                .flex_1()
                .min_h_0()
                .w_full()
                .gap_1()
                .overflow_y_scroll()
                .child(self.render_mixer_slots(owner, cx))
                .child(self.render_mixer_sends(track, cx)),
        );

        root = root.child(
            h_flex()
                .w_full()
                .justify_center()
                .items_start()
                .gap(px(6.0))
                .child(self.render_mixer_meter(Some(track_id), cx))
                .child(
                    v_flex()
                        .items_center()
                        .gap_1()
                        .child(gain_slider)
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted_foreground)
                                .child(gain_text),
                        )
                        .when_some(auto_gain, |this, text| {
                            this.child(
                                div()
                                    .id(format!("daw-mixer-auto-gain:{track_id}"))
                                    .test_support()
                                    .text_xs()
                                    .text_color(primary)
                                    .child(text),
                            )
                        }),
                ),
        );

        root = root.child(
            v_flex()
                .w_full()
                .items_center()
                .gap_1()
                .child(
                    h_flex()
                        .w_full()
                        .justify_between()
                        .child(div().text_xs().text_color(muted_foreground).child("声像"))
                        .child(div().text_xs().text_color(muted_foreground).child(pan_text)),
                )
                .child(div().w_full().child(pan_slider)),
        );

        root = root.child(
            h_flex()
                .w_full()
                .gap_1()
                .child(flag_button(
                    format!("daw-mixer-mute:{track_id}"),
                    "M",
                    mute_active,
                    cx,
                    move |this, _, cx| this.toggle_track_mute(track_id, cx),
                ))
                .child(flag_button(
                    format!("daw-mixer-solo:{track_id}"),
                    "S",
                    solo_active,
                    cx,
                    move |this, _, cx| this.toggle_track_solo(track_id, cx),
                ))
                .child(flag_button(
                    format!("daw-mixer-monitor:{track_id}"),
                    "听",
                    track.monitor,
                    cx,
                    move |this, _, cx| this.toggle_track_monitor(track_id, cx),
                )),
        );

        root = root.child(self.render_mixer_output(track, cx));

        root.into_any_element()
    }

    /// 插入链：一行一个槽。点名字开参数，▲▼ 换顺序，× 删除。
    pub(super) fn render_mixer_slots(
        &self,
        owner: SlotOwner,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let muted_foreground = theme.muted_foreground;
        let foreground = theme.foreground;
        let primary = theme.primary;

        let slots: &[EffectSlot] = match owner {
            SlotOwner::Track(id) => self
                .project
                .track(id)
                .map(|track| track.effects.as_slice())
                .unwrap_or(&[]),
            SlotOwner::Master => self.project.master.effects.as_slice(),
        };
        let key = owner.key();

        // 小标题就把「这一段是插入链」和加号放在一起：比在列表末尾再放一个大按钮
        // 省一行，窄条里那一行正好用来显示第一条发送。
        let mut rows = v_flex().w_full().gap(px(ROW_GAP)).child(
            h_flex()
                .h(px(12.0))
                .w_full()
                .gap_1()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .text_xs()
                        .text_color(muted_foreground)
                        .child("插入"),
                )
                .child(
                    Button::new(format!("daw-mixer-add-effect:{key}"))
                        .small()
                        .compact()
                        .ghost()
                        .label("＋")
                        .tooltip("在插入链末尾加一个效果槽")
                        .dropdown_menu({
                            let view = cx.entity().downgrade();
                            let plugin_entries = self.plugin_catalog.menu_entries();
                            move |menu, _, _| {
                                let menu = [
                                    EffectKind::Eq,
                                    EffectKind::Compressor,
                                    EffectKind::Gate,
                                    EffectKind::Gain,
                                ]
                                .into_iter()
                                .fold(menu, |menu, kind| {
                                    let view = view.clone();
                                    let label = kind.label().to_string();
                                    menu.item(mixer_menu_item(
                                        &view,
                                        label,
                                        false,
                                        // 菜单项是可重复点击的 `Fn`，每次都交一份副本进去。
                                        move |this, _, cx| {
                                            this.add_mixer_effect(owner, kind.clone(), cx)
                                        },
                                    ))
                                });
                                let menu = menu.separator().item(mixer_menu_item(
                                    &view,
                                    "扫描 CLAP 插件…",
                                    false,
                                    move |this, _, cx| this.scan_plugins(cx),
                                ));
                                if plugin_entries.is_empty() {
                                    return menu.item(
                                        PopupMenuItem::new("没有扫描到插件（先点上面的扫描）")
                                            .disabled(true),
                                    );
                                }
                                plugin_entries.iter().enumerate().fold(
                                    menu,
                                    |menu, (index, info)| {
                                        let view = view.clone();
                                        let label = plugin_label(info);
                                        let id = format!("daw-mixer-plugin:{key}:{index}");
                                        // 自定义元素只是为了挂一个测试能点中的 id；
                                        // 菜单项本身的行样式与点击仍由 PopupMenu 提供。
                                        menu.item(
                                            PopupMenuItem::element(move |_, _| {
                                                div()
                                                    .id(id.clone())
                                                    .test_support()
                                                    .text_xs()
                                                    .child(label.clone())
                                            })
                                            .on_click(move |_, _, cx| {
                                                if let Some(view) = view.upgrade() {
                                                    view.update(cx, |this, cx| {
                                                        this.add_plugin_from_catalog(
                                                            owner, index, cx,
                                                        );
                                                    });
                                                }
                                            }),
                                        )
                                    },
                                )
                            }
                        }),
                ),
        );

        for slot in slots {
            let slot_id = slot.id;
            let enabled = slot.enabled;
            rows = rows.child(
                h_flex()
                    .id(format!("daw-mixer-slot:{key}:{slot_id}"))
                    .h(px(ROW_HEIGHT))
                    .w_full()
                    .gap_1()
                    .items_center()
                    .rounded_sm()
                    .when(!enabled, |row| row.opacity(0.5))
                    .child(
                        div()
                            .id(format!("daw-mixer-slot-name:{key}:{slot_id}"))
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(if enabled {
                                foreground
                            } else {
                                muted_foreground
                            })
                            .cursor_pointer()
                            .hover(|this| this.text_color(primary))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_mixer_slot_params(owner, slot_id, window, cx)
                            }))
                            .child(slot.kind.label().to_string()),
                    )
                    .child(tiny_button(
                        format!("daw-mixer-slot-up:{key}:{slot_id}"),
                        "▲",
                        muted_foreground,
                        cx,
                        move |this, _, cx| this.move_mixer_effect(owner, slot_id, -1, cx),
                    ))
                    .child(tiny_button(
                        format!("daw-mixer-slot-down:{key}:{slot_id}"),
                        "▼",
                        muted_foreground,
                        cx,
                        move |this, _, cx| this.move_mixer_effect(owner, slot_id, 1, cx),
                    ))
                    .child(tiny_button(
                        format!("daw-mixer-slot-x:{key}:{slot_id}"),
                        "×",
                        muted_foreground,
                        cx,
                        move |this, _, cx| this.remove_mixer_effect(owner, slot_id, cx),
                    ))
                    .context_menu({
                        let view = cx.entity().downgrade();
                        move |menu, _, _| {
                            menu.item(mixer_menu_item(
                                &view,
                                if enabled {
                                    "旁通这个槽"
                                } else {
                                    "启用这个槽"
                                },
                                !enabled,
                                move |this, _, cx| {
                                    this.set_mixer_effect_enabled(owner, slot_id, !enabled, cx)
                                },
                            ))
                            .item(mixer_menu_item(
                                &view,
                                "上移",
                                false,
                                move |this, _, cx| this.move_mixer_effect(owner, slot_id, -1, cx),
                            ))
                            .item(mixer_menu_item(
                                &view,
                                "下移",
                                false,
                                move |this, _, cx| this.move_mixer_effect(owner, slot_id, 1, cx),
                            ))
                            .separator()
                            .item(mixer_menu_item(
                                &view,
                                "删除这个槽",
                                false,
                                move |this, _, cx| this.remove_mixer_effect(owner, slot_id, cx),
                            ))
                        }
                    }),
            );
        }

        rows.into_any_element()
    }
}

/// 窄条上的小按钮：用文字而不是图标，一行里塞得下三个。
pub(super) fn tiny_button(
    id: String,
    glyph: &'static str,
    color: Hsla,
    cx: &mut Context<PlayerView>,
    action: impl Fn(&mut PlayerView, &mut Window, &mut Context<PlayerView>) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .w(px(14.0))
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .rounded_sm()
        .text_xs()
        .text_color(color)
        .cursor_pointer()
        .hover(move |this| this.bg(color.opacity(0.25)))
        .on_click(cx.listener(move |this, _, window, cx| action(this, window, cx)))
        .child(glyph)
        .into_any_element()
}

/// 表头上的 M / S：自己画而不是用 `Button`，好在窄条里平分宽度。
fn flag_button(
    id: String,
    label: &'static str,
    active: bool,
    cx: &mut Context<PlayerView>,
    action: impl Fn(&mut PlayerView, &mut Window, &mut Context<PlayerView>) + 'static,
) -> AnyElement {
    let theme = cx.theme();
    let (primary, background, foreground, muted) = (
        theme.primary,
        theme.background,
        theme.foreground,
        theme.muted,
    );
    div()
        .id(id)
        .flex_1()
        .h(px(ROW_HEIGHT))
        .flex()
        .items_center()
        .justify_center()
        .rounded_sm()
        .text_xs()
        .when(active, |this| this.bg(primary).text_color(background))
        .when(!active, |this| {
            this.bg(muted.opacity(0.35)).text_color(foreground)
        })
        .cursor_pointer()
        .hover(move |this| this.border_1().border_color(primary))
        .on_click(cx.listener(move |this, _, window, cx| action(this, window, cx)))
        .child(label)
        .into_any_element()
}
