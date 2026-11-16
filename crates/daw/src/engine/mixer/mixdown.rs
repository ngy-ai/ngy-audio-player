//! 块级总控：推进游标、判断能否就地更新、按路由把各轨汇总输出。
//!
//! 处理顺序是固定的，后续加功能只能往里插，不能调换：
//!
//! `片段解码 → 片段增益 → 淡入淡出 / 交叉淡化 → 轨道插入链 → 推子
//!  → 按连接补偿并汇总（父总线的插入链 → 它自己的推子）→ 主总线`
//!
//! 延迟补偿在汇总这一步按连接做：主路由与每条发送各拷一份、各推后自己的
//! 补偿量再相加。补偿量不能加在轨道缓冲本身上，否则并行支路只能对得齐一条
//! （原因见 `pdc` 的模块文档）。
//!
//! 总线按拓扑序求值：子轨先算完并汇入父总线的缓冲，父总线才跑自己的链与
//! 推子，因此同一条总线一块只处理一次，不是每条子轨各处理一次。

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::automation::{self, PARAM_GAIN, PARAM_PAN};
use crate::engine::BLOCK_FRAMES;
use crate::engine::params::{MASTER_OWNER, ParamKind, ParamSnapshot};
use crate::project::{AutomationLane, AutomationMode, Project, send_factor};
use crate::time::Frames;

use super::master::MasterStream;
use super::meter::MeterBank;
use super::pdc::{self, DelayLine};
use super::readback::{AutoReadback, NO_VALUE};
use super::routing::build_routing;
use super::track::{SendTap, TrackStream};

pub(crate) struct Mixer {
    pub(super) tracks: Vec<TrackStream>,
    /// 所有轨道汇总之后过这里：主链 → 主推子 → 软限幅。
    pub(super) master: MasterStream,
    /// 下一块要从工程的哪一帧开始。
    position: Frames,
    /// 整个混音的固定延迟（各路径里最长的那个，含发送支路与主链）。离线渲染
    /// 要按它先空跑一段，否则开头的素材会晚到、末尾又来不及出来。
    latency: Frames,
    /// 连续量参数。结构变化不走这里。
    params: Arc<ParamSnapshot>,
    /// 上次同步过的参数版本；`None` 表示还没同步过。
    params_version: Option<u64>,
    /// 每条轨这一块该不该出声（静音、独奏、总线传播都算在这里）。
    pub(super) audible: Vec<bool>,
    /// 求值顺序：子轨在前，父总线在后。
    order: Vec<usize>,
    /// 每条轨的下游下标，`None` 是主总线。
    pub(super) destinations: Vec<Option<usize>>,
    /// 侧链检测信号的搬运缓冲。一次分配、每块复用：混音线程里不新申请内存。
    side_scratch: Vec<f32>,
    /// 需要补偿的连接在汇总前先把信号拷到这里再推后。同样一次分配、每块复用；
    /// 全程零延迟的工程根本不会用到它。
    pub(super) route_scratch: Vec<f32>,
    /// 自动化曲线。整份快照下发，混音线程不逐块向 UI 要数据。
    pub(super) lanes: Vec<AutomationLane>,
    /// 有没有需要每块求值的曲线。没有就整段跳过，空工程不为它付钱。
    pub(super) automation_active: bool,
    /// 正在写入的曲线 id。这一块它们不回放旧曲线，参数跟着推子走。
    pub(super) write_armed: Vec<u64>,
    /// 刚放开了写入：下一块曲线值会重新接管，那一下是整段跳变，要走斜坡。
    pub(super) restore_curve_ramp: bool,
    /// 自动化回读通道。没接的时候（离线渲染、单测）这里一个原子量都不写。
    pub(super) readback: Option<Arc<AutoReadback>>,
    /// 与 `lanes` 同序的回读句柄。
    pub(super) handles: Vec<Arc<AtomicU32>>,
    /// 上一块有没有写过非哨兵值。全部自动化关掉之后只需清一次。
    ///
    /// 用 `Cell` 是为了让 `publish` 拿 `&self`：求值循环里一边借 `lanes`、
    /// 一边写句柄，不必把整个 `Mixer` 借成 `&mut`。
    published: std::cell::Cell<bool>,
}

