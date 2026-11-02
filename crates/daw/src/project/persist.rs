//! 工程文件读写。
//!
//! 用 JSON 而不是自定义二进制：这个阶段格式还会变，能直接看、能 diff、
//! 出问题时能手工改回来，比省那点体积值钱。等格式稳定再考虑压缩。

use std::ffi::OsString;
use std::path::Path;

use anyhow::{Context, bail};

use super::model::{FORMAT_VERSION, Project};

/// 写到 `path`。先写同目录的临时文件再改名，写到一半崩溃不会毁掉原工程。
pub fn save(project: &Project, path: &Path) -> anyhow::Result<()> {
    let json = serde_json::to_vec_pretty(project).context("序列化工程失败")?;

    let mut temp: OsString = path.as_os_str().to_owned();
    temp.push(".tmp");
    let temp = std::path::PathBuf::from(temp);

    std::fs::write(&temp, &json)
        .with_context(|| format!("写入工程失败：{}", temp.display()))?;
    std::fs::rename(&temp, path).with_context(|| {
        let _ = std::fs::remove_file(&temp);
        format!("保存工程失败：{}", path.display())
    })
}

pub fn load(path: &Path) -> anyhow::Result<Project> {
    let bytes =
        std::fs::read(path).with_context(|| format!("读取工程失败：{}", path.display()))?;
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
    project.repair_ids();
    Ok(project)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::Clip;

    fn temp_path(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "ngy-daw-{}-{tag}.ngyproj",
            std::process::id()
        ))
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
