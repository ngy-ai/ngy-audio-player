//! 工程加载时的图结构校验：ID、路由、深度、自动化、片段时间。
//!
//! 从 `project.rs` 拆出来：这些检查只读不写，和增删改查混在一起太难读。
//! 任何一条不满足都返回中文原因，加载就拒绝，不静默修补。

use crate::edit;
use crate::project::{
    MASTER_OWNER, MAX_BUS_DEPTH, MAX_LATENCY_SECS, MAX_PITCH, MAX_PLUGIN_PARAM_NAME,
    MAX_PLUGIN_PARAMS, MAX_PLUGIN_STATE_BYTES, MAX_RATE, MAX_RECORD_LATENCY_MS, MIN_PITCH,
    MIN_RATE, Project, timeline_frames,
};

impl Project {
    /// 加载工程后的图结构校验。任何一条不满足都拒绝加载，不静默修补。
    ///
    /// 覆盖：id 唯一且非 0、路由目标存在且确实是总线、路由图无环、
    /// 自动化目标能落到实际对象上、自动化点按时间有序、片段编辑自洽。
    pub fn validate(&self) -> Result<(), String> {
        self.check_ids()?;
        self.check_routing()?;
        self.check_plugins()?;
        self.check_latency()?;
        self.check_record_latency()?;
        self.check_depths()?;
        self.check_bus_clips()?;
        self.check_automation()?;
        self.check_takes()?;
        self.check_comps()?;
        self.check_time_fit()?;
        self.check_edits()?;
        Ok(())
    }

    /// 插件槽的定位信息与状态块。
    ///
    /// 这里不验证「插件能不能加载」：工程要在没装插件的机器上也能打开（ADR 0009），
    /// 加载失败是运行时的事，由槽旁通 + 界面提示处理。只挡明显写坏的 JSON：
    /// 空 id 定位不到任何插件，超限的状态块会让每次存盘都卡住。
    fn check_plugins(&self) -> Result<(), String> {
        let slots = self
            .tracks
            .iter()
            .flat_map(|track| {
                track
                    .effects
                    .iter()
                    .map(move |slot| (track.name.as_str(), slot))
            })
            .chain(self.master.effects.iter().map(|slot| ("主总线", slot)));
        for (owner, slot) in slots {
            let Some(plugin) = slot.kind.plugin() else {
                if slot.plugin_state.is_some() {
                    return Err(format!(
                        "「{owner}」上的内置效果「{}」带了插件状态块",
                        slot.kind.label()
                    ));
                }
                if !slot.plugin_params.is_empty() {
                    return Err(format!(
                        "「{owner}」上的内置效果「{}」带了插件参数表",
                        slot.kind.label()
                    ));
                }
                continue;
            };
            if plugin.id.is_empty() {
                return Err(format!("「{owner}」上的插件槽没有插件 id"));
            }
            if plugin.path.as_os_str().is_empty() {
                return Err(format!(
                    "「{owner}」上的插件「{}」没有动态库路径",
                    plugin.label()
                ));
            }
            if let Some(state) = &slot.plugin_state {
                // base64 是 4/3 长度；这里只按编码后的长度估上限，不解码。
                if state.len() > MAX_PLUGIN_STATE_BYTES / 3 * 4 + 4 {
                    return Err(format!(
                        "「{owner}」上的插件「{}」状态块超过 {} MB 的上限",
                        plugin.label(),
                        MAX_PLUGIN_STATE_BYTES / 1024 / 1024
                    ));
                }
            }
            // 参数表：条数、范围、名字长度都要能进面板。这里的上限同时也是
            // 参数快照里插件编号的码位预算（`ParamKind::Plugin`）。
            if slot.plugin_params.len() > MAX_PLUGIN_PARAMS {
                return Err(format!(
                    "「{owner}」上的插件「{}」有 {} 个参数，超过 {MAX_PLUGIN_PARAMS} 个的上限",
                    plugin.label(),
                    slot.plugin_params.len()
                ));
            }
            for param in &slot.plugin_params {
                if !param.min.is_finite()
                    || !param.max.is_finite()
                    || param.min > param.max
                    || param.default.is_nan()
                    || param.value.is_nan()
                {
                    return Err(format!(
                        "「{owner}」上的插件「{}」参数 {} 的范围不合法（{}–{}）",
                        plugin.label(),
                        param.id,
                        param.min,
                        param.max
                    ));
                }
                if param.name.chars().count() > MAX_PLUGIN_PARAM_NAME {
                    return Err(format!(
                        "「{owner}」上的插件「{}」参数 {} 的名字超过 {MAX_PLUGIN_PARAM_NAME} 个字符",
                        plugin.label(),
                        param.id
                    ));
                }
            }
        }
        Ok(())
    }

