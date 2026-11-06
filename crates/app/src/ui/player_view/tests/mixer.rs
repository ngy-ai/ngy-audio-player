//! 混音器面板：效果槽增删重排、拖动只改快照、折叠不改参数、多轨单行。
//!
//! 拖动用 `apply_mixer_param` 直接驱动：比起模拟鼠标按住再移动，
//! 这样测的正是那条「拖动只写快照、松手才落工程」的规则本身。

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext, Entity, TestAppContext, px};

use ngy_daw::project::{self, EffectKind};

use super::super::mixer::{MixerParam, SlotOwner};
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

/// 一个能用的临时目录：测试并行跑，名字里带进程号与用例名。
fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ngy-mixer-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建不出临时目录");
    dir
}

#[gpui_kit::test]
fn slots_reorder_and_survive_a_reload(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    let dir = temp_dir("slots");
    let path = dir.join("mixer.ngyproj");

    let (track_id, kinds) = cx
        .update_window(handle.into(), |_, _, cx| {
            view.update(cx, |this, cx| {
                this.mode = ViewMode::Timeline;
                let track_id = this.project.add_track("吉他");
                this.add_mixer_effect(SlotOwner::Track(track_id), EffectKind::Eq, cx);
                this.add_mixer_effect(SlotOwner::Track(track_id), EffectKind::Gate, cx);
                this.add_mixer_effect(SlotOwner::Track(track_id), EffectKind::Compressor, cx);

                // 压缩器从最末尾挪到最前面：链的顺序就是处理顺序，必须能改。
                let compressor = this.project.tracks[0].effects[2].id;
                this.move_mixer_effect(SlotOwner::Track(track_id), compressor, -1, cx);
                this.move_mixer_effect(SlotOwner::Track(track_id), compressor, -1, cx);
                // 删掉噪声门。
                let gate = this.project.tracks[0].effects[2].id;
                this.remove_mixer_effect(SlotOwner::Track(track_id), gate, cx);

                let kinds = this.project.tracks[0]
                    .effects
                    .iter()
                    .map(|slot| slot.kind)
                    .collect::<Vec<_>>();
                (track_id, kinds)
            })
        })
        .expect("窗口没跑起来");

    assert_eq!(
        kinds,
        vec![EffectKind::Compressor, EffectKind::Eq],
        "重排与删除都要落在工程上"
    );

    let saved = cx.update(|cx| view.read(cx).project.clone());
    project::save(&saved, &path).expect("保存失败");
    let loaded = project::load(&path).expect("重开失败");
    loaded.validate().expect("重开的工程要能通过校验");

    let loaded_kinds = loaded.tracks[0]
        .effects
        .iter()
        .map(|slot| slot.kind)
        .collect::<Vec<_>>();
    assert_eq!(loaded_kinds, kinds, "重开工程后槽的顺序要一模一样");
    assert_eq!(loaded.tracks[0].id, track_id);
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
fn dragging_a_fader_leaves_the_project_alone_until_release(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            this.mode = ViewMode::Timeline;
            let track_id = this.project.add_track("人声");
            this.project_dirty = false;
            this.autosave_at = None;

            // 拖动的每一帧都只写参数快照。
            for value in [-3.0, -6.0, -9.0] {
                this.apply_mixer_param(track_id, MixerParam::Gain, value, false, window, cx);
                assert!(
                    this.autosave_at.is_none(),
                    "拖动期间不该排自动保存，更不能写盘"
                );
            }
            assert_eq!(this.project.tracks[0].gain_db, 0.0, "拖动期间工程不该变");
            assert!(!this.project_dirty, "拖动期间工程不该变脏");
            assert_eq!(this.undo.len(), 1, "一次拖动只压一步撤销");

            // 松手才落进工程。
            this.apply_mixer_param(track_id, MixerParam::Gain, -9.0, true, window, cx);
            assert_eq!(this.project.tracks[0].gain_db, -9.0, "松手才写工程");
            assert!(this.project_dirty, "松手之后工程才该变脏");
            assert!(this.autosave_at.is_some(), "松手之后才排自动保存");
            assert_eq!(this.undo.len(), 1, "松手不该再压一步撤销");

            // 声像同一套规则。
            this.apply_mixer_param(track_id, MixerParam::Pan, 0.5, false, window, cx);
            assert_eq!(this.project.tracks[0].pan, 0.0);
            this.apply_mixer_param(track_id, MixerParam::Pan, 0.5, true, window, cx);
            assert_eq!(this.project.tracks[0].pan, 0.5);
        });
    })
    .expect("窗口没跑起来");
}

