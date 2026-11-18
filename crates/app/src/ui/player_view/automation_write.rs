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
/// 同一时刻只有一趟会话：触摸和写模式同时起笔的话，「撤销一步」退到哪里就说不清了。
/// 一趟可以带多条曲线（写模式就是所有写曲线一起录），撤销仍按整趟退回。
pub(super) struct WriteSession {
    /// 这一趟要录的曲线。触摸 / 锁存只有一条；写模式是「所有写曲线一起录」。
    pub(super) lanes: Vec<u64>,
    /// 开录前的工程快照。第一次把点并进工程时才压进撤销栈——
    /// 拖了一下又没真的改值，不该白留一步历史。
    pub(super) before: Project,
    pub(super) committed: bool,
    /// 会话是怎么开的：决定谁来收笔。
    pub(super) kind: WriteKind,
    /// 已经发了收笔命令，等下一拍把尾部的点取完再丢掉这个会话。
    pub(super) armed: bool,
}

/// 会话怎么开的，以及「什么时候算录完」。
///
/// 三种模式只在收笔条件上有差别：混音线程那边一视同仁地照着手动值采样，
/// 所以采样规则不用跟着模式变。锁存和写入都是「一直写到手最后的位置」，
/// 区别只在于前者要碰一下推子才起笔、后者播放就起笔。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WriteKind {
    /// 「写」模式自动开的：播放中一直录，停播或模式被切走才收笔。
    Automatic,
    /// 「触摸」模式拖推子开的：松手就收笔，参数回到曲线。
    Touch,
    /// 「锁存」模式拖推子开的：松手不收笔，直到停播或模式被切走。
    Latch,
}

impl WriteKind {
    /// 这个会话对应的模式。用户把模式切走了就该收笔。
    fn mode(self) -> AutomationMode {
        match self {
            Self::Automatic => AutomationMode::Write,
            Self::Touch => AutomationMode::Touch,
            Self::Latch => AutomationMode::Latch,
        }
    }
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

    /// 某条曲线现在的模式。曲线没了就当「关」。
    fn lane_mode(&self, lane: u64) -> AutomationMode {
        self.project
            .automation
            .iter()
            .find(|item| item.id == lane)
            .map_or(AutomationMode::Off, |item| item.mode)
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
        // 切到不录的模式（关 / 只读）：立刻收笔，别停在一个「正在录」的假状态上。
        let recording = matches!(
            mode,
            AutomationMode::Touch | AutomationMode::Latch | AutomationMode::Write
        );
        if !recording
            && self
                .automation_write
                .as_ref()
                .is_some_and(|session| session.lanes.contains(&lane))
        {
            self.finish_automation_write(cx);
        }
        self.sync_project();
        self.daw_notice = Some((format!("自动化：{}", mode.label()), Instant::now()));
        cx.notify();
    }

    /// 子轨道行头上的模式按钮：关 → 只读 → 触摸 → 锁存 → 写入 → 关。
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
            AutomationMode::Touch => AutomationMode::Latch,
            AutomationMode::Latch => AutomationMode::Write,
            AutomationMode::Write => AutomationMode::Off,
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
        // 切到不录的模式：立刻收笔。
        let recording = matches!(
            next,
            AutomationMode::Touch | AutomationMode::Latch | AutomationMode::Write
        );
        if !recording
            && self
                .automation_write
                .as_ref()
                .is_some_and(|session| session.lanes.contains(&lane_id))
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

    /// 曲线存在，且模式是触摸 / 锁存 / 写入。不管有没有在播。
    pub(super) fn automation_record_target(&self, track_id: u64, param: &str) -> Option<u64> {
        let lane = self
            .project
            .automation
            .iter()
            .find(|lane| is_target(lane, track_id, param))?;
        matches!(
            lane.mode,
            AutomationMode::Touch | AutomationMode::Latch | AutomationMode::Write
        )
        .then_some(lane.id)
    }

    /// 槽参数的写入目标：曲线存在、模式是触摸 / 锁存 / 写入，而且还在播。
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

