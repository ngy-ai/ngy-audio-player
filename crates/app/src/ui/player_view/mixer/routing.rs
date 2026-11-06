//! 路由：输出目标、发送，以及「这个目标接上去会不会成环」的判断。
//!
//! 判断放在模型之前做一遍，是为了把非法目标在菜单里置灰：点下去才报错，
//! 用户会以为是程序坏了。模型层（`Project::set_track_output`）仍然会再拦一次，
//! 界面这层只是提前说清楚。

use std::time::Instant;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::*;

use ngy_daw::project::{MAX_SEND_DB, MIN_GAIN_DB, Track};

use super::super::view::PlayerView;
use super::strip::tiny_button;
use super::{ROW_GAP, ROW_HEIGHT, mixer_menu_item};

/// 新发送的默认量。发送是「加个味儿」，默认先给 -6 dB 而不是 0。
const DEFAULT_SEND_DB: f32 = -6.0;

impl PlayerView {
    /// 一条总线现在汇进来多少条子轨（走主路由的，加发送过来的）。
    pub(super) fn bus_children(&self, bus_id: u64) -> usize {
        self.project
            .tracks
            .iter()
            .filter(|track| {
                track.id != bus_id
                    && (track.output == Some(bus_id)
                        || track.sends.iter().any(|send| send.target == bus_id))
            })
            .count()
    }

    /// 从 `from` 出发沿着输出 / 发送 / 侧链能不能走到 `needle`。
    ///
    /// 三种边都算：任一条成环，混音器都排不出拓扑序。
    pub(super) fn routing_reaches(&self, from: u64, needle: u64) -> bool {
        self.routing_reaches_ignoring(from, needle, None)
    }

    /// `ignore` 用来跳过「正在改的那条边」（轨道 id + 槽 id）。不跳过的话，
    /// 一个槽已经接好的侧链会把自己判成成环，下拉框里连当前源都看不到。
    fn routing_reaches_ignoring(&self, from: u64, needle: u64, ignore: Option<(u64, u64)>) -> bool {
        let mut pending = vec![from];
        let mut seen: Vec<u64> = Vec::new();
        while let Some(id) = pending.pop() {
            if id == needle {
                return true;
            }
            if seen.contains(&id) {
                continue;
            }
            seen.push(id);
            let Some(track) = self.project.track(id) else {
                continue;
            };
            pending.extend(track.output);
            pending.extend(track.sends.iter().map(|send| send.target));
            pending.extend(
                track
                    .effects
                    .iter()
                    .filter(|slot| ignore != Some((id, slot.id)))
                    .filter_map(|slot| slot.params.sidechain),
            );
        }
        false
    }

    /// 把 `track_id` 接到 `target` 上是否合法：目标得是别的总线，且不能绕回来。
    pub(in crate::ui::player_view) fn can_route_to(&self, track_id: u64, target: u64) -> bool {
        target != track_id
            && self
                .project
                .track(target)
                .is_some_and(|track| track.is_bus())
            && !self.routing_reaches(target, track_id)
    }

    /// 输出目标候选：`(目标, 名称, 可选)`。不可选的留在菜单里置灰，
    /// 让用户看得出「这条为什么不能接」。
    fn output_options(&self, track_id: u64) -> Vec<(Option<u64>, String, bool)> {
        let mut options = vec![(None, "主总线".to_string(), true)];
        for bus in self.project.tracks.iter().filter(|track| track.is_bus()) {
            options.push((
                Some(bus.id),
                bus.name.clone(),
                self.can_route_to(track_id, bus.id),
            ));
        }
        options
    }

    /// 发送目标候选。和输出目标同一套合法性判断。
    fn send_targets(&self, track_id: u64) -> Vec<(u64, String, bool)> {
        self.project
            .tracks
            .iter()
            .filter(|track| track.is_bus())
            .map(|bus| {
                (
                    bus.id,
                    bus.name.clone(),
                    self.can_route_to(track_id, bus.id),
                )
            })
            .collect()
    }

    /// 侧链源可以是任意一条轨（不必是总线），只要不是自己、且不会绕回来。
    ///
    /// 侧链是一条**反向**边：源必须先算完。己方已经在下游链上走得到它时，
    /// 再接一条「它 → 己方」就成环了。
    pub(super) fn can_route_to_sidechain(&self, track_id: u64, target: u64, slot_id: u64) -> bool {
        target != track_id
            && self.project.track(target).is_some()
            && !self.routing_reaches_ignoring(track_id, target, Some((track_id, slot_id)))
    }

