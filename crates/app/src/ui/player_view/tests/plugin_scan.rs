//! 插件目录：缓存 / 超时 / 菜单排序，以及「从清单里选一个加槽」的界面回归。

use core::prelude::v1::test;

use std::path::PathBuf;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext, TestAppContext};

use ngy_daw::plugin::{PluginCache, PluginInfo, ScanReport};
use ngy_daw::project::{self, EffectKind, PluginParam, PluginRef};

use super::super::mixer::SlotOwner;
use super::super::plugin_scan::{
    MAX_MENU_PLUGINS, PluginCatalog, SCAN_TIMEOUT, plugin_label, set_slot_plugin_info,
};
use super::super::timeline::ViewMode;
use super::harness::window_with_view;

fn info(id: &str, name: &str, vendor: &str) -> PluginInfo {
    let mut item = PluginInfo::new(PathBuf::from("test.clap"), id, name);
    item.vendor = vendor.to_string();
    item
}

fn temp_path(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("ngy-app-plugins-{}-{tag}.json", std::process::id()))
}

#[test]
fn catalog_persists_a_scan_and_ignores_stale_or_timed_out_reports() {
    let path = temp_path("cache");
    let mut catalog = PluginCatalog::default();
    catalog.set_cache_path(path.clone());
    let entry = info("com.example.fx", "混响", "Acme");

    // 用户连点两次「扫描」：上一轮的迟到结果不能覆盖新一轮。
    let first = catalog.begin();
    let second = catalog.begin();
    let stale = ScanReport {
        plugins: vec![info("old", "旧插件", "")],
        errors: Vec::new(),
    };
    assert!(!catalog.apply_report(stale, first), "旧一轮的结果要丢掉");
    assert!(catalog.apply_report(
        ScanReport {
            plugins: vec![entry.clone()],
            errors: Vec::new(),
        },
        second
    ));
    assert!(!catalog.scanning);
    assert_eq!(catalog.plugins, vec![entry.clone()]);
    assert_eq!(
        PluginCache::load(&path)
            .find("com.example.fx")
            .unwrap()
            .name,
        "混响",
        "扫描结果要落进配置目录的缓存"
    );

    let mut reloaded = PluginCatalog::default();
    reloaded.set_cache_path(path.clone());
    reloaded.load();
    assert_eq!(reloaded.plugins, catalog.plugins, "重启后不重扫也有清单");

    // 超时是「放弃这次结果」，不是杀线程：迟到的报告仍然不能写回来。
    let third = reloaded.begin();
    let later = std::time::Instant::now() + SCAN_TIMEOUT + std::time::Duration::from_secs(1);
    assert!(reloaded.timed_out_at(later));
    assert!(!reloaded.scanning);
    assert!(!reloaded.apply_report(
        ScanReport {
            plugins: vec![info("late", "迟到", "")],
            errors: Vec::new(),
        },
        third
    ));
    assert_eq!(reloaded.plugins, vec![entry]);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn menu_entries_sort_by_name_and_cap_the_length() {
    let mut catalog = PluginCatalog::default();
    for index in (0..MAX_MENU_PLUGINS + 6).rev() {
        catalog
            .plugins
            .push(info(&format!("id{index}"), &format!("插件{index:02}"), ""));
    }
    let entries = catalog.menu_entries();
    assert_eq!(entries.len(), MAX_MENU_PLUGINS);
    assert_eq!(entries[0].name, "插件00", "菜单按名字排，不是按扫描顺序");
    assert_eq!(entries[1].name, "插件01");
    assert_eq!(
        plugin_label(&info("com.example.fx", "", "")),
        "com.example.fx",
        "没名字时退回 id"
    );
    assert_eq!(plugin_label(&info("id", "混响", "Acme")), "混响（Acme）");
}

#[gpui_kit::test]
fn picking_a_plugin_from_the_catalog_adds_a_persistable_slot(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    let path = temp_path("project.ngyproj");

    let project = cx
        .update_window(handle.into(), |_, _, cx| {
            view.update(cx, |this, cx| {
                this.mode = ViewMode::Timeline;
                let track = this.project.add_track("人声");
                this.plugin_catalog.plugins = vec![info("com.example.fx", "混响", "Acme")];
                this.add_plugin_from_catalog(SlotOwner::Track(track), 0, cx);
                assert!(this.missing_plugin_ids().is_empty(), "清单里有就不算缺失");
                this.project.clone()
            })
        })
        .expect("窗口没跑起来");

    let slot = &project.tracks[0].effects[0];
    let EffectKind::Plugin(reference) = &slot.kind else {
        panic!("加进来的应当是插件槽");
    };
    assert_eq!(reference.id, "com.example.fx");
    assert_eq!(reference.name, "混响");

    project::save(&project, &path).unwrap();
    let loaded = project::load(&path).unwrap();
    assert_eq!(
        loaded.tracks[0].effects[0].kind, slot.kind,
        "存盘重开后插件定位信息不能丢"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_reported_latency_and_parameter_table_land_on_the_slot() {
    // 内核那边验过「插件扩展能读出 128 帧 / 枚举出参数」，这里验「这些都真的落到
    // 工程里」：PDC 规划读的是 EffectSlot.latency_frames，面板读的是 plugin_params，
    // 都不是运行时实例。
    let mut project = ngy_daw::project::Project::new("延迟", 48_000);
    let track = project.add_track("A");
    let slot = project
        .add_effect(
            track,
            EffectKind::Plugin(PluginRef::new("test.clap", "id", "插件")),
        )
        .unwrap();
    let params = vec![PluginParam {
        id: 7,
        name: "增益".into(),
        module: String::new(),
        min: 0.0,
        max: 2.0,
        default: 1.0,
        value: 1.0,
        stepped: false,
        automatable: true,
    }];
    set_slot_plugin_info(&mut project, slot, 128, &params);

    let stored = &project.tracks[0].effects[0];
    assert_eq!(stored.latency_frames, 128);
    assert_eq!(stored.plugin_params, params, "参数表要原样落进工程");
    project.validate().expect("延迟与参数表都要在合法范围内");
}

#[gpui_kit::test]
fn plugin_states_are_applied_by_slot_id_and_survive_a_save(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    let path = temp_path("states.ngyproj");

    let project = cx
        .update_window(handle.into(), |_, _, cx| {
            view.update(cx, |this, _cx| {
                let track = this.project.add_track("人声");
                let first = this
                    .project
                    .add_effect(
                        track,
                        EffectKind::Plugin(PluginRef::new("a.clap", "a", "A")),
                    )
                    .unwrap();
                let second = this
                    .project
                    .add_effect(
                        track,
                        EffectKind::Plugin(PluginRef::new("b.clap", "b", "B")),
                    )
                    .unwrap();
                // 删掉第一个槽：下标会错位，按 id 回写才不会把状态写到错误的槽上。
                this.project.remove_effect(track, first);
                this.apply_plugin_states(&[
                    (first, "AAAA".to_string()),
                    (second, "AQIDBA==".to_string()),
                ]);
                assert_eq!(
                    this.project.tracks[0].effects[0].plugin_state.as_deref(),
                    Some("AQIDBA==")
                );
                this.project.clone()
            })
        })
        .expect("窗口没跑起来");

    project::save(&project, &path).unwrap();
    let loaded = project::load(&path).unwrap();
    assert_eq!(
        loaded.tracks[0].effects[0].plugin_state.as_deref(),
        Some("AQIDBA=="),
        "存盘重开后插件状态块不能丢"
    );
    let _ = std::fs::remove_file(&path);
}

#[gpui_kit::test]
fn an_uninstalled_plugin_is_named_in_diagnostics(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    cx.update_window(handle.into(), |_, _, cx| {
        view.update(cx, |this, cx| {
            this.mode = ViewMode::Timeline;
            let track = this.project.add_track("人声");
            this.add_mixer_effect(
                SlotOwner::Track(track),
                EffectKind::Plugin(PluginRef::new("gone.clap", "com.example.gone", "老混响")),
                cx,
            );
            // 清单里没有这个插件：工程照开，但要能说清缺的是哪一个。
            assert_eq!(this.missing_plugin_ids(), vec!["老混响".to_string()]);
            let text = this.diagnostics_text();
            assert!(text.contains("缺失插件：1 个"), "{text}");
            assert!(text.contains("老混响"), "{text}");

            // 素材和插件同时缺时，两个提示都要留着，不能被后写的盖掉。
            this.daw_notice = Some(("素材缺失：vox.wav".to_string(), std::time::Instant::now()));
            this.notice_missing_plugins(cx);
            let (notice, _) = this.daw_notice.clone().unwrap();
            assert!(notice.contains("素材缺失"), "{notice}");
            assert!(notice.contains("插件缺失"), "{notice}");
        })
    })
    .expect("窗口没跑起来");
}

#[gpui_kit::test]
fn the_add_effect_menu_lists_scanned_plugins_and_accepts_a_click(cx: &mut TestAppContext) {
    let (handle, view) = window_with_view(cx);
    let track = cx
        .update_window(handle.into(), |_, window, cx| {
            view.update(cx, |this, cx| {
                this.mode = ViewMode::Timeline;
                let track = this.project.add_track("人声");
                this.plugin_catalog.plugins = vec![info("com.example.fx", "混响", "Acme")];
                this.sync_track_sliders(window, cx);
                this.toggle_mixer(window, cx);
                track
            })
        })
        .expect("窗口没跑起来");

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |_, cx| cx.notify());
        window.render_frame(cx);
        window.click(format!("daw-mixer-add-effect:{track}"), cx);
        window.render_frame(cx);
        let item = format!("daw-mixer-plugin:{track}:0");
        assert!(
            window.try_find(item.clone()).is_some(),
            "菜单里要列出扫描到的插件"
        );
        window.click(item, cx);
        window.render_frame(cx);
    })
    .expect("菜单没弹出来");

    let project = cx.update(|app| view.read(app).project.clone());
    assert_eq!(project.tracks[0].effects.len(), 1, "点一下只加一个槽");
    assert!(matches!(
        project.tracks[0].effects[0].kind,
        EffectKind::Plugin(_)
    ));
}
