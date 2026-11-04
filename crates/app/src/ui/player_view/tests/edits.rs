//! 片段样本级编辑的界面侧：选区换算、撤销重做、超长素材的中文提示。

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::{AppContext, Entity, TestAppContext};

use ngy_daw::edit::EditOperation;
use ngy_daw::project::Clip;
use ngy_daw::time::Frames;

use super::super::timeline::ViewMode;
use super::super::view::PlayerView;
use super::harness::Harness;

fn window_with_view(
    cx: &mut TestAppContext,
) -> (gpui_kit::WindowHandle<Harness>, Entity<PlayerView>) {
    cx.update(gpui_kit::init);
    let slot: Rc<RefCell<Option<Entity<PlayerView>>>> = Rc::new(RefCell::new(None));
    let handle = {
        let slot = slot.clone();
        cx.add_window(move |window, cx| {
            let view = cx.new(|cx| PlayerView::new(window, cx));
            *slot.borrow_mut() = Some(view.clone());
            Harness { view }
        })
    };
    (handle, slot.borrow().clone().expect("视图没有建出来"))
}

/// 一段 10 秒的片段，选区是片段内 [2s, 4s)。
fn view_with_clip(
    cx: &mut TestAppContext,
) -> (
    gpui_kit::WindowHandle<Harness>,
    Entity<PlayerView>,
    u64,
    Frames,
) {
    let (handle, view) = window_with_view(cx);
    let (clip_id, rate) = cx
        .update_window(handle.into(), |_, _, cx| {
            view.update(cx, |this, cx| {
                this.mode = ViewMode::Timeline;
                let rate = u64::from(this.project.sample_rate);
                let track = this.project.add_track("A");
                this.project
                    .add_clip(track, Clip::new("a.wav".into(), 0, rate * 10));
                let clip_id = this.project.tracks[0].clips[0].id;
                this.export_range = Some((rate * 2, rate * 4));
                cx.notify();
                (clip_id, rate)
            })
        })
        .unwrap();
    (handle, view, clip_id, rate)
}

fn edits(this: &PlayerView) -> Vec<EditOperation> {
    this.project.tracks[0].clips[0].edits.clone()
}

fn length(this: &PlayerView) -> Frames {
    this.project.tracks[0].clips[0].length
}