    /// 侧链源候选。成环的目标不列出来；这个槽自己现有的那条边不参与判断。
    pub(in crate::ui::player_view) fn sidechain_candidates(
        &self,
        track_id: u64,
        slot_id: u64,
    ) -> Vec<(u64, String)> {
        self.project
            .tracks
            .iter()
            .filter(|track| self.can_route_to_sidechain(track_id, track.id, slot_id))
            .map(|track| (track.id, track.name.clone()))
            .collect()
    }

    pub(in crate::ui::player_view) fn set_mixer_output(
        &mut self,
        track_id: u64,
        output: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        let previous = self.project.clone();
        match self.project.set_track_output(track_id, output) {
            Ok(()) => {
                self.push_undo_snapshot(previous);
                self.sync_project();
                let name = match output.and_then(|id| self.project.track(id)) {
                    Some(bus) => bus.name.clone(),
                    None => "主总线".to_string(),
                };
                self.daw_notice = Some((format!("输出已改为：{name}"), Instant::now()));
            }
            // 模型拒绝时工程没动，只把原因说出来。
            Err(error) => self.daw_notice = Some((error, Instant::now())),
        }
        cx.notify();
    }

    pub(in crate::ui::player_view) fn add_mixer_send(
        &mut self,
        track_id: u64,
        target: u64,
        cx: &mut Context<Self>,
    ) {
        if !self.can_route_to(track_id, target) {
            self.daw_notice = Some(("这条发送会绕成环，没有添加".into(), Instant::now()));
            cx.notify();
            return;
        }
        self.push_undo();
        self.project
            .add_send(track_id, target, Some(DEFAULT_SEND_DB), false);
        self.sync_project();
        let name = self
            .project
            .track(target)
            .map(|track| track.name.clone())
            .unwrap_or_default();
        self.daw_notice = Some((format!("已发送到：{name}"), Instant::now()));
        cx.notify();
    }

    pub(in crate::ui::player_view) fn remove_mixer_send(
        &mut self,
        track_id: u64,
        send_id: u64,
        cx: &mut Context<Self>,
    ) {
        let exists = self
            .project
            .track(track_id)
            .is_some_and(|track| track.sends.iter().any(|send| send.id == send_id));
        if !exists {
            return;
        }
        self.push_undo();
        if let Some(track) = self.project.track_mut(track_id) {
            track.sends.retain(|send| send.id != send_id);
        }
        self.sync_project();
        cx.notify();
    }

    /// 改发送量。`None` 是 -∞，不是「很小」。
    pub(in crate::ui::player_view) fn set_mixer_send_gain(
        &mut self,
        track_id: u64,
        send_id: u64,
        gain_db: Option<f32>,
        cx: &mut Context<Self>,
    ) {
        let current = self
            .project
            .track(track_id)
            .and_then(|track| track.sends.iter().find(|send| send.id == send_id))
            .map(|send| send.gain_db);
        if current.is_none() || current == Some(gain_db) {
            return;
        }
        self.push_undo();
        if let Some(send) = self
            .project
            .track_mut(track_id)
            .and_then(|track| track.sends.iter_mut().find(|send| send.id == send_id))
        {
            send.gain_db = gain_db.map(|db| db.clamp(MIN_GAIN_DB, MAX_SEND_DB));
        }
        self.sync_project();
        cx.notify();
    }

