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

#[test]
fn comped_takes_are_heard_in_their_own_ranges() {
    let low = write_sine("comp-low", RATE, 220.0, 1.0, 0.5);
    let high = write_sine("comp-high", RATE, 880.0, 1.0, 0.5);
    let length = Frames::from(RATE);

    let mut project = Project::new("comp", RATE);
    let track = project.add_track("人声");
    let first = project
        .add_take(track, take_clip(low, length))
        .expect("轨还在");
    let _second = project
        .add_take(track, take_clip(high, length))
        .expect("轨还在");
    let group = project.clip(first).expect("第一遍还在").take_group.unwrap();
    // 前半用第一遍（220 Hz），后半仍是当前 take（880 Hz）。
    project
        .set_comp_segment(group, 0, RATE as u64 / 2, first)
        .unwrap();

    let heard = mix_all(&project);
    let half = RATE as usize;
    assert!(heard.len() >= half * 2, "混音结果该覆盖整段工程");
    let (first_half, second_half) = heard.split_at(half);
    assert!(
        tone_energy(first_half, RATE, 220.0) > tone_energy(first_half, RATE, 880.0) * 10.0,
        "前半该是第一遍"
    );
    assert!(
        tone_energy(second_half, RATE, 880.0) > tone_energy(second_half, RATE, 220.0) * 10.0,
        "后半该是当前 take"
    );
}

#[test]
fn a_comp_seam_cross_fades_instead_of_cutting() {
    // 220 Hz 与 877 Hz 在第 20000 帧上的相位差得很远：硬切会留下一次大跳，
    // 10 ms 的等功率交叉淡化不该有。877 Hz 在 48 kHz 上单样本最大斜率约 0.115。
    let low = write_sine("seam-low", RATE, 220.0, 1.0, 0.5);
    let high = write_sine("seam-high", RATE, 877.0, 1.0, 0.5);
    let length = Frames::from(RATE);

    let mut project = Project::new("seam", RATE);
    let track = project.add_track("人声");
    let first = project
        .add_take(track, take_clip(low, length))
        .expect("轨还在");
    let _second = project
        .add_take(track, take_clip(high, length))
        .expect("轨还在");
    let group = project.clip(first).expect("第一遍还在").take_group.unwrap();
    let seam = 20_000;
    project.set_comp_segment(group, 0, seam, first).unwrap();

    // 接缝处确实算出了一条交叉淡化，长度用来框出检查窗口。
    let clips = project.audible_clips(project.track(track).expect("轨还在"));
    let fade = crate::project::Track::overlaps_of(&clips)
        .first()
        .map(|overlap| overlap.length)
        .expect("接缝应当能算出交叉淡化") as usize;
    assert!(fade > 0);

    let heard = mix_all(&project);
    let left: Vec<f32> = heard.chunks_exact(2).map(|frame| frame[0]).collect();
    assert!(left.len() > seam as usize + fade * 2, "混音结果该覆盖整段");

    let from = seam as usize - fade;
    let to = seam as usize + fade;
    let step = left[from..to]
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0f32, f32::max);
    assert!(step < 0.5, "接缝处不该出现台阶，实际最大步进 {step}");

    // 只有重叠、没有淡化的话，两段会一起以满增益播过这 10 ms，电平抬高约 3 dB。
    let seam_rms = rms(&left[from..to]);
    let plain_rms = rms(&left[from - fade * 4..from]);
    assert!(
        (seam_rms / plain_rms - 1.0).abs() < 0.15,
        "交叉淡化期间电平该持平：接缝 {seam_rms}，平段 {plain_rms}"
    );
}

#[test]
fn changing_the_comp_rebuilds_the_decoder() {
    let low = write_sine("comp-rebuild-low", RATE, 220.0, 0.5, 0.5);
    let high = write_sine("comp-rebuild-high", RATE, 880.0, 0.5, 0.5);
    let length = Frames::from(RATE) / 2;

    let mut project = Project::new("comp", RATE);
    let track = project.add_track("人声");
    let first = project
        .add_take(track, take_clip(low, length))
        .expect("轨还在");
    let _second = project
        .add_take(track, take_clip(high, length))
        .expect("轨还在");
    let group = project.clip(first).expect("第一遍还在").take_group.unwrap();

    let mut running = mixer(&project, 0);
    assert!(running.update_from(&project), "工程没变应当只更新系数");
    project
        .set_comp_segment(group, 0, length / 2, first)
        .unwrap();
    assert!(
        !running.update_from(&project),
        "拼版换了素材文件，必须重开解码器而不是沿用旧 WAV"
    );
}
