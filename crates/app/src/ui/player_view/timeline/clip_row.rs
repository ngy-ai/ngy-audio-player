//! 一条轨道：接受片段与淡化把手的拖放，并把片段画成带斜边的方块。

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::ScrollWheelEvent;
use gpui_kit::assets::IconName;
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::*;

use ngy_daw::project::{Clip, MAX_ENVELOPE, Track};
use ngy_daw::time::frames_to_seconds;

use super::super::menu::{MenuAction, menu_item};
use super::super::timeline_envelope::{EnvelopeDrag, render_envelope_handles};
use super::super::timeline_rate::{pitch_text, rate_text};
use super::super::view::PlayerView;
use super::metrics::TRACK_HEIGHT;
use super::types::{FadeDrag, FadeEdge};

/// 拖动片段时带的数据。落点由轨道行的 `on_drag_move` 记下来。
#[derive(Clone)]
struct ClipDrag {
    clip_id: u64,
    title: String,
    /// 鼠标在片段内的抓取位置（像素）。拖拽预览构造时才拿得到，靠共享单元回填，
    /// 落点减去它，片段左边缘才不会跳到鼠标下面。
    grab: Rc<Cell<f32>>,
    /// 拖动中是否按住 `Shift`（临时关掉吸附）。`on_drop` 拿不到修饰键，
    /// 只能从 `on_drag_move` 里记下来。
    fine: Rc<Cell<bool>>,
}

/// 把包络采样成归一化折线：x 是片段内进度 0..1，y 是画布高度比例。
///
/// 采样而不是直连控制点：两端之外按端点值延展，折线也得跟着画到片段两头，
/// 否则一条只在中间有点的包络看起来像条悬空的短线。
fn envelope_polyline(clip: &Clip, steps: usize) -> Vec<(f32, f32)> {
    let length = clip.length.max(1) as f32;
    let mut points = Vec::with_capacity(steps + 1);
    for index in 0..=steps {
        let t = index as f32 / steps as f32;
        let gain = clip
            .envelope_factor((t * length) as u64)
            .clamp(0.0, MAX_ENVELOPE);
        // 1.0（不增不减）画在正中，上限在顶、静音在底。
        points.push((t, 1.0 - gain / MAX_ENVELOPE));
    }
    points
}

impl Render for ClipDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(cx.theme().background)
            .border_1()
            .border_color(cx.theme().border)
            .text_xs()
            .child(self.title.clone())
    }
}

