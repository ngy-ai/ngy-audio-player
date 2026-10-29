//! 界面上的「默认播放器」入口：三态共用同一个确认层，只是文案与动作不同。
//!
//! 真正的注册表操作在 `crate::shell`，这里只管问用户、显示结果、更新状态。

use std::time::Instant;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::shell;

use super::settings::write_setting;
use super::view::PlayerView;

/// 确认层正文里会变的那部分：状态文案、两条系统级操作和上一次的结果。
///
/// 对话框正文由库在窗口层重建，闭包里改个字符串不会重画；结果要留在当前窗口里，
/// 这一块就得自己是一个能 `notify` 的实体。
struct DefaultPlayerBody {
    view: gpui::WeakEntity<PlayerView>,
    status: shell::Status,
    /// 上一次「直接设为默认」的结果；`true` 表示失败。
    result: Option<(String, bool)>,
}

impl DefaultPlayerBody {
    fn new(view: gpui::WeakEntity<PlayerView>, status: shell::Status) -> Self {
        Self {
            view,
            status,
            result: None,
        }
    }

    /// 不等系统设置，直接写一遍；结果留在原处，用户不用再去主窗口找提示条。
    fn force_defaults(&mut self, cx: &mut Context<Self>) {
        let total = shell::extensions().len();
        self.result = Some(match shell::force_defaults() {
            // `applied` 是「系统解析后确实归了声波」的数量，不是「写了几个值」：
            // 系统不认的记录会被静默忽略，按写入数报成功等于骗自己。
            Ok(report) if report.failures.is_empty() => (
                format!("已把 {total} 种格式直接设为默认，系统已全部接受"),
                false,
            ),
            Ok(report) => {
                // 失败原因里最常见的一条就是「系统没有采用这条记录」；它和前半句重复，
                // 只留扩展名，报错原因不是这条时才原样带上。
                let first = report.failures.first().map(String::as_str).unwrap_or("-");
                let first = first
                    .strip_suffix("：系统没有采用这条记录")
                    .unwrap_or(first);
                (
                    format!(
                        "已生效 {} / {total} 种；{} 种系统没有采用（{first}），这些请用「去系统设置」",
                        report.applied,
                        report.failures.len(),
                    ),
                    false,
                )
            }
            Err(error) => (format!("直接设为默认失败：{error:#}"), true),
        });
        self.sync_status(cx);
    }

    /// 撤销登记：把声波从「打开方式」和默认应用页里撤掉，已设为默认的退回询问。
    fn unregister(&mut self, cx: &mut Context<Self>) {
        let was_registered = matches!(self.status, shell::Status::Registered { .. });
        self.result = Some(match shell::unregister() {
            Ok(()) if was_registered => (
                "已移除文件关联，声波不再出现在「打开方式」里".to_string(),
                false,
            ),
            Ok(()) => ("本来就没有登记过文件关联".to_string(), false),
            Err(error) => (format!("取消登记失败：{error:#}"), true),
        });
        self.sync_status(cx);
    }

    /// 系统状态刚被改过：自己跟上，主视图（菜单里的状态）也跟上。
    fn sync_status(&mut self, cx: &mut Context<Self>) {
        self.status = shell::status();
        if let Some(view) = self.view.upgrade() {
            view.update(cx, |view, cx| {
                view.shell_status = self.status;
                cx.notify();
            });
        }
        cx.notify();
    }

    /// 正文跟着状态走：刚写完默认程序，上面那行统计不该还是旧数字。
    fn description(&self) -> String {
        let total = shell::extensions().len();
        match self.status {
            shell::Status::Registered { defaults, .. } => format!(
                "声波已在系统里登记 {total} 种音频格式，其中 {defaults} 种已经交给声波打开。\n\n\
                 Windows 不允许程序自己改默认程序：点「去系统设置」会打开声波那一页，\
                 在那里把这些格式设成用声波打开（新版 Windows 顶部有「设置默认值」，一次覆盖全部）。\n\
                 「取消登记」会把声波从「打开方式」里移除，已设为默认的类型会退回询问。"
            ),
            _ => format!(
                "接下来会把 {total} 种音频格式登记到系统（只写当前用户，不需要管理员权限）。\n\n\
                 然后会打开 Windows 的「默认应用」页 —— 还要在那里把它们设成用声波打开，\
                 系统不允许程序代劳（新版 Windows 顶部有「设置默认值」，一次覆盖全部）。"
            ),
        }
    }

    /// 按钮那一行上方的说明：已登记时一行里有两个动作，得都说清楚。
    fn hint(&self) -> &'static str {
        if matches!(self.status, shell::Status::Registered { .. }) {
            "高级：下面两个动作都跳过系统设置，直接改系统里的文件关联。\
             「直接设为默认」会绕过 Windows 的默认程序保护，系统大版本更新后可能失效。"
        } else {
            "高级：跳过系统设置，登记的同时直接把全部格式写成默认。\
             这会绕过 Windows 的默认程序保护，系统大版本更新后可能失效。"
        }
    }

    /// 上一次动作的结果条：成功用主色、失败用警示色，和主窗口的提示条一致。
    fn result_row(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let (text, failed) = self.result.as_ref()?;
        let color = if *failed {
            cx.theme().danger
        } else {
            cx.theme().primary
        };
        let icon = if *failed {
            IconName::TriangleAlert
        } else {
            IconName::Info
        };
        Some(
            h_flex()
                .items_start()
                .gap_2()
                .px_2()
                .py_1()
                .rounded_md()
                .bg(color.opacity(0.08))
                .child(
                    Icon::new(icon)
                        .size(px(14.0))
                        .flex_shrink_0()
                        .text_color(color),
                )
                // 失败时那句会连着第一个没生效的扩展名，必须能折行，否则撑破对话框。
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .text_color(color)
                        .child(text.clone()),
                ),
        )
    }
}

