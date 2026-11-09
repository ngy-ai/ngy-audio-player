//! 快捷键映射对话框：一行一个动作，输入框里写键位。
//!
//! 正文交给一个实体渲染：点「应用」后能就地重算冲突并标红，不必关框重开。
//! 导入 / 导出放菜单里（异步文件框），导入完下次打开对话框就是新值。

use std::collections::HashSet;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::super::view::PlayerView;
use super::save_keymap;
use super::table::{KeyAction, KeyMap, format_chords, parse_chords};

/// 对话框正文：输入框按 `KeyAction::ALL` 的顺序一一对应。
struct KeymapBody {
    view: WeakEntity<PlayerView>,
    rows: Vec<(KeyAction, Entity<InputState>)>,
    conflicts: HashSet<KeyAction>,
    message: String,
    failed: bool,
}

impl KeymapBody {
    fn new(
        view: WeakEntity<PlayerView>,
        map: &KeyMap,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let rows = Self::build_rows(map, window, cx);
        let conflicts = map.conflicted_actions();
        let message = conflict_summary(map);
        Self {
            view,
            rows,
            conflicts,
            message,
            failed: false,
        }
    }

    fn build_rows(
        map: &KeyMap,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<(KeyAction, Entity<InputState>)> {
        KeyAction::ALL
            .iter()
            .map(|action| {
                let text = format_chords(&map.chords_for(*action));
                let input = cx.new(|cx| InputState::new(window, cx).default_value(text));
                (*action, input)
            })
            .collect()
    }

    /// 把 17 行输入框读成一张表。每行都会覆盖掉同名动作的默认绑定，
    /// 所以从 `default()` 起步和从空表起步结果一致。
    fn collect(&self, cx: &App) -> Result<KeyMap, String> {
        let mut map = KeyMap::default();
        for (action, input) in &self.rows {
            let text = input.read(cx).value().to_string();
            let chords =
                parse_chords(&text).map_err(|reason| format!("{}：{reason}", action.label()))?;
            map.set_chords(*action, chords);
        }
        Ok(map)
    }

    /// 应用：冲突照样保存，只是标红；键位写坏了才拦住不让关框。
    /// 返回 `false` 表示对话框保持打开。
    fn apply(&mut self, cx: &mut Context<Self>) -> bool {
        let map = match self.collect(cx) {
            Ok(map) => map,
            Err(reason) => {
                self.message = reason;
                self.failed = true;
                cx.notify();
                return false;
            }
        };
        self.conflicts = map.conflicted_actions();
        self.message = conflict_summary(&map);
        self.failed = false;
        if let Some(view) = self.view.upgrade() {
            view.update(cx, |this, cx| this.apply_keymap(map, cx));
        }
        cx.notify();
        true
    }

    /// 恢复默认：输入框也一起重建，用户立刻看到默认键位。
    fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let map = KeyMap::default();
        self.rows = Self::build_rows(&map, window, cx);
        self.conflicts.clear();
        self.failed = false;
        self.message = "已恢复默认键位，点「应用」保存。".into();
        if let Some(view) = self.view.upgrade() {
            view.update(cx, |this, cx| this.apply_keymap(map, cx));
        }
        cx.notify();
    }
}

fn conflict_summary(map: &KeyMap) -> String {
    let conflicts = map.conflicts();
    if conflicts.is_empty() {
        return "没有键位冲突。".into();
    }
    let details = conflicts
        .iter()
        .map(|conflict| {
            let names = conflict
                .actions
                .iter()
                .map(|action| action.label())
                .collect::<Vec<_>>()
                .join(" / ");
            format!("{} 被 {names} 共用", conflict.chord.display())
        })
        .collect::<Vec<_>>()
        .join("；");
    format!(
        "{} 处冲突：{details}（仍然生效，排在表里的先命中）",
        conflicts.len()
    )
}

impl Render for KeymapBody {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let message_color = if self.failed || !self.conflicts.is_empty() {
            danger
        } else {
            muted
        };
        let conflicts = &self.conflicts;

