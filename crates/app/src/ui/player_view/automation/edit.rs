//! 自动化曲线的编辑动作：折叠、加点、拖点、删点、改曲率。
//!
//! 所有改工程的动作都走「压撤销 → 改曲线 → 同步引擎」三步，和片段编辑一致；
//! 曲线点改完后整份 `SetProject` 下发，混音线程下一块就用上新形状。

use std::time::Instant;

use gpui_kit::*;

use ngy_daw::automation::{PARAM_GAIN, PARAM_PAN, effect, value_at};
use ngy_daw::project::{AutomationLane, AutomationPoint, Curve, MASTER_OWNER, ParamTarget};

use super::super::mixer::SlotOwner;
use super::super::view::PlayerView;
use super::geometry::{
    HIT_RADIUS, curve_from_alt_y, default_value, frames_to_x, nearest_point_x, param_label,
    slot_param_label, x_to_frames, y_to_value,
};
use super::types::{AutoPointDrag, PointDrop};

impl PlayerView {
    /// 这条轨（或主总线）展开后要画几条子轨道。返回曲线 id；`None` 表示「还没有曲线」的占位行。
    ///
    /// 轨道头与画布都调它，两列才会逐行同高。`owner_id` 是轨 id，主总线是
    /// `MASTER_OWNER`——曲线只记 owner id，不关心它是不是轨道。
    pub(crate) fn automation_row_lanes(&self, owner_id: u64) -> Vec<Option<u64>> {
        // 轨道级与槽级曲线一起列：同一条轨上的效果参数曲线也该有自己的行。
        let ids: Vec<u64> = self
            .project
            .automation
            .iter()
            .filter(|lane| lane.target.owner_id == owner_id)
            .map(|lane| lane.id)
            .collect();
        if ids.is_empty() {
            return vec![None];
        }
        ids.into_iter().map(Some).collect()
    }

    /// 折叠 / 展开。刻意不动 `automation_selected` 与滚动句柄：
    /// 验收要求折叠展开不丢选中和滚动位置。
    pub(crate) fn toggle_automation_lane(&mut self, owner_id: u64, cx: &mut Context<Self>) {
        if !self.automation_open.insert(owner_id) {
            self.automation_open.remove(&owner_id);
        }
        cx.notify();
    }

    /// 补一条轨道级 / 主总线级曲线。已存在就不再建，免得右键点两下多出两条增益轨。
    pub(crate) fn add_automation_lane(
        &mut self,
        owner_id: u64,
        param: &str,
        cx: &mut Context<Self>,
    ) {
        let exists = self.project.automation.iter().any(|lane| {
            lane.target.owner_id == owner_id
                && lane.target.slot_id == 0
                && lane.target.param_id == param
        });
        if exists {
            // 曲线已经有了：顺手把子轨道摊开，免得用户以为没建成。
            self.automation_open.insert(owner_id);
            cx.notify();
            return;
        }
        self.push_undo();
        self.project.add_automation(param_target(owner_id, param));
        self.automation_open.insert(owner_id);
        self.sync_project();
        cx.notify();
    }

    /// 给效果槽的一个参数建曲线，并展开这条轨（或主总线）的子轨道。
    ///
    /// 新曲线先落一个中立值的点：空曲线既听不出差别也看不见，用户无从下手。
    pub(in crate::ui::player_view) fn add_slot_automation_lane(
        &mut self,
        owner: SlotOwner,
        slot_id: u64,
        param: &str,
        cx: &mut Context<Self>,
    ) {
        let owner_id = owner.owner_id();
        let existing = self.project.automation.iter().position(|lane| {
            lane.target.owner_id == owner_id
                && lane.target.slot_id == slot_id
                && lane.target.param_id == param
        });
        let lane_index = match existing {
            Some(index) => index,
            None => {
                self.push_undo();
                self.project
                    .add_automation(ParamTarget::slot_param(owner_id, slot_id, param));
                let index = self.project.automation.len() - 1;
                let value = self.initial_curve_value(owner_id, slot_id, param);
                let lane = &mut self.project.automation[index];
                lane.points.push(AutomationPoint::new(0, value));
                self.sync_project();
                index
            }
        };
        self.automation_open.insert(owner_id);
        self.automation_selected = Some((self.project.automation[lane_index].id, 0));
        if existing.is_none() {
            self.daw_notice = Some((
                format!("已给「{}」建好曲线", param_label(param)),
                Instant::now(),
            ));
        }
        cx.notify();
    }

