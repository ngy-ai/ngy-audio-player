//! 一条轨：先把本轨片段混进自己的缓冲，再由块级总控按推子系数往外送。
//!
//! 音频轨与总线轨共用这一套结构，区别只在「有没有片段」：总线轨的缓冲由
//! 子轨汇入，插入链、推子、静音对它一样适用。
//!
//! 轨道缓冲的存在是为了让「每轨处理」和「汇总」分开：插入链、发送、表都要
//! 用到推子之前的整块信号，直接往主输出上累加就没法回头处理了。

use std::sync::Arc;

use crate::engine::BLOCK_FRAMES;
use crate::project::{Clip, Track, TrackKind, balance_gains, fader_factor};
use crate::time::Frames;

use super::clip::ClipStream;
use super::effect::SlotStream;
use super::meter::ChannelMeters;
use super::pdc::DelayLine;

/// 一条发送在运行时的样子：目标已经换成下标，增益已经换成线性系数。
///
/// 每条发送自带一条延迟线：它与主路由汇到不同的总线，两边的插入链不一定
/// 一样长，所以补偿量要各算各的（见 `pdc` 的模块文档）。
pub(super) struct SendTap {
    /// 目标轨的下标。
    pub(super) target: usize,
    pub(super) gain: f32,
    pub(super) pre_fader: bool,
    /// 这条支路的补偿量。只占空缓冲时为 0，`process` 直接跳过。
    pub(super) delay: DelayLine,
}

pub(super) struct TrackStream {
    pub(super) id: u64,
    pub(super) kind: TrackKind,
    /// 下游：`None` = 主总线。
    pub(super) output: Option<u64>,
    /// 发送支路。与主路由并行，目标同样是一条总线。
    pub(super) sends: Vec<SendTap>,
    pub(super) clips: Vec<ClipStream>,
    /// 插入链。顺序就是处理顺序，与工程里的 `effects` 一一对应。
    pub(super) slots: Vec<SlotStream>,
    /// 推子与声像的原始值，参数快照改的就是这两个。
    pub(super) gain_db: f32,
    pub(super) pan: f32,
    /// 这一块由自动化接管的值。`None` 表示这条轨这个参数没有自动化，
    /// 用手动值。每块重算：曲线被关掉之后参数要立刻回到手动值，不能卡住。
    pub(super) auto_gain_db: Option<f32>,
    pub(super) auto_pan: Option<f32>,
    /// 这一块该不该出声（已经算进静音与独奏，含总线传播）。
    pub(super) audible: bool,
    /// 已经乘上轨道增益与声像平衡的左右系数（推子）。
    pub(super) left_gain: f32,
    pub(super) right_gain: f32,
    /// 增益过渡还剩多少帧，以及总长度。只在「自动化接管 / 放开」时置位：
    /// 那两处系数会整段跳变（曲线值 ↔ 手动值），直接跳就是一声咔哒。
    /// 普通推子 / 参数变化仍然下一块立即生效，既有的逐样本断言依赖这一点。
    ramp_left: usize,
    ramp_total: usize,
    /// 过渡起点（跳变之前生效的左右系数）。
    ramp_from: (f32, f32),
    /// 本轨这一块的样本，推子之前。`new` 时一次分配够一块，之后只清空重填。
    pub(super) buffer: Vec<f32>,
    /// 推子前 / 后的两只表。默认自带一份没人读的表：离线渲染与单元测试
    /// 不需要为了「有没有表」多写一个 `Option` 分支，实时路径上换成共享句柄。
    pub(super) meters: Arc<ChannelMeters>,
    /// 主路由的延迟补偿。内置效果全是 0 延迟，这里的缓冲是空的，`process` 直接跳过。
    main_delay: DelayLine,
}

