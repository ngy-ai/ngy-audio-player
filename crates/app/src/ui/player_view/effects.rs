//! 音频效果面板：10 段 EQ、压缩 / 限幅、噪声门、单声道下混。
//!
//! 面板只写参数，处理全在内核的 `dsp` 模块里（音频回调内完成）。
//! 参数改动立刻生效：写的是原子量，不需要暂停或重新加载。

use gpui_kit::component::slider::{Slider, SliderEvent, SliderState, SliderValue};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::*;

use ngy_audio_engine::Player;
use ngy_audio_engine::dsp::{EQ_BANDS, EQ_FREQUENCIES, EQ_RANGE_DB, FxSettings};

use super::settings::{read_settings, write_settings};
use super::view::PlayerView;

pub(super) struct EffectsPanel {
    view: WeakEntity<PlayerView>,
    eq: Vec<Entity<SliderState>>,
    comp_threshold: Entity<SliderState>,
    comp_ratio: Entity<SliderState>,
    comp_makeup: Entity<SliderState>,
    gate_threshold: Entity<SliderState>,
    gate_range: Entity<SliderState>,
    /// 开关状态在面板里存一份：渲染时直接读，不用回引擎查。
    enabled: bool,
    mono: bool,
    compressor: bool,
    gate: bool,
    limiter: bool,
}

impl EffectsPanel {
    fn new(view: WeakEntity<PlayerView>, settings: FxSettings, cx: &mut Context<Self>) -> Self {
        let mut eq = Vec::with_capacity(EQ_BANDS);
        for band in 0..EQ_BANDS {
            let gain = settings.eq[band];
            eq.push(slider(
                cx,
                &view,
                -EQ_RANGE_DB,
                EQ_RANGE_DB,
                0.1,
                gain,
                move |player, value| player.fx().set_eq_gain(band, value),
            ));
        }

        let compressor = settings.compressor;
        let gate = settings.gate;
        let comp_threshold = slider(
            cx,
            &view,
            -60.0,
            0.0,
            0.5,
            compressor.threshold_db,
            |player, value| player.fx().set_compressor_threshold(value),
        );
        let comp_ratio = slider(
            cx,
            &view,
            1.0,
            20.0,
            0.1,
            compressor.ratio,
            |player, value| player.fx().set_compressor_ratio(value),
        );
        let comp_makeup = slider(
            cx,
            &view,
            0.0,
            24.0,
            0.5,
            compressor.makeup_db,
            |player, value| player.fx().set_compressor_makeup(value),
        );
        let gate_threshold = slider(
            cx,
            &view,
            -80.0,
            0.0,
            1.0,
            gate.threshold_db,
            |player, value| player.fx().set_gate_threshold(value),
        );
        let gate_range = slider(cx, &view, 0.0, 60.0, 1.0, gate.range_db, |player, value| {
            player.fx().set_gate_range(value)
        });

        Self {
            view,
            eq,
            comp_threshold,
            comp_ratio,
            comp_makeup,
            gate_threshold,
            gate_range,
            enabled: settings.enabled,
            mono: settings.mono,
            compressor: compressor.enabled,
            gate: gate.enabled,
            limiter: compressor.limiter,
        }
    }

    /// 把一个开关的变化写回引擎。
    fn with_player(&self, cx: &mut Context<Self>, apply: impl FnOnce(&Player)) {
        let Some(view) = self.view.upgrade() else {
            return;
        };
        view.update(cx, |view, _| {
            if let Some(player) = &view.player {
                apply(player);
            }
        });
    }

    fn slider_value(state: &Entity<SliderState>, cx: &App) -> f32 {
        match state.read(cx).value() {
            SliderValue::Single(value) => value,
            SliderValue::Range(start, _) => start,
        }
    }