#[gpui_kit::test]
fn folding_the_mixer_changes_no_parameter(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            this.mode = ViewMode::Timeline;
            let track_id = this.project.add_track("贝斯");
            let bus_id = this.project.add_bus("总线 1");
            this.project.tracks[0].gain_db = -4.5;
            this.project.tracks[0].pan = 0.25;
            this.project.master.gain_db = -2.0;
            this.add_mixer_effect(SlotOwner::Track(track_id), EffectKind::Eq, cx);
            this.add_mixer_effect(SlotOwner::Master, EffectKind::Compressor, cx);
            this.add_mixer_send(track_id, bus_id, cx);
            this.set_mixer_output(track_id, Some(bus_id), cx);

            let snapshot = |view: &PlayerView| {
                let track = &view.project.tracks[0];
                (
                    track.gain_db,
                    track.pan,
                    track.output,
                    track.sends.len(),
                    track.effects.iter().map(|slot| slot.id).collect::<Vec<_>>(),
                    view.project.master.gain_db,
                    view.project.master.soft_limit,
                    view.project
                        .master
                        .effects
                        .iter()
                        .map(|slot| slot.id)
                        .collect::<Vec<_>>(),
                )
            };
            let before = snapshot(this);

            this.toggle_mixer(window, cx);
            assert!(this.mixer_open, "第一次点开要展开");
            assert!(
                this.mixer_sliders.contains_key(&track_id),
                "展开时要把推子补出来"
            );
            assert!(this.mixer_master_gain.is_some(), "主推子也要有");

            this.toggle_mixer(window, cx);
            assert!(!this.mixer_open, "再点一次收起");
            assert!(before == snapshot(this), "折叠 / 展开不该动任何参数");
        });
    })
    .expect("窗口没跑起来");
}

#[gpui_kit::test]
fn routing_refuses_to_close_a_loop(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |this, cx| {
            this.mode = ViewMode::Timeline;
            let bus_a = this.project.add_bus("A");
            let bus_b = this.project.add_bus("B");
            this.set_mixer_output(bus_a, Some(bus_b), cx);
            assert_eq!(this.project.track(bus_a).unwrap().output, Some(bus_b));

            // B 再接到 A 就成环了：菜单里先置灰，真点下去也要被模型拦下。
            assert!(
                !this.can_route_to(bus_b, bus_a),
                "成环的目标在菜单里就该是灰的"
            );
            this.set_mixer_output(bus_b, Some(bus_a), cx);
            assert_eq!(
                this.project.track(bus_b).unwrap().output,
                None,
                "成环的连接不能落进工程"
            );
            assert!(this.daw_notice.is_some(), "要说明为什么没接上");
        });
    })
    .expect("窗口没跑起来");
}

/// 侧链接过一次之后，当前源仍要留在候选里：判断时必须忽略这个槽自己那条边。
#[gpui_kit::test]
fn a_slot_keeps_its_own_sidechain_source_selectable(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |this, cx| {
            this.mode = ViewMode::Timeline;
            let vocal = this.project.add_track("人声");
            let guitar = this.project.add_track("吉他");
            let bus = this.project.add_bus("总线 1");
            // 人声送到总线，总线就是它的下游：不能拿来做侧链源。
            this.set_mixer_output(vocal, Some(bus), cx);
            this.add_mixer_effect(SlotOwner::Track(vocal), EffectKind::Compressor, cx);
            let slot = this.project.tracks[0].effects[0].id;

            this.set_slot_sidechain(SlotOwner::Track(vocal), slot, Some(guitar), cx);
            assert_eq!(
                this.project.tracks[0].effects[0].params.sidechain,
                Some(guitar)
            );
            let candidates = this.sidechain_candidates(vocal, slot);
            assert!(
                candidates.iter().any(|(id, _)| *id == guitar),
                "当前侧链源必须还在候选里"
            );
            assert!(
                !candidates.iter().any(|(id, _)| *id == bus),
                "下游总线不能当侧链源"
            );
        });
    })
    .expect("窗口没跑起来");
}