impl TrackStream {
    pub(super) fn new(
        track: &Track,
        clips: &[Clip],
        audible: bool,
        project_rate: u32,
        from: Frames,
    ) -> Self {
        // 同轨相邻片段重叠的地方做自动交叉淡化，不写进工程数据：
        // 拖动片段时重叠随位置变化，存下来反而会和用户手设的淡化打架。
        // 用传进来的这组片段而不是 `track.overlaps()`：拼版接缝的重叠是
        // `Project::audible_clips()` 展开出来的，本轨的原始片段上不存在。
        let overlaps = Track::overlaps_of(clips);
        let mut stream = Self {
            id: track.id,
            kind: track.kind,
            output: track.output,
            // 发送的目标要换成下标，由 `Mixer` 建好轨道之后再填。
            sends: Vec::new(),
            clips: clips
                .iter()
                .map(|clip| {
                    let cross_in = overlaps
                        .iter()
                        .find(|overlap| overlap.after == clip.id)
                        .map(|overlap| overlap.length)
                        .unwrap_or(0);
                    let cross_out = overlaps
                        .iter()
                        .find(|overlap| overlap.before == clip.id)
                        .map(|overlap| overlap.length)
                        .unwrap_or(0);
                    ClipStream::new(clip, project_rate, from, cross_in, cross_out)
                })
                .collect(),
            slots: track
                .effects
                .iter()
                .map(|slot| SlotStream::new(slot, project_rate))
                .collect(),
            gain_db: track.gain_db,
            pan: track.pan,
            auto_gain_db: None,
            auto_pan: None,
            audible,
            left_gain: 0.0,
            right_gain: 0.0,
            ramp_left: 0,
            // 5 ms：短到听不出「渐变」，长到能把一次跳变抹成一个斜坡。
            ramp_total: (project_rate as usize / 200).max(1),
            ramp_from: (0.0, 0.0),
            // 按整块预留：`mix` 里只 resize 到这个长度，不再向系统要内存。
            buffer: Vec::with_capacity(BLOCK_FRAMES * 2),
            meters: Arc::new(ChannelMeters::default()),
            // 补偿量由 `Mixer` 建好拓扑之后再填，见 `set_main_delay`。
            main_delay: DelayLine::new(0),
        };
        stream.refresh_gains(audible);
        stream
    }

    pub(super) fn is_audio(&self) -> bool {
        self.kind == TrackKind::Audio
    }

    /// 重算推子系数。结构变化与参数变化都走这里，只有这一处算 dB → 线性。
    pub(super) fn refresh_gains(&mut self, audible: bool) {
        self.audible = audible;
        if !audible {
            self.left_gain = 0.0;
            self.right_gain = 0.0;
            return;
        }
        // 自动化接管时用接管值；`output` 那种「推到底」的语义在 fader_factor 里。
        let gain = fader_factor(self.auto_gain_db.unwrap_or(self.gain_db));
        let (left, right) = balance_gains(self.auto_pan.unwrap_or(self.pan));
        self.left_gain = gain * left;
        self.right_gain = gain * right;
    }

    /// 从 `from`（跳变前生效的系数）线性走到当前系数，用掉 `ramp_total` 帧。
    ///
    /// 只给「自动化接管 / 放开」用：那两处是整段跳变。没有变化就不置位，
    /// 免得在逐样本断言里凭空多出一个斜坡。
    pub(super) fn start_gain_ramp(&mut self, from: (f32, f32)) {
        if (from.0 - self.left_gain).abs() < 1e-6 && (from.1 - self.right_gain).abs() < 1e-6 {
            self.ramp_left = 0;
            return;
        }
        self.ramp_from = from;
        self.ramp_left = self.ramp_total;
    }

    /// 这一轨是不是完全不用算了。
    ///
    /// 静音 / 没被独奏选中时确实什么都不用做。但「推子到底」不等于「不用算」：
    /// pre-fader 发送取的是推子之前的信号，推子拉到 -∞ 时它照样要送出去。
    pub(super) fn is_silent(&self) -> bool {
        if !self.audible {
            return true;
        }
        if self.left_gain != 0.0 || self.right_gain != 0.0 {
            return false;
        }
        // 目标静音但正在从有声过渡下来：这一段还有信号要送出去。
        if self.ramp_left > 0 && (self.ramp_from.0 != 0.0 || self.ramp_from.1 != 0.0) {
            return false;
        }
        !self
            .sends
            .iter()
            .any(|send| send.pre_fader && send.gain > 0.0)
    }

    /// 清空本轨缓冲并填成 `frames * 2` 个零。
    pub(super) fn clear(&mut self, frames: usize) {
        self.buffer.clear();
        self.buffer.resize(frames * 2, 0.0);
    }

    /// 把本轨这一块的片段样本累加进缓冲（片段增益与淡化已乘上）。
    ///
    /// 只有音频轨需要这一步：总线轨的缓冲由子轨汇入，提前清空即可。
    pub(super) fn render_clips(
        &mut self,
        block_start: Frames,
        frames: usize,
    ) -> anyhow::Result<()> {
        for clip in &mut self.clips {
            clip.mix_into(&mut self.buffer, block_start, frames)?;
        }
        Ok(())
    }