impl Mixer {
    /// 从 `from` 帧开始混。游标会直接对齐到该位置，不做「从头读再丢掉」。
    pub(crate) fn new(project: &Project, from: Frames, params: Arc<ParamSnapshot>) -> Self {
        #[cfg(test)]
        BUILD_COUNT.with(|count| count.set(count.get() + 1));

        let audible = project.audible();
        let (order, destinations) = build_routing(project);
        let plan = pdc::plan(project, &order, &destinations);
        let mut tracks: Vec<TrackStream> = project
            .tracks
            .iter()
            .enumerate()
            .map(|(index, track)| {
                let clips = project.audible_clips(track);
                TrackStream::new(track, &clips, audible[index], project.sample_rate, from)
            })
            .collect();
        // 延迟线在这里一次分配好，`mix` 里只做搬运。
        for (stream, delay) in tracks.iter_mut().zip(&plan.main) {
            stream.set_main_delay(*delay);
        }
        let lanes: Vec<AutomationLane> = project.automation.clone();
        let automation_active = lanes.iter().any(active_lane);
        let mut mixer = Self {
            tracks,
            master: MasterStream::new(&project.master, project.sample_rate),
            position: from,
            latency: plan.total as Frames,
            params,
            params_version: None,
            audible,
            order,
            destinations,
            side_scratch: Vec::new(),
            route_scratch: Vec::with_capacity(BLOCK_FRAMES * 2),
            lanes,
            automation_active,
            write_armed: Vec::new(),
            restore_curve_ramp: false,
            readback: None,
            handles: Vec::new(),
            published: std::cell::Cell::new(false),
        };
        mixer.fill_sends(project, &plan.sends);
        mixer.fill_sidechains(project);
        mixer
    }

    /// 存盘前导出**标脏**的插件槽状态块（槽 id → base64）。
    ///
    /// 脏标记来自两处：插件通过 `clap_host_state.mark_dirty` 主动告知，以及宿主
    /// 自己手动挪了参数 / 槽还没存过状态。没标脏的槽连 `save` 都不调。
    /// 失败只记进错误列表，不打断保存，也不把旧状态抹成空。
    pub(crate) fn collect_plugin_states(&mut self) -> Vec<(u64, String)> {
        self.tracks
            .iter_mut()
            .flat_map(|track| &mut track.slots)
            .chain(&mut self.master.slots)
            .filter_map(|slot| slot.plugin_state())
            .collect()
    }

    /// 打不开 / 处理失败的插件槽原因。工程照常播、槽照常直通；界面拿它提示
    /// 「缺的是哪一个」，而不是把整条链路标成失败。
    pub(crate) fn plugin_errors(&self) -> Vec<String> {
        self.tracks
            .iter()
            .flat_map(|track| &track.slots)
            .chain(&self.master.slots)
            .filter_map(|slot| slot.plugin_error().map(str::to_owned))
            .collect()
    }

    /// 挂上电平表句柄。混音线程每次重建混音器之后调用一次。
    ///
    /// 离线渲染与单元测试不调：`TrackStream` 自带一份没人读的表，
    /// 免得为了「有没有表」在 `mix` 的每块每轨上多一个分支。
    pub(crate) fn attach_meters(&mut self, bank: &MeterBank) {
        let ids: Vec<u64> = self.tracks.iter().map(|track| track.id).collect();
        let handles = bank.sync(&ids);
        for (track, handle) in self.tracks.iter_mut().zip(handles) {
            track.meters = handle;
        }
        self.master.meter = bank.master();
    }

    /// 挂上自动化回读通道。混音线程每次重建混音器之后调用一次。
    ///
    /// 与电平表同理：句柄由 [`AutoReadback`] 保管，混音器重建只是重新挂一次，
    /// 界面手里的读数不会断。离线渲染与单测不调——那种场合没人读它。
    pub(crate) fn attach_readback(&mut self, bank: Arc<AutoReadback>) {
        self.handles = bank.sync(&self.lane_ids());
        self.readback = Some(bank);
        // 新挂上的句柄里可能还留着上一台混音器写进去的值，下一块重写一遍。
        self.published.set(false);
    }

