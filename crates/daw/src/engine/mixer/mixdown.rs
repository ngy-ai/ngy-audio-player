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

use crate::automation::{self, PARAM_GAIN, PARAM_PAN};
use crate::engine::BLOCK_FRAMES;
use crate::engine::params::{MASTER_OWNER, ParamKind, ParamSnapshot};
use crate::project::{AutomationLane, AutomationMode, Project, send_factor};
use crate::time::Frames;

use super::master::MasterStream;
use super::meter::MeterBank;
use super::pdc::{self, DelayLine};
use super::track::{SendTap, TrackStream};

pub(crate) struct Mixer {
    pub(super) tracks: Vec<TrackStream>,
    /// 所有轨道汇总之后过这里：主链 → 主推子 → 软限幅。
    master: MasterStream,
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
    audible: Vec<bool>,
    /// 求值顺序：子轨在前，父总线在后。
    order: Vec<usize>,
    /// 每条轨的下游下标，`None` 是主总线。
    destinations: Vec<Option<usize>>,
    /// 侧链检测信号的搬运缓冲。一次分配、每块复用：混音线程里不新申请内存。
    side_scratch: Vec<f32>,
    /// 需要补偿的连接在汇总前先把信号拷到这里再推后。同样一次分配、每块复用；
    /// 全程零延迟的工程根本不会用到它。
    route_scratch: Vec<f32>,
    /// 自动化曲线。整份快照下发，混音线程不逐块向 UI 要数据。
    lanes: Vec<AutomationLane>,
    /// 有没有需要每块求值的曲线。没有就整段跳过，空工程不为它付钱。
    automation_active: bool,
    /// 正在写入的曲线 id。这一块它们不回放旧曲线，参数跟着推子走。
    write_armed: Vec<u64>,
    /// 刚放开了写入：下一块曲线值会重新接管，那一下是整段跳变，要走斜坡。
    restore_curve_ramp: bool,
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

    /// 更新「正在写入」的曲线集合。
    ///
    /// 被接管的曲线这一块不再回放旧曲线：参数要跟着用户手上拖的位置走，
    /// 否则推子和曲线互相打架，录下来的也不是手的位置。清掉的曲线下一块
    /// 立刻恢复回放。
    pub(crate) fn set_write_armed(&mut self, lanes: &[u64]) {
        // 放开写入时系数此刻还没变（曲线值要等下一块求值才算出来），
        // 所以记一笔，让 `apply_automation` 在算完之后补一段斜坡。
        if !self.write_armed.is_empty() {
            self.restore_curve_ramp = true;
        }
        self.write_armed.clear();
        self.write_armed.extend_from_slice(lanes);
        // 先清掉上一块由曲线接管的值，再重算系数：不清的话，下一块求值之前
        // 读到的还是曲线值，录进去的第一条就错了。
        for track in &mut self.tracks {
            track.auto_gain_db = None;
            track.auto_pan = None;
            for slot in &mut track.slots {
                slot.clear_auto();
            }
        }
        for (index, track) in self.tracks.iter_mut().enumerate() {
            // 接管 / 放开会让系数整段跳变（曲线值 ↔ 手动值），直接跳就是一声咔哒。
            // 记下跳变前的系数，走 5 ms 斜坡过去。
            let before = (track.left_gain, track.right_gain);
            track.refresh_gains(self.audible[index]);
            track.start_gain_ramp(before);
        }
    }

    /// 取这一块要写进曲线的参数值，清空后填进 `out`。
    ///
    /// 轨道级认推子 / 声像，槽级按参数名找定位（内置编号或 `clap:<id>`）：
    /// 认不出来的名字跳过（手改工程写错了，宁可这条曲线不录）。
    pub(crate) fn write_values(&self, out: &mut Vec<(u64, f32)>) {
        out.clear();
        for &lane_id in &self.write_armed {
            let Some(lane) = self.lanes.iter().find(|item| item.id == lane_id) else {
                continue;
            };
            let Some(track) = self
                .tracks
                .iter()
                .find(|track| track.id == lane.target.owner_id)
            else {
                continue;
            };
            let value = if lane.target.slot_id == 0 {
                match lane.target.param_id.as_str() {
                    PARAM_GAIN => track.gain_db,
                    PARAM_PAN => track.pan,
                    _ => continue,
                }
            } else {
                let Some(slot) = track
                    .slots
                    .iter()
                    .find(|slot| slot.id == lane.target.slot_id)
                else {
                    continue;
                };
                let Some(param) = slot.resolve_param(&lane.target.param_id) else {
                    continue;
                };
                let Some(value) = slot.value_of(param) else {
                    continue;
                };
                value
            };
            out.push((lane_id, value));
        }
    }

