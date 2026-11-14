//! 自动化写入的界面侧：切模式、拖推子时开录、定时把录到的点并进工程。
//!
//! 采样在混音线程里做（见 `ngy_daw::engine::WritePoint`），合并、排序、撤销
//! 都在这里：音频路径上不能碰 `Vec`，也不该让混音线程等界面。

use std::collections::BTreeMap;
use std::time::Instant;

use gpui_kit::*;

use ngy_daw::automation::{self, PARAM_GAIN};
use ngy_daw::project::{AutomationMode, AutomationPoint, MASTER_OWNER, ParamTarget, Project};

use super::view::PlayerView;

/// 一次录制。
///
/// 同一时刻只录一条曲线：两条同时录的话，「撤销一步」退到哪里就说不清了。
pub(super) struct WriteSession {
    pub(super) lane: u64,
    /// 开录前的工程快照。第一次把点并进工程时才压进撤销栈——
    /// 拖了一下又没真的改值，不该白留一步历史。
    pub(super) before: Project,
    pub(super) committed: bool,
    /// 跟着「写」模式自动开的会话：播放停下就收笔。拖推子开的会话由松手收。
    pub(super) automatic: bool,
    /// 已经发了收笔命令，等下一拍把尾部的点取完再丢掉这个会话。
    pub(super) armed: bool,
}

impl PlayerView {
    /// 这个轨道参数的自动化模式。还没有曲线时是「关」。
    pub(super) fn automation_mode(&self, track_id: u64, param: &str) -> AutomationMode {
        self.project
            .automation
            .iter()
            .find(|lane| is_target(lane, track_id, param))
            .map_or(AutomationMode::Off, |lane| lane.mode)
    }

    /// 切换自动化模式。没有曲线就顺手建一条：用户想录，曲线总得先有。
    pub(super) fn set_automation_mode(
        &mut self,
        owner_id: u64,
        mode: AutomationMode,
        cx: &mut Context<Self>,
    ) {
        // 主总线不在 `project.tracks` 里，用哨兵 owner 单独放行。
        if owner_id != MASTER_OWNER && self.project.track(owner_id).is_none() {
            return;
        }
        self.push_undo();
        let existing = self
            .project
            .automation
            .iter()
            .find(|lane| is_target(lane, owner_id, PARAM_GAIN))
            .map(|lane| lane.id);
        let lane = match existing {
            Some(lane) => lane,
            None => {
                let target = if owner_id == MASTER_OWNER {
                    ParamTarget::master_param(PARAM_GAIN)
                } else {
                    ParamTarget::track_param(owner_id, PARAM_GAIN)
                };
                // 刚建出来的曲线顺手摊开：用户点的是「开始录」，不是「建一条看不见的曲线」。
                self.automation_open.insert(owner_id);
                self.project.add_automation(target)
            }
        };
        if let Some(lane) = self
            .project
            .automation
            .iter_mut()
            .find(|item| item.id == lane)
        {
            lane.mode = mode;
        }
        // 正在录这条曲线、又切出了写入模式：立刻收笔，别停在一个「正在录」的假状态上。
        let stopped = matches!(mode, AutomationMode::Touch | AutomationMode::Write);
        if !stopped
            && self
                .automation_write
                .as_ref()
                .is_some_and(|session| session.lane == lane)
        {
            self.finish_automation_write(cx);
        }
        self.sync_project();
        self.daw_notice = Some((format!("自动化：{}", mode.label()), Instant::now()));
        cx.notify();
    }

    /// 子轨道行头上的模式按钮：关 → 只读 → 触摸 → 写入 → 关。
    ///
    /// 槽级曲线没有轨道头右键菜单可用（那套菜单按 `gain` / `pan` 找曲线），
    /// 模式切换只能放在曲线自己的行头上。
    pub(super) fn cycle_automation_lane_mode(&mut self, lane_id: u64, cx: &mut Context<Self>) {
        let Some(current) = self
            .project
            .automation
            .iter()
            .find(|lane| lane.id == lane_id)
            .map(|lane| lane.mode)
        else {
            return;
        };
        let next = match current {
            AutomationMode::Off => AutomationMode::Read,
            AutomationMode::Read => AutomationMode::Touch,
            AutomationMode::Touch => AutomationMode::Write,
            AutomationMode::Write => AutomationMode::Off,
            // `Latch` 只存不录：切回只读，别停在一个假状态上。
            AutomationMode::Latch => AutomationMode::Read,
        };
        self.push_undo();
        if let Some(lane) = self
            .project
            .automation
            .iter_mut()
            .find(|lane| lane.id == lane_id)
        {
            lane.mode = next;
        }
        // 正在录这条曲线、又切出了写入模式：立刻收笔。
        let stopped = matches!(next, AutomationMode::Touch | AutomationMode::Write);
        if !stopped
            && self
                .automation_write
                .as_ref()
                .is_some_and(|session| session.lane == lane_id)
        {
            self.finish_automation_write(cx);
        }
        self.sync_project();
        self.daw_notice = Some((format!("自动化：{}", next.label()), Instant::now()));
        cx.notify();
    }

