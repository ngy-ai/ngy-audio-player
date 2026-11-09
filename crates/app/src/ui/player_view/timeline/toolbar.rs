//! 时间线工具条：播放、定位、工程存盘与缩放。

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use ngy_daw::time::frames_to_seconds;

use super::super::menu::{MenuAction, menu_item};
use super::super::view::PlayerView;

impl PlayerView {
    pub(super) fn render_timeline_toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted_foreground = theme.muted_foreground;
        let border = theme.border;

        let playing = self.daw.as_ref().is_some_and(|engine| engine.is_playing());
        let rate = self.project.sample_rate;
        let length = frames_to_seconds(self.project.length(), rate);

        h_flex()
            .h(px(52.0))
            .px_3()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(border)
            .child(
                Button::new("daw-play")
                    .primary()
                    .label(if playing { "暂停" } else { "播放" })
                    .on_click(cx.listener(|this, _, _, cx| this.daw_toggle(cx))),
            )
            .child(
                Button::new("daw-record")
                    .ghost()
                    .label(if self.record_track.is_some() {
                        "停止录音"
                    } else {
                        "录音"
                    })
                    .tooltip(if self.punch_enabled {
                        "录进区间：进区间前不写盘，到区间末尾自动收尾并登记成片段"
                    } else {
                        "录到一条新轨：从播放头开始，停下后登记成片段"
                    })
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_recording(window, cx))),
            )
            .child(
                Button::new("daw-punch")
                    .ghost()
                    .small()
                    .compact()
                    .label(if self.punch_enabled {
                        "区间：开"
                    } else {
                        "区间录音"
                    })
                    .tooltip("只录标尺选区那一段：进区间前不写盘，到区间末尾自动收尾")
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_punch(cx))),
            )
            .child(
                // 声卡输入延迟只能用户自己量：cpal 不报采集缓冲，宿主补了也可能是错的。
                Button::new("daw-record-latency")
                    .ghost()
                    .small()
                    .compact()
                    .label(format!("录音延迟 {:.0} ms", self.project.record_latency_ms))
                    .tooltip("录音延迟校准：录进来的素材比播放头晚多少，登记片段时按它前移起点")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_record_latency_dialog(window, cx)
                    })),
            )
            .child(
                Button::new("daw-rewind")
                    .ghost()
                    .label("回到开头")
                    .on_click(cx.listener(|this, _, _, cx| this.daw_rewind(cx))),
            )
            .child(
                Button::new("daw-loop")
                    .ghost()
                    .label(if self.loop_selection {
                        "循环：开"
                    } else {
                        "循环选区"
                    })
                    .tooltip("循环播放标尺选区（L）；拖动松手后应用新区间")
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_selection_loop(cx))),
            )
            .child(
                Button::new("daw-follow")
                    .ghost()
                    .label("定位播放头")
                    .on_click(cx.listener(|this, _, _, cx| this.follow_playhead(cx))),
            )
            .child(
                Button::new("daw-mixer-toggle")
                    .ghost()
                    .label(if self.mixer_open {
                        "混音器：开"
                    } else {
                        "混音器"
                    })
                    .tooltip("展开 / 收起通道条：效果链、发送与输出路由")
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_mixer(window, cx))),
            )
            .child({
                let view = cx.entity().downgrade();
                let picker = view.clone();
                // 列表可能很长，先把标题取出来，菜单里只按索引派发。
                let items: Vec<(usize, String)> = self
                    .active_tracks()
                    .iter()
                    .enumerate()
                    .map(|(index, track)| (index, track.title.clone()))
                    .collect();
                let empty = items.is_empty();

                Button::new("daw-add-track")
                    .ghost()
                    .label("添加轨道…")
                    .dropdown_menu(move |menu, window, cx| {
                        let menu = menu.item(menu_item(
                            &view,
                            MenuAction::AddTrackFromFile,
                            "从文件…",
                            None,
                            false,
                        ));
                        if empty {
                            return menu.item(PopupMenuItem::new("当前列表是空的").disabled(true));
                        }
                        menu.submenu_with_icon(None, "从当前列表", window, cx, {
                            // 子菜单的 builder 要求 `'static`，只能整份带进去。
                            let items = items.clone();
                            let picker = picker.clone();
                            move |menu, _, _| {
                                items
                                    .iter()
                                    .fold(menu, |menu, (index, label)| {
                                        menu.item(menu_item(
                                            &picker,
                                            MenuAction::AddTrackFromPlaylist(*index),
                                            label.clone(),
                                            None,
                                            false,
                                        ))
                                    })
                                    .scrollable(true)
                            }
                        })
                    })
            })
            .child(
                Button::new("daw-open-project")
                    .ghost()
                    .label("打开…")
                    .on_click(
                        cx.listener(|this, _, window, cx| this.open_project_dialog(window, cx)),
                    ),
            )
            .child(
                Button::new("daw-save-project")
                    .ghost()
                    .label(if self.project_dirty {
                        "保存…*"
                    } else {
                        "保存…"
                    })
                    .on_click(
                        cx.listener(|this, _, window, cx| this.save_project_dialog(window, cx)),
                    ),
            )
            .child(match &self.render_job {
                // 导出期间就地显示进度：用户不用猜点了有没有反应。
                Some(job) => h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .text_sm()
                            .text_color(muted_foreground)
                            .child(format!("导出中 {:.0}%", job.percent() * 100.0)),
                    )
                    .child(
                        Button::new("daw-render-cancel")
                            .ghost()
                            .label("取消")
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_render(cx))),
                    )
                    .into_any_element(),
                None => h_flex()
                    .gap_1()
                    .items_center()
                    .child(
                        Button::new("daw-render")
                            .ghost()
                            .label(if self.export_range.is_some() {
                                "导出区间…"
                            } else {
                                "导出…"
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.render_project_dialog(window, cx)
                            })),
                    )
                    .when(self.export_range.is_some(), |row| {
                        row.child(
                            Button::new("daw-render-range-clear")
                                .ghost()
                                .label("清除选区")
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.clear_export_range(cx)),
                                ),
                        )
                    })
                    // 导出过才出现：没有成品时这个按钮没有意义。
                    .when(self.last_export.is_some(), |row| {
                        row.child(
                            Button::new("daw-export-audition")
                                .ghost()
                                .label("试听导出")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.audition_last_export(window, cx)
                                })),
                        )
                    })
                    .into_any_element(),
            })
            .child(match &self.collect_job {
                // 收集在后台跑：进度条 + 取消，别让大工程看起来像点了一下没反应。
                Some(job) => h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .text_sm()
                            .text_color(muted_foreground)
                            .child(format!("收集中 {:.0}%", job.percent() * 100.0)),
                    )
                    .child(Progress::new("daw-collect-progress").value(job.percent()))
                    .child(
                        Button::new("daw-collect-cancel")
                            .ghost()
                            .label("取消")
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_collect(cx))),
                    )
                    .into_any_element(),
                None => h_flex().into_any_element(),
            })
            .when(self.pending_recovery.is_some(), |bar| {
                bar.child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(div().text_sm().child("未保存副本"))
                        .child(
                            Button::new("daw-recovery-restore")
                                .ghost()
                                .label("恢复")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.restore_recovery(window, cx)
                                })),
                        )
                        .child(
                            Button::new("daw-recovery-discard")
                                .ghost()
                                .label("丢弃")
                                .on_click(cx.listener(|this, _, _, cx| this.discard_recovery(cx))),
                        ),
                )
            })
            .when(self.pending_take.is_some(), |bar| {
                bar.child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(div().text_sm().child("中断的录音"))
                        .child(
                            Button::new("daw-take-recovery-restore")
                                .ghost()
                                .label("接回")
                                .tooltip("把上次被打断的录音按文件实际长度登记回工程")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.recover_pending_take(window, cx)
                                })),
                        )
                        .child(
                            Button::new("daw-take-recovery-discard")
                                .ghost()
                                .label("丢弃")
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.discard_pending_take(cx)),
                                ),
                        ),
                )
            })
            .child(
                Button::new("daw-pan-left")
                    .small()
                    .compact()
                    .ghost()
                    .label("◀")
                    .on_click(cx.listener(|this, _, _, cx| this.pan_timeline(-0.5, cx))),
            )
            .child(
                Button::new("daw-pan-right")
                    .small()
                    .compact()
                    .ghost()
                    .label("▶")
                    .on_click(cx.listener(|this, _, _, cx| this.pan_timeline(0.5, cx))),
            )
            .child(
                Button::new("daw-zoom-out")
                    .ghost()
                    .label("－")
                    .on_click(cx.listener(|this, _, _, cx| this.zoom_timeline(1.0 / 1.4, cx))),
            )
            .child(
                Button::new("daw-zoom-in")
                    .ghost()
                    .label("＋")
                    .on_click(cx.listener(|this, _, _, cx| this.zoom_timeline(1.4, cx))),
            )
            .child(div().flex_1())
            .child(div().text_sm().text_color(muted_foreground).child(format!(
                "{} · {} 轨 · {:.1}s",
                self.project.name,
                self.project.tracks.len(),
                length
            )))
            .into_any_element()
    }
}
