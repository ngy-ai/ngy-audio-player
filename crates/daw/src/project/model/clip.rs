//! 时间线上的一个片段：引用素材路径，自己只存位置、长度与淡化。

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::envelope::{self, EnvelopePoint};
use super::fade::FadeCurve;
use super::gain::db_to_factor;
use crate::edit::{self, EditOperation};
use crate::time::Frames;

/// 片段变速允许的范围。上下限由 WSOLA 和变调补偿共同决定：
/// 最极端组合（0.5 倍速 + 升 12 半音）正好是 WSOLA 支持的 0.25 倍速。
pub const MIN_RATE: f32 = 0.5;
pub const MAX_RATE: f32 = 2.0;
/// 片段变调的半音范围。一个八度足够做常见的移调，再大伪影明显。
pub const MIN_PITCH: f32 = -12.0;
pub const MAX_PITCH: f32 = 12.0;

fn default_rate() -> f32 {
    1.0
}

/// 素材帧 → 时间线帧。`rate` 是播放速度，2.0 表示两倍速。
pub fn timeline_frames(material: Frames, rate: f32) -> Frames {
    let rate = rate.clamp(MIN_RATE, MAX_RATE);
    if rate == 1.0 {
        return material;
    }
    ((material as f64) / (rate as f64)).round() as Frames
}