        v_flex()
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child("多个键位用 | 分隔，留空 = 解绑。例：ctrl+shift+z | ctrl+y"),
            )
            .child(
                v_flex()
                    .max_h(px(340.0))
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(
                        v_flex()
                            .gap_1()
                            .children(self.rows.iter().map(|(action, input)| {
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        div()
                                            .w(px(170.0))
                                            .flex_shrink_0()
                                            .text_sm()
                                            .child(action.label()),
                                    )
                                    .child(div().flex_1().min_w_0().child(Input::new(input)))
                                    .when(conflicts.contains(action), |row| {
                                        row.child(div().text_xs().text_color(danger).child("冲突"))
                                    })
                            })),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(message_color)
                    .child(self.message.clone()),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("keymap-apply")
                            .with_variant(ButtonVariant::Primary)
                            .label("应用")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.apply(cx);
                            })),
                    )
                    .child(
                        Button::new("keymap-reset")
                            .outline()
                            .label("恢复默认")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.reset(window, cx);
                            })),
                    ),
            )
    }
}

impl PlayerView {
    /// 「编辑 → 快捷键映射…」。
    pub(in crate::ui::player_view) fn open_keymap_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.entity().downgrade();
        let body = cx.new(|cx| KeymapBody::new(view, &self.keymap, window, cx));
        window.open_alert_dialog(cx, move |alert, _, _| {
            alert
                .confirm()
                .close_button(true)
                .title("快捷键映射")
                .description("改完点「应用」立即生效，不用重启；冲突会标红但不阻止保存。")
                .ok_text("应用并关闭")
                .cancel_text("取消")
                .child(body.clone())
                .on_ok({
                    let body = body.clone();
                    move |_, _, cx| body.update(cx, |body, cx| body.apply(cx))
                })
        });
    }

    /// 整张表替换：改键、恢复默认、导入 JSON 都走这里。
    pub(in crate::ui::player_view) fn apply_keymap(&mut self, map: KeyMap, cx: &mut Context<Self>) {
        self.keymap = map;
        save_keymap(&self.keymap);
        self.edit_notice("快捷键已更新，立即生效", cx);
    }

    pub(in crate::ui::player_view) fn reset_keymap(&mut self, cx: &mut Context<Self>) {
        self.apply_keymap(KeyMap::default(), cx);
        self.edit_notice("已恢复默认快捷键", cx);
    }

    /// 导出成 JSON，方便换机器。原生文件框阻塞，必须在后台线程上弹。
    pub(in crate::ui::player_view) fn export_keymap_json(&mut self, cx: &mut Context<Self>) {
        let json = match self.keymap.to_json() {
            Ok(json) => json,
            Err(reason) => {
                self.edit_notice(reason, cx);
                return;
            }
        };
        let task = cx.background_executor().spawn(async move {
            let path = rfd::FileDialog::new()
                .set_file_name("keymap.json")
                .add_filter("JSON 键位表", &["json"])
                .save_file()?;
            std::fs::write(&path, json).ok().map(|_| path)
        });
        cx.spawn(async move |this, cx| {
            let exported = task.await;
            let _ = this.update(cx, |this, cx| match exported {
                Some(path) => this.edit_notice(format!("已导出键位表：{}", path.display()), cx),
                None => this.edit_notice("导出键位表失败或已取消", cx),
            });
        })
        .detach();
    }

    /// 导入 JSON：从默认表起步覆盖，没写进文件的动作保持默认。
    pub(in crate::ui::player_view) fn import_keymap_json(&mut self, cx: &mut Context<Self>) {
        let task = cx.background_executor().spawn(async move {
            let path = rfd::FileDialog::new()
                .add_filter("JSON 键位表", &["json"])
                .pick_file()?;
            std::fs::read_to_string(path).ok()
        });
        cx.spawn(async move |this, cx| {
            let loaded = task.await;
            let _ = this.update(cx, |this, cx| match loaded {
                Some(text) => match KeyMap::from_json(&text) {
                    Ok(map) => this.apply_keymap(map, cx),
                    Err(reason) => this.edit_notice(reason, cx),
                },
                None => this.edit_notice("导入键位表失败或已取消", cx),
            });
        })
        .detach();
    }
}
