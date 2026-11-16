//! 效果槽的单元测试：旁通、增益、重建判据、插件参数查找与 EQ 段号。

use super::*;
use ngy_audio_engine::dsp::EQ_BANDS;

fn slot_params() -> EffectParams {
    EffectParams::default()
}

fn slot(kind: EffectKind) -> EffectSlot {
    EffectSlot::new(1, kind)
}

#[test]
fn bypassed_slots_return_the_input_unchanged() {
    let mut stream = SlotStream::new(&slot(EffectKind::Eq), 48_000);
    stream.enabled = false;
    for value in [0.0, 0.25, -0.75, 1.0] {
        assert_eq!(stream.process(value, -value, None), (value, -value));
    }
}

#[test]
fn gain_slots_multiply_by_the_linear_factor() {
    let mut slot = slot(EffectKind::Gain);
    slot.params = slot_params();
    slot.params.gain_db = 6.0;
    let mut stream = SlotStream::new(&slot, 48_000);

    let (left, right) = stream.process(0.5, -0.5, None);
    let expected = 0.5 * db_to_factor(6.0);
    assert!((left - expected).abs() < 1e-6);
    assert!((right + expected).abs() < 1e-6);
}

#[test]
fn identity_change_forces_a_rebuild() {
    let mut stream = SlotStream::new(&slot(EffectKind::Eq), 48_000);
    // 同一个槽改参数：就地更新。
    let mut next = slot(EffectKind::Eq);
    next.params.eq[0] = 3.0;
    assert!(stream.update_from(&next));
    assert!(stream.dirty);

    // 换成另一种效果：必须重建，Chain 的类型语义变了。
    let other = slot(EffectKind::Compressor);
    assert!(!stream.update_from(&other));
}

/// 一个插件参数描述。只有值会变，形状（id / 范围）在用例里按需改。
fn plugin_param(value: f32) -> PluginParam {
    PluginParam {
        id: 1,
        name: "Gain".into(),
        module: String::new(),
        min: 0.0,
        max: 4.0,
        default: 1.0,
        value,
        stepped: false,
        automatable: true,
    }
}

fn plugin_slot(value: f32) -> EffectSlot {
    let mut slot = EffectSlot::new(
        4,
        EffectKind::Plugin(crate::project::PluginRef::new("test.clap", "id", "插件")),
    );
    slot.plugin_params = vec![plugin_param(value)];
    slot
}

#[test]
fn a_plugin_value_change_is_applied_in_place_but_a_range_change_rebuilds() {
    let mut stream = SlotStream::new(&plugin_slot(1.0), 48_000);
    assert_eq!(stream.plugin_param(0), Some(1.0));

    // 只是值变了：就地同步，下一块推事件给插件。
    let mut next = plugin_slot(2.0);
    assert!(stream.update_from(&next));
    assert!(stream.plugin_dirty, "值变了要标脏，否则事件永远不推");
    assert_eq!(stream.plugin_param(0), Some(2.0));

    // 范围变了：滑块与夹取规则都不一样，必须重建实例。
    next.plugin_params[0].max = 8.0;
    assert!(!stream.update_from(&next));
}

#[test]
fn plugin_parameters_resolve_by_clap_name_and_ignore_unknown_ids() {
    let mut slot = plugin_slot(1.0);
    slot.plugin_params[0].value = 3.5;
    let stream = SlotStream::new(&slot, 48_000);

    let name = crate::automation::effect::plugin_param(1);
    assert_eq!(stream.resolve_param(&name), Some(SlotParam::Plugin(0)));
    assert_eq!(stream.value_of(SlotParam::Plugin(0)), Some(3.5));
    // 内置名字照旧走内置编号，两套命名空间不互相遮住。
    assert_eq!(
        stream.resolve_param(crate::automation::effect::ENABLED),
        Some(SlotParam::Builtin(effect_param::ENABLED))
    );
    assert_eq!(
        stream.resolve_param(&crate::automation::effect::plugin_param(99)),
        None,
        "参数表里没有的 id 不能猜成别的参数"
    );
}

#[test]
fn eq_band_parameters_address_by_offset() {
    let mut stream = SlotStream::new(&slot(EffectKind::Eq), 48_000);
    stream.set_param(effect_param::EQ_BAND_BASE + 5, 6.0);
    assert_eq!(stream.params.eq[5], 6.0);
    assert_eq!(stream.params.eq[4], 0.0);

    // 越界的段号要被忽略，不能 panic。
    stream.set_param(effect_param::EQ_BAND_BASE + EQ_BANDS as u32 + 3, 6.0);
}