    /// 结构没变时只更新参数，别重开解码器。
    ///
    /// 拖增益 / 声像滑块会连续发很多次 `SetProject`，每次都重建全部解码器的话
    /// 声音会一顿一顿。这里检查「轨道身份、路由、片段身份与位置」，
    /// 都没变就只改系数；只要有一项变了就返回 `false`，让调用方整份重建。
    pub(crate) fn update_from(&mut self, project: &Project) -> bool {
        if project.tracks.len() != self.tracks.len() {
            return false;
        }
        let audible = project.audible();

        for (index, (stream, track)) in self.tracks.iter_mut().zip(&project.tracks).enumerate() {
            // 轨道身份、类型、路由决定缓冲往哪汇，变一个都得重排拓扑序。
            if stream.id != track.id || stream.kind != track.kind || stream.output != track.output {
                return false;
            }
            // 与 `TrackStream::new` 用同一套筛选：换 take / 改拼版会改变片段 → 整份重建。
            let clips = project.audible_clips(track);
            if stream.clips.len() != clips.len() {
                return false;
            }

            for (current, next) in stream.clips.iter_mut().zip(&clips) {
                // 位置、素材偏移、长度决定了解码游标在哪，变一个就得重建。
                if current.clip.id != next.id
                    // 拼版换的是素材文件，位置可能分毫不差；不比 source 就会
                    // 被当成「只改系数」，解码器还抱着上一遍的 WAV。
                    || current.clip.source != next.source
                    || current.clip.start != next.start
                    || current.clip.offset != next.offset
                    || current.clip.length != next.length
                    // 编辑列表换的是「第 n 帧取哪个源头帧」，缓存好的 PCM
                    // 会全部作废，必须重建而不是就地改系数。
                    || current.clip.edits != next.edits
                    || current.clip.source_length != next.source_length
                    || current.clip.edit_window != next.edit_window
                    // 变速 / 变调换的是整条取样链（seek 换算、伸缩器），不能就地改。
                    || current.clip.rate != next.rate
                    || current.clip.pitch_semitones != next.pitch_semitones
                {
                    return false;
                }
                // 淡入淡出、曲线和片段增益都是纯系数，就地更新，不用重建解码器。
                current.clip.fade_in = next.fade_in;
                current.clip.fade_out = next.fade_out;
                current.clip.fade_curve = next.fade_curve;
                // 包络是逐帧查表的纯数据，克隆一次就能生效，不用重建解码器。
                current.clip.envelope = next.envelope.clone();
                current.clip_gain = next.gain_factor();
            }

            // 插入链：加槽、删槽、换效果类型会改变 Chain 的语义，得重建；
            // 只是改参数或旁通开关，就地更新就够。
            if stream.slots.len() != track.effects.len() {
                return false;
            }
            for (slot_stream, slot) in stream.slots.iter_mut().zip(&track.effects) {
                let latency = slot_stream.effective_latency();
                if !slot_stream.update_from(slot) {
                    return false;
                }
                // 旁通开关会改变这条链的延迟；延迟一变，各连接的补偿量就得重排，
                // 延迟线长度不是「纯系数」，不能就地糊过去。
                if slot_stream.effective_latency() != latency {
                    return false;
                }
                // 侧链源可以就地换：它只是「读哪条轨的缓冲」，重建解码器没必要。
                let target = slot
                    .params
                    .sidechain
                    .and_then(|id| project.tracks.iter().position(|item| item.id == id));
                slot_stream.set_sidechain(target);
            }

            // 发送：条数与目标变了要重排拓扑序，只改量就是就地换系数。
            if stream.sends.len() != track.sends.len() {
                return false;
            }
            for (tap, send) in stream.sends.iter_mut().zip(&track.sends) {
                let Some(target) = project
                    .tracks
                    .iter()
                    .position(|item| item.id == send.target)
                else {
                    return false;
                };
                if tap.target != target {
                    return false;
                }
                tap.gain = send_factor(send.gain_db);
                tap.pre_fader = send.pre_fader;
            }

            // 推子 / 声像 / 静音 / 独奏同理：改的是系数，不是解码游标。
            stream.gain_db = track.gain_db;
            stream.pan = track.pan;
            stream.refresh_gains(audible[index]);
        }

        self.audible = audible;
        // 曲线整份换掉：点变了不用重建解码器，下一块就能听到新形状。
        // 这里会分配，但它在结构变化路径上，不在 `mix` 里。
        self.lanes = project.automation.clone();
        self.automation_active = self.lanes.iter().any(active_lane);
        // 曲线换过之后先清掉上一块的覆盖值：自动化被关掉或被删掉时，
        // 残留的覆盖值会让推子 / 效果参数永远停在上一次的自动化值上。
        for track in &mut self.tracks {
            track.auto_gain_db = None;
            track.auto_pan = None;
            for slot in &mut track.slots {
                slot.clear_auto();
            }
        }
        // 清了覆盖值就得重算系数：否则推子还停在上一块自动化算出来的位置上。
        for (index, track) in self.tracks.iter_mut().enumerate() {
            track.refresh_gains(self.audible[index]);
        }
        // 主总线没有解码器，怎么改都是就地更新，不会让混音器重建。
        self.master.update_from(&project.master);

        true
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

    /// 把 `from` 的缓冲乘上 `gain` 后加到 `to` 的缓冲上（父总线累加子轨）。
    ///
    /// 只给「不需要补偿」的连接走：补偿量为 0 时连拷贝都省掉，
    /// 全程零延迟的工程与旧实现逐样本一致。
    fn accumulate(&mut self, from: usize, to: usize, gain: f32) {
        if from == to || gain == 0.0 {
            return;
        }
        let (source, destination) = if from < to {
            let (head, tail) = self.tracks.split_at_mut(to);
            (&head[from].buffer, &mut tail[0].buffer)
        } else {
            let (head, tail) = self.tracks.split_at_mut(from);
            (&tail[0].buffer, &mut head[to].buffer)
        };
        for (target, value) in destination.iter_mut().zip(source.iter()) {
            *target += value * gain;
        }
    }

    /// 把主路由送到下游：`None` 就是主总线出口。
    ///
    /// 有补偿量时先拷一份再推后，不能直接读轨道缓冲——同一个缓冲还要按
    /// 各自的补偿量发给几条发送支路。
    fn route_main(&mut self, index: usize, out: &mut [f32]) {
        let target = self.destinations[index];
        if self.tracks[index].main_delay() == 0 {
            match target {
                Some(target) => self.accumulate(index, target, 1.0),
                None => {
                    let buffer = &self.tracks[index].buffer;
                    for (sample, value) in out.iter_mut().zip(buffer.iter()) {
                        *sample += value;
                    }
                }
            }
            return;
        }

        let Self {
            tracks,
            route_scratch,
            ..
        } = self;
        tracks[index].main_tap_into(1.0, route_scratch);
        match target {
            Some(target) => add_to_track(tracks, target, route_scratch),
            None => {
                for (sample, value) in out.iter_mut().zip(route_scratch.iter()) {
                    *sample += value;
                }
            }
        }
    }

    /// 把这一轨的当前缓冲按发送量送到各条支路的目标总线。
    ///
    /// `pre_fader` 决定取推子前还是推子后的信号：调用点在 `apply_fader`
    /// 前后各一次。目标总线的缓冲是累加器，因此同一目标有多条发送时
    /// 也只是多加几次，不会让目标总线重复处理。
    fn route_sends(&mut self, from: usize, pre_fader: bool) {
        for tap in 0..self.tracks[from].sends.len() {
            if self.tracks[from].sends[tap].pre_fader != pre_fader {
                continue;
            }
            self.route_send(from, tap);
        }
    }

    /// 送一条发送：目标总线的缓冲是累加器，补偿量按这条支路自己的算。
    fn route_send(&mut self, from: usize, tap: usize) {
        let target = self.tracks[from].sends[tap].target;
        let gain = self.tracks[from].sends[tap].gain;
        if target == from || gain == 0.0 {
            return;
        }
        if self.tracks[from].send_delay(tap) == 0 {
            self.accumulate(from, target, gain);
            return;
        }

        let Self {
            tracks,
            route_scratch,
            ..
        } = self;
        tracks[from].send_tap_into(tap, gain, route_scratch);
        add_to_track(tracks, target, route_scratch);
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
            return;
        }
        for track in &mut self.tracks {
            track.auto_gain_db = None;
            track.auto_pan = None;
            for slot in &mut track.slots {
                slot.clear_auto();
            }
        }
        for lane in &self.lanes {
            // 正在写入的曲线这一块由推子 / 滑块接管，不回放旧点。
            if !active_lane(lane) || self.write_armed.contains(&lane.id) {
                continue;
            }
            let Some(value) = automation::value_at(lane, position) else {
                // 空曲线等于没写自动化，参数回落到手动值。
                continue;
            };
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
    }
}

/// 把一段已经按补偿量推后的信号加到某条轨的缓冲上。
fn add_to_track(tracks: &mut [TrackStream], to: usize, source: &[f32]) {
    for (target, value) in tracks[to].buffer.iter_mut().zip(source.iter()) {
        *target += value;
    }
}

/// 这条曲线这一块要不要参与求值。
///
/// 只按模式判断：参数名认不出来的情况在 `apply_automation` 里逐条跳过——
/// 手改工程写错一个名字，不该让其它轨道 / 参数的自动化一起停摆。
fn active_lane(lane: &AutomationLane) -> bool {
    lane.mode != AutomationMode::Off
}

/// 算拓扑序与下游表。
///
/// 加载时已经校验过无环；这里仍留一条兜底：真拿到环就把剩下的轨按原顺序
/// 追加，宁可路由不准，也不要漏掉一条轨或者卡住混音线程。
fn build_routing(project: &Project) -> (Vec<usize>, Vec<Option<usize>>) {
    let count = project.tracks.len();
    let index_of = |id: u64| project.tracks.iter().position(|item| item.id == id);
    let destinations: Vec<Option<usize>> = project
        .tracks
        .iter()
        .map(|track| track.output.and_then(index_of))
        .collect();

    // 拓扑序要覆盖两类边：主路由（子轨 → 总线）与发送（支路 → 辅助总线）。
    // 发送的目标也必须排在发送方之后，否则它的缓冲还没被填就先算完了。
    let outgoing: Vec<Vec<usize>> = project
        .tracks
        .iter()
        .enumerate()
        .map(|(index, track)| {
            let mut targets: Vec<usize> = destinations[index].into_iter().collect();
            targets.extend(track.sends.iter().filter_map(|send| index_of(send.target)));
            targets
        })
        .collect();

    // 侧链是反向依赖：源必须先算完，用它的轨才能拿检测信号。
    // 方向写反了拓扑序会排成「先算用的人，再算源」，检测永远拿到上一块的数据。
    let mut outgoing = outgoing;
    for (index, track) in project.tracks.iter().enumerate() {
        for slot in &track.effects {
            if let Some(source) = slot.params.sidechain.and_then(index_of)
                && source != index
            {
                outgoing[source].push(index);
            }
        }
    }

    let mut indegree = vec![0usize; count];
    for targets in &outgoing {
        for &target in targets {
            indegree[target] += 1;
        }
    }

    let mut queue: std::collections::VecDeque<usize> =
        (0..count).filter(|index| indegree[*index] == 0).collect();
    let mut order = Vec::with_capacity(count);
    while let Some(node) = queue.pop_front() {
        order.push(node);
        for &target in &outgoing[node] {
            indegree[target] = indegree[target].saturating_sub(1);
            if indegree[target] == 0 {
                queue.push_back(target);
            }
        }
    }

    if order.len() < count {
        for index in 0..count {
            if !order.contains(&index) {
                order.push(index);
            }
        }
    }

    (order, destinations)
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
