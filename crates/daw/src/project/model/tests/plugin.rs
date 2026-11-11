//! 插件槽的模型校验：定位信息、状态块上限、以及「插件不在也能打开」。

use std::path::PathBuf;

use super::project;
use crate::project::{EffectKind, MAX_PLUGIN_STATE_BYTES, PluginRef, Project};

fn plugin_slot(project: &mut Project, track: u64) -> u64 {
    project
        .add_effect(
            track,
            EffectKind::Plugin(PluginRef::new("plugins/fx.clap", "com.example.fx", "混响")),
        )
        .expect("轨还在")
}

#[test]
fn a_missing_plugin_does_not_block_loading() {
    // ADR 0009：工程要能在没装这块插件的机器上打开。加载时只校验 JSON 自洽，
    // 「动态库在不在」是运行时的事，由槽旁通 + 界面提示处理。
    let mut project = project();
    let track = project.add_track("人声");
    plugin_slot(&mut project, track);
    assert!(project.validate().is_ok(), "插件文件不存在也该能打开工程");
}

#[test]
fn an_empty_plugin_id_or_path_is_rejected() {
    let mut project = project();
    let track = project.add_track("人声");
    let slot = plugin_slot(&mut project, track);

    {
        let effects = &mut project.track_mut(track).unwrap().effects;
        match &mut effects[0].kind {
            EffectKind::Plugin(plugin) => plugin.id.clear(),
            _ => unreachable!(),
        }
        assert_eq!(effects[0].id, slot);
    }
    let error = project.validate().unwrap_err();
    assert!(error.contains("插件 id"), "{error}");

    {
        let effects = &mut project.track_mut(track).unwrap().effects;
        match &mut effects[0].kind {
            EffectKind::Plugin(plugin) => {
                plugin.id = "com.example.fx".into();
                plugin.path = PathBuf::new();
            }
            _ => unreachable!(),
        }
    }
    let error = project.validate().unwrap_err();
    assert!(error.contains("动态库路径"), "{error}");
}

#[test]
fn plugin_state_belongs_only_to_plugin_slots_and_has_a_ceiling() {
    let mut project = project();
    let track = project.add_track("人声");
    let builtin = project.add_effect(track, EffectKind::Eq).unwrap();
    let plugin = plugin_slot(&mut project, track);

    {
        let effects = &mut project.track_mut(track).unwrap().effects;
        effects[0].plugin_state = Some("AAAA".into());
    }
    let error = project.validate().unwrap_err();
    assert!(error.contains("内置效果"), "{error}");

    {
        // base64 是原始长度的 4/3，这里按编码后的长度估，不必解码。
        let effects = &mut project.track_mut(track).unwrap().effects;
        effects[0].plugin_state = None;
        effects[1].plugin_state = Some("A".repeat(MAX_PLUGIN_STATE_BYTES / 3 * 4 + 5));
    }
    let error = project.validate().unwrap_err();
    assert!(error.contains("状态块超过"), "{error}");

    {
        let effects = &mut project.track_mut(track).unwrap().effects;
        effects[1].plugin_state = Some("AA==".into());
        assert_eq!(effects[0].id, builtin);
        assert_eq!(effects[1].id, plugin);
    }
    assert!(project.validate().is_ok());
}

#[test]
fn a_plugin_parameter_table_is_checked_and_round_trips() {
    use crate::project::{MAX_PLUGIN_PARAM_NAME, MAX_PLUGIN_PARAMS, PluginParam};

    fn param(id: u32) -> PluginParam {
        PluginParam {
            id,
            name: format!("参数 {id}"),
            module: String::new(),
            min: 0.0,
            max: 1.0,
            default: 0.5,
            value: 0.5,
            stepped: false,
            automatable: true,
        }
    }

    let mut project = project();
    let track = project.add_track("人声");
    let slot = plugin_slot(&mut project, track);
    let effects = &mut project.track_mut(track).unwrap().effects;
    effects[0].plugin_params = vec![param(1), param(2)];
    assert_eq!(
        project.track(track).unwrap().effects[0].plugin_param_index(2),
        Some(1)
    );
    project.validate().expect("合法参数表要能通过");

    // 存 → 读：参数表是工程数据，重开后界面还要拿它画面板。
    let json = serde_json::to_string(&project).unwrap();
    let parsed: Project = serde_json::from_str(&json).unwrap();
    assert_eq!(
        parsed.track(track).unwrap().effects[0].plugin_params.len(),
        2
    );

    // 范围反了：滑块会拿到 min > max，加载时就拦下。
    project.track_mut(track).unwrap().effects[0].plugin_params[0].max = -1.0;
    let error = project.validate().unwrap_err();
    assert!(error.contains("范围不合法"), "{error}");
    project.track_mut(track).unwrap().effects[0].plugin_params[0].max = 1.0;

    // 名字过长：面板与曲线标题都会被撑坏。
    project.track_mut(track).unwrap().effects[0].plugin_params[0].name =
        "长".repeat(MAX_PLUGIN_PARAM_NAME + 1);
    let error = project.validate().unwrap_err();
    assert!(error.contains("名字超过"), "{error}");
    project.track_mut(track).unwrap().effects[0].plugin_params[0].name = "短".into();

    // 条数超过码位预算。
    project.track_mut(track).unwrap().effects[0].plugin_params =
        (0..=MAX_PLUGIN_PARAMS as u32).map(param).collect();
    let error = project.validate().unwrap_err();
    assert!(error.contains("超过 256 个"), "{error}");

    // 内置效果不该带参数表。
    let builtin = project.add_effect(track, EffectKind::Gain).unwrap();
    {
        let effects = &mut project.track_mut(track).unwrap().effects;
        let slot_index = effects.iter().position(|item| item.id == slot).unwrap();
        effects[slot_index].plugin_params.clear();
        let builtin_index = effects.iter().position(|item| item.id == builtin).unwrap();
        effects[builtin_index].plugin_params = vec![param(3)];
    }
    let error = project.validate().unwrap_err();
    assert!(error.contains("带了插件参数表"), "{error}");
}

#[test]
fn master_plugin_slots_are_validated_too() {
    let mut project = project();
    let id = project.add_master_effect(EffectKind::Plugin(PluginRef::new(
        "master.clap",
        "",
        "母带",
    )));
    let error = project.validate().unwrap_err();
    assert!(error.contains("主总线"), "{error}");
    assert!(error.contains("插件 id"), "{error}");
    assert!(id > 0);
}
