//! 片段变速 / 变调：时间线长度、主频，以及编辑路径能不能接上。

use std::path::{Path, PathBuf};

use ngy_audio_engine::decode;

use super::*;
use crate::edit::EditOperation;

/// 数正过零点估主频。只取中间一半，避开 WSOLA 的预热与收尾。
fn frequency(pcm: &[f32], rate: u32) -> f32 {
    let left: Vec<f32> = pcm.chunks_exact(2).map(|frame| frame[0]).collect();
    let middle = &left[left.len() / 4..left.len() * 3 / 4];
    let crossings = middle
        .windows(2)
        .filter(|pair| pair[0] <= 0.0 && pair[1] > 0.0)
        .count();
    crossings as f32 / (middle.len() as f32 / rate as f32)
}

fn decode_all(path: &Path) -> Vec<f32> {
    let mut decoder = decode::open(path, RATE).unwrap();
    let mut out = Vec::new();
    while let Some(chunk) = decoder.next_chunk().unwrap() {
        out.extend_from_slice(&chunk);
    }
    out
}

/// 一个 1 秒左右的正弦片段，按给定倍速 / 半音搭好工程。
fn fitted(tag: &str, seconds: f32, hz: f32, rate: f32, pitch: f32) -> (PathBuf, Project) {
    let path = write_sine(tag, RATE, hz, seconds, 0.2);
    let frames = (RATE as f64 * seconds as f64) as Frames;
    let mut project = Project::new("变速", RATE);
    let track = project.add_track("A");
    let mut clip = Clip::new(path.clone(), 0, frames);
    clip.set_rate(rate);
    clip.set_pitch(pitch);
    project.add_clip(track, clip).unwrap();
    (path, project)
}

#[test]
fn unity_rate_is_still_sample_exact() {
    let (path, project) = fitted("unity", 0.25, 440.0, 1.0, 0.0);
    let source = decode_all(&path);
    let mixed = mix_all(&project);
    assert_eq!(project.length(), source.len() as Frames / 2);
    for (index, (actual, want)) in mixed.iter().zip(&source).enumerate() {
        assert_eq!(actual, want, "第 {index} 个样本：没变速时不该碰样本");
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn half_speed_doubles_the_length_and_keeps_the_pitch() {
    let (path, project) = fitted("half", 1.0, 440.0, 0.5, 0.0);
    assert_eq!(project.length(), 96_000, "半速后时间线翻倍");

    let mixed = mix_all(&project);
    let heard = frequency(&mixed[..project.length() as usize * 2], RATE);
    assert!(
        (heard - 440.0).abs() < 20.0,
        "半速只改时长，音高应仍在 440Hz 附近，实际 {heard}Hz"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn double_speed_halves_the_length_and_keeps_the_pitch() {
    let (path, project) = fitted("double", 1.0, 440.0, 2.0, 0.0);
    assert_eq!(project.length(), 24_000, "两倍速后时间线减半");

    let mixed = mix_all(&project);
    let heard = frequency(&mixed[..project.length() as usize * 2], RATE);
    assert!(
        (heard - 440.0).abs() < 20.0,
        "两倍速不该把音高一起抬上去，实际 {heard}Hz"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn an_octave_up_doubles_the_frequency() {
    let (path, project) = fitted("octave", 1.0, 440.0, 1.0, 12.0);
    assert_eq!(project.length(), 48_000, "变调不改变时长");

    let mixed = mix_all(&project);
    let heard = frequency(&mixed[..project.length() as usize * 2], RATE);
    assert!(
        (heard - 880.0).abs() < 40.0,
        "升八度后主频应翻倍，实际 {heard}Hz"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn half_speed_with_an_octave_up_still_lines_up() {
    // 最极端的组合：重采样要压一半、WSOLA 又要按 0.25 倍速拉长。
    // 时长是两倍，音高是两倍，两者不能互相抵消。
    let (path, project) = fitted("combo", 0.5, 440.0, 0.5, 12.0);
    assert_eq!(project.length(), 48_000, "0.5 秒 × 0.5 倍速 = 1 秒");

    let mixed = mix_all(&project);
    let heard = frequency(&mixed[..project.length() as usize * 2], RATE);
    assert!(
        (heard - 880.0).abs() < 40.0,
        "升八度的音高不能被时长补偿拉回去，实际 {heard}Hz"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn double_speed_has_no_click_and_covers_the_timeline() {
    let (path, project) = fitted("click", 1.0, 440.0, 2.0, 0.0);
    let mixed = mix_all(&project);
    let frames = project.length() as usize;
    let pcm = &mixed[..frames * 2];

    // 正弦每帧的相邻差只有 0.03 左右，块边界若拼接错位会冒出一个大台阶。
    let max_step = pcm
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0f32, f32::max);
    assert!(max_step < 0.2, "两倍速后出现台阶，最大跳变 {max_step}");

    // 时间线末尾仍有声音，说明伸缩器不是提前收尾。
    let tail = rms(&pcm[frames * 2 - 2_000..]);
    assert!(tail > 0.05, "尾部不该提前静音，RMS = {tail}");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn seeking_into_a_rate_clip_maps_the_source_position() {
    let (path, project) = fitted("seek", 1.0, 440.0, 0.5, 0.0);
    // 从 1 秒处起混：半速下半段的素材只走了 0.5 秒，后面还有内容。
    let mut mixer = mixer(&project, RATE as Frames);
    let mut pcm = Vec::new();
    for _ in 0..100 {
        let mut block = Vec::new();
        mixer.mix(&mut block, BLOCK_FRAMES).unwrap();
        pcm.extend_from_slice(&block);
    }

    assert!(rms(&pcm) > 0.05, "seek 后不该是静音");
    let heard = frequency(&pcm, RATE);
    assert!(
        (heard - 440.0).abs() < 20.0,
        "seek 后仍应是 440Hz，实际 {heard}Hz"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn rate_with_split_crossfades_stays_in_range() {
    // 切分会在切点两侧加短交叉淡化；变速后两半仍要落在 [-1, 1]。
    let (path, mut project) = fitted("fade", 1.0, 440.0, 2.0, 0.0);
    let clip_id = project.tracks[0].clips[0].id;
    project.split_clip(clip_id, 12_000).unwrap();

    let mixed = mix_all(&project);
    let peak = mixed
        .iter()
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
    assert!(peak.is_finite() && peak <= 1.0, "peak = {peak}");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn an_edited_clip_is_stretched_after_the_edits() {
    // 编辑路径：整段解码 → 编辑 → 截窗口 → 变速。先剪掉后半再两倍速，
    // 时间线长度按剪完的内容算，尾部不能提前静音。
    let path = write_sine("edited-rate", RATE, 440.0, 1.0, 0.2);
    let frames = RATE as Frames;
    let mut project = Project::new("变速", RATE);
    let track = project.add_track("A");
    let mut clip = Clip::new(path.clone(), 0, frames);
    clip.push_edit(EditOperation::Trim {
        start: 0,
        end: frames / 2,
    });
    clip.set_rate(2.0);
    project.add_clip(track, clip).unwrap();
    assert_eq!(project.length(), 12_000, "剪掉一半再两倍速 = 四分之一秒");

    let mixed = mix_all(&project);
    let rms_tail =
        rms(&mixed[project.length() as usize * 2 - 2_000..project.length() as usize * 2]);
    assert!(rms_tail > 0.05, "尾部不该是静音，RMS = {rms_tail}");

    let heard = frequency(&mixed[..project.length() as usize * 2], RATE);
    assert!((heard - 440.0).abs() < 25.0, "实际 {heard}Hz");
    let _ = std::fs::remove_file(&path);
}