    /// 子轨道标题。槽级曲线带上效果类型：同一条轨上两个槽的曲线光看参数名分不清。
    ///
    /// 主总线的曲线前面加一段「主总线」：它的行排在所有轨道之后，光看「增益」
    /// 分不清是哪一层的推子。
    pub(crate) fn automation_lane_title(&self, lane: &AutomationLane) -> String {
        let master = lane.target.owner_id == MASTER_OWNER;
        if lane.target.slot_id == 0 {
            let name = param_label(&lane.target.param_id);
            return if master {
                format!("主总线 · {name}")
            } else {
                name
            };
        }
        let slot = if master {
            self.project
                .master
                .effects
                .iter()
                .find(|slot| slot.id == lane.target.slot_id)
        } else {
            self.project
                .tracks
                .iter()
                .find(|track| track.id == lane.target.owner_id)
                .and_then(|track| {
                    track
                        .effects
                        .iter()
                        .find(|slot| slot.id == lane.target.slot_id)
                })
        };
        // 插件参数的真名在工程的参数表里；表里没有（插件没装）才退回泛称。
        let name = slot
            .and_then(|slot| slot_param_label(slot, &lane.target.param_id))
            .unwrap_or_else(|| param_label(&lane.target.param_id));
        let title = match slot.map(|slot| slot.kind.label()) {
            Some(kind) => format!("{kind} · {name}"),
            // 槽被删了：曲线还在（工程里存着），照旧按参数名显示。
            None => name,
        };
        if master {
            format!("主总线 · {title}")
        } else {
            title
        }
    }

    /// 新曲线落第一个点时用的值。
    ///
    /// 插件参数取工程里记的当前值：插件参数的范围千差万别，用 0 起一条曲线很可能
    /// 直接落在范围外。内置参数与轨道参数仍用各自的默认值。
    fn initial_curve_value(&self, owner_id: u64, slot_id: u64, param: &str) -> f32 {
        let Some(id) = effect::plugin_param_of(param) else {
            return default_value(param);
        };
        let slot = if owner_id == MASTER_OWNER {
            self.project
                .master
                .effects
                .iter()
                .find(|slot| slot.id == slot_id)
        } else {
            self.project
                .track(owner_id)
                .and_then(|track| track.effects.iter().find(|slot| slot.id == slot_id))
        };
        slot.and_then(|slot| slot.plugin_params.iter().find(|item| item.id == id))
            .map(|item| item.clamp(item.value))
            .unwrap_or_else(|| default_value(param))
    }

    /// 窗口 x → 画布内 x。和标尺点击用同一套滚动换算，长工程里不会点偏。
    pub(crate) fn automation_local_x(&self, window_x: f32) -> f32 {
        let viewport_left: f32 = self.timeline_scroll.bounds().origin.x.into();
        let scrolled: f32 = self.timeline_scroll.offset().x.into();
        (window_x - viewport_left + scrolled).max(0.0)
    }

    /// 单击选中离光标最近的点；没有命中就清掉选中。
    pub(crate) fn select_automation_point(&mut self, lane_id: u64, x: f32, cx: &mut Context<Self>) {
        let rate = self.project.sample_rate;
        let zoom = self.timeline_zoom;
        let xs: Vec<f32> = self
            .project
            .automation
            .iter()
            .find(|lane| lane.id == lane_id)
            .map(|lane| {
                lane.points
                    .iter()
                    .map(|point| frames_to_x(point.position, rate, zoom))
                    .collect()
            })
            .unwrap_or_default();
        self.automation_selected = nearest_point_x(&xs, x).map(|index| (lane_id, index));
        cx.notify();
    }