    /// 效果槽自报的延迟。混音器按它分配延迟线，手改 JSON 写个天文数字会直接
    /// 把混音线程的内存吃光，加载时就拒绝。
    fn check_latency(&self) -> Result<(), String> {
        let limit = self.sample_rate.saturating_mul(MAX_LATENCY_SECS);
        for track in &self.tracks {
            for slot in &track.effects {
                if slot.latency_frames > limit {
                    return Err(format!(
                        "轨道「{}」上的效果声明了 {} 帧延迟，超过 {MAX_LATENCY_SECS} 秒的上限",
                        track.name, slot.latency_frames
                    ));
                }
            }
        }
        for slot in &self.master.effects {
            if slot.latency_frames > limit {
                return Err(format!(
                    "主总线上的效果声明了 {} 帧延迟，超过 {MAX_LATENCY_SECS} 秒的上限",
                    slot.latency_frames
                ));
            }
        }
        Ok(())
    }

    /// 录音延迟校准：手改 JSON 写成负数或天文数字会把每条新录音整体搬走，
    /// 而且搬得越远越难看出问题出在这里。
    fn check_record_latency(&self) -> Result<(), String> {
        let ms = self.record_latency_ms;
        if !ms.is_finite() || !(0.0..=MAX_RECORD_LATENCY_MS).contains(&ms) {
            return Err(format!(
                "录音延迟校准值 {ms} ms 超出 0–{MAX_RECORD_LATENCY_MS} ms 的范围"
            ));
        }
        Ok(())
    }

    /// take 组：同一段内容只能有一条在播。
    ///
    /// 界面只会把一条设成 active，但手改 JSON 让两条都为 true 就直接叠成双份，
    /// 而且听上去像「录音串音」，很难想到是文件的问题。
    fn check_takes(&self) -> Result<(), String> {
        let mut playing: Vec<u64> = Vec::new();
        for track in &self.tracks {
            for clip in &track.clips {
                let Some(group) = clip.take_group else {
                    continue;
                };
                if !clip.take_active {
                    continue;
                }
                if playing.contains(&group) {
                    return Err(format!(
                        "轨道「{}」的 take 组 {group} 里有不止一条片段在播",
                        track.name
                    ));
                }
                playing.push(group);
            }
        }
        Ok(())
    }

    /// 拼版区间：组号 / take id / 区间范围都得对得上，且同组不能重叠。
    ///
    /// 手改 JSON 写个不存在的 take，或者让两段覆盖叠在一起，混音时就会
    /// 静默地少播一段；加载时直接拒绝比事后听不出来好。
    fn check_comps(&self) -> Result<(), String> {
        for (&group, segments) in &self.comps {
            let takes: Vec<_> = self
                .tracks
                .iter()
                .flat_map(|track| track.clips.iter())
                .filter(|clip| clip.take_group == Some(group))
                .collect();
            if takes.len() < 2 {
                return Err(format!("拼版区间 {group} 指向不存在或只有一遍的 take 组"));
            }
            let start = takes.iter().map(|clip| clip.start).min().unwrap_or(0);
            let end = takes.iter().map(|clip| clip.end()).max().unwrap_or(0);
            let mut last_end = start;
            for seg in segments {
                if seg.start >= seg.end {
                    return Err(format!("take 组 {group} 有空区间或倒序区间"));
                }
                if seg.start < start || seg.end > end {
                    return Err(format!("take 组 {group} 的拼版区间越过了片段范围"));
                }
                if seg.start < last_end {
                    return Err(format!("take 组 {group} 的拼版区间互相重叠"));
                }
                if !takes.iter().any(|clip| clip.id == seg.take_id) {
                    return Err(format!(
                        "take 组 {group} 的拼版指向不存在的片段 {}",
                        seg.take_id
                    ));
                }
                last_end = seg.end;
            }
        }
        Ok(())
    }