    /// 槽参数曲线存在，且模式是触摸 / 锁存 / 写入。不管有没有在播。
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
        matches!(
            lane.mode,
            AutomationMode::Touch | AutomationMode::Latch | AutomationMode::Write
        )
        .then_some(lane.id)
    }

    /// 开始录制。收笔方式由曲线当前的模式决定，调用方不用自己判断。
    pub(super) fn begin_automation_write(&mut self, lane: u64) {
        // 已经在录同一条曲线（写模式的自动会话）：拖推子只是改值，不重开一段，
        // 否则撤销栈会被「每按一次推子」切成好几段。
        if let Some(session) = &self.automation_write
            && session.armed
            && session.lanes.contains(&lane)
        {
            return;
        }
        let kind = match self.lane_mode(lane) {
            AutomationMode::Latch => WriteKind::Latch,
            AutomationMode::Write => WriteKind::Automatic,
            // 触摸，以及任何想不到的模式：按触摸处理，松手就收笔最保守。
            _ => WriteKind::Touch,
        };
        self.begin_write(vec![lane], kind);
    }

    /// 写模式：把所有「写」曲线一起开录。
    ///
    /// 一次一趟会话、但可以带多条曲线：混音线程本来就按 lane 分点记录下来，
    /// 轮流录只会让用户看到「后面几条要等前一条收笔」这种没道理的行为。
    pub(super) fn begin_automatic_write(&mut self) {
        if self.automation_write.is_some() {
            return;
        }
        let lanes: Vec<u64> = self
            .project
            .automation
            .iter()
            .filter(|lane| lane.mode == AutomationMode::Write)
            .map(|lane| lane.id)
            .collect();
        if lanes.is_empty() {
            return;
        }
        self.begin_write(lanes, WriteKind::Automatic);
    }

    fn begin_write(&mut self, lanes: Vec<u64>, kind: WriteKind) {
        if lanes.is_empty() {
            return;
        }
        // 开录前抓快照：撤销要退回整段录制，而不是退一个点。
        let before = self.project.clone();
        self.automation_write = Some(WriteSession {
            lanes: lanes.clone(),
            before,
            committed: false,
            kind,
            armed: true,
        });
        if let Some(engine) = &self.daw {
            engine.set_automation_write(lanes);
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
        let lanes = session.lanes.clone();
        self.poll_automation_writes(cx);
        if let Some(engine) = &self.daw {
            engine.set_automation_write(Vec::new());
        }
        // 录到几个点如实说出来：没有曲线视图（A2-4）时，这是用户唯一的确认。
        // 一趟可能录了好几条曲线，点数是它们加起来的。
        let points: usize = self
            .project
            .automation
            .iter()
            .filter(|item| lanes.contains(&item.id))
            .map(|item| item.points.len())
            .sum();
        self.daw_notice = Some((format!("自动化写入结束：{points} 个点"), Instant::now()));
        cx.notify();
    }

    /// 松手收笔。触摸松手就收；锁存和写入要一直录到停止播放。
    ///
    /// 不按车道再查一次模式：松手这一刻可能已经停了播放，查出来是「不该录」，
    /// 会话就会一直挂着不放。
    pub(super) fn end_manual_write(&mut self, cx: &mut Context<Self>) {
        let Some(kind) = self.automation_write.as_ref().map(|session| session.kind) else {
            return;
        };
        match kind {
            // 写模式的自动会话从起笔到停播都归 tick 管，松手什么都不做。
            WriteKind::Automatic => {}
            WriteKind::Touch => self.finish_automation_write(cx),
            WriteKind::Latch => {
                // 手留在原位：混音线程继续照这个值采样，曲线一路覆盖到停播。
                self.daw_notice =
                    Some(("锁存：松手后继续写，停止播放才收笔".into(), Instant::now()));
                cx.notify();
            }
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

        // 播放停了、或者用户把模式切走了，就收笔。触摸会话本来由松手收，
        // 这条规则顺手兜住「松手之前就停了播放」的情况。
        let stale = self.automation_write.as_ref().is_some_and(|session| {
            !playing
                || session
                    .lanes
                    .iter()
                    .any(|lane| self.lane_mode(*lane) != session.kind.mode())
        });
        if stale {
            self.finish_automation_write(cx);
        }

        // 写模式：播放中一直录，不用拖推子；几条写曲线一起录。
        if playing {
            self.begin_automatic_write();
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
