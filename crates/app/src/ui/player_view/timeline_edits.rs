//! 片段编辑入口：切分，以及样本级的剪裁、删除、插入静音、反转、增益、规范化、清除。
//!
//! 操作只往 `Clip.edits` 里追加一条，素材文件不动；改完照旧走
//! `push_undo → 改工程 → sync_project`。选区直接复用标尺的导出 / 循环区间，
//! 不再造第二套「选区」状态。切分带编辑的片段由工程层拆成两个窗口，
//! 两半共用同一份操作列表。

use std::cell::Cell;
use std::time::Instant;

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::*;
use gpui_kit::*;

use ngy_daw::edit::{self, EditOperation, MAX_EDIT_SECONDS};
use ngy_daw::project::Clip;
use ngy_daw::time::{Frames, frames_to_seconds, seconds_to_frames};

use super::view::PlayerView;

impl PlayerView {
    /// 在播放头处把片段切成两段。
    pub(super) fn split_clip_at_playhead(&mut self, clip_id: u64, cx: &mut Context<Self>) {
        let position = self
            .daw
            .as_ref()
            .map(|engine| seconds_to_frames(engine.position_seconds(), self.project.sample_rate))
            .unwrap_or(0);
        let inside = self
            .project
            .clip(clip_id)
            .is_some_and(|clip| position > clip.start && position < clip.end());
        if !inside {
            self.edit_notice("把播放头移到片段中间再切", cx);
            return;
        }

        self.push_undo();
        self.project.split_clip(clip_id, position);
        self.sync_project();
        self.edit_notice("已在播放头处切分", cx);
    }

    /// 标尺选区 → 这个片段里的原始素材区间。
    ///
    /// 选区可以超出片段，夹到片段范围内即可；但跨过插入的静音或删除点时
    /// 映射不唯一，宁可拒绝，也不能多删用户没选的东西。
    fn clip_selection(&self, clip: &Clip) -> Result<(Frames, Frames), String> {
        let (start, end) = self
            .export_range
            .ok_or_else(|| "请先在标尺上框出一段选区".to_string())?;
        if end <= start {
            return Err("选区长度是 0".into());
        }
        let from = start.saturating_sub(clip.start).min(clip.length);
        let to = end.saturating_sub(clip.start).min(clip.length);
        if from >= to {
            return Err("选区不在这个片段里".into());
        }
        edit::selection_to_source(&clip.edits, clip.source_frames(), from, to)
            .ok_or_else(|| "选区跨过插入的静音或删除点，映射不到一段连续的素材；请缩小选区".into())
    }

    pub(super) fn edit_notice(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.daw_notice = Some((text.into(), Instant::now()));
        cx.notify();
    }

    /// 所有编辑的唯一写入口。先在一副本上验一遍，再压撤销、改工程、同步引擎。
    pub(crate) fn apply_clip_edit(
        &mut self,
        clip_id: u64,
        operation: EditOperation,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(clip) = self.project.clip(clip_id) else {
            return false;
        };
        let source_len = clip.source_frames();
        if source_len > edit::max_source_frames(self.project.sample_rate) {
            self.edit_notice(
                format!(
                    "素材超过 {MAX_EDIT_SECONDS} 秒，暂不支持样本级编辑；请先在时间线上切分片段"
                ),
                cx,
            );
            return false;
        }
        let mut preview = clip.clone();
        if !preview.push_edit(operation) {
            self.edit_notice(
                "切分出来的片段暂不支持继续叠加样本级编辑；可先撤销切分或清除编辑",
                cx,
            );
            return false;
        }
        if let Err(reason) = edit::validate(&preview.edits, source_len) {
            self.edit_notice(reason, cx);
            return false;
        }

        self.push_undo();
        if let Some(clip) = self.project.clip_mut(clip_id) {
            clip.push_edit(operation);
        }
        self.sync_project();
        let label = match operation {
            EditOperation::Trim { .. } => "剪裁到选区",
            EditOperation::Delete { .. } => "删除选区",
            EditOperation::InsertSilence { .. } => "插入静音",
            EditOperation::Reverse { .. } => "反转选区",
            EditOperation::Gain { .. } => "整段增益",
            EditOperation::Normalize { .. } => "峰值规范化",
        };
        self.edit_notice(
            format!("已{label}（片段内共 {} 次编辑）", preview.edits.len()),
            cx,
        );
        true
    }