    /// 这次拖动要不要录：曲线存在、模式是触摸 / 写入，而且确实在播。
    ///
    /// 不播时混音线程不在混音、也就不会采样：这时候开录只会白占一个会话，
    /// 还把这次推子拖动本该有的撤销快照挤掉。
    pub(super) fn automation_record_lane(&self, track_id: u64, param: &str) -> Option<u64> {
        self.daw.as_ref().filter(|engine| engine.is_playing())?;
        self.automation_record_target(track_id, param)
    }

    /// 曲线存在，且模式是触摸 / 写入。不管有没有在播。
    pub(super) fn automation_record_target(&self, track_id: u64, param: &str) -> Option<u64> {
        let lane = self
            .project
            .automation
            .iter()
            .find(|lane| is_target(lane, track_id, param))?;
        matches!(lane.mode, AutomationMode::Touch | AutomationMode::Write).then_some(lane.id)
    }

    /// 槽参数的写入目标：曲线存在、模式是触摸 / 写入，而且还在播。
    ///
    /// 和轨道级的 [`Self::automation_record_lane`] 是同一条规则，只是多带了槽 id。
    pub(super) fn automation_record_lane_slot(
        &self,
        track_id: u64,
        slot_id: u64,
        param: &str,
    ) -> Option<u64> {
        self.daw.as_ref().filter(|engine| engine.is_playing())?;
        self.automation_record_target_slot(track_id, slot_id, param)
    }

    /// 槽参数曲线存在，且模式是触摸 / 写入。不管有没有在播。
    pub(super) fn automation_record_target_slot(
        &self,
        track_id: u64,
        slot_id: u64,
        param: &str,
    ) -> Option<u64> {
        let lane = self
            .project
            .automation
            .iter()
            .find(|lane| is_slot_target(lane, track_id, slot_id, param))?;
        matches!(lane.mode, AutomationMode::Touch | AutomationMode::Write).then_some(lane.id)
    }

    /// 开始录制。`automatic` 表示这条会话跟着「写」模式走。
    pub(super) fn begin_automation_write(&mut self, lane: u64, automatic: bool) {
        // 已经在录同一条曲线（写模式的自动会话）：拖推子只是改值，不重开一段，
        // 否则撤销栈会被「每按一次推子」切成好几段。
        if let Some(session) = &self.automation_write
            && session.lane == lane
            && session.armed
        {
            return;
        }
        // 开录前抓快照：撤销要退回整段录制，而不是退一个点。
        let before = self.project.clone();
        self.automation_write = Some(WriteSession {
            lane,
            before,
            committed: false,
            automatic,
            armed: true,
        });
        if let Some(engine) = &self.daw {
            engine.set_automation_write(vec![lane]);
        }
        self.daw_notice = Some(("正在写入自动化".into(), Instant::now()));
    }

    /// 收笔：先把已经录到的点并进工程，再放开混音器。
    pub(super) fn finish_automation_write(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.automation_write.as_mut() else {
            return;
        };
        if !session.armed {
            return;
        }
        session.armed = false;
        let lane = session.lane;
        self.poll_automation_writes(cx);
        if let Some(engine) = &self.daw {
            engine.set_automation_write(Vec::new());
        }
        // 录到几个点如实说出来：没有曲线视图（A2-4）时，这是用户唯一的确认。
        let points = self
            .project
            .automation
            .iter()
            .find(|item| item.id == lane)
            .map_or(0, |item| item.points.len());
        self.daw_notice = Some((format!("自动化写入结束：{points} 个点"), Instant::now()));
        cx.notify();
    }

    /// 松手收笔。只收「拖推子开的」会话：写模式的自动会话要一直录到停止播放。
    ///
    /// 不按车道再查一次模式：松手这一刻可能已经停了播放，查出来是「不该录」，
    /// 会话就会一直挂着不放。
    pub(super) fn end_manual_write(&mut self, cx: &mut Context<Self>) {
        let manual = self
            .automation_write
            .as_ref()
            .is_some_and(|session| !session.automatic);
        if manual {
            self.finish_automation_write(cx);
        }
    }