impl PlayerView {
    pub(super) fn render_track_row(
        &self,
        track: &Track,
        rate: u32,
        zoom: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let border = theme.border;
        let primary = theme.primary;
        let foreground = theme.foreground;
        let background = theme.background;

        // 落点存在视图上：这个函数每次重绘都会重跑，局部 `Rc<Cell>` 存不住拖拽中的
        // 坐标，松手时只会读到初始值。
        let drop_x = self.timeline_drop_x.clone();
        // 淡化落点存 `Option`：一次移动事件都没收到时不知道鼠标在哪，
        // 宁可什么都不做，也别把淡化误设成 0。
        let fade_x = self.timeline_fade_x.clone();
        let track_id = track.id;

        let mut row = div()
            .id(format!("daw-track:{track_id}"))
            .h(px(TRACK_HEIGHT))
            .w_full()
            .relative()
            .border_b_1()
            .border_color(border)
            .on_drag_move::<ClipDrag>({
                let drop_x = drop_x.clone();
                move |event, _, cx| {
                    let x: f32 = (event.event.position.x - event.bounds.origin.x).into();
                    drop_x.set(x);
                    event.drag(cx).fine.set(event.event.modifiers.shift);
                }
            })
            .on_drag_move::<FadeDrag>({
                let fade_x = fade_x.clone();
                let view = cx.entity().downgrade();
                move |event, _, cx| {
                    let x: f32 = (event.event.position.x - event.bounds.origin.x).into();
                    let (clip_id, edge, shift, start) = {
                        let drag = event.drag(cx);
                        (
                            drag.clip_id,
                            drag.edge,
                            event.event.modifiers.shift,
                            drag.start_x.get(),
                        )
                    };
                    // 按住 `Shift` 细调：位移缩到 1/10，锚在按下的位置。
                    let x = if shift {
                        start.map_or(x, |anchor| anchor + (x - anchor) * 0.1)
                    } else {
                        x
                    };
                    {
                        let drag = event.drag(cx);
                        drag.fine.set(shift);
                    }
                    fade_x.set(Some(x));
                    // 拖动中就把长度写在工具条下方，松手前也知道会是多少。
                    view.update(cx, |this, cx| {
                        this.preview_fade(clip_id, edge, x, shift, cx)
                    })
                    .ok();
                }
            })
            .on_drag_move::<EnvelopeDrag>(move |event, _, cx| {
                // 行内坐标，片段左上角与抓取偏移在松手时再减。
                let x: f32 = (event.event.position.x - event.bounds.origin.x).into();
                let y: f32 = (event.event.position.y - event.bounds.origin.y).into();
                event.drag(cx).at.set(Some((x, y)));
            })
            .on_drop(cx.listener(|this, drag: &EnvelopeDrag, _, cx| {
                this.apply_envelope_drop(drag, cx);
            }))
            .on_drop({
                let drop_x = drop_x.clone();
                cx.listener(move |this, drag: &ClipDrag, _, cx| {
                    this.drop_clip(
                        drag.clip_id,
                        track_id,
                        drop_x.get(),
                        drag.grab.get(),
                        drag.fine.get(),
                        cx,
                    );
                })
            })
            .on_drop({
                let fade_x = fade_x.clone();
                cx.listener(move |this, drag: &FadeDrag, _, cx| {
                    if let Some(x) = fade_x.get() {
                        this.drop_fade(drag.clip_id, drag.edge, x, drag.fine.get(), cx);
                    }
                })
            });

        // 只画当前在播的 take：同组的其它遍和它在时间线上完全重合，画上去既
        // 看不清也点不着，切换入口放在右键菜单里。
        for clip in track.audible_clips() {
            let start = frames_to_seconds(clip.start, rate) as f32 * zoom;
            let width = (frames_to_seconds(clip.length, rate) as f32 * zoom).max(2.0);
            let fade_in_px = (frames_to_seconds(clip.fade_in, rate) as f32 * zoom).min(width);
            let fade_out_px = (frames_to_seconds(clip.fade_out, rate) as f32 * zoom).min(width);
            let clip_id = clip.id;
            // 同组 take 按录制顺序排；只有一条时菜单里不出现这一段。
            let takes: Vec<(u64, bool)> = self
                .project
                .takes_of(clip_id)
                .into_iter()
                .map(|other| (other.id, other.take_active))
                .collect();
            let comp_group = clip.take_group;
            let comp_ok = comp_group.is_some_and(|group| self.project.can_comp(group));
            let has_comp = comp_group.is_some_and(|group| self.project.has_comp(group));
            let comp_owner = match (comp_group, self.export_range) {
                (Some(group), Some((start, end))) if start < end => {
                    self.project.comp_take_at(group, start + (end - start) / 2)
                }
                _ => None,
            };
            let title = clip_label(clip);
            let has_fades = clip.fade_in > 0 || clip.fade_out > 0;
            let fade_curve = clip.fade_curve;
            let has_envelope = !clip.envelope.is_empty();
            let has_edits = clip.has_edits();
            let edit_count = clip.edits.len();
            let has_selection = self.export_range.is_some();
            // 切分出来的半段共用原编辑列表，窗口坐标不能跟着新操作漂移：
            // 样本级编辑先锁住，清掉编辑会恢复整段素材。
            let has_window = clip.has_edit_window();
            let clip_rate = clip.rate;
            let clip_pitch = clip.pitch_semitones;
            // 片段内坐标系的原点与高度：包络点定位、拖点落点换算共用这一份。
            let clip_top = 8.0;
            let clip_height = TRACK_HEIGHT - 20.0;

            let mut element = div()
                .id(format!("daw-clip:{clip_id}"))
                // 测试窗口要按 id 找到片段本体（例如断言它和自动化子轨道不重叠）。
                .test_support()
                .absolute()
                .left(px(start))
                .top(px(clip_top))
                .w(px(width))
                .h(px(clip_height))
                .rounded_md()
                .bg(primary.opacity(0.28))
                .border_1()
                .border_color(primary.opacity(0.55))
                .overflow_hidden()
                .cursor_pointer()
                .on_drag(
                    ClipDrag {
                        clip_id,
                        title: title.clone(),
                        grab: Rc::new(Cell::new(0.0)),
                        fine: Rc::new(Cell::new(false)),
                    },
                    |drag, position, _, cx| {
                        drag.grab.set(f32::from(position.x));
                        cx.new(|_| drag.clone())
                    },
                )
                .context_menu({
                    let view = cx.entity().downgrade();
                    move |menu, _, _| {
                        let mut menu = menu;
                        if takes.len() > 1 {
                            for (index, (take_id, active)) in takes.iter().enumerate() {
                                menu = menu.item(menu_item(
                                    &view,
                                    MenuAction::SetActiveTake(*take_id),
                                    format!("Take {}", index + 1),
                                    None,
                                    *active,
                                ));
                            }
                            menu = menu.separator();
                        }
                        if let Some(group) = comp_group
                            && takes.len() > 1
                        {
                            for (index, (take_id, _)) in takes.iter().enumerate() {
                                menu = menu.item(
                                    menu_item(
                                        &view,
                                        MenuAction::AssignCompTake(*take_id),
                                        format!("把选区给 Take {}", index + 1),
                                        None,
                                        comp_owner == Some(*take_id),
                                    )
                                    .disabled(!has_selection || !comp_ok),
                                );
                            }
                            menu = menu.item(
                                menu_item(
                                    &view,
                                    MenuAction::ClearComp(group),
                                    "清除拼版",
                                    None,
                                    false,
                                )
                                .disabled(!has_comp),
                            );
                            menu = menu.separator();
                        }
                        let menu = menu
                            .item(menu_item(
                                &view,
                                MenuAction::SplitClip(clip_id),
                                "在播放头处切分",
                                None,
                                false,
                            ))
                            .item(menu_item(
                                &view,
                                MenuAction::SetFadeIn(clip_id),
                                "设置淡入…",
                                None,
                                false,
                            ))
                            .item(menu_item(
                                &view,
                                MenuAction::SetFadeOut(clip_id),
                                "设置淡出…",
                                None,
                                false,
                            ))
                            .item(
                                menu_item(
                                    &view,
                                    MenuAction::ClearClipFades(clip_id),
                                    "清除淡入淡出",
                                    None,
                                    false,
                                )
                                .disabled(!has_fades),
                            )
                            // 标题里直接写当前曲线：不用点开子菜单也知道现在是哪一种。
                            .item(menu_item(
                                &view,
                                MenuAction::CycleFadeCurve(clip_id),
                                format!("淡化曲线：{}", fade_curve.label()),
                                None,
                                false,
                            ))
                            .item(menu_item(
                                &view,
                                MenuAction::SetClipEnvelope(clip_id),
                                "设置包络点…",
                                None,
                                false,
                            ))
                            .item(
                                menu_item(
                                    &view,
                                    MenuAction::ClearClipEnvelope(clip_id),
                                    "清除包络",
                                    None,
                                    false,
                                )
                                .disabled(!has_envelope),
                            )
                            // 变速 / 变调只改取样，不改编辑窗口，切分件也能用。
                            .item(menu_item(
                                &view,
                                MenuAction::SetClipRate(clip_id),
                                format!("变速…（当前 {}×）", rate_text(clip_rate)),
                                None,
                                false,
                            ))
                            .item(menu_item(
                                &view,
                                MenuAction::SetClipPitch(clip_id),
                                format!("变调…（当前 {}）", pitch_text(clip_pitch)),
                                None,
                                false,
                            ))
                            .separator();
                        // 窗口化的片段不能继续叠加样本级编辑，这里直接说明原因，
                        // 免得用户对着灰项猜。
                        let menu = if has_window {
                            menu.item(
                                PopupMenuItem::new("切分后的片段：样本级编辑已锁定").disabled(true),
                            )
                        } else {
                            menu
                        };
                        // 样本级编辑：选区直接用标尺框出的导出 / 循环区间。
                        menu.item(
                            menu_item(
                                &view,
                                MenuAction::TrimClipToSelection(clip_id),
                                "剪裁到标尺选区",
                                None,
                                false,
                            )
                            .disabled(!has_selection || has_window),
                        )
                        .item(
                            menu_item(
                                &view,
                                MenuAction::DeleteClipSelection(clip_id),
                                "删除标尺选区",
                                None,
                                false,
                            )
                            .disabled(!has_selection || has_window),
                        )
                        .item(
                            menu_item(
                                &view,
                                MenuAction::InsertSilenceInClip(clip_id),
                                "在播放头插入静音…",
                                None,
                                false,
                            )
                            .disabled(has_window),
                        )
                        .item(
                            menu_item(
                                &view,
                                MenuAction::ReverseClipSelection(clip_id),
                                "反转标尺选区",
                                None,
                                false,
                            )
                            .disabled(!has_selection || has_window),
                        )
                        .item(
                            menu_item(
                                &view,
                                MenuAction::GainClip(clip_id),
                                "整段增益…",
                                None,
                                false,
                            )
                            .disabled(has_window),
                        )
                        .item(
                            menu_item(
                                &view,
                                MenuAction::NormalizeClip(clip_id),
                                "峰值规范化…",
                                None,
                                false,
                            )
                            .disabled(has_window),
                        )
                        .item(
                            menu_item(
                                &view,
                                MenuAction::ClearClipEdits(clip_id),
                                if has_window {
                                    format!("清除样本级编辑并恢复整段（{edit_count} 次）")
                                } else {
                                    format!("清除样本级编辑（{edit_count} 次）")
                                },
                                None,
                                false,
                            )
                            .disabled(!has_edits),
                        )
                        .separator()
                        .item(menu_item(
                            &view,
                            MenuAction::RemoveClip(clip_id),
                            "删除片段",
                            Some(IconName::Trash),
                            false,
                        ))
                    }
                });

            // 用主背景色盖住两端：左边不透明 → 右边透明，看起来就是一条斜边。
            if fade_in_px > 0.5 {
                element = element.child(
                    div()
                        .absolute()
                        .left(px(0.0))
                        .top(px(0.0))
                        .w(px(fade_in_px))
                        .h_full()
                        .bg(linear_gradient(
                            90.0,
                            linear_color_stop(background, 1.0),
                            linear_color_stop(background, 0.0),
                        )),
                );
            }
            if fade_out_px > 0.5 {
                element = element.child(
                    div()
                        .absolute()
                        .right(px(0.0))
                        .top(px(0.0))
                        .w(px(fade_out_px))
                        .h_full()
                        .bg(linear_gradient(
                            90.0,
                            linear_color_stop(background, 0.0),
                            linear_color_stop(background, 1.0),
                        )),
                );
            }

            // 包络折线画在片段内部：x 是片段内进度，y 是增益。
            // 用 canvas 而不是堆 div：一条折线要几百个点，堆元素撑不住。
            if has_envelope {
                let polyline = envelope_polyline(clip, 64);
                let line = primary.opacity(0.85);
                element = element.child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, window, _| {
                            let width = f32::from(bounds.size.width);
                            let height = f32::from(bounds.size.height);
                            let mut builder = PathBuilder::stroke(px(1.0));
                            for (index, (x, y)) in polyline.iter().enumerate() {
                                let at = point(
                                    bounds.origin.x + px(width * x),
                                    bounds.origin.y + px(height * y),
                                );
                                if index == 0 {
                                    builder.move_to(at);
                                } else {
                                    builder.line_to(at);
                                }
                            }
                            // 空路径（片段太窄、点全落在同一处）会返回 Err，跳过即可。
                            if let Ok(path) = builder.build() {
                                window.paint_path(path, line);
                            }
                        },
                    )
                    .absolute()
                    .size_full(),
                );
                // 折线上的点单独成元素：不铺全尺寸遮罩，片段拖动与右键菜单照旧。
                element = element.children(render_envelope_handles(
                    clip,
                    width,
                    clip_height,
                    start,
                    clip_top,
                    cx,
                ));
            }