    pub(super) fn lane_ids(&self) -> Vec<u64> {
        self.lanes.iter().map(|lane| lane.id).collect()
    }

    /// 把这一块的回放值交给界面。`None` 表示这条曲线这一块没生效（关掉或被手接管）。
    ///
    /// 只写原子量：`mix` 里不加锁、不分配。
    fn publish(&self, index: usize, value: Option<f32>) {
        let Some(handle) = self.handles.get(index) else {
            return;
        };
        handle.store(value.map_or(NO_VALUE, f32::to_bits), Ordering::Relaxed);
        self.published.set(true);
    }

    /// 全部自动化都关掉之后清一次，别让界面停在最后一次的回放值上。
    pub(super) fn clear_readback(&self) {
        if !self.published.get() {
            return;
        }
        for handle in &self.handles {
            handle.store(NO_VALUE, Ordering::Relaxed);
        }
        self.published.set(false);
    }

    /// 把侧链源换成轨道下标。源不存在时按「不接侧链」处理。
    fn fill_sidechains(&mut self, project: &Project) {
        for (index, track) in project.tracks.iter().enumerate() {
            for (slot_index, slot) in track.effects.iter().enumerate() {
                let target = slot
                    .params
                    .sidechain
                    .and_then(|id| project.tracks.iter().position(|item| item.id == id));
                if let Some(stream) = self.tracks[index].slots.get_mut(slot_index) {
                    stream.set_sidechain(target);
                }
            }
        }
    }

    /// 把工程里的发送换成「目标下标 + 线性增益 + 补偿量」。目标不存在的发送
    /// 直接丢掉：这种工程加载时就会被校验拦下，能走到这里说明是编辑中途。
    ///
    /// `delays` 与工程里的 `sends` 同序（`pdc::plan` 的产出），过滤掉悬空发送
    /// 之后就按同样的下标取。
    fn fill_sends(&mut self, project: &Project, delays: &[Vec<usize>]) {
        let index_of = |id: u64| project.tracks.iter().position(|track| track.id == id);
        for (index, track) in project.tracks.iter().enumerate() {
            let sends = track
                .sends
                .iter()
                .enumerate()
                .filter_map(|(order, send)| {
                    let target = index_of(send.target)?;
                    let delay = delays
                        .get(index)
                        .and_then(|list| list.get(order))
                        .copied()
                        .unwrap_or(0);
                    Some(SendTap {
                        target,
                        gain: send_factor(send.gain_db),
                        pre_fader: send.pre_fader,
                        delay: DelayLine::new(delay),
                    })
                })
                .collect();
            self.tracks[index].sends = sends;
        }
    }

    pub(crate) fn position(&self) -> Frames {
        self.position
    }

    /// 这条混音链的固定延迟（帧）。各路径最长的那条决定它，其余路径被延迟线补齐。
    pub(crate) fn latency(&self) -> Frames {
        self.latency
    }