    /// 每拍做两件事：写模式的自动起停，以及把录到的点并进工程。
    pub(super) fn tick_automation_write(&mut self, cx: &mut Context<Self>) {
        // 上一拍收笔的会话：先把尾部的点取完（那是录制区间的终点），再丢掉。
        if self
            .automation_write
            .as_ref()
            .is_some_and(|session| !session.armed)
        {
            self.poll_automation_writes(cx);
            self.automation_write = None;
        }
        self.poll_automation_writes(cx);
        let playing = self.daw.as_ref().is_some_and(|engine| engine.is_playing());

        // 自动会话：播放停了、或者用户把模式切走了，就收笔。
        let stale =
            self.automation_write.as_ref().is_some_and(|session| {
                session.automatic
                    && (!playing
                        || !self.project.automation.iter().any(|lane| {
                            lane.id == session.lane && lane.mode == AutomationMode::Write
                        }))
            });
        if stale {
            self.finish_automation_write(cx);
        }

        // 写模式：播放中一直录，不用拖推子。
        //
        // 一次只录一条（`WriteSession` 只带一个 lane）：多条写模式曲线同时存在时，
        // 先录第一条，收笔后再轮到下一条。真要同时录多条，得把会话扩成一组，
        // 那是另一件事。
        if playing && self.automation_write.is_none() {
            let lane = self
                .project
                .automation
                .iter()
                .find(|lane| lane.mode == AutomationMode::Write)
                .map(|lane| lane.id);
            if let Some(lane) = lane {
                self.begin_automation_write(lane, true);
            }
        }
    }

    /// 取走混音线程录下的点，按曲线合并进工程。
    pub(super) fn poll_automation_writes(&mut self, cx: &mut Context<Self>) {
        let Some(engine) = self.daw.as_mut() else {
            return;
        };
        let points = engine.take_automation_writes();
        self.merge_write_points(points, cx);
    }

    /// 把一批录到的点并进工程：整趟录制只压一份撤销。
    ///
    /// 拆出来是为了能脱离音频设备测：真机路径只是「先 `take_automation_writes`
    /// 再调这里」，合并规则与撤销语义都在这一个函数里。
    pub(super) fn merge_write_points(
        &mut self,
        points: Vec<ngy_daw::engine::WritePoint>,
        cx: &mut Context<Self>,
    ) {
        if points.is_empty() {
            return;
        }
        // 先分组再合并：一条曲线只排一次序。
        let mut groups: BTreeMap<u64, Vec<AutomationPoint>> = BTreeMap::new();
        for point in points {
            groups
                .entry(point.lane)
                .or_default()
                .push(AutomationPoint::new(point.position, point.value));
        }
        let mut touched = false;
        for (lane_id, mut points) in groups {
            let Some(lane) = self
                .project
                .automation
                .iter_mut()
                .find(|lane| lane.id == lane_id)
            else {
                continue;
            };
            // 循环播放会让位置回到前面，先排一次序：`overwrite` 的区间取首末两点，
            // 传进去的东西必须是有序的，否则会把区间算错。
            points.sort_by_key(|point| point.position);
            automation::overwrite(lane, &points);
            touched = true;
        }
        if !touched {
            return;
        }
        // 一次拖动 / 一趟走带只压一份撤销：撤销要退回整段录制之前。
        let snapshot = match self.automation_write.as_mut() {
            Some(session) if !session.committed => {
                session.committed = true;
                Some(session.before.clone())
            }
            _ => None,
        };
        if let Some(snapshot) = snapshot {
            self.push_undo_snapshot(snapshot);
        }
        // 走同步路径：混音线程下一块就能按新曲线求值，工程也会自动保存。
        self.sync_project();
        cx.notify();
    }
}

fn is_target(lane: &ngy_daw::project::AutomationLane, track_id: u64, param: &str) -> bool {
    lane.target.owner_id == track_id && lane.target.slot_id == 0 && lane.target.param_id == param
}

fn is_slot_target(
    lane: &ngy_daw::project::AutomationLane,
    track_id: u64,
    slot_id: u64,
    param: &str,
) -> bool {
    lane.target.owner_id == track_id
        && lane.target.slot_id == slot_id
        && lane.target.param_id == param
}