            // 把手落在淡入结束点 / 淡出开始点。12×16 才够点得中：
            // 太小时用户按住的是片段本身，一拖就把片段挪走了。
            let in_left = (fade_in_px - 6.0).clamp(0.0, (width - 12.0).max(0.0));
            let out_left = (width - fade_out_px - 6.0).clamp(0.0, (width - 12.0).max(0.0));

            element = element
                .child(
                    div()
                        .id(format!("daw-fade-in:{clip_id}"))
                        .absolute()
                        .left(px(in_left))
                        .top(px(0.0))
                        .w(px(12.0))
                        .h(px(16.0))
                        .rounded_md()
                        .bg(primary)
                        .cursor_pointer()
                        .on_drag(
                            FadeDrag {
                                clip_id,
                                edge: FadeEdge::In,
                                start_x: Rc::new(Cell::new(None)),
                                fine: Rc::new(Cell::new(false)),
                            },
                            {
                                // position 是相对父元素（片段）的偏移，加上片段左边
                                // 才是轨道行坐标。
                                let clip_left = start;
                                move |drag, position, _, cx| {
                                    drag.start_x.set(Some(clip_left + f32::from(position.x)));
                                    cx.new(|_| drag.clone())
                                }
                            },
                        )
                        .on_scroll_wheel({
                            let view = cx.entity().downgrade();
                            move |event, _, cx| {
                                let steps = scroll_steps(event);
                                if steps != 0 {
                                    // 别让外层画布跟着滚，滚轮在这里只调长度。
                                    cx.stop_propagation();
                                    view.update(cx, |this, cx| {
                                        this.nudge_fade(clip_id, FadeEdge::In, steps, cx)
                                    })
                                    .ok();
                                }
                            }
                        }),
                )
                .child(
                    div()
                        .id(format!("daw-fade-out:{clip_id}"))
                        .absolute()
                        .left(px(out_left))
                        .top(px(0.0))
                        .w(px(12.0))
                        .h(px(16.0))
                        .rounded_md()
                        .bg(primary)
                        .cursor_pointer()
                        .on_drag(
                            FadeDrag {
                                clip_id,
                                edge: FadeEdge::Out,
                                start_x: Rc::new(Cell::new(None)),
                                fine: Rc::new(Cell::new(false)),
                            },
                            {
                                // position 是相对父元素（片段）的偏移，加上片段左边
                                // 才是轨道行坐标。
                                let clip_left = start;
                                move |drag, position, _, cx| {
                                    drag.start_x.set(Some(clip_left + f32::from(position.x)));
                                    cx.new(|_| drag.clone())
                                }
                            },
                        )
                        .on_scroll_wheel({
                            let view = cx.entity().downgrade();
                            move |event, _, cx| {
                                let steps = scroll_steps(event);
                                if steps != 0 {
                                    cx.stop_propagation();
                                    view.update(cx, |this, cx| {
                                        this.nudge_fade(clip_id, FadeEdge::Out, steps, cx)
                                    })
                                    .ok();
                                }
                            }
                        }),
                )
                .child(div().px_2().text_xs().text_color(foreground).child(title));