    /// 一个开关 + 标签。`set` 改面板里的本地状态，`apply` 写引擎：
    /// 少了前者，界面会停在旧位置上；少了后者，声音不会变。
    fn switch_row(
        &self,
        cx: &mut Context<Self>,
        id: &'static str,
        label: &'static str,
        checked: bool,
        set: fn(&mut Self, bool),
        apply: fn(&Player, bool),
    ) -> AnyElement {
        h_flex()
            .gap_2()
            .items_center()
            .child(div().text_sm().child(label))
            .child(
                Switch::new(id)
                    .checked(checked)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let next = !checked;
                        set(this, next);
                        this.with_player(cx, |player| {
                            apply(player, next);
                            save_fx(player);
                        });
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    /// 一行「频率 / 滑块 / 当前增益」。
    fn eq_row(&self, band: usize, cx: &App) -> AnyElement {
        let gain = Self::slider_value(&self.eq[band], cx);
        h_flex()
            .gap_2()
            .items_center()
            .child(
                div()
                    .w(px(52.0))
                    .text_xs()
                    .child(frequency_label(EQ_FREQUENCIES[band])),
            )
            .child(div().flex_1().child(Slider::new(&self.eq[band])))
            .child(
                div()
                    .w(px(52.0))
                    .text_xs()
                    .text_right()
                    .child(format!("{gain:+.1} dB")),
            )
            .into_any_element()
    }

    fn value_row(
        &self,
        label: &'static str,
        state: &Entity<SliderState>,
        unit: &'static str,
        cx: &App,
    ) -> AnyElement {
        let value = Self::slider_value(state, cx);
        h_flex()
            .gap_2()
            .items_center()
            .child(div().w(px(72.0)).text_xs().child(label))
            .child(div().flex_1().child(Slider::new(state)))
            .child(
                div()
                    .w(px(58.0))
                    .text_xs()
                    .text_right()
                    .child(format!("{value:.1} {unit}")),
            )
            .into_any_element()
    }
}

/// 启动时把上次的效果参数装回引擎。
///
/// 参数存在设置文件里而不是单独文件：这些东西和「重放增益」「变速」一样，
/// 属于播放器的持久偏好，用户不该在两个地方各调一次。
pub(super) fn restore_fx(player: &Player) {
    let entries = read_settings();
    let value = |key: &str| {
        entries
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    };
    let flag = |key: &str| value(key).map(|text| text != "0");
    let number = |key: &str| value(key).and_then(|text| text.parse::<f32>().ok());

    if let Some(on) = flag("fx.enabled") {
        player.fx().set_enabled(on);
    }
    if let Some(on) = flag("fx.mono") {
        player.fx().set_mono(on);
    }
    if let Some(gains) = value("fx.eq") {
        let gains = gains
            .split(',')
            .filter_map(|gain| gain.parse().ok())
            .take(EQ_BANDS);
        for (band, gain) in gains.enumerate() {
            player.fx().set_eq_gain(band, gain);
        }
    }
    if let Some(on) = flag("fx.comp.enabled") {
        player.fx().set_compressor_enabled(on);
    }
    if let Some(db) = number("fx.comp.threshold") {
        player.fx().set_compressor_threshold(db);
    }
    if let Some(ratio) = number("fx.comp.ratio") {
        player.fx().set_compressor_ratio(ratio);
    }
    if let Some(db) = number("fx.comp.makeup") {
        player.fx().set_compressor_makeup(db);
    }
    if let Some(on) = flag("fx.comp.limiter") {
        player.fx().set_limiter(on);
    }
    if let Some(on) = flag("fx.gate.enabled") {
        player.fx().set_gate_enabled(on);
    }
    if let Some(db) = number("fx.gate.threshold") {
        player.fx().set_gate_threshold(db);
    }
    if let Some(db) = number("fx.gate.range") {
        player.fx().set_gate_range(db);
    }
}

/// 把当前效果参数写进设置文件。拖动推子时只在松手那一下写盘。
pub(super) fn save_fx(player: &Player) {
    let settings = player.fx().settings();
    let eq = settings
        .eq
        .iter()
        .map(|gain| format!("{gain:.2}"))
        .collect::<Vec<_>>()
        .join(",");
    let entries = vec![
        ("fx.enabled".to_string(), flag(settings.enabled)),
        ("fx.mono".to_string(), flag(settings.mono)),
        ("fx.eq".to_string(), eq),
        (
            "fx.comp.enabled".to_string(),
            flag(settings.compressor.enabled),
        ),
        (
            "fx.comp.threshold".to_string(),
            format!("{:.1}", settings.compressor.threshold_db),
        ),
        (
            "fx.comp.ratio".to_string(),
            format!("{:.2}", settings.compressor.ratio),
        ),
        (
            "fx.comp.makeup".to_string(),
            format!("{:.1}", settings.compressor.makeup_db),
        ),
        (
            "fx.comp.limiter".to_string(),
            flag(settings.compressor.limiter),
        ),
        ("fx.gate.enabled".to_string(), flag(settings.gate.enabled)),
        (
            "fx.gate.threshold".to_string(),
            format!("{:.1}", settings.gate.threshold_db),
        ),
        (
            "fx.gate.range".to_string(),
            format!("{:.1}", settings.gate.range_db),
        ),
    ];
    write_settings(&entries);
}

fn flag(value: bool) -> String {
    if value { "1" } else { "0" }.to_string()
}

/// 界面上的频点标注：1 kHz 以上用 kHz，省地方。
fn frequency_label(frequency: f32) -> String {
    if frequency >= 1_000.0 {
        format!("{:.0}k", frequency / 1_000.0)
    } else {
        format!("{frequency:.0}")
    }
}

/// 造一个滑块并订阅：拖动时把值直接写进引擎。
fn slider(
    cx: &mut Context<EffectsPanel>,
    view: &WeakEntity<PlayerView>,
    min: f32,
    max: f32,
    step: f32,
    value: f32,
    apply: impl Fn(&Player, f32) + 'static,
) -> Entity<SliderState> {
    let state = cx.new(|_| {
        SliderState::new()
            .min(min)
            .max(max)
            .step(step)
            .default_value(value)
    });
    let view = view.clone();
    cx.subscribe(&state, move |_, _, event: &SliderEvent, cx| {
        let value = match event {
            SliderEvent::Change(value) | SliderEvent::Release(value) => {
                EffectsPanel::slider_value_of(value)
            }
        };
        let Some(value) = value else { return };
        // 拖动时只改引擎；松手才写盘，避免一次拖动写几百遍设置文件。
        let released = matches!(event, SliderEvent::Release(_));
        let Some(view) = view.upgrade() else { return };
        view.update(cx, |view, _| {
            if let Some(player) = &view.player {
                apply(player, value);
                if released {
                    save_fx(player);
                }
            }
        });
        cx.notify();
    })
    .detach();
    state
}

impl EffectsPanel {
    /// 订阅回调拿到的只有 `&SliderValue`，单独抽出来给闭包用。
    fn slider_value_of(value: &SliderValue) -> Option<f32> {
        match value {
            SliderValue::Single(value) => Some(*value),
            SliderValue::Range(start, _) => Some(*start),
        }
    }
}

impl Render for EffectsPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let border = theme.border;

        let toggles = h_flex()
            .gap_5()
            .items_center()
            .child(self.switch_row(
                cx,
                "fx-enabled",
                "启用效果",
                self.enabled,
                |this, on| this.enabled = on,
                |player, on| player.fx().set_enabled(on),
            ))
            .child(self.switch_row(
                cx,
                "fx-mono",
                "单声道下混",
                self.mono,
                |this, on| this.mono = on,
                |player, on| player.fx().set_mono(on),
            ));

        // 10 段分两列摆：一列 10 行会把对话框撑出屏幕。
        let mut columns = h_flex().gap_4();
        for column in 0..2 {
            let mut rows = v_flex().gap_1();
            for index in 0..EQ_BANDS / 2 {
                rows = rows.child(self.eq_row(column * (EQ_BANDS / 2) + index, cx));
            }
            columns = columns.child(v_flex().flex_1().gap_1().child(rows));
        }

        v_flex()
            .w_full()
            .gap_4()
            .child(toggles)
            .child(
                v_flex()
                    .gap_1()
                    .child(div().text_xs().text_color(muted).child("均衡（EQ）"))
                    .child(columns),
            )
            .child(
                v_flex()
                    .gap_1()
                    .pt_2()
                    .border_t_1()
                    .border_color(border)
                    .child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .child(div().text_xs().text_color(muted).child("压缩器"))
                            .child(self.switch_row(
                                cx,
                                "fx-compressor",
                                "启用",
                                self.compressor,
                                |this, on| this.compressor = on,
                                |player, on| player.fx().set_compressor_enabled(on),
                            ))
                            .child(self.switch_row(
                                cx,
                                "fx-limiter",
                                "限幅",
                                self.limiter,
                                |this, on| this.limiter = on,
                                |player, on| player.fx().set_limiter(on),
                            )),
                    )
                    .child(self.value_row("起控 -dB", &self.comp_threshold, "dB", cx))
                    .child(self.value_row("压缩比", &self.comp_ratio, ":1", cx))
                    .child(self.value_row("补偿增益", &self.comp_makeup, "dB", cx)),
            )
            .child(
                v_flex()
                    .gap_1()
                    .pt_2()
                    .border_t_1()
                    .border_color(border)
                    .child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .child(div().text_xs().text_color(muted).child("噪声门"))
                            .child(self.switch_row(
                                cx,
                                "fx-gate",
                                "启用",
                                self.gate,
                                |this, on| this.gate = on,
                                |player, on| player.fx().set_gate_enabled(on),
                            )),
                    )
                    .child(self.value_row("门限", &self.gate_threshold, "dB", cx))
                    .child(self.value_row("衰减量", &self.gate_range, "dB", cx)),
            )
    }
}

impl PlayerView {
    /// 「播放 → 音频效果…」。
    pub(super) fn open_effects_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = self
            .player
            .as_ref()
            .map(|player| player.fx().settings())
            .unwrap_or_default();
        let view = cx.entity().downgrade();
        let panel = cx.new(|cx| EffectsPanel::new(view, settings, cx));
        window.open_alert_dialog(cx, move |alert, _, _| {
            alert
                .close_button(true)
                .title("音频效果")
                .ok_text("关闭")
                .child(panel.clone())
        });
    }
}
