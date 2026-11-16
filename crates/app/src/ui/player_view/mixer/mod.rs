//! 混音器面板：把整条信号链摊成一排通道条。
//!
//! 一条通道条从上到下是：输入 / 路由 → 插入槽 → 发送 → 推子 → 声像 →
//! 表头（M / S）→ 输出目标，与信号实际的流向一致。总线轨与音频轨共用同一套
//! 控件，只在底色和角标上区分，不做两套界面。
//!
//! 连续量的分工沿用引擎那一侧：拖动只写参数快照，混音线程下一块就跟上，
//! 既不重建混音器也不排自动保存；松手才把最终值落进工程并发一次 `SetProject`。
//! 结构变化（增删 / 重排效果槽、改路由、增删发送）一律整份工程下发。
//!
//! 自动化在回放时，控件**不**跟着曲线动（拖动它仍然是手动编辑）：真正在走的
//! 那个值由混音线程回读上来，显示在推子下面或参数数值右侧的一行小字里，
//! 见 `auto_values`。

mod actions;
mod auto_values;
mod bus;
mod meter;
mod monitor;
mod param_field;
mod params;
mod plugin_params;
mod routing;
mod strip;

pub(super) use meter::MeterDisplay;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::slider::{SliderEvent, SliderState, SliderValue};
use gpui_kit::component::*;
use gpui_kit::*;

use ngy_daw::project::{MASTER_OWNER, MAX_GAIN_DB, MIN_GAIN_DB};

use super::view::PlayerView;

/// 一条通道条的宽度。比时间线的轨道头窄一截：混音器要一屏看到尽量多的轨。
pub(super) const STRIP_WIDTH: f32 = 112.0;
/// 通道条之间的间距。
pub(super) const STRIP_GAP: f32 = 6.0;
/// 插入槽 / 发送行的行高。
pub(super) const ROW_HEIGHT: f32 = 17.0;
/// 竖直推子的高度。
pub(super) const FADER_HEIGHT: f32 = 72.0;
/// 同一个列表里两行之间的间距。比通道条之间的间距紧一档。
pub(super) const ROW_GAP: f32 = 2.0;
/// 面板高度。固定成这个值：再矮放不下推子加三四个插入槽，再高就把时间线挤没了。
const MIXER_HEIGHT: f32 = 380.0;
/// 主总线在拖动状态里的键。轨道 id 从 1 起发号，0 空着。
const MASTER_SLOT: u64 = 0;

/// 混音器里一个可编辑的对象：普通轨道，或固定存在的主总线。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SlotOwner {
    Track(u64),
    Master,
}

impl SlotOwner {
    /// 界面上用来做元素 id 的键。主总线独占 0，撞不到真实轨道。
    fn key(self) -> u64 {
        match self {
            Self::Track(id) => id,
            Self::Master => MASTER_SLOT,
        }
    }

    /// 参数定位里的 owner id。主总线用哨兵，自动化曲线与参数快照都认它。
    pub(in crate::ui::player_view) fn owner_id(self) -> u64 {
        match self {
            Self::Track(id) => id,
            Self::Master => MASTER_OWNER,
        }
    }
}

/// 混音器里一条通道的推子 / 声像控件。
///
/// 和轨道头的 `TrackSliders` 分开建：两处同时可见，共用一个 `Entity` 会让
/// 滑块的悬停 / 拖动状态互相干扰，滚动时也会抢同一个元素 id。
pub(super) struct MixerSliders {
    pub(super) gain: Entity<SliderState>,
    pub(super) pan: Entity<SliderState>,
}

/// 正在拖的混音器控件属于哪个参数。只用于「一次拖动压一步撤销」。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MixerParam {
    Gain,
    Pan,
}

pub(super) fn slider_number(value: &SliderValue) -> Option<f32> {
    match value {
        SliderValue::Single(value) => Some(*value),
        // 范围滑块用不上，直接忽略。
        SliderValue::Range(_, _) => None,
    }
}

fn event_value(event: &SliderEvent) -> Option<f32> {
    match event {
        SliderEvent::Change(value) | SliderEvent::Release(value) => slider_number(value),
    }
}

/// 通道条上的菜单项：直接在本视图上执行动作，不经过 `MenuAction`。
///
/// 这些动作都带轨道 / 槽的 id，塞进 `MenuAction` 只会把那个「全局动作」枚举
/// 撑成一张表，而它们本来就只有混音器里用得到。
pub(super) fn mixer_menu_item(
    view: &WeakEntity<PlayerView>,
    label: impl Into<SharedString>,
    checked: bool,
    action: impl Fn(&mut PlayerView, &mut Window, &mut Context<PlayerView>) + 'static,
) -> PopupMenuItem {
    let view = view.clone();
    PopupMenuItem::new(label)
        .checked(checked)
        .on_click(move |_, window, cx| {
            if let Some(view) = view.upgrade() {
                view.update(cx, |this, cx| action(this, window, cx));
            }
        })
}