    /// 把片段剪裁到标尺选区：只保留选区覆盖的原始素材。
    pub(crate) fn trim_clip_to_selection(&mut self, clip_id: u64, cx: &mut Context<Self>) {
        let Some(clip) = self.project.clip(clip_id) else {
            return;
        };
        match self.clip_selection(clip) {
            Ok((start, end)) => {
                self.apply_clip_edit(clip_id, EditOperation::Trim { start, end }, cx);
            }
            Err(reason) => self.edit_notice(reason, cx),
        }
    }

    /// 删掉标尺选区覆盖的原始素材，前后直接拼起来。
    pub(crate) fn delete_clip_selection(&mut self, clip_id: u64, cx: &mut Context<Self>) {
        let Some(clip) = self.project.clip(clip_id) else {
            return;
        };
        match self.clip_selection(clip) {
            Ok((start, end)) => {
                self.apply_clip_edit(clip_id, EditOperation::Delete { start, end }, cx);
            }
            Err(reason) => self.edit_notice(reason, cx),
        }
    }

    /// 把标尺选区覆盖的素材倒过来放。
    pub(crate) fn reverse_clip_selection(&mut self, clip_id: u64, cx: &mut Context<Self>) {
        let Some(clip) = self.project.clip(clip_id) else {
            return;
        };
        match self.clip_selection(clip) {
            Ok((start, end)) => {
                self.apply_clip_edit(clip_id, EditOperation::Reverse { start, end }, cx);
            }
            Err(reason) => self.edit_notice(reason, cx),
        }
    }