            row = row.child(element);
        }

        // 重叠区画一层淡色：这里会自动做等功率交叉淡化，不写进片段的淡化字段。
        for overlap in track.overlaps() {
            let left = frames_to_seconds(overlap.start, rate) as f32 * zoom;
            let width = (frames_to_seconds(overlap.length, rate) as f32 * zoom).max(1.0);
            row = row.child(
                div()
                    .absolute()
                    .left(px(left))
                    .top(px(8.0))
                    .w(px(width))
                    .h(px(TRACK_HEIGHT - 20.0))
                    .bg(primary.opacity(0.12))
                    .border_l_1()
                    .border_r_1()
                    .border_color(primary.opacity(0.35)),
            );
        }

        row.into_any_element()
    }
}

fn clip_label(clip: &Clip) -> String {
    let mut label = clip
        .source
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| clip.source.display().to_string());
    if (clip.rate - 1.0).abs() > 1e-3 {
        label.push_str(&format!(" · {}×", rate_text(clip.rate)));
    }
    if clip.pitch_semitones.abs() > 1e-3 {
        label.push_str(&format!(" · {}", pitch_text(clip.pitch_semitones)));
    }
    label
}

/// 滚轮一格算几步：上滚加长，下滚缩短。
fn scroll_steps(event: &ScrollWheelEvent) -> i32 {
    let dy = match event.delta {
        ScrollDelta::Pixels(delta) => f32::from(delta.y),
        ScrollDelta::Lines(delta) => delta.y * 20.0,
    };
    if dy > 0.0 {
        1
    } else if dy < 0.0 {
        -1
    } else {
        0
    }
}