    /// 跑插入链。
    ///
    /// 全部旁通时连逐帧循环都不进：既省 CPU，也保证「全旁通」的输出与
    /// 压根没挂效果时逐位一致（不因为多绕一圈浮点而变形）。
    pub(super) fn run_slots(&mut self, detector: Option<&[f32]>) {
        // 看「这一块是否真的启用」而不是槽自己的开关：自动化曲线可以临时打开
        // 一个手动旁通的槽，那种情况也得进来跑。
        if !self.slots.iter().any(|slot| slot.active_enabled()) {
            return;
        }
        let (buffer, slots) = (&mut self.buffer, &mut self.slots);
        // 槽在外层、帧在内层：内置效果逐样本，插件按整块，但链上顺序仍然是工程里的顺序。
        // 之前是帧在外层，那样插件槽每次只能拿到两个样本，没法交给 CLAP。
        for slot in slots.iter_mut() {
            slot.prepare();
            if slot.is_plugin() {
                if slot.active_enabled() {
                    slot.process_block(buffer);
                }
                continue;
            }
            for (index, frame) in buffer.chunks_exact_mut(2).enumerate() {
                let base = index * 2;
                // 侧链检测源与输入等长；长度对不上就当没接侧链。
                let tap = detector.and_then(|source| {
                    (source.len() > base + 1).then(|| (source[base], source[base + 1]))
                });
                let (left, right) = slot.process(frame[0], frame[1], tap);
                frame[0] = left;
                frame[1] = right;
            }
        }
    }

    /// 侧链源的下标（取第一个接了侧链的槽）。
    pub(super) fn sidechain_source(&self) -> Option<usize> {
        self.slots.iter().find_map(|slot| slot.sidechain())
    }

    /// 设置主路由的补偿量。只在建混音器时调一次：这里会分配，`mix` 里不能调。
    pub(super) fn set_main_delay(&mut self, frames: usize) {
        if self.main_delay.frames() != frames {
            self.main_delay = DelayLine::new(frames);
        }
    }

    /// 主路由的补偿量。
    pub(super) fn main_delay(&self) -> usize {
        self.main_delay.frames()
    }

    /// 把本轨缓冲乘 `gain` 拷进 `into`，再按主路由的补偿量推后。
    ///
    /// 补偿按连接做，所以是「拷一份再推后」，而不是把轨道缓冲本体现推后再分发：
    /// 主路由与各条发送的目标总线的插入链长短不一，推后整块只能对得齐其中一条。
    pub(super) fn main_tap_into(&mut self, gain: f32, into: &mut Vec<f32>) {
        into.clear();
        into.extend(self.buffer.iter().map(|sample| sample * gain));
        self.main_delay.process(into);
    }

    /// 一条发送支路的补偿量。
    pub(super) fn send_delay(&self, tap: usize) -> usize {
        self.sends[tap].delay.frames()
    }

    /// 把本轨缓冲乘 `gain` 拷进 `into`，再按这条发送的补偿量推后。
    pub(super) fn send_tap_into(&mut self, tap: usize, gain: f32, into: &mut Vec<f32>) {
        into.clear();
        into.extend(self.buffer.iter().map(|sample| sample * gain));
        self.sends[tap].delay.process(into);
    }

    /// 推子前的表：插入链跑完、还没乘推子系数。
    pub(super) fn observe_pre_meter(&self) {
        self.meters.pre.observe_block(&self.buffer);
    }

    /// 推子后的表：真正送出去的那一份，post-fader 发送取的就是它。
    pub(super) fn observe_post_meter(&self) {
        self.meters.post.observe_block(&self.buffer);
    }

    /// 推子：把左右系数直接乘进缓冲。
    ///
    /// 就地乘而不是汇总时乘，是因为发送要拿「推子之后」的同一份信号；
    /// 汇总时乘的话，发送还得再乘一遍，两处系数容易走散。
    pub(super) fn apply_fader(&mut self) {
        if self.ramp_left > 0 {
            self.apply_fader_ramp();
            return;
        }
        if self.left_gain == 1.0 && self.right_gain == 1.0 {
            return;
        }
        for frame in self.buffer.chunks_exact_mut(2) {
            frame[0] *= self.left_gain;
            frame[1] *= self.right_gain;
        }
    }

    /// 过渡块：从 `ramp_from` 线性走到当前系数，跨块接着走。
    fn apply_fader_ramp(&mut self) {
        let total = self.ramp_total.max(1) as f32;
        let (to_left, to_right) = (self.left_gain, self.right_gain);
        let (from_left, from_right) = self.ramp_from;
        // 循环里改不了 self：先把状态挪到局部，走完再写回。
        let mut left = self.ramp_left;
        for frame in self.buffer.chunks_exact_mut(2) {
            if left == 0 {
                frame[0] *= to_left;
                frame[1] *= to_right;
                continue;
            }
            let t = 1.0 - left as f32 / total;
            frame[0] *= from_left + (to_left - from_left) * t;
            frame[1] *= from_right + (to_right - from_right) * t;
            left -= 1;
        }
        self.ramp_left = left;
    }
}
