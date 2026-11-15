//! 录音键：没有音频设备时要解释清楚，并且不在工程里留下空轨。
//!
//! 真机录音链路由 `ngy-daw` 的 `tests/record.rs` 验；这里只验界面这一侧
//! 的失败路径与校准值——测试窗口不开音频设备，正好是「没有设备」那种情况。

use std::path::PathBuf;

use gpui_kit::{AppContext, TestAppContext};
use ngy_audio_engine::export::{BitDepth, WavSink};
use ngy_daw::engine::{RecordedFile, RecordedTake};

use super::super::record_recovery::PendingTake;
use super::super::timeline::ViewMode;
use super::harness::window_with_view;

/// 伪造引擎交回来的一段录音。
///
/// 循环录音的各段共用同一个文件，`file.frames` 是这个文件的累计长度，
/// `offset` 指向本段在文件里的起点。
fn fake_take(path: &str, offset: u64, frames: u64, start: u64) -> RecordedTake {
    RecordedTake {
        file: RecordedFile {
            path: PathBuf::from(path),
            frames: offset + frames,
        },
        offset,
        frames,
        start,
        played: frames,
    }
}

#[gpui_kit::test]
fn recording_without_a_device_explains_itself(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            this.mode = ViewMode::Timeline;
            assert!(this.daw.is_none(), "测试窗口里不该开音频设备");
            this.toggle_recording(window, cx);
        })
    })
    .expect("窗口没跑起来");

    cx.update(|app| {
        let this = view.read(app);
        assert!(this.record_track.is_none(), "没开成录音就不该记着一条轨");
        assert!(this.project.tracks.is_empty(), "没开成录音不该留下空轨");
        let (text, _) = this.daw_notice.clone().expect("要给出提示");
        assert!(text.contains("没有可用的音频设备"), "提示不对：{text}");
    });
}

#[gpui_kit::test]
fn arming_a_track_routes_the_next_take_into_it(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    let (armed, other) = cx
        .update_window(handle.into(), |_, window, cx| {
            view.update(cx, |this, cx| {
                this.mode = ViewMode::Timeline;
                let first = this.project.add_track("人声");
                let second = this.project.add_track("吉他");

                this.toggle_record_arm(first, cx);
                assert_eq!(this.record_armed, Some(first), "点 R 就预备这条");
                assert!(
                    this.daw_notice
                        .as_ref()
                        .is_some_and(|(text, _)| text.contains("录音预备")),
                    "要说明现在预备的是哪条"
                );

                // 输入只有一路，换一条就顶掉上一条。
                this.toggle_record_arm(second, cx);
                assert_eq!(this.record_armed, Some(second));

                // 没有设备时录音失败，但预备轨必须原样留着，不能被当成「新建的轨」删掉。
                this.toggle_recording(window, cx);
                assert!(this.record_track.is_none(), "没设备录不起来");
                assert!(this.project.track(first).is_some());
                assert!(this.project.track(second).is_some());
                assert_eq!(this.project.tracks.len(), 2, "失败不该删掉用户已有的轨");

                this.toggle_record_arm(second, cx);
                assert_eq!(this.record_armed, None, "再点一次就取消预备");
                (first, second)
            })
        })
        .expect("窗口没跑起来");

    cx.update(|app| {
        let this = view.read(app);
        assert!(this.project.track(armed).is_some() && this.project.track(other).is_some());
    });
}

#[gpui_kit::test]
fn looping_never_closes_the_take_from_the_ui_side(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |this, cx| {
            this.mode = ViewMode::Timeline;
            let track = this.project.add_track("人声");
            this.record_track = Some(track);
            this.record_armed = Some(track);
            this.export_range = Some((0, 48_000));

            // 分圈在引擎侧按样本做：界面看多少次回绕都不该收尾、也不该重开会话，
            // 重开一次就丢掉中间几十毫秒的输入。
            this.loop_selection = true;
            this.tick_record(2.0, cx);
            this.tick_record(0.0, cx);
            this.tick_record(1.0, cx);
            assert_eq!(this.record_track, Some(track), "循环录音由引擎分圈");
            assert_eq!(this.project.tracks.len(), 1, "不该凭空多出一条轨");
        })
    })
    .expect("窗口没跑起来");
}