    /// 双击加点。`lane_id` 为 `None` 时顺手建一条增益曲线——用户第一次双击
    /// 不该被一句「请先创建曲线」挡回去。
    ///
    /// 新点的值取曲线在该处的现值：插入本身不改变听到的形状，之后拖点才改。
    pub(crate) fn add_automation_point(
        &mut self,
        owner_id: u64,
        lane_id: Option<u64>,
        x: f32,
        cx: &mut Context<Self>,
    ) {
        let rate = self.project.sample_rate;
        let zoom = self.timeline_zoom;
        let frames = self
            .snap_frame(x_to_frames(x, rate, zoom), None, false)
            .position;

        let existing = lane_id.and_then(|id| {
            self.project
                .automation
                .iter()
                .position(|lane| lane.id == id)
        });
        // 双击在已有点上只选中，不叠一个同位置的重复点。
        if let Some(index) = existing {
            let xs: Vec<f32> = self.project.automation[index]
                .points
                .iter()
                .map(|point| frames_to_x(point.position, rate, zoom))
                .collect();
            if let Some(point) = nearest_point_x(&xs, x) {
                self.automation_selected = Some((self.project.automation[index].id, point));
                cx.notify();
                return;
            }
        }

        self.push_undo();
        let lane_index = match existing {
            Some(index) => index,
            None => {
                self.project
                    .add_automation(param_target(owner_id, PARAM_GAIN));
                self.project.automation.len() - 1
            }
        };
        let value = value_at(&self.project.automation[lane_index], frames)
            .unwrap_or_else(|| default_value(&self.project.automation[lane_index].target.param_id));
        let id = self.project.automation[lane_index].id;
        {
            let lane = &mut self.project.automation[lane_index];
            lane.points.push(AutomationPoint::new(frames, value));
            lane.points.sort_by_key(|point| point.position);
        }
        let selected = self.project.automation[lane_index]
            .points
            .iter()
            .position(|point| point.position == frames)
            .unwrap_or(0);
        self.automation_selected = Some((id, selected));
        self.sync_project();
        cx.notify();
    }

    /// 拖点松手。`alt` 时改的是这一段过渡的曲率，位置与值都不动。
    pub(crate) fn drop_automation_point(&mut self, drop: PointDrop, cx: &mut Context<Self>) {
        let PointDrop {
            lane: lane_id,
            index,
            x,
            y,
            fine,
            alt,
        } = drop;
        let rate = self.project.sample_rate;
        let zoom = self.timeline_zoom;
        let Some(lane) = self
            .project
            .automation
            .iter()
            .find(|lane| lane.id == lane_id)
        else {
            return;
        };
        if index >= lane.points.len() {
            return;
        }
        let frames = self
            .snap_frame(x_to_frames(x, rate, zoom), None, fine)
            .position;
        let value = y_to_value(y, lane);
        let curve = curve_from_alt_y(y);
        let original_position = lane.points[index].position;
        let mut final_position = frames;
        // 两个点落在同一帧会让曲线出现零长度段；往后挪一帧，保持求值的
        // `partition_point` 二分前提（点按位置有序）。碰撞检查要在不可变借用
        // 期间做完，不然和下面的 `get_mut` 打架。
        while !alt
            && lane
                .points
                .iter()
                .enumerate()
                .any(|(other, item)| other != index && item.position == final_position)
        {
            final_position = final_position.saturating_add(1);
        }

        self.push_undo();
        let Some(lane) = self
            .project
            .automation
            .iter_mut()
            .find(|lane| lane.id == lane_id)
        else {
            return;
        };
        let Some(point) = lane.points.get_mut(index) else {
            return;
        };
        if alt {
            point.curve = curve;
        } else {
            point.position = final_position;
            point.value = value;
        }
        lane.points.sort_by_key(|item| item.position);
        let selected = if alt {
            lane.points
                .iter()
                .position(|item| item.position == original_position && item.curve == curve)
                .unwrap_or(index)
        } else {
            lane.points
                .iter()
                .rposition(|item| item.position == final_position)
                .unwrap_or(index)
        };
        self.automation_selected = Some((lane_id, selected));
        self.sync_project();
        cx.notify();
    }