/// 值真的变了才写，免得每次重绘都触发一次滑块通知。
fn push_slider_value(
    state: &Entity<SliderState>,
    value: f32,
    window: &mut Window,
    cx: &mut Context<PlayerView>,
) {
    if slider_number(&state.read(cx).value()) == Some(value) {
        return;
    }
    state.update(cx, |state, cx| state.set_value(value, window, cx));
}

/// 造一条通道的推子与声像，并把拖动语义装好。
fn create_mixer_sliders(
    track_id: u64,
    gain_db: f32,
    pan: f32,
    window: &mut Window,
    cx: &mut Context<PlayerView>,
) -> MixerSliders {
    let gain = cx.new(|_| {
        SliderState::new()
            .min(MIN_GAIN_DB)
            .max(MAX_GAIN_DB)
            .step(0.5)
            .default_value(gain_db)
    });
    // 声像的步进比增益细：中间那一段最容易听出偏差。
    let pan_state = cx.new(|_| {
        SliderState::new()
            .min(-1.0)
            .max(1.0)
            .step(0.01)
            .default_value(pan)
    });

    cx.subscribe_in(
        &gain,
        window,
        move |this, _, event: &SliderEvent, window, cx| {
            let released = matches!(event, SliderEvent::Release(_));
            let Some(value) = event_value(event) else {
                return;
            };
            this.apply_mixer_param(track_id, MixerParam::Gain, value, released, window, cx);
        },
    )
    .detach();

    cx.subscribe_in(
        &pan_state,
        window,
        move |this, _, event: &SliderEvent, window, cx| {
            let released = matches!(event, SliderEvent::Release(_));
            let Some(value) = event_value(event) else {
                return;
            };
            this.apply_mixer_param(track_id, MixerParam::Pan, value, released, window, cx);
        },
    )
    .detach();

    MixerSliders {
        gain,
        pan: pan_state,
    }
}

impl PlayerView {
    /// 面板本体：标题栏 + 一排可横向滚动的通道条 + 右侧固定的主总线。
    pub(super) fn render_mixer(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let border = theme.border;
        let background = theme.background;
        let muted_foreground = theme.muted_foreground;

        let mut strips = h_flex().items_start().gap(px(STRIP_GAP));
        for track in &self.project.tracks {
            strips = strips.child(self.render_mixer_strip(track, cx));
        }
        if self.project.tracks.is_empty() {
            strips = strips.child(
                div()
                    .w(px(STRIP_WIDTH * 2.0))
                    .px_2()
                    .py_3()
                    .text_xs()
                    .text_color(muted_foreground)
                    .child("还没有轨道：先在时间线上添加轨道，或加一条总线。"),
            );
        }
        // 宽度按条数算死：条数多了就横向滚动，不做多页。
        let width = self.project.tracks.len().max(1) as f32 * (STRIP_WIDTH + STRIP_GAP);

        let bus_count = self
            .project
            .tracks
            .iter()
            .filter(|track| track.is_bus())
            .count();

        v_flex()
            .id("daw-mixer")
            .test_support()
            .flex_none()
            .h(px(MIXER_HEIGHT))
            .w_full()
            .border_t_1()
            .border_color(border)
            .bg(background)
            .child(self.render_mixer_header(bus_count, cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_start()
                    .child(
                        div()
                            .id("daw-mixer-scroll")
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .overflow_x_scroll()
                            .track_scroll(&self.mixer_scroll)
                            .child(strips.w(px(width)).flex_none().h_full()),
                    )
                    // 主总线固定在右侧，不跟着通道条横向滚动。
                    .child(
                        v_flex()
                            .flex_none()
                            .h_full()
                            .pl(px(STRIP_GAP))
                            .border_l_1()
                            .border_color(border)
                            .child(self.render_master_strip(cx)),
                    ),
            )
            .into_any_element()
    }

    fn render_mixer_header(&self, bus_count: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        h_flex()
            .h(px(30.0))
            .px_2()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(theme.border)
            .child(div().text_sm().child("混音器"))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!(
                        "{} 轨 · {bus_count} 总线",
                        self.project.tracks.len()
                    )),
            )
            .child(div().flex_1())
            .child(self.render_mixer_monitor(cx))
            .child(
                // 表接推子前还是后：推子前看素材，推子后看真正送出去的电平。
                Button::new("daw-mixer-meter-tap")
                    .small()
                    .compact()
                    .ghost()
                    .label(if self.mixer_meter.pre_fader() {
                        "表：推子前"
                    } else {
                        "表：推子后"
                    })
                    .tooltip("电平表接推子前还是推子后；点通道条上的红点清零削波")
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_mixer_meter_tap(cx))),
            )
            .child(
                Button::new("daw-mixer-add-bus")
                    .small()
                    .compact()
                    .ghost()
                    .label("＋总线")
                    .tooltip("加一条总线轨，用来编组或做辅助效果")
                    .on_click(cx.listener(|this, _, window, cx| this.add_mixer_bus(window, cx))),
            )
            .child(
                Button::new("daw-mixer-close")
                    .small()
                    .compact()
                    .ghost()
                    .label("关闭")
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_mixer(window, cx))),
            )
            .into_any_element()
    }
}
