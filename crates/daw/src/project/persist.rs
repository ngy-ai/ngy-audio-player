//! 工程文件读写。
//!
//! 用 JSON 而不是自定义二进制：这个阶段格式还会变，能直接看、能 diff、
//! 出问题时能手工改回来，比省那点体积值钱。等格式稳定再考虑压缩。

use std::ffi::OsString;
use std::path::Path;

use anyhow::{Context, bail};

use super::assets;
use super::model::{FORMAT_VERSION, Project};

/// 写到 `path`。先写同目录的临时文件再改名，写到一半崩溃不会毁掉原工程。
///
/// 落盘前把工程目录里的素材路径改成相对路径：整个目录搬走后仍能打开。
/// 内存里那份不动，保持绝对路径。
pub fn save(project: &Project, path: &Path) -> anyhow::Result<()> {
    let mut to_write = match path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        Some(dir) => assets::relativized(project, dir),
        None => project.clone(),
    };
    // 片段被删 / 挪走之后，内存里可能还留着指向旧位置的拼版区间；
    // 存盘副本先丢掉悬空引用，免得下次加载被校验直接拦下。
    to_write.prune_comps();
    let json = serde_json::to_vec_pretty(&to_write).context("序列化工程失败")?;

    let mut temp: OsString = path.as_os_str().to_owned();
    temp.push(".tmp");
    let temp = std::path::PathBuf::from(temp);

    std::fs::write(&temp, &json).with_context(|| format!("写入工程失败：{}", temp.display()))?;
    std::fs::rename(&temp, path).with_context(|| {
        let _ = std::fs::remove_file(&temp);
        format!("保存工程失败：{}", path.display())
    })
}

