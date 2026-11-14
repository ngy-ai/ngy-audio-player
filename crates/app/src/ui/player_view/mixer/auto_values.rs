//! 自动化回放值在界面上的呈现：读回来、定位到参数、拼成一行小字。
//!
//! 值本身由混音线程算好（`ngy_daw::engine::DawEngine::automation_values`），界面
//! 只做三件事：按拍读回、按「owner + 槽 + 参数名」找到对应曲线、把数字写成文案。
//!
//! 为什么不在界面里求值：被写入接管的曲线这一块由手上的推子说话，自己算会显示
//! 一个根本没在用的数；求值也只该有 `ngy_daw::automation::value_at` 一份。
//!
//! 显示位置：推子下面多一行「自动 …」，效果参数对话框在数值右侧补一个同样的值。
//! 控件本身仍停在手动值上——拖动它照旧是手动编辑，不会被回放值偷偷带着走。

use ngy_daw::project::MIN_GAIN_DB;

use super::super::timeline_edit::pan_label;
use super::super::view::PlayerView;

impl PlayerView {
    /// 每拍读一次回放值。和电平表同一节奏：只有混音器展开时才读。
    ///
    /// 收起混音器时清空：没人看的时候留着上一次的读数，重新展开会先闪一下旧值。
    pub(in crate::ui::player_view) fn tick_mixer_automation(&mut self) {
        self.mixer_auto = self
            .daw
            .as_ref()
            .map(|engine| engine.automation_values().into_iter().collect())
            .unwrap_or_default();
    }

    /// 某个参数这一刻真正在走的自动化值。没在回放时是 `None`，界面回落到手动值。
    ///
    /// 定位按 id + 参数名走（与工程文件里的存法一致），不按数组下标：删掉一条曲线
    /// 之后下标会整体错位，会把别的参数的值显示到这条上。
    pub(in crate::ui::player_view) fn automation_playing_value(
        &self,
        owner: u64,
        slot_id: u64,
        param_id: &str,
    ) -> Option<f32> {
        let lane = self.project.automation.iter().find(|lane| {
            lane.target.owner_id == owner
                && lane.target.slot_id == slot_id
                && lane.target.param_id == param_id
        })?;
        self.mixer_auto.get(&lane.id).copied()
    }
}

/// 推子下面那两行字：手动值，以及自动化接管时的回放值。
///
/// 分两行是为了让「推子停在哪儿」和「现在真正在走的电平」都能看见——只显示
/// 其中一个，用户就分不清是素材在变还是推子在动。
pub(super) fn fader_captions(manual_db: f32, auto_db: Option<f32>) -> (String, Option<String>) {
    let manual = if manual_db <= MIN_GAIN_DB {
        "-∞".to_string()
    } else {
        format!("{manual_db:+.1} dB")
    };
    let auto = auto_db.map(|value| {
        if value <= MIN_GAIN_DB {
            "自动 -∞".to_string()
        } else {
            format!("自动 {value:+.1} dB")
        }
    });
    (manual, auto)
}

/// 声像那一行：自动化在回放时把回放值接在后面。
pub(super) fn pan_caption(manual: f32, auto: Option<f32>) -> String {
    match auto {
        Some(value) => format!("{} · 自动 {}", pan_label(manual), pan_label(value)),
        None => pan_label(manual),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fader_caption_keeps_both_numbers() {
        let (manual, auto) = fader_captions(-6.0, Some(2.5));
        assert_eq!(manual, "-6.0 dB", "推子自己的位置照旧显示");
        assert_eq!(auto.as_deref(), Some("自动 +2.5 dB"));

        let (manual, auto) = fader_captions(MIN_GAIN_DB, Some(MIN_GAIN_DB));
        assert_eq!(manual, "-∞");
        assert_eq!(auto.as_deref(), Some("自动 -∞"));

        let (_, auto) = fader_captions(-6.0, None);
        assert_eq!(auto, None, "没有自动化时不多一行");
    }

    #[test]
    fn the_pan_caption_appends_the_played_value() {
        assert_eq!(pan_caption(0.0, None), pan_label(0.0));
        let caption = pan_caption(0.0, Some(-0.5));
        assert!(caption.contains("自动"), "实际 {caption}");
        assert!(caption.contains(&pan_label(-0.5)), "实际 {caption}");
    }
}