    /// 在播放头处插入一段静音，长度由输入框给（秒）。
    pub(crate) fn insert_silence_in_clip(
        &mut self,
        clip_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(clip) = self.project.clip(clip_id) else {
            return;
        };
        let rate = self.project.sample_rate;
        let source_len = clip.source_frames();
        let local = self
            .playhead_frames()
            .unwrap_or(0)
            .saturating_sub(clip.start)
            .min(clip.length);
        let at = edit::insertion_point(&clip.edits, source_len, local);
        let seconds = frames_to_seconds(local, rate);

        let length_input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value("1.000")
                .placeholder("静音长度（秒）")
        });
        let focused = Cell::new(false);
        let view = cx.entity().downgrade();

        window.open_alert_dialog(cx, move |alert, window, cx| {
            if !focused.replace(true) {
                length_input.update(cx, |state, cx| {
                    state.select_all(window, cx);
                    state.focus_handle(cx).focus(window, cx);
                });
            }
            alert
                .confirm()
                .close_button(true)
                .title("插入静音")
                .description(format!(
                    "在片段 {seconds:.3} 秒处插入静音。源文件不会改动；片段长度会变长。"
                ))
                .ok_text("插入")
                .cancel_text("取消")
                .child(
                    v_flex()
                        .gap_2()
                        .child(div().text_sm().child("长度（秒）"))
                        .child(Input::new(&length_input)),
                )
                .on_ok({
                    let length_input = length_input.clone();
                    let view = view.clone();
                    move |_, _, cx| {
                        let text = length_input.read(cx).value().trim().to_string();
                        let Ok(seconds) = text.parse::<f64>() else {
                            return false;
                        };
                        if !seconds.is_finite() || seconds <= 0.0 {
                            return false;
                        }
                        let length = seconds_to_frames(seconds, rate);
                        if length == 0 {
                            return false;
                        }
                        let Some(view) = view.upgrade() else {
                            return true;
                        };
                        view.update(cx, |this, cx| {
                            this.apply_clip_edit(
                                clip_id,
                                EditOperation::InsertSilence { at, length },
                                cx,
                            );
                        });
                        true
                    }
                })
        });
    }

    /// 给整段样本乘一个增益，dB 由输入框给。
    pub(crate) fn gain_clip_db(
        &mut self,
        clip_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_db_edit_dialog(clip_id, DbEdit::Gain, window, cx);
    }

    /// 把片段峰值提到目标电平，目标由输入框给。
    pub(crate) fn normalize_clip_peak(
        &mut self,
        clip_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_db_edit_dialog(clip_id, DbEdit::Normalize, window, cx);
    }

    /// 两个「输入 dB」的入口共用一套对话框：标题、范围、默认值不同，写入口相同。
    fn open_db_edit_dialog(
        &mut self,
        clip_id: u64,
        kind: DbEdit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.project.clip(clip_id).is_none() {
            return;
        }
        let range = kind.range();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(format!("{:.1}", kind.initial()))
                .placeholder("dB，例如 -3.0")
        });
        let focused = Cell::new(false);
        let view = cx.entity().downgrade();

        window.open_alert_dialog(cx, move |alert, window, cx| {
            if !focused.replace(true) {
                input.update(cx, |state, cx| {
                    state.select_all(window, cx);
                    state.focus_handle(cx).focus(window, cx);
                });
            }
            alert
                .confirm()
                .close_button(true)
                .title(kind.label())
                .description(kind.hint(range))
                .ok_text("应用")
                .cancel_text("取消")
                .child(Input::new(&input))
                .on_ok({
                    let input = input.clone();
                    let view = view.clone();
                    move |_, _, cx| {
                        let text = input.read(cx).value().trim().to_string();
                        let Ok(db) = text.parse::<f32>() else {
                            // 返回 false：不关对话框，让用户接着改。
                            return false;
                        };
                        let (min, max) = range;
                        if !db.is_finite() || db < min || db > max {
                            return false;
                        }
                        let Some(view) = view.upgrade() else {
                            return true;
                        };
                        view.update(cx, |this, cx| {
                            this.apply_clip_edit(clip_id, kind.operation(db), cx);
                        });
                        true
                    }
                })
        });
    }

    /// 撤销全部样本级编辑：片段长度回到原始素材长度。
    pub(crate) fn clear_clip_edits(&mut self, clip_id: u64, cx: &mut Context<Self>) {
        let Some(clip) = self.project.clip(clip_id) else {
            return;
        };
        if !clip.has_edits() {
            return;
        }
        let windowed = clip.has_edit_window();
        self.push_undo();
        if let Some(clip) = self.project.clip_mut(clip_id) {
            clip.clear_edits();
        }
        self.sync_project();
        self.edit_notice(
            if windowed {
                "已清除样本级编辑，片段恢复为整段素材"
            } else {
                "已清除片段的样本级编辑"
            },
            cx,
        );
    }
}

/// 「输入 dB」的两种样本级操作。范围与文案集中在这里，对话框不必分两份。
#[derive(Clone, Copy)]
enum DbEdit {
    Gain,
    Normalize,
}

impl DbEdit {
    fn label(self) -> &'static str {
        match self {
            Self::Gain => "整段增益",
            Self::Normalize => "峰值规范化",
        }
    }

    fn range(self) -> (f32, f32) {
        match self {
            Self::Gain => (edit::MIN_EDIT_GAIN_DB, edit::MAX_EDIT_GAIN_DB),
            Self::Normalize => (edit::MIN_EDIT_GAIN_DB, edit::MAX_NORMALIZE_DB),
        }
    }

    fn initial(self) -> f32 {
        match self {
            Self::Gain => 0.0,
            Self::Normalize => -1.0,
        }
    }

    /// 说明要讲清作用对象与范围：增益是在样本上乘系数，规范化要测编辑后的峰值。
    fn hint(self, (min, max): (f32, f32)) -> String {
        match self {
            Self::Gain => format!("把整段样本乘以一个增益，范围 {min}–{max} dB；源文件不会改动。"),
            Self::Normalize => {
                format!("把片段峰值提到目标电平，范围 {min}–{max} dB；静音片段保持静音。")
            }
        }
    }

    fn operation(self, db: f32) -> EditOperation {
        match self {
            Self::Gain => EditOperation::Gain { db },
            Self::Normalize => EditOperation::Normalize { target_db: db },
        }
    }
}