pub fn load(path: &Path) -> anyhow::Result<Project> {
    let bytes = std::fs::read(path).with_context(|| format!("读取工程失败：{}", path.display()))?;
    let mut project: Project = serde_json::from_slice(&bytes)
        .with_context(|| format!("解析工程失败：{}", path.display()))?;

    if project.version > FORMAT_VERSION {
        bail!(
            "工程文件版本 {} 比本程序支持的 {FORMAT_VERSION} 新，请升级后再打开",
            project.version
        );
    }
    // 采样率是换算的基准，0 会让后面所有时间都变成 0。
    if project.sample_rate == 0 {
        project.sample_rate = Project::default_rate();
    }
    // 图结构有问题就拒绝加载：静默修补会让用户以为工程没问题，
    // 下次保存反而把错误固化进文件。
    project
        .validate()
        .map_err(|error| anyhow::anyhow!("工程校验失败：{error}"))?;
    project.repair_ids();
    // 相对路径按工程目录解析：之后整套代码都可以把 `Clip.source` 当绝对路径用。
    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        assets::resolve(&mut project, dir);
    }
    Ok(project)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{Clip, EffectKind, FadeCurve, ParamTarget, PluginRef, Send, TrackKind};

    fn temp_path(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("ngy-daw-{}-{tag}.ngyproj", std::process::id()))
    }

    fn sample_project() -> Project {
        let mut project = Project::new("往返测试", 48_000);
        let track = project.add_track("人声");
        project
            .add_clip(track, Clip::new("voice.wav".into(), 4800, 96_000))
            .unwrap();
        project
    }

    #[test]
    fn save_then_load_is_identical() {
        let path = temp_path("roundtrip");
        let project = sample_project();
        save(&project, &path).unwrap();
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.name, project.name);
        assert_eq!(loaded.sample_rate, project.sample_rate);
        assert_eq!(loaded.tracks.len(), 1);
        assert_eq!(loaded.tracks[0].clips[0].length, 96_000);
        assert_eq!(loaded.length(), 100_800);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn save_load_save_is_byte_identical() {
        let path = temp_path("bytes");
        let mut project = sample_project();
        // 新对象也要走同一条序列化路径，缺了字段往返就会变形。
        let bus = project.add_bus("混响");
        let voice = project.tracks[0].id;
        project.add_effect(voice, EffectKind::Eq).unwrap();
        project.add_send(voice, bus, Some(-6.0), false).unwrap();
        project.add_master_effect(EffectKind::Compressor);
        project.master_mut().soft_limit = false;
        project.add_marker(4_800, "第一段");
        project.add_automation(ParamTarget::track_param(voice, "gain"));
        // 拼版区间也要走同一条往返路径：容器换成 HashMap 就会在这里露馅。
        let first_take = project
            .add_take(voice, Clip::new("take-a.wav".into(), 0, 48_000))
            .unwrap();
        let _second_take = project
            .add_take(voice, Clip::new("take-b.wav".into(), 0, 48_000))
            .unwrap();
        let group = project.clip(first_take).unwrap().take_group.unwrap();
        project
            .set_comp_segment(group, 12_000, 24_000, first_take)
            .unwrap();

        save(&project, &path).unwrap();
        let first = std::fs::read(&path).unwrap();
        let loaded = load(&path).unwrap();
        save(&loaded, &path).unwrap();
        let second = std::fs::read(&path).unwrap();
        assert_eq!(first, second, "存 → 读 → 存 之后字节应当不变");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_plugin_slot_round_trips_even_when_the_library_is_missing() {
        let path = temp_path("plugin");
        let mut project = sample_project();
        let voice = project.tracks[0].id;
        let kind = EffectKind::Plugin(PluginRef::new(
            "plugins/reverb.clap",
            "com.example.reverb",
            "混响",
        ));
        let slot = project.add_effect(voice, kind.clone()).unwrap();
        project
            .track_mut(voice)
            .unwrap()
            .effects
            .last_mut()
            .unwrap()
            .plugin_state = Some("AQIDBA==".into());

        save(&project, &path).unwrap();
        let first = std::fs::read(&path).unwrap();
        let loaded = load(&path).unwrap();
        let loaded_slot = &loaded.tracks[0].effects[0];
        assert_eq!(loaded_slot.id, slot);
        assert_eq!(loaded_slot.kind, kind, "插件定位信息不能丢");
        assert_eq!(loaded_slot.plugin_state.as_deref(), Some("AQIDBA=="));
        save(&loaded, &path).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), first, "存→读→存字节不变");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn comp_segments_survive_a_round_trip() {
        let path = temp_path("comp");
        let mut project = sample_project();
        let voice = project.tracks[0].id;
        let first = project
            .add_take(voice, Clip::new("comp-a.wav".into(), 0, 48_000))
            .unwrap();
        let _second = project
            .add_take(voice, Clip::new("comp-b.wav".into(), 0, 48_000))
            .unwrap();
        let group = project.clip(first).unwrap().take_group.unwrap();
        project
            .set_comp_segment(group, 12_000, 36_000, first)
            .unwrap();

        save(&project, &path).unwrap();
        let loaded = load(&path).unwrap();
        assert!(loaded.has_comp(group), "拼版区间要跟着工程一起存下来");
        assert_eq!(loaded.comp_take_at(group, 18_000), Some(first));
        assert_eq!(
            loaded.comp_take_at(group, 40_000),
            None,
            "空档退回当前 take"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn markers_keep_both_positions_and_names() {
        let path = temp_path("markers");
        let mut project = sample_project();
        let first = project.add_marker(0, "");
        let second = project.add_marker(50_400, "副歌");
        project.marker_mut(second).unwrap().color = Some("#ff8800".into());
        project.rename_marker(first, "前奏");
        project.set_marker_position(first, 2_400);

        save(&project, &path).unwrap();
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.markers.len(), 2, "两个标记都要在 JSON 里");
        let a = loaded.marker(first).unwrap();
        assert_eq!((a.position, a.name.as_str()), (2_400, "前奏"));
        let b = loaded.marker(second).unwrap();
        assert_eq!((b.position, b.name.as_str()), (50_400, "副歌"));
        assert_eq!(b.color.as_deref(), Some("#ff8800"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn routing_cycle_is_rejected_on_load() {
        let path = temp_path("cycle");
        let mut project = Project::new("环", 48_000);
        let bus_a = project.add_bus("总线 A");
        let bus_b = project.add_bus("总线 B");
        project.track_mut(bus_a).unwrap().output = Some(bus_b);
        project.track_mut(bus_b).unwrap().output = Some(bus_a);
        // 先绕过 load 的校验把文件写出去，模拟一个「手工改坏」的工程。
        std::fs::write(&path, serde_json::to_vec_pretty(&project).unwrap()).unwrap();

        let error = format!("{:#}", load(&path).unwrap_err());
        assert!(error.contains("工程校验失败"), "{error}");
        assert!(error.contains("成环"), "{error}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_send_to_a_deleted_track_is_rejected_on_load() {
        let path = temp_path("dangling-send");
        let mut project = Project::new("悬空发送", 48_000);
        let track = project.add_track("轨");
        // 直接往模型里塞一条目标不存在的发送，模拟手改过的文件：
        // 界面上删轨会顺手清掉这类引用，文件里留着就说明是外部改的。
        project
            .track_mut(track)
            .unwrap()
            .sends
            .push(Send::new(7_777, 9_999, Some(-6.0), false));
        std::fs::write(&path, serde_json::to_vec_pretty(&project).unwrap()).unwrap();

        let error = format!("{:#}", load(&path).unwrap_err());
        assert!(error.contains("工程校验失败"), "{error}");
        assert!(error.contains("不存在的轨道"), "{error}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn saving_again_does_not_leave_a_temp_file() {
        let path = temp_path("temp");
        let project = sample_project();
        save(&project, &path).unwrap();
        save(&project, &path).unwrap();
        let mut temp = path.as_os_str().to_owned();
        temp.push(".tmp");
        assert!(!std::path::Path::new(&temp).exists());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn clips_without_a_fade_curve_load_as_linear() {
        let path = temp_path("legacy-fade");
        // 升级前的工程里没有 `fade_curve` 这个键，读进来必须还是线性，
        // 否则老工程一打开听感就变了。
        let json = r#"{"version":1,"sample_rate":44100,"tracks":[
            {"id":1,"name":"轨","clips":[{"id":2,"source":"a.wav","start":0,"length":1000}]}
        ]}"#;
        std::fs::write(&path, json).unwrap();

        let project = load(&path).unwrap();
        let clip = &project.tracks[0].clips[0];
        assert_eq!(clip.fade_curve, FadeCurve::Linear);
        assert_eq!(clip.fade_factor(500), 1.0, "没设淡化就不该有衰减");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn take_groups_survive_a_round_trip() {
        let path = temp_path("takes");
        let mut project = Project::new("take", 48_000);
        let track = project.add_track("人声");
        let first = project
            .add_take(track, Clip::new("a.wav".into(), 0, 48_000))
            .unwrap();
        let second = project
            .add_take(track, Clip::new("b.wav".into(), 0, 48_000))
            .unwrap();

        save(&project, &path).unwrap();
        let loaded = load(&path).unwrap();
        let a = loaded.clip(first).unwrap();
        let b = loaded.clip(second).unwrap();
        assert_eq!(a.take_group, b.take_group, "组号要原样读回来");
        assert!(a.take_group.is_some(), "两条同段录音本来就在一组");
        assert!(!a.take_active && b.take_active, "当前 take 也要保持");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn clips_without_take_fields_load_as_plain_material() {
        let path = temp_path("legacy-take");
        // 升级前的工程没有 take 字段：既不在组里，也必须照常出声。
        let json = r#"{"version":1,"sample_rate":44100,"tracks":[
            {"id":1,"name":"轨","clips":[{"id":2,"source":"a.wav","start":0,"length":1000}]}
        ]}"#;
        std::fs::write(&path, json).unwrap();

        let project = load(&path).unwrap();
        let clip = &project.tracks[0].clips[0];
        assert_eq!(clip.take_group, None);
        assert!(clip.take_active, "旧片段默认要在播");
        assert!(clip.plays());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn newer_version_is_rejected() {
        let path = temp_path("future");
        std::fs::write(&path, br#"{"version":999,"sample_rate":48000}"#).unwrap();
        let error = load(&path).unwrap_err().to_string();
        assert!(error.contains("版本"), "{error}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn missing_optional_fields_fall_back_to_defaults() {
        let path = temp_path("minimal");
        let json = r#"{"version":1,"sample_rate":44100,"tracks":[{"id":7,"name":"轨"}]}"#;
        std::fs::write(&path, json).unwrap();
        let project = load(&path).unwrap();
        assert_eq!(project.tracks.len(), 1);
        assert_eq!(project.tracks[0].gain_db, 0.0);
        // 新增字段也要有默认值：旧工程读进来是一条音频轨、直连主总线。
        assert_eq!(project.tracks[0].kind, TrackKind::Audio);
        assert_eq!(project.tracks[0].output, None);
        assert!(project.automation.is_empty() && project.markers.is_empty());
        // 没有 master 字段的旧工程：主推子 0 dB、软限幅默认开。
        assert_eq!(project.master.gain_db, 0.0);
        assert!(project.master.effects.is_empty());
        assert!(project.master.soft_limit);
        // 发号器要越过已有的 id，否则下一次 add_track 会撞号。
        assert!(project.next_id > 7);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn broken_json_reports_the_path() {
        let path = temp_path("broken");
        std::fs::write(&path, b"{ not json").unwrap();
        let error = load(&path).unwrap_err().to_string();
        assert!(error.contains("解析工程失败"), "{error}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn zero_sample_rate_is_repaired() {
        let path = temp_path("zero-rate");
        std::fs::write(&path, br#"{"version":1,"sample_rate":0}"#).unwrap();
        let project = load(&path).unwrap();
        assert_eq!(project.sample_rate, Project::default_rate());
        let _ = std::fs::remove_file(&path);
    }
}
