//! 界面搬过来的状态：谁在接管曲线、把当前值写回去、结构变了整份重建。
//!
//! 从 `mixdown` 拆出来：那边是"把一块混出来"，这里是"界面和混音器之间对账"。
//! 三件事共用一个前提——它们都在混音线程里跑，但不发样本。

use super::Mixer;
use super::mixdown::active_lane;
use crate::automation::{PARAM_GAIN, PARAM_PAN};
use crate::engine::params::MASTER_OWNER;
use crate::project::{Project, send_factor};

impl Mixer {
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
        let master_before = self.master.gain();
        for track in &mut self.tracks {
            track.auto_gain_db = None;
            track.auto_pan = None;
            for slot in &mut track.slots {
                slot.clear_auto();
            }
        }
        self.master.auto_gain_db = None;
        for slot in &mut self.master.slots {
            slot.clear_auto();
        }
        for (index, track) in self.tracks.iter_mut().enumerate() {
            // 接管 / 放开会让系数整段跳变（曲线值 ↔ 手动值），直接跳就是一声咔哒。
            // 记下跳变前的系数，走 5 ms 斜坡过去。
            let before = (track.left_gain, track.right_gain);
            track.refresh_gains(self.audible[index]);
            track.start_gain_ramp(before);
        }
        self.master.start_gain_ramp(master_before);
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
            // 主总线：推子读当前生效值（这一块它被接管，所以就是手上拖的值）。
            if lane.target.owner_id == MASTER_OWNER {
                let value = if lane.target.slot_id == 0 {
                    if lane.target.param_id != PARAM_GAIN {
                        continue;
                    }
                    self.master.auto_gain_db.unwrap_or(self.master.gain_db)
                } else {
                    let Some(slot) = self
                        .master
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
                continue;
            }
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
        // 曲线整份换掉了：回读句柄跟着换，删掉的曲线立刻从结果里消失。
        if let Some(bank) = &self.readback {
            self.handles = bank.sync(&self.lane_ids());
        }
        if !self.automation_active {
            self.clear_readback();
        }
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
}