#[gpui_kit::test]
fn trim_delete_and_clear_are_each_one_undo_step(cx: &mut TestAppContext) {
    let (handle, view, clip_id, rate) = view_with_clip(cx);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            this.trim_clip_to_selection(clip_id, cx);
            assert_eq!(
                edits(this),
                vec![EditOperation::Trim {
                    start: rate * 2,
                    end: rate * 4
                }]
            );
            assert_eq!(
                this.project.tracks[0].clips[0].source_length,
                rate * 10,
                "原始素材长度要冻住"
            );
            assert_eq!(length(this), rate * 2, "剪裁后时间线只剩 2 秒");

            this.undo(window, cx);
            assert!(edits(this).is_empty(), "撤销要退回整个编辑");
            assert_eq!(length(this), rate * 10);
            this.redo(window, cx);
            assert_eq!(edits(this).len(), 1, "重做把编辑带回来");

            // 剪完之后时间线只剩 2 秒，把选区挪到开头再删一段；
            // 追加的操作坐标仍然是原始素材帧。
            this.export_range = Some((0, rate));
            this.delete_clip_selection(clip_id, cx);
            assert_eq!(edits(this).len(), 2);
            assert_eq!(length(this), rate);
            this.undo(window, cx);
            assert_eq!(edits(this).len(), 1);
            this.redo(window, cx);

            this.clear_clip_edits(clip_id, cx);
            assert!(edits(this).is_empty());
            assert_eq!(length(this), rate * 10, "清除后长度回到原始素材长度");
            this.undo(window, cx);
            assert_eq!(edits(this).len(), 2, "清除也能撤销");
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn inserting_silence_lengthens_the_clip_and_is_undoable(cx: &mut TestAppContext) {
    let (handle, view, clip_id, rate) = view_with_clip(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            assert!(this.apply_clip_edit(
                clip_id,
                EditOperation::InsertSilence {
                    at: rate,
                    length: rate
                },
                cx
            ));
            assert_eq!(length(this), rate * 11);
            this.undo(window, cx);
            assert!(edits(this).is_empty());
            assert_eq!(length(this), rate * 10);
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn reverse_gain_and_normalize_are_each_one_undo_step(cx: &mut TestAppContext) {
    let (handle, view, clip_id, rate) = view_with_clip(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            assert!(
                !this.apply_clip_edit(clip_id, EditOperation::Gain { db: 99.0 }, cx),
                "越界增益要被 validate 挡掉"
            );
            assert!(edits(this).is_empty(), "非法参数不该写进工程");
            assert!(this.daw_notice.is_some(), "要给出中文提示");

            this.reverse_clip_selection(clip_id, cx);
            assert_eq!(
                edits(this),
                vec![EditOperation::Reverse {
                    start: rate * 2,
                    end: rate * 4
                }],
                "反转用的是标尺选区映射出的原始素材坐标"
            );
            assert_eq!(length(this), rate * 10, "反转不改变长度");

            assert!(this.apply_clip_edit(clip_id, EditOperation::Gain { db: -6.0 }, cx));
            assert!(this.apply_clip_edit(
                clip_id,
                EditOperation::Normalize { target_db: -1.0 },
                cx
            ));
            assert_eq!(edits(this).len(), 3);
            assert_eq!(length(this), rate * 10, "增益与规范化都不改变长度");

            for _ in 0..3 {
                this.undo(window, cx);
            }
            assert!(edits(this).is_empty(), "三步编辑要能逐步退回");
            assert_eq!(length(this), rate * 10);
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_selection_outside_the_clip_is_refused_with_a_hint(cx: &mut TestAppContext) {
    let (handle, view, clip_id, rate) = view_with_clip(cx);
    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |this, cx| {
            this.export_range = Some((rate * 20, rate * 22));
            this.trim_clip_to_selection(clip_id, cx);
            assert!(edits(this).is_empty(), "不该改工程");
            assert!(
                this.daw_notice.is_some(),
                "要给一句中文提示，而不是悄悄什么都不做"
            );
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn an_overlong_clip_is_refused_with_a_chinese_hint(cx: &mut TestAppContext) {
    let (handle, view, clip_id, rate) = view_with_clip(cx);
    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |this, cx| {
            this.project.tracks[0].clips[0].length = rate * 120;
            this.export_range = Some((rate, rate * 2));
            this.delete_clip_selection(clip_id, cx);
            assert!(edits(this).is_empty(), "超限不该改工程");
            let notice = this
                .daw_notice
                .as_ref()
                .map(|(text, _)| text.clone())
                .unwrap();
            assert!(notice.contains("秒"), "提示要点明上限：{notice}");
            assert!(notice.contains("切分"), "提示要给可操作的建议：{notice}");
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn rate_and_pitch_rescale_the_clip_and_undo(cx: &mut TestAppContext) {
    let (handle, view, clip_id, rate) = view_with_clip(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            this.set_clip_rate(clip_id, 0.5, cx);
            assert_eq!(length(this), rate * 20, "10 秒半速 = 20 秒");

            this.set_clip_rate(clip_id, 1.0, cx);
            assert_eq!(length(this), rate * 10, "回到一倍速恢复原长");

            this.set_clip_pitch(clip_id, 12.0, cx);
            assert_eq!(length(this), rate * 10, "变调不改变时长");
            assert_eq!(this.project.clip(clip_id).unwrap().pitch_semitones, 12.0);

            this.set_clip_rate(clip_id, 9.0, cx);
            assert_eq!(
                this.project.clip(clip_id).unwrap().rate,
                1.0,
                "越界倍速要拒绝，不能改坏片段"
            );

            this.undo(window, cx);
            assert_eq!(this.project.clip(clip_id).unwrap().pitch_semitones, 0.0);
            this.undo(window, cx);
            assert_eq!(this.project.clip(clip_id).unwrap().rate, 0.5);
            assert_eq!(length(this), rate * 20);
            this.undo(window, cx);
            assert_eq!(length(this), rate * 10);
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn splitting_an_edited_clip_tiles_the_edit_window(cx: &mut TestAppContext) {
    let (handle, view, clip_id, rate) = view_with_clip(cx);
    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |this, cx| {
            this.apply_clip_edit(
                clip_id,
                EditOperation::Delete {
                    start: rate,
                    end: rate * 2,
                },
                cx,
            );
            let cut = rate * 5;
            assert!(this.project.split_clip(clip_id, cut).is_some());

            let right_id = {
                let clips = &this.project.tracks[0].clips;
                assert_eq!(clips.len(), 2);
                assert_eq!(clips[0].length, cut, "左半保留切点之前的内容");
                assert_eq!(clips[1].start, cut);
                assert_eq!(clips[0].edit_window, Some((0, cut)));
                assert_eq!(
                    clips[1].edit_window,
                    Some((cut, rate * 9)),
                    "删除 1 秒后总长 9 秒，右半窗口到编辑结果末尾"
                );
                assert_eq!(clips[0].edits, clips[1].edits, "两半共用操作列表");
                clips[1].id
            };

            // 切分件不能再叠加样本级编辑：给出中文提示，工程保持原样。
            this.export_range = Some((cut, cut + rate));
            assert!(!this.apply_clip_edit(right_id, EditOperation::Gain { db: -3.0 }, cx));
            assert_eq!(this.project.clip(right_id).unwrap().edits.len(), 1);
            assert!(
                this.daw_notice.is_some(),
                "拒绝时要说清原因，而不是静默什么都不做"
            );
        });
    })
    .unwrap();
}