    /// 发送区：一行一条支路，右键改发送量。
    pub(super) fn render_mixer_sends(&self, track: &Track, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted_foreground = theme.muted_foreground;
        let foreground = theme.foreground;
        let track_id = track.id;
        let targets = self.send_targets(track_id);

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
                        .child("发送"),
                )
                .child(
                    Button::new(format!("daw-mixer-add-send:{track_id}"))
                        .small()
                        .compact()
                        .ghost()
                        .label("＋")
                        .tooltip("把这条轨的信号再送一份到总线")
                        .dropdown_menu({
                            let view = cx.entity().downgrade();
                            move |menu, _, _| {
                                if targets.is_empty() {
                                    return menu
                                        .item(PopupMenuItem::new("先加一条总线轨").disabled(true));
                                }
                                targets.iter().fold(menu, |menu, (target, name, allowed)| {
                                    let target = *target;
                                    let view = view.clone();
                                    let item = mixer_menu_item(
                                        &view,
                                        name.clone(),
                                        false,
                                        move |this, _, cx| {
                                            this.add_mixer_send(track_id, target, cx)
                                        },
                                    );
                                    if *allowed {
                                        menu.item(item)
                                    } else {
                                        menu.item(item.disabled(true))
                                    }
                                })
                            }
                        }),
                ),
        );

        for send in &track.sends {
            let send_id = send.id;
            let name = self
                .project
                .track(send.target)
                .map(|target| target.name.clone())
                .unwrap_or_else(|| "未接线".to_string());
            let gain_text = match send.gain_db {
                None => "-∞".to_string(),
                Some(db) => format!("{db:+.0}"),
            };
            let current = send.gain_db;
            let pre_fader = send.pre_fader;

            rows = rows.child(
                h_flex()
                    .id(format!("daw-mixer-send:{track_id}:{send_id}"))
                    .h(px(ROW_HEIGHT))
                    .w_full()
                    .gap_1()
                    .items_center()
                    .rounded_sm()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(foreground)
                            .child(format!("→{name}{}", if pre_fader { "（前）" } else { "" })),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted_foreground)
                            .child(gain_text),
                    )
                    .child(tiny_button(
                        format!("daw-mixer-send-x:{track_id}:{send_id}"),
                        "×",
                        muted_foreground,
                        cx,
                        move |this, _, cx| this.remove_mixer_send(track_id, send_id, cx),
                    ))
                    .context_menu({
                        let view = cx.entity().downgrade();
                        move |menu, _, _| {
                            let menu = [None, Some(-12.0), Some(-6.0), Some(0.0), Some(6.0)]
                                .into_iter()
                                .fold(menu, |menu, gain| {
                                    let label = match gain {
                                        None => "-∞".to_string(),
                                        Some(db) => format!("{db:+.0} dB"),
                                    };
                                    let view = view.clone();
                                    menu.item(mixer_menu_item(
                                        &view,
                                        label,
                                        current == gain,
                                        move |this, _, cx| {
                                            this.set_mixer_send_gain(track_id, send_id, gain, cx)
                                        },
                                    ))
                                });
                            menu.separator().item(mixer_menu_item(
                                &view,
                                if pre_fader {
                                    "改回推子后取信号"
                                } else {
                                    "改成推子前取信号"
                                },
                                pre_fader,
                                move |this, _, cx| {
                                    this.toggle_mixer_send_pre_fader(track_id, send_id, cx)
                                },
                            ))
                        }
                    }),
            );
        }

        rows.into_any_element()
    }

    /// 取信号点的切换：pre-fader 的发送不受推子影响，做「推子后混响」之外的花样用。
    fn toggle_mixer_send_pre_fader(&mut self, track_id: u64, send_id: u64, cx: &mut Context<Self>) {
        let Some(send) = self
            .project
            .track(track_id)
            .and_then(|track| track.sends.iter().find(|send| send.id == send_id))
        else {
            return;
        };
        let next = !send.pre_fader;
        self.push_undo();
        if let Some(send) = self
            .project
            .track_mut(track_id)
            .and_then(|track| track.sends.iter_mut().find(|send| send.id == send_id))
        {
            send.pre_fader = next;
        }
        self.sync_project();
        cx.notify();
    }

    /// 通道条最下面的输出目标。
    pub(super) fn render_mixer_output(&self, track: &Track, cx: &mut Context<Self>) -> AnyElement {
        let track_id = track.id;
        let current = track.output;
        let label = match current.and_then(|id| self.project.track(id)) {
            Some(bus) => format!("出 {}", bus.name),
            None => "出 主总线".to_string(),
        };
        let options = self.output_options(track_id);

        div()
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .child(
                Button::new(format!("daw-mixer-output:{track_id}"))
                    .small()
                    .compact()
                    .ghost()
                    .label(label)
                    .tooltip("选择这条轨送到哪条总线")
                    .dropdown_menu({
                        let view = cx.entity().downgrade();
                        move |menu, _, _| {
                            options.iter().fold(menu, |menu, (target, name, allowed)| {
                                let target = *target;
                                let view = view.clone();
                                let item = mixer_menu_item(
                                    &view,
                                    name.clone(),
                                    current == target,
                                    move |this, _, cx| this.set_mixer_output(track_id, target, cx),
                                );
                                if *allowed {
                                    menu.item(item)
                                } else {
                                    menu.item(item.disabled(true))
                                }
                            })
                        }
                    }),
            )
            .into_any_element()
    }
}