    /// 混一块到 `out`（会被清空并填成 `frames * 2` 个样本）。
    pub(crate) fn mix(&mut self, out: &mut Vec<f32>, frames: usize) -> anyhow::Result<()> {
        // 每块最多读一次快照；版本没变就一个原子量都不多读。
        self.sync_params();
        let block_start = self.position;
        // 自动化按「块起始帧」求值一次、块内保持：512 帧约 10.7 ms，听不出台阶，
        // 而且逐样本求上万点的曲线会把实时路径拖垮。
        self.apply_automation(block_start);

        out.clear();
        out.resize(frames * 2, 0.0);

        // 缓冲必须先整体归零，再让子轨往里汇：总线轨的缓冲是累加器。
        for track in &mut self.tracks {
            if !track.is_silent() {
                track.clear(frames);
            }
        }

        for step in 0..self.order.len() {
            let index = self.order[step];
            // 静音轨连解码都省了：独奏别的轨时这里最省。表也要跟着归零，
            // 否则界面会停在最后一次读数上，看起来像还在响。
            if self.tracks[index].is_silent() {
                self.tracks[index].meters.clear();
                continue;
            }
            // 侧链：先把源轨这一块的缓冲拷进旁路缓冲，避免同时借用两条轨道。
            let sidechain = self.tracks[index].sidechain_source();
            if let Some(source) = sidechain {
                self.side_scratch.clear();
                let usable = !self.tracks[source].is_silent()
                    && self.tracks[source].buffer.len() == frames * 2;
                if usable {
                    self.side_scratch
                        .extend_from_slice(&self.tracks[source].buffer);
                } else {
                    // 源被静音时按「无信号」处理，不能拿上一块的残留去压。
                    self.side_scratch.resize(frames * 2, 0.0);
                }
            }
            {
                let (tracks, scratch) = (&mut self.tracks, &self.side_scratch);
                let track = &mut tracks[index];
                if track.is_audio() {
                    track.render_clips(block_start, frames)?;
                }
                track.run_slots(sidechain.map(|_| scratch.as_slice()));
                // 推子前的表在这里：插入链跑完、推子还没乘。
                track.observe_pre_meter();
            }

            // pre-fader 发送取推子之前的信号；此时缓冲还没乘推子。
            self.route_sends(index, true);
            self.tracks[index].apply_fader();
            // 推子后的表：post-fader 发送与汇总用的是同一份信号。
            self.tracks[index].observe_post_meter();
            // post-fader 发送取推子之后的同一份信号。
            self.route_sends(index, false);
            // 主路由：补偿量按这条连接单独算，与发送支路互不影响。
            self.route_main(index, out);
        }

        // 汇总之后才进主总线：主链 → 主推子 → 软限幅。
        self.master.process(out);

        self.position = block_start.saturating_add(frames as u64);
        Ok(())
    }

    /// 把参数快照里的连续量搬到轨道与效果槽上。版本没变就跳过。
    ///
    /// 只扫一遍快照：逐个参数查表是「参数数 × 槽数」次，扫描是「槽数 ×
    /// 轨道数」次，后者在 20 轨 × 3 效果这种规模下便宜得多。
    fn sync_params(&mut self) {
        let version = self.params.version();
        if self.params_version == Some(version) {
            return;
        }
        self.params_version = Some(version);

        {
            // 拆分借用：闭包只碰轨道、主总线与快照，不动 self 的其它字段。
            let (tracks, master, params) = (&mut self.tracks, &mut self.master, &self.params);
            params.for_each(|key, value| {
                if key.owner == MASTER_OWNER {
                    match key.kind {
                        ParamKind::Gain => master.gain_db = value,
                        ParamKind::Effect(index) => {
                            if let Some(slot) =
                                master.slots.iter_mut().find(|slot| slot.id == key.slot)
                            {
                                slot.set_param(index, value);
                            }
                        }
                        ParamKind::Plugin(index) => {
                            if let Some(slot) =
                                master.slots.iter_mut().find(|slot| slot.id == key.slot)
                            {
                                slot.set_plugin_param(index, value);
                            }
                        }
                        ParamKind::Pan => {}
                    }
                    return;
                }

                let Some(track) = tracks.iter_mut().find(|track| track.id == key.owner) else {
                    return;
                };
                match key.kind {
                    ParamKind::Gain => track.gain_db = value,
                    ParamKind::Pan => track.pan = value,
                    ParamKind::Effect(index) => {
                        if let Some(slot) = track.slots.iter_mut().find(|slot| slot.id == key.slot)
                        {
                            slot.set_param(index, value);
                        }
                    }
                    ParamKind::Plugin(index) => {
                        if let Some(slot) = track.slots.iter_mut().find(|slot| slot.id == key.slot)
                        {
                            slot.set_plugin_param(index, value);
                        }
                    }
                }
            });
        }

        for (track, audible) in self.tracks.iter_mut().zip(&self.audible) {
            track.refresh_gains(*audible);
        }
    }