    /// 变速 / 变调：范围有限，手改 JSON 写成 0 或 1e9 都会让混音器算出荒唐的
    /// seek 位置或 WSOLA 跳距，加载时就拒绝。
    fn check_time_fit(&self) -> Result<(), String> {
        for track in &self.tracks {
            for clip in &track.clips {
                let what = format!("片段「{}」", clip.source.display());
                if !clip.rate.is_finite() || !(MIN_RATE..=MAX_RATE).contains(&clip.rate) {
                    return Err(format!(
                        "{what}的播放速度 {} 超出 {MIN_RATE}–{MAX_RATE} 倍的范围",
                        clip.rate
                    ));
                }
                if !clip.pitch_semitones.is_finite()
                    || !(MIN_PITCH..=MAX_PITCH).contains(&clip.pitch_semitones)
                {
                    return Err(format!(
                        "{what}的变调 {} 超出 {MIN_PITCH}–{MAX_PITCH} 半音的范围",
                        clip.pitch_semitones
                    ));
                }
            }
        }
        Ok(())
    }

    /// 片段编辑：坐标、长度、缓存上限都得对得上。
    ///
    /// 这几个字段是手改 JSON 最容易写坏的：`length` 和 `edits` 不一致时，
    /// 听到的片段会比时间线上画的短一截，而且下一次保存会把错误固化下来。
    fn check_edits(&self) -> Result<(), String> {
        let cap = edit::max_source_frames(self.sample_rate);
        for track in &self.tracks {
            for clip in &track.clips {
                if !clip.has_edits() {
                    // 窗口只对切分过的片段有意义，没编辑却带窗口一定是手改坏了。
                    if clip.has_edit_window() {
                        return Err(format!(
                            "片段「{}」没有样本级编辑，却有切分窗口",
                            clip.source.display()
                        ));
                    }
                    continue;
                }
                let source_len = clip.source_frames();
                let what = format!("片段「{}」", clip.source.display());
                if clip.source_length == 0 {
                    return Err(format!("{what}有样本级编辑，却没记原始素材长度"));
                }
                if source_len > cap {
                    return Err(format!(
                        "{what}的素材超过 {} 秒，暂不支持样本级编辑（请先在时间线上切分）",
                        edit::MAX_EDIT_SECONDS
                    ));
                }
                edit::validate(&clip.edits, source_len)
                    .map_err(|reason| format!("{what}：{reason}"))?;
                let total = edit::logical_length(&clip.edits, source_len);
                let material = match clip.edit_window {
                    Some((start, end)) => {
                        if start >= end || end > total {
                            return Err(format!(
                                "{what}的切分窗口 {start}–{end} 超出编辑结果 {total} 帧"
                            ));
                        }
                        end - start
                    }
                    None => total,
                };
                let expected = timeline_frames(material, clip.rate);
                // 变速时素材帧 ↔ 时间线帧要取整，切分后的半段允许差 1 帧。
                let tolerance = if clip.rate == 1.0 { 0 } else { 1 };
                if clip.length.abs_diff(expected) > tolerance {
                    return Err(format!(
                        "{what}的时间线长度 {length} 与编辑结果 {expected} 不一致",
                        length = clip.length
                    ));
                }
            }
        }
        Ok(())
    }
    fn check_ids(&self) -> Result<(), String> {
        let mut seen: Vec<u64> = Vec::new();
        for (what, id) in self.named_ids() {
            if id == 0 {
                return Err(format!("{what} 的 id 是 0，0 保留给「未选中」"));
            }
            if seen.contains(&id) {
                return Err(format!("id {id} 重复了（{what}），工程文件可能被手工改坏"));
            }
            seen.push(id);
        }
        Ok(())
    }

    fn check_routing(&self) -> Result<(), String> {
        for track in &self.tracks {
            if let Some(target) = track.output {
                self.check_bus_target(&track.name, target, "输出")?;
            }
            for send in &track.sends {
                self.check_bus_target(&track.name, send.target, "发送")?;
            }
            for slot in &track.effects {
                if let Some(source) = slot.params.sidechain {
                    if source == track.id {
                        return Err(format!("「{}」的侧链不能指向自己", track.name));
                    }
                    if self.track(source).is_none() {
                        return Err(format!("「{}」的侧链源 {source} 不存在", track.name));
                    }
                }
            }
        }

        let edges = self.routing_edges();
        if let Some(cycle) = find_cycle(&edges) {
            let path = cycle
                .iter()
                .map(|&index| format!("「{}」", self.tracks[index].name))
                .collect::<Vec<_>>()
                .join(" → ");
            return Err(format!("路由成环：{path}"));
        }
        Ok(())
    }

    fn check_bus_target(&self, owner: &str, target: u64, what: &str) -> Result<(), String> {
        match self.track(target) {
            None => Err(format!("轨道「{owner}」的{what}指向不存在的轨道 {target}")),
            Some(track) if !track.is_bus() => Err(format!(
                "轨道「{owner}」的{what}目标是「{}」，它不是总线轨",
                track.name
            )),
            Some(_) => Ok(()),
        }
    }

