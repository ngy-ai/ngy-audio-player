//! 诊断面板：把关键状态摊平成一段文本，出问题时能自证、也能直接贴进 issue。
//!
//! 只读，不改任何状态；面板关掉之后没有任何后台开销（不做轮询，打开时才拼一次文本）。

use gpui_kit::component::*;
use gpui_kit::*;

use ngy_audio_engine::decode::ffmpeg::ffmpeg_path;
use ngy_daw::engine::BLOCK_FRAMES_HINT;
use ngy_daw::project;

use super::project_recovery::RecoveryStore;
use super::view::PlayerView;

impl PlayerView {
    /// 当前状态的一整段文本。顺序按「先看设备、再看工程、最后看外部依赖」排。
    pub(crate) fn diagnostics_text(&self) -> String {
        let mut lines: Vec<String> = vec!["声波 · 诊断".to_string(), String::new()];

        match &self.daw {
            Some(engine) => {
                let config = engine.config();
                lines.push(format!(
                    "输出设备：{} · {} Hz · {} ch · {}",
                    config.device, config.rate, config.channels, config.sample_format
                ));
                lines.push(format!(
                    "输出模式：{}{} · 块 {} 帧 · {:.1} ms",
                    config.mode.label(),
                    match (config.buffer_ms, config.event_driven) {
                        (Some(buffer), Some(event)) => format!(
                            " · 设备缓冲 {buffer} ms · {}",
                            if event { "事件驱动" } else { "轮询" }
                        ),
                        _ => String::new(),
                    },
                    BLOCK_FRAMES_HINT,
                    BLOCK_FRAMES_HINT as f64 * 1000.0 / f64::from(config.rate.max(1))
                ));
                // 独占没打开时，原因比模式本身更重要：用户点过开关就得知道为什么没生效。
                if let Some(note) = &config.note {
                    lines.push(format!("输出回退：{note}"));
                }
                lines.push(format!(
                    "设备采样率 → 工程采样率：{} → {}{}",
                    config.rate,
                    self.project.sample_rate,
                    if config.rate == self.project.sample_rate {
                        "（无重采样）"
                    } else {
                        "（总线上重采样）"
                    }
                ));
                lines.push(format!("欠载：{} 次", engine.underruns()));
                lines.push(format!(
                    "自动化写入丢弃：{} 点",
                    engine.automation_writes_dropped()
                ));
                if let Some(error) = engine.error() {
                    lines.push(format!("引擎错误：{error}"));
                }
                if let Some(error) = engine.take_output_error() {
                    lines.push(format!("输出设备错误：{error}"));
                }
                // 插件打不开时槽会旁通、工程照播，所以单独列出来，别混进「引擎错误」。
                let plugin_errors = engine.plugin_errors();
                if plugin_errors.is_empty() {
                    lines.push("插件异常：无".to_string());
                } else {
                    lines.push(format!(
                        "插件异常：{} 个（这些槽已旁通）\n  {}",
                        plugin_errors.len(),
                        plugin_errors.join("\n  ")
                    ));
                }
            }
            None => {
                lines.push("输出设备：未打开（多轨引擎没启动：只播放列表时不建引擎）".to_string());
                lines.push(format!("块：{BLOCK_FRAMES_HINT} 帧"));
            }
        }

        lines.push(String::new());
        let buses = self
            .project
            .tracks
            .iter()
            .filter(|track| track.is_bus())
            .count();
        let effects: usize = self
            .project
            .tracks
            .iter()
            .map(|track| track.effects.len())
            .sum();
        let clips: usize = self
            .project
            .tracks
            .iter()
            .map(|track| track.clips.len())
            .sum();
        let takes = self
            .project
            .tracks
            .iter()
            .flat_map(|track| &track.clips)
            .filter(|clip| !clip.take_active)
            .count();
        lines.push(format!(
            "工程：{} Hz · {} 条轨（{} 条总线）· {} 个片段（{} 个被搁下的 take）· {} 个效果",
            self.project.sample_rate,
            self.project.tracks.len(),
            buses,
            clips,
            takes,
            effects
        ));
        lines.push(format!(
            "工程时长：{:.1} 秒 · 标记 {} 个",
            self.project.length() as f64 / f64::from(self.project.sample_rate.max(1)),
            self.project.markers.len()
        ));
        let monitored = self
            .project
            .tracks
            .iter()
            .find(|track| track.monitor && !track.is_bus());
        lines.push(match monitored {
            Some(track) => format!("监听：轨「{}」· {:.1} dB", track.name, track.monitor_db),
            None => "监听：未开".to_string(),
        });
        lines.push(format!(
            "录音：{}",
            match (self.record_track.is_some(), self.record_armed) {
                // 区间录音时把区间写出来：日志里能直接看出这一趟只留了哪一段。
                (true, _) => match self.record_punch {
                    Some((start, end)) => format!(
                        "进行中（区间 {:.3}–{:.3} 秒）",
                        start as f64 / f64::from(self.project.sample_rate.max(1)),
                        end as f64 / f64::from(self.project.sample_rate.max(1))
                    ),
                    None => "进行中".to_string(),
                },
                (false, Some(track)) => format!("待录（预备轨 {track}）"),
                (false, None) => "空闲".to_string(),
            }
        ));
        let plugin_slots = self
            .project
            .tracks
            .iter()
            .flat_map(|track| &track.effects)
            .chain(&self.project.master.effects)
            .filter(|slot| slot.kind.plugin().is_some())
            .count();
        lines.push(format!(
            "插件槽：{plugin_slots} 个（CLAP；工程里只记插件 id 与状态块）"
        ));
        let missing_plugins = self.missing_plugin_ids();
        lines.push(if missing_plugins.is_empty() {
            "缺失插件：无".to_string()
        } else {
            format!(
                "缺失插件：{} 个（这些槽已旁通）· {}",
                missing_plugins.len(),
                missing_plugins.join("、")
            )
        });
        lines.push(format!(
            "插件扫描告警：{} 条",
            self.plugin_catalog.errors.len()
        ));
        let missing = project::missing_sources(&self.project).len();
        lines.push(format!("缺失素材：{missing} 个"));

        lines.push(String::new());
        lines.push(match ffmpeg_path() {
            Some(path) => format!("FFmpeg：{}", path.display()),
            None => "FFmpeg：未安装（只能播内置格式）".to_string(),
        });
        lines.push(match &self.project_path {
            Some(path) => format!(
                "工程文件：{}{}",
                path.display(),
                if self.project_dirty {
                    "（有未保存修改）"
                } else {
                    ""
                }
            ),
            None => "工程文件：尚未保存".to_string(),
        });
        let recovery = RecoveryStore::system().map(|store| store.path().to_path_buf());
        lines.push(match recovery {
            Some(path) if path.is_file() => format!("恢复副本：有（{}）", path.display()),
            Some(path) => format!("恢复副本：无（{}）", path.display()),
            None => "恢复副本：无配置目录".to_string(),
        });

        lines.join("\n")
    }

    /// 「设置 → 诊断面板…」：把文本摊在对话框里，主按钮直接复制到剪贴板。
    pub(super) fn show_diagnostics(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.diagnostics_text();
        let view = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            alert
                .confirm()
                .close_button(true)
                .title("诊断面板")
                .description(text.clone())
                .ok_text("复制到剪贴板")
                .cancel_text("关闭")
                .on_ok({
                    let view = view.clone();
                    let text = text.clone();
                    move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                        if let Some(view) = view.upgrade() {
                            view.update(cx, |this, cx| {
                                this.edit_notice("诊断信息已复制到剪贴板", cx);
                            });
                        }
                        // 复制完就关框：这面板不是用来慢慢读的。
                        true
                    }
                })
        });
    }
}
