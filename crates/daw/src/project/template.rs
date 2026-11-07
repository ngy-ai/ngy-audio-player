//! 工程模板：把一份工程剥成「只剩结构」，用来反复新建同类工程。
//!
//! 模板里不该有任何素材引用，也不该带着上一份工程的标记、自动化点和监听状态：
//! 拷到另一台机器上还能直接用，才叫模板。

use super::model::Project;

/// 从工程里取一份模板：保留轨道结构（总线、效果、发送、路由、增益、声像），
/// 去掉片段、标记与自动化曲线。
///
/// 不带任何 `Clip`，所以也就不可能留下指向别人机器的绝对路径。
pub fn template_of(project: &Project) -> Project {
    let mut template = project.clone();
    template.name = format!("{}（模板）", project.name);
    template.markers.clear();
    template.automation.clear();
    // 校准值是这台机器的声卡特性，不该跟着模板走。
    template.record_latency_ms = 0.0;
    for track in &mut template.tracks {
        // 片段一走，take 组、淡入淡出、包络都跟着没了，不用单独清。
        track.clips.clear();
        // 模板是「将来要录的轨」，不该继承上一份工程的静音 / 独奏 / 监听状态：
        // 监听尤其危险，打开模板就开麦会立刻啸叫。
        track.mute = false;
        track.solo = false;
        track.monitor = false;
    }
    template
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{Clip, EffectKind, ParamTarget};

    /// 一份「录过一次的工程」：两条轨 + 总线 + 效果 + 发送 + 标记 + 自动化 + 片段。
    fn recorded_project() -> Project {
        let mut project = Project::new("专辑", 48_000);
        let bus = project.add_bus("混响");
        let voice = project.add_track("人声");
        let guitar = project.add_track("吉他");
        project.add_effect(voice, EffectKind::Compressor).unwrap();
        project.add_send(voice, bus, Some(-6.0), false).unwrap();
        project.track_mut(guitar).unwrap().output = Some(bus);
        project.track_mut(guitar).unwrap().gain_db = -3.0;
        project.track_mut(voice).unwrap().monitor = true;
        project.add_marker(48_000, "主歌");
        project.add_automation(ParamTarget::track_param(voice, "gain"));
        project.record_latency_ms = 12.0;
        for track in [voice, guitar] {
            project
                .add_clip(track, Clip::new("素材.wav".into(), 0, 48_000))
                .unwrap();
        }
        project
    }

    #[test]
    fn a_template_keeps_the_structure_and_drops_every_clip() {
        let project = recorded_project();
        let template = template_of(&project);

        assert_eq!(template.tracks.len(), 3, "轨道与总线一条不少");
        assert_eq!(template.tracks[1].name, "人声");
        assert!(
            template.tracks.iter().all(|track| track.clips.is_empty()),
            "模板里不能有片段"
        );
        assert_eq!(template.tracks[1].effects.len(), 1, "效果链要保留");
        assert_eq!(template.tracks[1].sends.len(), 1, "发送要保留");
        assert_eq!(
            template.tracks[2].output,
            Some(template.tracks[0].id),
            "路由要保留"
        );
        assert!(
            (template.tracks[2].gain_db + 3.0).abs() < 1e-6,
            "推子位置要保留"
        );
    }

    #[test]
    fn a_template_does_not_carry_markers_automation_or_recording_state() {
        let project = recorded_project();
        let template = template_of(&project);

        assert!(
            template.markers.is_empty(),
            "标记是这一份工程的，不该进模板"
        );
        assert!(
            template.automation.is_empty(),
            "自动化曲线指向已经不在的片段"
        );
        assert_eq!(template.record_latency_ms, 0.0, "校准值是这台机器的");
        assert!(!template.tracks[1].monitor, "打开模板不能顺手开麦");
        assert!(template.name.contains("模板"));
        assert!(template.validate().is_ok(), "模板本身必须是合法工程");
    }

    #[test]
    fn a_template_survives_a_save_and_load() {
        let project = recorded_project();
        let template = template_of(&project);
        let path = std::env::temp_dir().join(format!(
            "ngy-daw-template-{}-roundtrip.ngyproj",
            std::process::id()
        ));
        crate::project::save(&template, &path).unwrap();
        let loaded = crate::project::load(&path).unwrap();
        assert_eq!(loaded.tracks.len(), 3);
        assert!(loaded.tracks.iter().all(|track| track.clips.is_empty()));
        let _ = std::fs::remove_file(&path);
    }
}