    /// 把这一块该用的自动化值算出来，覆盖到轨道的推子 / 声像上。
    ///
    /// 每块先整体清空再按曲线填：曲线被删掉、模式改成「关」之后，参数要立刻
    /// 回到手动值，不能停在上一次求值的结果上。
    fn apply_automation(&mut self, position: Frames) {
        // 刚放开写入：这一块曲线值会把系数接回去，那一下同样是整段跳变。
        let restore_curve_ramp = std::mem::take(&mut self.restore_curve_ramp);
        if !self.automation_active {
            // 关掉全部自动化之后，界面读到的回放值也得跟着消失。
            self.clear_readback();
            return;
        }
        for track in &mut self.tracks {
            track.auto_gain_db = None;
            track.auto_pan = None;
            for slot in &mut track.slots {
                slot.clear_auto();
            }
        }
        // 主总线也一样：没有曲线接管时就是手动值。
        let master_before = self.master.gain();
        self.master.auto_gain_db = None;
        for slot in &mut self.master.slots {
            slot.clear_auto();
        }
        for (index, lane) in self.lanes.iter().enumerate() {
            // 正在写入的曲线这一块由推子 / 滑块接管，不回放旧点；空曲线等于没写
            // 自动化，参数回落到手动值。两种情况都没有「正在生效的曲线值」，
            // 界面读回显时也该退回手动值，所以统一交 `None` 出去。
            let curve = if active_lane(lane) && !self.write_armed.contains(&lane.id) {
                automation::value_at(lane, position)
            } else {
                None
            };
            self.publish(index, curve);
            let Some(value) = curve else {
                continue;
            };
            // 主总线的推子与主链参数走同一套曲线语义，只是落点不同。
            if lane.target.owner_id == MASTER_OWNER {
                if lane.target.slot_id == 0 {
                    if lane.target.param_id == PARAM_GAIN {
                        self.master.auto_gain_db = Some(value);
                    }
                    continue;
                }
                if let Some(slot) = self
                    .master
                    .slots
                    .iter_mut()
                    .find(|slot| slot.id == lane.target.slot_id)
                    && let Some(param) = slot.resolve_param(&lane.target.param_id)
                {
                    slot.set_auto(param, value);
                }
                continue;
            }
            let Some(track) = self
                .tracks
                .iter_mut()
                .find(|track| track.id == lane.target.owner_id)
            else {
                continue;
            };
            if lane.target.slot_id == 0 {
                match lane.target.param_id.as_str() {
                    PARAM_GAIN => track.auto_gain_db = Some(value),
                    PARAM_PAN => track.auto_pan = Some(value),
                    _ => {}
                }
                continue;
            }
            // 槽级参数：名字换成定位（内置编号或插件参数下标），只对真正存在的槽
            // 生效。认不出来就跳过，不让一条写错名字的曲线把整份自动化拖停。
            let Some(slot) = track
                .slots
                .iter_mut()
                .find(|slot| slot.id == lane.target.slot_id)
            else {
                continue;
            };
            let Some(param) = slot.resolve_param(&lane.target.param_id) else {
                continue;
            };
            slot.set_auto(param, value);
        }
        // dB → 线性只在 `refresh_gains` 里算，自动化值走的是同一条路，
        // 不会出现「界面按一种换算、自动化为另一种」。槽参数的系数在
        // `run_slots` 的 `prepare()` 里重算，同一块内生效。
        for (index, track) in self.tracks.iter_mut().enumerate() {
            let before = (track.left_gain, track.right_gain);
            track.refresh_gains(self.audible[index]);
            if restore_curve_ramp {
                track.start_gain_ramp(before);
            }
        }
        if restore_curve_ramp {
            self.master.start_gain_ramp(master_before);
        }
    }
}

/// 这条曲线这一块要不要参与求值。
///
/// 只按模式判断：参数名认不出来的情况在 `apply_automation` 里逐条跳过——
/// 手改工程写错一个名字，不该让其它轨道 / 参数的自动化一起停摆。
pub(super) fn active_lane(lane: &AutomationLane) -> bool {
    lane.mode != AutomationMode::Off
}

#[cfg(test)]
thread_local! {
    /// 测试用的重建计数。按线程计，并行跑的用例互不干扰。
    static BUILD_COUNT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// 这个线程上 `Mixer::new` 被调了多少次，验证「改参数不重建混音器」。
#[cfg(test)]
pub(super) fn build_count() -> u64 {
    BUILD_COUNT.with(std::cell::Cell::get)
}
