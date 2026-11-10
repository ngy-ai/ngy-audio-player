//! 诊断面板：文本要覆盖关键字段，且不因为「没有设备 / 没有工程路径」而缺行。
//!
//! 只验拼出来的文本：面板本身是一个对话框，没有设备时打不开也没多大意义。

use gpui_kit::{AppContext, TestAppContext};

use ngy_daw::project::{Clip, EffectKind, PluginRef};

use super::super::timeline::ViewMode;
use super::harness::window_with_view;

#[gpui_kit::test]
fn diagnostics_text_lists_every_key_field(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |this, _cx| {
            this.mode = ViewMode::Timeline;
            let bus = this.project.add_bus("混响");
            let voice = this.project.add_track("人声");
            this.project
                .add_effect(voice, EffectKind::Compressor)
                .unwrap();
            this.project
                .add_effect(
                    voice,
                    EffectKind::Plugin(PluginRef::new(
                        "plugins/reverb.clap",
                        "com.example.reverb",
                        "混响",
                    )),
                )
                .unwrap();
            this.project
                .add_clip(voice, Clip::new("vox.wav".into(), 0, 48_000))
                .unwrap();
            this.project.add_marker(24_000, "主歌");
            this.project.track_mut(voice).unwrap().monitor = true;
            this.project.track_mut(bus).unwrap();

            let text = this.diagnostics_text();

            // 测试窗口不开音频设备，这一行应当是「未打开」而不是缺失。
            assert!(text.contains("输出设备：未打开"), "缺设备行：{text}");
            assert!(text.contains("块："), "缺块大小：{text}");
            assert!(text.contains("工程：48000 Hz"), "缺采样率：{text}");
            assert!(text.contains("条总线"), "缺总线数：{text}");
            assert!(text.contains("个效果"), "缺效果数：{text}");
            assert!(text.contains("插件槽：1 个"), "缺插件槽数：{text}");
            assert!(text.contains("个片段"), "缺片段数：{text}");
            assert!(text.contains("标记 1 个"), "缺标记数：{text}");
            assert!(text.contains("监听：轨「人声」"), "缺监听状态：{text}");
            assert!(text.contains("录音：空闲"), "缺录音状态：{text}");
            assert!(text.contains("缺失素材：1 个"), "要如实报缺失：{text}");
            assert!(text.contains("FFmpeg："), "缺 ffmpeg 状态：{text}");
            assert!(text.contains("工程文件：尚未保存"), "缺工程路径：{text}");
            assert!(text.contains("恢复副本："), "缺恢复副本状态：{text}");
        })
    })
    .expect("窗口没跑起来");
}

#[gpui_kit::test]
fn diagnostics_text_reports_the_saved_project_path(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);

    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |this, _cx| {
            this.mode = ViewMode::Timeline;
            this.project_path = Some(std::path::PathBuf::from("C:/music/song.ngyproj"));
            this.project_dirty = true;

            let text = this.diagnostics_text();
            assert!(text.contains("song.ngyproj"), "没写工程路径：{text}");
            assert!(text.contains("未保存修改"), "要标出脏状态：{text}");
        })
    })
    .expect("窗口没跑起来");
}
