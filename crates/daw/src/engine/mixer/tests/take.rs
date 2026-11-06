//! 同组 take：只有当前那条进混音器。
//!
//! 两者在时间线上完全重合，一旦都进混音流，听到的就是两遍录音叠在一起；
//! 这里用两个不同频率的正弦各占一遍，看输出里到底剩哪个。

use std::path::PathBuf;

use super::*;

/// 一条录音片段（同起点、同长度，只有内容不同）。
fn take_clip(path: PathBuf, length: Frames) -> Clip {
    let mut clip = Clip::new(path, 0, length);
    clip.take = true;
    clip
}

/// 某个频率上的能量：与正余弦各相关一次再取模，比 FFT 省事。
fn tone_energy(samples: &[f32], rate: u32, freq: f32) -> f32 {
    let (mut re, mut im) = (0.0f32, 0.0f32);
    for (index, frame) in samples.chunks_exact(2).enumerate() {
        let phase = index as f32 / rate as f32 * freq * std::f32::consts::TAU;
        re += frame[0] * phase.cos();
        im += frame[0] * phase.sin();
    }
    (re * re + im * im).sqrt()
}

#[test]
fn only_the_selected_take_reaches_the_mixer() {
    let low = write_sine("take-low", RATE, 220.0, 0.5, 0.5);
    let high = write_sine("take-high", RATE, 880.0, 0.5, 0.5);
    let length = Frames::from(RATE) / 2;

    let mut project = Project::new("take", RATE);
    let track = project.add_track("人声");
    let first = project
        .add_take(track, take_clip(low, length))
        .expect("轨还在");
    let _second = project
        .add_take(track, take_clip(high, length))
        .expect("轨还在");

    // 后录的那条是当前 take：只剩 880。
    let heard = mix_all(&project);
    let high_energy = tone_energy(&heard, RATE, 880.0);
    let low_energy = tone_energy(&heard, RATE, 220.0);
    assert!(high_energy > 0.0, "应当有声音");
    assert!(
        high_energy > low_energy * 10.0,
        "被搁下的 take 不该出声：880={high_energy} 220={low_energy}"
    );

    // 切回第一遍：反过来。
    assert!(project.set_active_take(first));
    let heard = mix_all(&project);
    assert!(
        tone_energy(&heard, RATE, 220.0) > tone_energy(&heard, RATE, 880.0) * 10.0,
        "切回去就该只剩 220"
    );
}

#[test]
fn takes_in_one_group_do_not_cross_fade_into_each_other() {
    // 同组两条都在同一区间：不筛选的话 `overlaps` 会把它们当相邻重叠片段，
    // 给当前那条加一条淡入淡出，开头就会缺一截。
    let path = write_sine("take-overlap", RATE, 440.0, 0.5, 0.5);
    let length = Frames::from(RATE) / 2;

    let mut project = Project::new("take", RATE);
    let track = project.add_track("人声");
    project
        .add_take(track, take_clip(path.clone(), length))
        .expect("轨还在");
    project
        .add_take(track, take_clip(path, length))
        .expect("轨还在");

    let track = project.track(track).expect("轨还在");
    assert!(
        track.overlaps().is_empty(),
        "同组 take 在时间线上重合，但不是「需要交叉淡化」的重叠"
    );
}