#[gpui_kit::test]
fn punch_recording_needs_a_selection_and_then_uses_it(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |this, cx| {
            this.mode = ViewMode::Timeline;
            let rate = this.project.sample_rate;

            // 没有选区就别开：静默按「整段都录」处理最误导。
            this.toggle_punch(cx);
            assert!(!this.punch_enabled, "没有区间就不该打开");
            let (text, _) = this.daw_notice.clone().expect("要说明缺什么");
            assert!(text.contains("区间"), "提示不对：{text}");

            this.export_range = Some((rate as u64, 3 * rate as u64));
            this.toggle_punch(cx);
            assert!(this.punch_enabled, "有区间就该打开");
            let (text, _) = this.daw_notice.clone().expect("要报区间");
            assert!(
                text.contains("1.000") && text.contains("3.000"),
                "提示不对：{text}"
            );

            // 再点一次关掉：之后录音整趟都留。
            this.toggle_punch(cx);
            assert!(!this.punch_enabled);
        })
    })
    .expect("窗口没跑起来");
}

#[gpui_kit::test]
fn a_punched_take_closes_once_the_playhead_passes_the_range(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |this, cx| {
            this.mode = ViewMode::Timeline;
            let rate = this.project.sample_rate;
            let track = this.project.add_track("人声");
            this.record_track = Some(track);
            this.record_armed = Some(track);
            this.export_range = Some((0, rate as u64));
            this.record_punch = Some((0, rate as u64));

            // 还在区间里（末尾那点余量是留给输入缓冲的）：接着录。
            this.tick_record(1.0, cx);
            assert_eq!(this.record_track, Some(track), "没到区间末尾别收尾");
            assert_eq!(this.record_punch, Some((0, rate as u64)));

            // 过了区间末尾再等一点余量就收尾。
            // 测试窗口没有音频设备，会话本身收不了尾，但界面必须退出录音状态。
            this.tick_record(1.5, cx);
            assert_eq!(this.record_track, None, "过了区间末尾就该收尾");
            assert_eq!(this.record_punch, None, "下一趟不该沿用上一趟的区间");
            let (text, _) = this.daw_notice.clone().expect("要说明为什么没在录");
            assert!(text.contains("设备"), "提示不对：{text}");
        })
    })
    .expect("窗口没跑起来");
}

#[gpui_kit::test]
fn record_latency_calibration_is_stored_and_bounded(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |this, cx| {
            this.mode = ViewMode::Timeline;
            this.set_record_latency_ms(12.5, cx);
            assert!(
                (this.project.record_latency_ms - 12.5).abs() < 1e-3,
                "合法值要写进工程"
            );
            assert!(
                this.daw_notice
                    .as_ref()
                    .is_some_and(|(text, _)| text.contains("前移")),
                "要说明这个值会影响片段起点"
            );

            // 越界只提示，不改工程：悄悄钳到边界会让人以为校准好了。
            this.set_record_latency_ms(800.0, cx);
            assert!((this.project.record_latency_ms - 12.5).abs() < 1e-3);
            assert!(
                this.daw_notice
                    .as_ref()
                    .is_some_and(|(text, _)| text.contains("范围")),
                "越界要报范围"
            );
        })
    })
    .expect("窗口没跑起来");
}