#[gpui_kit::test]
fn many_tracks_stay_on_one_scrollable_row(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    let last_id = cx
        .update_window(handle.into(), |_, window, cx| {
            view.update(cx, |this, cx| {
                this.mode = ViewMode::Timeline;
                let mut last = 0;
                for index in 0..30 {
                    last = this.project.add_track(format!("轨 {index}"));
                }
                this.sync_track_sliders(window, cx);
                this.toggle_mixer(window, cx);
                assert_eq!(this.mixer_sliders.len(), 30, "每轨都要有一份推子");
                last
            })
        })
        .expect("窗口没跑起来");

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |_, cx| cx.notify());
        window.render_frame(cx);
        assert!(window.try_find("daw-mixer").is_some(), "混音器面板要画出来");
        assert!(
            window
                .try_find(format!("daw-mixer-strip:{last_id}"))
                .is_some(),
            "第 30 条通道条也要在，靠横向滚动而不是分页"
        );
        assert!(
            window.try_find("daw-mixer-master").is_some(),
            "主总线固定在右侧"
        );
        // 相邻两条通道条不能压在一起。
        let first = window.find("daw-mixer-strip:1").bounds();
        let second = window.find("daw-mixer-strip:2").bounds();
        assert!(
            first.origin.x + first.size.width <= second.origin.x,
            "通道条重叠了：{first:?} / {second:?}"
        );
    })
    .expect("窗口没跑起来");
}

/// 每条通道条与主总线都要有电平表，而且不能画到条子外面去。
#[gpui_kit::test]
fn every_strip_carries_a_meter(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    let track_id = cx
        .update_window(handle.into(), |_, window, cx| {
            view.update(cx, |this, cx| {
                this.mode = ViewMode::Timeline;
                let track_id = this.project.add_track("人声");
                this.sync_track_sliders(window, cx);
                this.toggle_mixer(window, cx);
                track_id
            })
        })
        .expect("窗口没跑起来");

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |_, cx| cx.notify());
        window.render_frame(cx);

        let strip = window
            .try_find(format!("daw-mixer-strip:{track_id}"))
            .unwrap_or_else(|| panic!("通道条没画出来：{track_id}"))
            .bounds();
        let meter = window
            .try_find(format!("daw-mixer-meter:{track_id}"))
            .unwrap_or_else(|| panic!("通道条上没有电平表：{track_id}"))
            .bounds();
        assert!(meter.size.width > px(0.0), "表没有宽度：{meter:?}");
        assert!(meter.size.height > px(0.0), "表没有高度：{meter:?}");
        assert!(
            meter.origin.x >= strip.origin.x
                && meter.origin.x + meter.size.width <= strip.origin.x + strip.size.width,
            "表画到通道条外面了：{meter:?} / {strip:?}"
        );
        // 主总线同样有表，否则看不出总输出到过哪里。
        let master_meter = window.find("daw-mixer-meter:master").bounds();
        assert!(master_meter.size.height > px(0.0), "主总线没有表");
    })
    .expect("窗口没跑起来");
}

/// 条数少的时候整排要落在面板里，主总线不压住最后一条通道条。
#[gpui_kit::test]
fn strips_and_master_tile_the_panel(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    let last_id = cx
        .update_window(handle.into(), |_, window, cx| {
            view.update(cx, |this, cx| {
                this.mode = ViewMode::Timeline;
                let mut last = 0;
                for index in 0..4 {
                    last = this.project.add_track(format!("轨 {index}"));
                }
                this.sync_track_sliders(window, cx);
                this.toggle_mixer(window, cx);
                last
            })
        })
        .expect("窗口没跑起来");

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |_, cx| cx.notify());
        window.render_frame(cx);

        let panel = window.find("daw-mixer").bounds();
        let last = window.find(format!("daw-mixer-strip:{last_id}")).bounds();
        let master = window.find("daw-mixer-master").bounds();
        assert!(
            last.origin.x + last.size.width <= master.origin.x,
            "最后一条通道条被主总线压住了：{last:?} / {master:?}"
        );
        assert!(
            master.origin.x + master.size.width <= panel.origin.x + panel.size.width + px(0.5),
            "主总线跑出面板右边了"
        );
        assert!(
            master.origin.y + master.size.height <= panel.origin.y + panel.size.height + px(0.5),
            "主总线比面板还高"
        );
    })
    .expect("窗口没跑起来");
}