impl Render for DefaultPlayerBody {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        // 两个「不走系统设置」的快捷方式放一行：一个直接写默认，一个撤销登记。
        // 没登记过就没有可撤销的东西，只留前者。
        let registered = matches!(self.status, shell::Status::Registered { .. });
        v_flex()
            .gap_3()
            .child(div().text_sm().text_color(muted).child(self.description()))
            .child(
                v_flex()
                    .gap_2()
                    .child(div().text_xs().text_color(muted).child(self.hint()))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("force-default-player")
                                    .outline()
                                    .small()
                                    .icon(IconName::CircleCheck)
                                    .label("直接设为默认")
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.force_defaults(cx)),
                                    ),
                            )
                            .when(registered, |row| {
                                row.child(
                                    Button::new("unregister-default-player")
                                        .outline()
                                        .small()
                                        .with_variant(ButtonVariant::Danger)
                                        .label("取消登记")
                                        .on_click(
                                            cx.listener(|this, _, _, cx| this.unregister(cx)),
                                        ),
                                )
                            }),
                    ),
            )
            .children(self.result_row(cx))
    }
}

impl PlayerView {
    /// 顶栏的默认播放器入口。
    pub(super) fn open_default_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity().downgrade();
        // 正文会变（结果、统计），交给实体渲染；对话框闭包只负责把它挂上去。
        let body = cx.new(|_| DefaultPlayerBody::new(view.clone(), self.shell_status));
        match self.shell_status {
            shell::Status::Registered { .. } => {
                window.open_alert_dialog(cx, move |alert, _, _| {
                    alert
                        .confirm()
                        .close_button(true)
                        .title("默认播放器")
                        .ok_text("去系统设置")
                        .cancel_text("取消")
                        .on_ok({
                            let view = view.clone();
                            move |_, _, cx| {
                                if let Some(view) = view.upgrade() {
                                    view.update(cx, |this, cx| this.reopen_settings(cx));
                                }
                                true
                            }
                        })
                        .child(body.clone())
                });
            }
            _ => {
                window.open_alert_dialog(cx, move |alert, _, _| {
                    alert
                        .confirm()
                        .close_button(true)
                        .title("设为默认播放器")
                        .ok_text("登记并前往设置")
                        .cancel_text("取消")
                        .on_ok({
                            let view = view.clone();
                            move |_, _, cx| {
                                if let Some(view) = view.upgrade() {
                                    view.update(cx, |this, cx| this.apply_register(cx));
                                }
                                true
                            }
                        })
                        .child(body.clone())
                });
            }
        }
    }

    fn apply_register(&mut self, cx: &mut Context<Self>) {
        let count = shell::extensions().len();
        match shell::register() {
            Ok(()) => {
                self.shell_status = shell::status();
                let text = match shell::open_settings() {
                    Ok(()) => format!("已登记 {count} 种格式，请在系统设置里把它们设成用声波打开"),
                    Err(error) => format!("已登记 {count} 种格式，但打开系统设置失败：{error:#}"),
                };
                self.notice = Some((text, Instant::now()));
            }
            Err(error) => {
                self.notice = Some((format!("登记失败：{error:#}"), Instant::now()));
            }
        }
        cx.notify();
    }

    fn apply_unregister(&mut self, cx: &mut Context<Self>) {
        let was_registered = matches!(self.shell_status, shell::Status::Registered { .. });
        match shell::unregister() {
            Ok(()) => {
                self.shell_status = shell::status();
                let text = if was_registered {
                    "已移除文件关联，声波不再出现在「打开方式」里"
                } else {
                    "本来就没有登记过文件关联"
                };
                self.notice = Some((text.into(), Instant::now()));
            }
            Err(error) => {
                self.notice = Some((format!("取消登记失败：{error:#}"), Instant::now()));
            }
        }
        cx.notify();
    }

    /// 「移除本程序的文件关联」：系统级副作用，先确认再动手。
    pub(super) fn confirm_unregister(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            alert
                .confirm()
                .close_button(true)
                .title("移除文件关联")
                .description(
                    "会把声波从系统的「打开方式」里移除，已设为默认的类型会退回「询问用什么程序打开」。\
                     下次还能重新登记。",
                )
                .ok_text("移除")
                .ok_variant(ButtonVariant::Danger)
                .cancel_text("取消")
                .on_ok({
                    let view = view.clone();
                    move |_, _, cx| {
                        if let Some(view) = view.upgrade() {
                            view.update(cx, |this, cx| this.apply_unregister(cx));
                        }
                        true
                    }
                })
        });
    }

    pub(super) fn toggle_auto_maintain(&mut self, cx: &mut Context<Self>) {
        self.auto_maintain = !self.auto_maintain;
        write_setting("auto-maintain", if self.auto_maintain { "1" } else { "0" });
        cx.notify();
    }

    pub(super) fn reopen_settings(&mut self, cx: &mut Context<Self>) {
        if let Err(error) = shell::open_settings() {
            self.notice = Some((format!("打开系统设置失败：{error:#}"), Instant::now()));
        }
        self.shell_status = shell::status();
        cx.notify();
    }
}