/// 时间线帧 → 需要读多少素材帧。
pub fn material_frames(timeline: Frames, rate: f32) -> Frames {
    let rate = rate.clamp(MIN_RATE, MAX_RATE);
    if rate == 1.0 {
        return timeline;
    }
    ((timeline as f64) * (rate as f64)).round() as Frames
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Clip {
    pub id: u64,
    pub source: PathBuf,
    /// 在时间线上的起点（工程帧）。
    pub start: Frames,
    /// 从素材内部第几帧开始取（工程帧，播放时再按源采样率换算）。
    #[serde(default)]
    pub offset: Frames,
    /// 时间线长度（工程帧，**变速 / 编辑之后**）。0 表示还没探测出来，不参与混音。
    ///
    /// 有 `edits` 时它是映射表算出来的结果再按 `rate` 换算；原始素材长度
    /// 另存 `source_length`。素材读取量由 `rate` 反推，见 [`material_frames`]。
    #[serde(default)]
    pub length: Frames,
    /// 原始素材长度（工程帧）。0 表示「和 `length` 一样」，也就是没有编辑过。
    ///
    /// 编辑操作的坐标都相对它，所以一旦开始编辑就把它冻结下来：
    /// 之后 `length` 会随插入 / 删除变化，坐标却不能跟着漂。
    #[serde(default)]
    pub source_length: Frames,
    /// 样本级编辑，按记录顺序合成一张映射表。源文件自始至终不动。
    #[serde(default)]
    pub edits: Vec<EditOperation>,
    /// 切分后这半段显示「编辑结果」的哪一段（输出帧，相对编辑前的片段起点）。
    ///
    /// 两半共用同一份 `edits`，各自只截取自己那一段：规范化这类要测量整段
    /// 电平的操作就仍有同一个系数，切开后拼起来与切分前逐样本相同。
    /// `None` 表示整段；没有编辑的片段永远用 `offset` 切，不写这个字段。
    #[serde(default)]
    pub edit_window: Option<(Frames, Frames)>,
    /// 淡入长度（工程帧），从片段起点算。
    #[serde(default)]
    pub fade_in: Frames,
    /// 淡出长度（工程帧），从片段末尾往前算。
    #[serde(default)]
    pub fade_out: Frames,
    /// 手设淡化的曲线形状。缺省是线性，旧工程读进来就是这个。
    #[serde(default)]
    pub fade_curve: FadeCurve,
    /// 片段内部的增益包络，位置相对片段起点。空表示不改变音量。
    #[serde(default)]
    pub envelope: Vec<EnvelopePoint>,
    #[serde(default)]
    pub gain_db: f32,
    /// 播放速度：2.0 表示两倍速、时间线长度减半，音高不变。1.0 完全旁路伸缩器。
    #[serde(default = "default_rate")]
    pub rate: f32,
    /// 变调（半音），时长不变。0 表示不变调。
    #[serde(default)]
    pub pitch_semitones: f32,
    /// 这一条是录音落下来的 take，而不是导入的素材。
    ///
    /// 只用于界面区分（列表里标注、自动归组），不参与混音。
    #[serde(default)]
    pub take: bool,
    /// 同一段内容的第几遍录音共用一个组号。`None` = 不在任何 take 组里。
    ///
    /// 同组的片段落在同一区间、内容不同：只有 [`Clip::take_active`] 那条出声，
    /// 否则两遍录音会叠在一起听成双份。组号由 [`crate::project::Project`] 发号。
    #[serde(default)]
    pub take_group: Option<u64>,
    /// 同组里当前在播的那条。不在组里的片段恒为 `true`。
    #[serde(default = "default_take_active")]
    pub take_active: bool,
}

fn default_take_active() -> bool {
    true
}

impl Clip {
    pub fn new(source: PathBuf, start: Frames, length: Frames) -> Self {
        Self {
            id: 0,
            source,
            start,
            offset: 0,
            length,
            source_length: 0,
            edits: Vec::new(),
            edit_window: None,
            fade_in: 0,
            fade_out: 0,
            fade_curve: FadeCurve::Linear,
            envelope: Vec::new(),
            gain_db: 0.0,
            rate: 1.0,
            pitch_semitones: 0.0,
            take: false,
            take_group: None,
            take_active: true,
        }
    }

    pub fn end(&self) -> Frames {
        self.start.saturating_add(self.length)
    }

    /// 这条要不要出声：take 组里只有选中的那条参与混音与导出。
    pub fn plays(&self) -> bool {
        self.take_group.is_none() || self.take_active
    }

    /// 和另一条是不是同一组的不同 take。
    pub fn same_take_group(&self, other: &Self) -> bool {
        match (self.take_group, other.take_group) {
            (Some(left), Some(right)) => left == right,
            _ => false,
        }
    }

    pub fn has_edits(&self) -> bool {
        !self.edits.is_empty()
    }

    /// 是不是切分出来的半段：窗口一旦存在，样本级编辑就不能再往上叠。
    pub fn has_edit_window(&self) -> bool {
        self.edit_window.is_some()
    }

    /// 编辑坐标所参照的原始素材长度（变速前的素材帧）。
    ///
    /// `source_length` 为 0 表示还没冻结：没有编辑时按 `length × rate` 反推，
    /// 在 `rate = 1` 的旧工程里就是 `length` 本身。
    pub fn source_frames(&self) -> Frames {
        if self.source_length == 0 {
            material_frames(self.length, self.rate)
        } else {
            self.source_length
        }
    }

    /// 变速之前这段内容有多长：有编辑看编辑结果（窗口或整段），否则看素材。
    fn program_frames(&self) -> Frames {
        if let Some((start, end)) = self.edit_window {
            return end - start;
        }
        if self.has_edits() {
            return edit::logical_length(&self.edits, self.source_frames());
        }
        material_frames(self.length, self.rate)
    }

    pub fn is_time_fitted(&self) -> bool {
        (self.rate - 1.0).abs() > 1e-4 || self.pitch_semitones.abs() > 1e-4
    }

    /// 设置播放速度（倍速），并按住素材内容重算时间线长度。
    ///
    /// 这是改写 `rate` 的唯一入口：只改 `rate` 不改 `length` 会让时间线上
    /// 的方块和实际声音对不上。
    pub fn set_rate(&mut self, rate: f32) {
        if !rate.is_finite() {
            return;
        }
        let program = self.program_frames();
        self.rate = rate.clamp(MIN_RATE, MAX_RATE);
        self.length = timeline_frames(program, self.rate);
    }

    /// 设置变调（半音）。音高不改变时长，`length` 不动。
    pub fn set_pitch(&mut self, semitones: f32) {
        if !semitones.is_finite() {
            return;
        }
        self.pitch_semitones = semitones.clamp(MIN_PITCH, MAX_PITCH);
    }

    /// 追加一个编辑操作，并同步 `length`。这是改写 `edits` 的唯一入口：
    /// 「冻结原始长度」和「重算时间线长度」两件事必须一起做，漏一件就会错位。
    ///
    /// 返回 `false` 表示片段是切分出来的窗口：窗口记的是编辑结果的坐标，
    /// 再往 `edits` 里加一条会让它失效。界面应先提示用户，而不是静默错位。
    pub fn push_edit(&mut self, operation: EditOperation) -> bool {
        if self.edit_window.is_some() {
            return false;
        }
        let source_len = self.source_frames();
        if self.edits.is_empty() {
            self.source_length = source_len;
        }
        self.edits.push(operation);
        let material = edit::logical_length(&self.edits, source_len);
        self.length = timeline_frames(material, self.rate);
        true
    }

    /// 这半段实际使用「编辑结果」的哪个区间。
    ///
    /// 没有窗口就是整段；有窗口时长度由窗口决定，不能再按 `length` 反推
    /// （`length` 是变速之后的时间线长度）。
    pub fn output_window(&self) -> (Frames, Frames) {
        if let Some(window) = self.edit_window {
            return window;
        }
        let total = if self.has_edits() {
            edit::logical_length(&self.edits, self.source_frames())
        } else {
            self.length
        };
        (0, total)
    }

    /// 撤销全部样本级编辑：片段回到整段素材、窗口一并作废，变速保持不变。
    pub fn clear_edits(&mut self) {
        if !self.has_edits() {
            return;
        }
        let material = self.source_frames();
        self.edits.clear();
        self.edit_window = None;
        self.source_length = 0;
        self.length = timeline_frames(material, self.rate);
    }

    pub fn gain_factor(&self) -> f32 {
        db_to_factor(self.gain_db)
    }

    /// 片段内第 `position` 帧的淡入淡出系数。
    ///
    /// 和导出路径的语义保持一致：两端同时生效时取更小的那个，交叉处不会叠成台阶。
    /// 曲线只管手设的淡入淡出；自动交叉淡化在混音器里另算，固定等功率。
    pub fn fade_factor(&self, position: Frames) -> f32 {
        let mut factor = 1.0f32;
        if self.fade_in > 0 && position < self.fade_in {
            factor = factor.min(self.fade_curve.gain(position as f32 / self.fade_in as f32));
        }
        if self.fade_out > 0 {
            let remaining = self.length.saturating_sub(position);
            if remaining < self.fade_out {
                factor = factor.min(
                    self.fade_curve
                        .gain(remaining as f32 / self.fade_out as f32),
                );
            }
        }
        factor.clamp(0.0, 1.0)
    }

    /// 片段内第 `position` 帧的包络系数。没有点时是 1.0。
    ///
    /// 与淡化是**相乘**关系：淡化决定怎么进出，包络决定中间怎么走。
    pub fn envelope_factor(&self, position: Frames) -> f32 {
        envelope::value_at(&self.envelope, position)
    }

    /// 混音时要乘的总系数：淡化 × 包络。片段自身的 `gain_db` 另乘。
    pub fn shape_factor(&self, position: Frames) -> f32 {
        self.fade_factor(position) * self.envelope_factor(position)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fade_in_rises_and_fade_out_falls() {
        let mut clip = Clip::new("a.wav".into(), 0, 1000);
        clip.fade_in = 100;
        clip.fade_out = 100;
        assert_eq!(clip.fade_factor(0), 0.0);
        assert!((clip.fade_factor(50) - 0.5).abs() < 1e-6);
        assert_eq!(clip.fade_factor(500), 1.0);
        assert!((clip.fade_factor(950) - 0.5).abs() < 1e-6);
        assert_eq!(clip.fade_factor(1000), 0.0);
    }

    #[test]
    fn fade_curve_changes_the_shape_not_the_ends() {
        let mut clip = Clip::new("a.wav".into(), 0, 1000);
        clip.fade_in = 100;
        clip.fade_curve = FadeCurve::EqualPower;

        assert_eq!(clip.fade_factor(0), 0.0, "起点仍是静音");
        assert_eq!(clip.fade_factor(100), 1.0, "淡入结束后仍是满音量");
        // 中点：sin(45°) ≈ 0.7071，比线性曲线的 0.5 高约 3 dB。
        assert!((clip.fade_factor(50) - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-4);
    }

    #[test]
    fn envelope_multiplies_with_the_fades() {
        let mut clip = Clip::new("a.wav".into(), 0, 1000);
        clip.fade_in = 100;
        clip.envelope = vec![EnvelopePoint::new(0, 0.5), EnvelopePoint::new(1000, 0.5)];

        // 淡入中点是 0.5，包络也是 0.5，相乘得 0.25。
        assert!((clip.shape_factor(50) - 0.25).abs() < 1e-6);
        // 淡入结束之后只剩包络。
        assert!((clip.shape_factor(500) - 0.5).abs() < 1e-6);
        // 清掉包络就回到纯淡化，旧工程行为不变。
        clip.envelope.clear();
        assert!((clip.shape_factor(50) - 0.5).abs() < 1e-6);
        assert_eq!(clip.envelope_factor(50), 1.0);
    }

    #[test]
    fn fades_longer_than_the_clip_still_stay_in_range() {
        let mut clip = Clip::new("a.wav".into(), 0, 100);
        clip.fade_in = 500;
        clip.fade_out = 500;
        for position in 0..=clip.length {
            let factor = clip.fade_factor(position);
            assert!((0.0..=1.0).contains(&factor), "越界：{factor}");
        }
    }

    #[test]
    fn clip_end_saturates_instead_of_wrapping() {
        let clip = Clip::new("a.wav".into(), Frames::MAX - 10, 100);
        assert_eq!(clip.end(), Frames::MAX);
    }

    #[test]
    fn rate_keeps_the_material_and_rescales_the_timeline() {
        let mut clip = Clip::new("a.wav".into(), 0, 1000);
        clip.set_rate(0.5);
        assert_eq!(clip.length, 2000, "半速时长翻倍");
        assert_eq!(clip.source_frames(), 1000);

        clip.set_rate(2.0);
        assert_eq!(clip.length, 500, "两倍速时长减半");
        assert_eq!(clip.source_frames(), 1000);

        clip.set_rate(1.0);
        assert_eq!(clip.length, 1000, "回到一倍速恢复原长");
        assert_eq!(clip.source_length, 0, "一倍速不需要冻结素材长度");
    }

    #[test]
    fn rate_changes_after_an_edit_use_the_edited_content() {
        let mut clip = Clip::new("a.wav".into(), 0, 1000);
        clip.push_edit(EditOperation::Trim { start: 0, end: 800 });
        clip.set_rate(2.0);
        assert_eq!(clip.length, 400, "按剪完的 800 帧再算两倍速");

        clip.set_rate(1.0);
        assert_eq!(clip.length, 800);
        assert_eq!(clip.source_frames(), 1000, "编辑坐标仍指原始素材");
    }

    #[test]
    fn editing_a_rate_clip_converts_back_to_timeline_frames() {
        let mut clip = Clip::new("a.wav".into(), 0, 900);
        clip.set_rate(0.5);
        // 编辑坐标是素材帧：原始素材 900 帧。
        assert_eq!(clip.source_frames(), 900);
        clip.push_edit(EditOperation::Delete { start: 0, end: 100 });
        assert_eq!(clip.length, 1600, "剩 800 帧素材，半速 = 1600 帧");
        assert_eq!(clip.output_window(), (0, 800), "窗口仍按素材帧记");
    }

    #[test]
    fn pitch_does_not_change_the_length() {
        let mut clip = Clip::new("a.wav".into(), 0, 1000);
        clip.set_pitch(7.0);
        assert_eq!(clip.length, 1000);
        assert!((clip.pitch_semitones - 7.0).abs() < 1e-6);
        assert!(clip.is_time_fitted());

        clip.set_pitch(0.0);
        assert!(!clip.is_time_fitted());
    }

    #[test]
    fn rate_and_pitch_clamp_instead_of_accepting_nonsense() {
        let mut clip = Clip::new("a.wav".into(), 0, 1000);
        clip.set_rate(10.0);
        assert_eq!(clip.rate, MAX_RATE);
        clip.set_rate(f32::NAN);
        assert_eq!(clip.rate, MAX_RATE, "NaN 不该改掉已有的合法值");
        clip.set_pitch(-99.0);
        assert_eq!(clip.pitch_semitones, MIN_PITCH);
    }
}
