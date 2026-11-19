//! 顶部菜单栏：文件 / 编辑 / 播放 / 视图 / 设置。
//! 每一项的回调都送回 `MenuAction`，由 `run_menu_action` 统一分发。

use super::*;

use ngy_audio_engine::output::OutputMode;

use super::super::ab_loop::AbPoint;

impl PlayerView {
    pub(in crate::ui::player_view) fn render_menu_bar(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let view = cx.entity().downgrade();
        let top = |id: &'static str, label: &'static str| {
            Button::new(id).ghost().small().compact().label(label)
        };

        let (shell_label, shell_icon, shell_checked) = self.default_player_entry();
        // 非 Windows 没有「默认播放器」这回事，整个「设置」菜单都不出现。
        let supports_shell = !matches!(self.shell_status, shell::Status::Unsupported);
        let total = shell::extensions().len();
        // 状态行：登记是「能不能出现」，默认是「真的抢到没有」，两者分开说。
        let status_text = match self.shell_status {
            shell::Status::Unsupported => String::new(),
            shell::Status::Absent => format!("已登记关联：0/{total} 个格式"),
            shell::Status::Registered { defaults, .. } if defaults > 0 => {
                format!("已登记关联：{total}/{total} 个格式 · 已默认 {defaults}")
            }
            shell::Status::Registered { .. } => format!("已登记关联：{total}/{total} 个格式"),
        };
        let auto_maintain = self.auto_maintain;

        let file_view = view.clone();
        // 菜单项只能拿 `Copy` 的值，勾选状态在建菜单时就得读出来。
        let export_normalize = self.export_normalize;
        let export_depth = self.export_depth;
        let export_bitrate = self.export_bitrate;
        let render_preset = self.render_preset;
        let export_segment_head = self.export_segment_head;
        let export_stems = self.export_stems;
        let export_stem_bus = self.stem_include_bus;
        let export_dither = self.export_dither;
        let available_export = available_export_formats();
        let file_menu = top("menu-file-button", "文件").dropdown_menu(move |menu, _, _| {
            menu.item(menu_item(
                &file_view,
                MenuAction::NewProject,
                "新建工程…",
                None,
                false,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::OpenProject,
                "打开工程…",
                None,
                false,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::SaveProject,
                "保存工程…",
                None,
                false,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::RelinkSources,
                "重新定位素材…",
                None,
                false,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::CollectSources,
                "收集素材到工程目录…",
                None,
                false,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::AssetPool,
                "素材池…",
                None,
                false,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::SaveAsTemplate,
                "保存为模板…",
                None,
                false,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::NewFromTemplate,
                "从模板新建…",
                None,
                false,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::SaveSnapshot,
                "留一份快照",
                None,
                false,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::RestoreSnapshot,
                "恢复快照…",
                None,
                false,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::RenderProject,
                "导出工程…",
                None,
                false,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::RenderSegments,
                "按标记分段导出…",
                None,
                false,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::ToggleSegmentHead,
                segment_head_menu_label(export_segment_head),
                None,
                export_segment_head,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::SetExportRange,
                "设置导出区间…",
                None,
                false,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::CycleExportNormalize,
                normalize_menu_label(export_normalize),
                None,
                export_normalize != Normalize::Off,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::CycleExportDepth,
                depth_menu_label(export_depth),
                None,
                export_depth == BitDepth::Bits24,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::CycleExportBitrate,
                bitrate_menu_label(export_bitrate),
                None,
                false,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::CycleRenderPreset,
                preset_menu_label(render_preset),
                None,
                render_preset != RenderPreset::Manual,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::SaveCustomPreset,
                "保存当前设置为自定义预设",
                None,
                false,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::CycleExportDither,
                dither_menu_label(export_dither),
                None,
                false,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::ToggleExportStems,
                stems_menu_label(export_stems),
                None,
                export_stems,
            ))
            // 分轨关着时口径没意义，灰掉但仍显示：用户得看得出这一项在哪。
            .item(
                menu_item(
                    &file_view,
                    MenuAction::ToggleStemBus,
                    stem_bus_menu_label(export_stem_bus),
                    None,
                    export_stem_bus,
                )
                .disabled(!export_stems),
            )
            // 纯状态行：告诉用户这台机器上哪些格式真的能导。
            .item(PopupMenuItem::new(available_export.clone()).disabled(true))
            .item(menu_item(
                &file_view,
                MenuAction::RevealLastExport,
                "定位上次导出的文件",
                Some(IconName::FolderOpen),
                false,
            ))
            .separator()
            .item(menu_item(
                &file_view,
                MenuAction::OpenFiles,
                "打开文件…",
                Some(IconName::FilePlus),
                false,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::OpenFolder,
                "打开文件夹…",
                Some(IconName::FolderOpen),
                false,
            ))
            .separator()
            .item(menu_item(
                &file_view,
                MenuAction::LoadLyrics,
                "加载歌词…",
                Some(IconName::FileText),
                false,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::ConvertFormats,
                "格式转换…",
                Some(IconName::ArrowRightLeft),
                false,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::WaveformEditor,
                "波形与导出…",
                None,
                false,
            ))
            .item(menu_item(
                &file_view,
                MenuAction::SpectralRepair,
                "频谱修复…",
                None,
                false,
            ))
            .separator()
            .item(menu_item(&file_view, MenuAction::Quit, "退出", None, false))
        });

        let edit_view = view.clone();
        let can_undo = self.can_undo();
        let can_redo = self.can_redo();
        let snap_on = self.timeline_snap;
        // A/B 重复只属于播放列表：多轨视图有标尺选区循环，两套循环会互相改位置。
        let ab_available = self.mode == ViewMode::Player;
        let ab_a_label = self.ab_menu_label(AbPoint::A);
        let ab_b_label = self.ab_menu_label(AbPoint::B);
        let ab_on = self.ab_loop_range().is_some();
        let ab_has_points = self.ab_start.is_some() || self.ab_end.is_some();
        let edit_menu = top("menu-edit-button", "编辑").dropdown_menu(move |menu, _, _| {
            menu.item(
                menu_item(&edit_view, MenuAction::Undo, "撤销", None, false).disabled(!can_undo),
            )
            .item(menu_item(&edit_view, MenuAction::Redo, "重做", None, false).disabled(!can_redo))
            .separator()
            .item(
                menu_item(
                    &edit_view,
                    MenuAction::SetLoopA,
                    ab_a_label.clone(),
                    None,
                    false,
                )
                .disabled(!ab_available),
            )
            .item(
                menu_item(
                    &edit_view,
                    MenuAction::SetLoopB,
                    ab_b_label.clone(),
                    None,
                    false,
                )
                .disabled(!ab_available),
            )
            .item(
                menu_item(
                    &edit_view,
                    MenuAction::ClearAbLoop,
                    "清除 A/B 重复",
                    None,
                    ab_on,
                )
                .disabled(!ab_available || !ab_has_points),
            )
            .separator()
            .item(menu_item(
                &edit_view,
                MenuAction::ToggleSnap,
                if snap_on {
                    "吸附：开（按住 Shift 临时关闭）"
                } else {
                    "吸附：关"
                },
                None,
                snap_on,
            ))
            .separator()
            .item(menu_item(
                &edit_view,
                MenuAction::OpenKeymap,
                "快捷键映射…",
                None,
                false,
            ))
            .item(menu_item(
                &edit_view,
                MenuAction::ResetKeymap,
                "恢复默认键位",
                None,
                false,
            ))
            .item(menu_item(
                &edit_view,
                MenuAction::ImportKeymap,
                "导入键位表…",
                None,
                false,
            ))
            .item(menu_item(
                &edit_view,
                MenuAction::ExportKeymap,
                "导出键位表…",
                None,
                false,
            ))
        });

        let play_view = view.clone();
        let replay_gain = self.replay_gain;
        let speed = self.speed;
        let play_menu = top("menu-play-button", "播放").dropdown_menu(move |menu, window, cx| {
            let menu = menu
                .item(menu_item(
                    &play_view,
                    MenuAction::ToggleReplayGain,
                    "重放增益（ReplayGain）",
                    None,
                    replay_gain,
                ))
                .separator()
                .item(menu_item(
                    &play_view,
                    MenuAction::AudioEffects,
                    "音频效果…",
                    None,
                    false,
                ));
            let speed_view = play_view.clone();
            menu.submenu_with_icon(None, "播放速度", window, cx, move |menu, _, _| {
                SPEEDS.iter().fold(menu, |menu, value| {
                    menu.item(menu_item(
                        &speed_view,
                        MenuAction::SetSpeed(*value),
                        speed_label(*value),
                        None,
                        (speed - value).abs() < 0.001,
                    ))
                })
            })
        });

        let theme_view = view.clone();
        let dark = self.dark;
        let timeline = self.mode == ViewMode::Timeline;
        let view_menu = top("menu-view-button", "视图").dropdown_menu(move |menu, _, _| {
            menu.item(menu_item(
                &theme_view,
                MenuAction::ToggleTimeline,
                "多轨时间线",
                None,
                timeline,
            ))
            .separator()
            .item(menu_item(
                &theme_view,
                MenuAction::ToggleTheme,
                "深色模式",
                None,
                dark,
            ))
        });

        let settings_view = view;
        let exclusive_output = self.output_mode == OutputMode::Exclusive;
        let settings_menu = top("menu-settings-button", "设置").dropdown_menu(move |menu, _, _| {
            menu.item(menu_item(
                &settings_view,
                MenuAction::DefaultPlayer,
                shell_label.clone(),
                Some(shell_icon),
                shell_checked,
            ))
            .item(menu_item(
                &settings_view,
                MenuAction::OpenDefaultApps,
                "打开系统默认应用设置",
                None,
                false,
            ))
            .separator()
            .item(menu_item(
                &settings_view,
                MenuAction::Unregister,
                "移除本程序的文件关联",
                None,
                false,
            ))
            .separator()
            .item(menu_item(
                &settings_view,
                MenuAction::ToggleAutoMaintain,
                "启动时自动维护关联",
                None,
                auto_maintain,
            ))
            .separator()
            .item(menu_item(
                &settings_view,
                MenuAction::ToggleExclusiveOutput,
                if exclusive_output {
                    "独占输出：开（设备被本程序独占）"
                } else {
                    "独占输出：关（跟随系统混音）"
                },
                None,
                exclusive_output,
            ))
            .separator()
            .item(menu_item(
                &settings_view,
                MenuAction::Diagnostics,
                "诊断面板…",
                None,
                false,
            ))
            .item(menu_item(
                &settings_view,
                MenuAction::ScanPlugins,
                "扫描 CLAP 插件…",
                None,
                false,
            ))
            .separator()
            .item(PopupMenuItem::new(status_text.clone()).disabled(true))
        });

        // `Button` 是 RenderOnce，挂不上 test_support；包一层给它一个可点中的身份。
        let slot = |id: &'static str, menu: AnyElement| div().id(id).test_support().child(menu);

        h_flex()
            .gap_1()
            .items_center()
            .child(slot("menu-file", file_menu.into_any_element()))
            .child(slot("menu-edit", edit_menu.into_any_element()))
            .child(slot("menu-play", play_menu.into_any_element()))
            .child(slot("menu-view", view_menu.into_any_element()))
            .when(supports_shell, |this| {
                this.child(slot("menu-settings", settings_menu.into_any_element()))
            })
    }
}