    /// 输出链的嵌套层数。超了就把工程结构搞得太绕，链路上的延迟也越滚越大。
    ///
    /// `set_track_output` 改路由时也要单独跑这一条，所以对父模块可见。
    pub(super) fn check_depths(&self) -> Result<(), String> {
        for track in &self.tracks {
            let mut depth = 0;
            let mut cursor = track.output;
            while let Some(id) = cursor {
                depth += 1;
                if depth > MAX_BUS_DEPTH {
                    return Err(format!(
                        "「{}」的输出嵌套超过 {MAX_BUS_DEPTH} 层",
                        track.name
                    ));
                }
                cursor = self.track(id).and_then(|next| next.output);
            }
        }
        Ok(())
    }

    /// 总线轨只汇总子轨，自己不能有片段。
    fn check_bus_clips(&self) -> Result<(), String> {
        for track in &self.tracks {
            if track.is_bus() && !track.clips.is_empty() {
                return Err(format!("「{}」是总线轨，不能持有片段", track.name));
            }
        }
        Ok(())
    }

    /// 路由图：下标是轨道下标，值是它的下游（输出目标 + 发送目标 + 侧链源）。
    ///
    /// 侧链也算一条边：侧链源必须先于使用它的轨处理，两边互相拿对方的信号
    /// 就成环了，拓扑序没法排。
    fn routing_edges(&self) -> Vec<Vec<usize>> {
        self.tracks
            .iter()
            .map(|track| {
                let sends = track.sends.iter().map(|send| send.target);
                let sidechains = track
                    .effects
                    .iter()
                    .filter_map(|slot| slot.params.sidechain);
                track
                    .output
                    .into_iter()
                    .chain(sends)
                    .chain(sidechains)
                    .filter_map(|target| self.tracks.iter().position(|item| item.id == target))
                    .collect()
            })
            .collect()
    }

    fn check_automation(&self) -> Result<(), String> {
        for lane in &self.automation {
            // 主总线也是一个可以画曲线的 owner（推子、主链上的效果参数），
            // 它的槽在 `master.effects` 里，不在任何一条轨上。
            let (owner_name, effects) = if lane.target.owner_id == MASTER_OWNER {
                ("主总线".to_string(), &self.master.effects)
            } else {
                let Some(owner) = self.track(lane.target.owner_id) else {
                    return Err(format!("自动化轨指向不存在的轨道 {}", lane.target.owner_id));
                };
                (format!("轨道「{}」", owner.name), &owner.effects)
            };
            if lane.target.slot_id != 0
                && !effects.iter().any(|slot| slot.id == lane.target.slot_id)
            {
                return Err(format!(
                    "自动化轨指向{owner_name}上不存在的效果槽 {}",
                    lane.target.slot_id
                ));
            }
            if lane
                .points
                .windows(2)
                .any(|pair| pair[0].position > pair[1].position)
            {
                return Err(format!(
                    "自动化轨 {} 的点没有按时间排序，曲线无法求值",
                    lane.id
                ));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mark {
    New,
    Open,
    Done,
}

/// 找一条路由环，返回成环的轨道下标（首尾相同）。没有环就返回 `None`。
fn find_cycle(edges: &[Vec<usize>]) -> Option<Vec<usize>> {
    let mut marks = vec![Mark::New; edges.len()];
    let mut stack = Vec::new();
    for node in 0..edges.len() {
        if marks[node] == Mark::New
            && let Some(cycle) = walk_routing(node, edges, &mut marks, &mut stack)
        {
            return Some(cycle);
        }
    }
    None
}

fn walk_routing(
    node: usize,
    edges: &[Vec<usize>],
    marks: &mut [Mark],
    stack: &mut Vec<usize>,
) -> Option<Vec<usize>> {
    marks[node] = Mark::Open;
    stack.push(node);
    for &next in &edges[node] {
        match marks[next] {
            Mark::New => {
                if let Some(cycle) = walk_routing(next, edges, marks, stack) {
                    return Some(cycle);
                }
            }
            Mark::Open => {
                // 回到还在栈上的点：栈里从它开始的那一段就是环。
                let start = stack.iter().position(|&item| item == next).unwrap_or(0);
                let mut cycle = stack[start..].to_vec();
                cycle.push(next);
                return Some(cycle);
            }
            Mark::Done => {}
        }
    }
    stack.pop();
    marks[node] = Mark::Done;
    None
}