#[gpui_kit::test]
fn one_looped_session_registers_one_take_per_lap(cx: &mut TestAppContext) {
    // 引擎停下时一次交回三段：同一个文件、offset 依次接上、起点都是选区开头。
    let (handle, view) = window_with_view(cx);

    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |this, cx| {
            this.mode = ViewMode::Timeline;
            let track = this.project.add_track("人声");
            let rate = this.project.sample_rate;
            let span = rate as u64;
            this.export_range = Some((0, span));
            this.loop_selection = true;
            this.record_armed = Some(track);

            let takes = (0..3)
                .map(|lap| {
                    fake_take(
                        "take-loop.wav",
                        lap * span,
                        span,
                        // 起点是引擎报的采样精确位置，三圈一模一样，不再靠对齐补丁。
                        span,
                    )
                })
                .collect();
            this.register_recorded_takes(track, false, takes, cx);

            let (count, starts, offsets, groups, active) = {
                let clips = &this.project.track(track).expect("轨还在").clips;
                (
                    clips.len(),
                    clips.iter().map(|clip| clip.start).collect::<Vec<_>>(),
                    clips.iter().map(|clip| clip.offset).collect::<Vec<_>>(),
                    clips.iter().map(|clip| clip.take_group).collect::<Vec<_>>(),
                    clips.iter().filter(|clip| clip.take_active).count(),
                )
            };
            assert_eq!(count, 3, "三圈该落下三条 take");
            assert!(
                starts.iter().all(|start| *start == span),
                "三条都落在选区开头：{starts:?}"
            );
            assert_eq!(
                offsets,
                vec![0, span, 2 * span],
                "offset 要指向文件里的各圈"
            );
            assert!(
                groups
                    .iter()
                    .all(|group| group.is_some() && *group == groups[0]),
                "三遍要归成一组：{groups:?}"
            );
            assert_eq!(active, 1, "同组只能有一条在播");
            assert!(
                this.project
                    .track(track)
                    .expect("轨还在")
                    .clips
                    .last()
                    .is_some_and(|clip| clip.take_active),
                "最后一遍该是当前 take"
            );
            let text = &this.daw_notice.as_ref().expect("要说明录了几圈").0;
            assert!(text.contains("3 圈"), "提示不对：{text}");
            assert!(text.contains("第 3 遍 take"), "提示不对：{text}");
        })
    })
    .expect("窗口没跑起来");
}

/// 造一个「进程被杀」留下的半截录音：头里的长度还是占位 0，文件里已经有数据。
fn crashed_take(path: &std::path::Path, frames: u64) {
    let mut sink = WavSink::create(path, 48_000, BitDepth::Bits24).unwrap();
    sink.write(&vec![0.2f32; frames as usize * 2]).unwrap();
    // 不调 finish：和被杀的那一趟一样，头里的长度留在 0。
}

#[gpui_kit::test]
fn a_crashed_take_is_picked_back_up_from_its_file(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    let dir = std::env::temp_dir();
    let wav = dir.join(format!("ngy-app-take-active-{}.wav", std::process::id()));
    let marker = dir.join(format!("ngy-app-take-active-{}.json", std::process::id()));
    let frames = 480_u64;
    crashed_take(&wav, frames);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            this.mode = ViewMode::Timeline;
            this.take_marker = Some(marker.clone());
            std::fs::write(&marker, "{}").unwrap();
            let track = this.project.add_track("人声");
            this.pending_take = Some(PendingTake {
                track,
                track_name: "人声".into(),
                path: wav.clone(),
                start: 96_000,
            });

            this.recover_pending_take(window, cx);

            let clips = &this.project.track(track).expect("轨还在").clips;
            assert_eq!(clips.len(), 1, "要登记成一条片段");
            assert_eq!(
                clips[0].length, frames,
                "长度按文件实际内容补，不能信头里的 0"
            );
            assert_eq!(clips[0].start, 96_000, "起点沿用开录时记的位置");
            assert!(clips[0].take, "恢复出来的也是 take");
            assert!(this.pending_take.is_none(), "恢复完就不该再提示");
            assert!(!marker.exists(), "标记用完要删，不然每次启动都问一遍");
            let (text, _) = this.daw_notice.clone().expect("要提示接回结果");
            assert!(text.contains("接回"), "提示不对：{text}");
        })
    })
    .expect("窗口没跑起来");

    let _ = std::fs::remove_file(&wav);
}

#[gpui_kit::test]
fn a_crashed_take_rebuilds_its_track_when_the_project_is_gone(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    let dir = std::env::temp_dir();
    let wav = dir.join(format!("ngy-app-take-rebuild-{}.wav", std::process::id()));
    let marker = dir.join(format!("ngy-app-take-rebuild-{}.json", std::process::id()));
    crashed_take(&wav, 240);

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            this.mode = ViewMode::Timeline;
            this.take_marker = Some(marker.clone());
            // 恢复副本被丢弃：标记里的轨 id 在这个工程里不存在。
            this.pending_take = Some(PendingTake {
                track: 9_999,
                track_name: "贝斯".into(),
                path: wav.clone(),
                start: 0,
            });

            this.recover_pending_take(window, cx);

            assert_eq!(this.project.tracks.len(), 1, "找不到原轨就按名字重建一条");
            assert_eq!(this.project.tracks[0].name, "贝斯");
            assert_eq!(this.project.tracks[0].clips.len(), 1);
        })
    })
    .expect("窗口没跑起来");

    let _ = std::fs::remove_file(&wav);
}