    /// 两条 `on_drop` 路径共用的落地函数，`applied` 保证只改一次工程。
    pub(crate) fn apply_automation_drop(&mut self, drag: &AutoPointDrag, cx: &mut Context<Self>) {
        if drag.applied.replace(true) {
            return;
        }
        let Some((x, y)) = drag.at.get() else {
            return;
        };
        // `at` 是光标在子轨道内的位置，减去抓取点内部的偏移才是点中心。
        let x = x - drag.grab.get() + HIT_RADIUS;
        self.drop_automation_point(
            PointDrop {
                lane: drag.lane,
                index: drag.index,
                x,
                y,
                fine: drag.fine.get(),
                alt: drag.alt.get(),
            },
            cx,
        );
    }

    /// 删点：选中项随下标一起调整，撤销时工程快照会把曲线整个带回来。
    pub(crate) fn remove_automation_point(
        &mut self,
        lane_id: u64,
        index: usize,
        cx: &mut Context<Self>,
    ) {
        let valid = self
            .project
            .automation
            .iter()
            .find(|lane| lane.id == lane_id)
            .is_some_and(|lane| index < lane.points.len());
        if !valid {
            return;
        }
        self.push_undo();
        if let Some(lane) = self
            .project
            .automation
            .iter_mut()
            .find(|lane| lane.id == lane_id)
        {
            lane.points.remove(index);
        }
        self.automation_selected = self.automation_selected.and_then(|(id, selected)| {
            if id != lane_id {
                return Some((id, selected));
            }
            match selected.cmp(&index) {
                std::cmp::Ordering::Equal => None,
                std::cmp::Ordering::Greater => Some((id, selected - 1)),
                std::cmp::Ordering::Less => Some((id, selected)),
            }
        });
        self.sync_project();
        cx.notify();
    }

    /// 右键菜单：删掉 `on_mouse_down` 记下的那个点。
    ///
    /// 菜单项在绘制时就已经固定，拿不到「刚刚点的是哪个点」，所以命中结果
    /// 存在 `automation_context` 里，分发时才读。
    pub(crate) fn remove_selected_automation_point(&mut self, cx: &mut Context<Self>) {
        if let Some((lane, index)) = self.automation_context {
            self.remove_automation_point(lane, index, cx);
        }
    }

    /// 右键菜单：改命中点到下一点的过渡方式，和 Alt 拖动落到同一个字段。
    pub(crate) fn set_selected_automation_curve(&mut self, curve: Curve, cx: &mut Context<Self>) {
        if let Some((lane, index)) = self.automation_context {
            self.set_automation_curve(lane, index, curve, cx);
        }
    }

    /// 右键菜单里直接选段间过渡方式，和 Alt 拖动落到同一个字段。
    pub(crate) fn set_automation_curve(
        &mut self,
        lane_id: u64,
        index: usize,
        curve: Curve,
        cx: &mut Context<Self>,
    ) {
        let Some(lane) = self
            .project
            .automation
            .iter()
            .find(|lane| lane.id == lane_id)
        else {
            return;
        };
        if index >= lane.points.len() || lane.points[index].curve == curve {
            return;
        }
        self.push_undo();
        if let Some(lane) = self
            .project
            .automation
            .iter_mut()
            .find(|lane| lane.id == lane_id)
            && let Some(point) = lane.points.get_mut(index)
        {
            point.curve = curve;
        }
        self.sync_project();
        cx.notify();
    }

    /// 这条轨还缺哪个轨道级参数，给轨道头条带上的「+」用。
    ///
    /// 主总线没有声像，增益又能靠双击空白行直接建出来，所以它不需要这个「+」。
    pub(crate) fn missing_automation_param(&self, owner_id: u64) -> Option<&'static str> {
        if owner_id == MASTER_OWNER {
            return None;
        }
        let has = |param: &str| {
            self.project.automation.iter().any(|lane| {
                lane.target.owner_id == owner_id
                    && lane.target.slot_id == 0
                    && lane.target.param_id == param
            })
        };
        if !has(PARAM_PAN) {
            Some(PARAM_PAN)
        } else if !has(PARAM_GAIN) {
            Some(PARAM_GAIN)
        } else {
            None
        }
    }
}

/// 轨道级 / 主总线级参数的定位：主总线用哨兵 owner，其余按轨道 id。
fn param_target(owner_id: u64, param: &str) -> ParamTarget {
    if owner_id == MASTER_OWNER {
        ParamTarget::master_param(param)
    } else {
        ParamTarget::track_param(owner_id, param)
    }
}
