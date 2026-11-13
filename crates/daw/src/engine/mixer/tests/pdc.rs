//! 延迟补偿：短路径被推后，长路径不用等；发送支路与主路径各算各的；
//! 渲染长度与尾音都不受影响。

use std::sync::atomic::AtomicBool;

use crate::engine::render_samples;

use super::super::pdc::DelayLine;
use super::*;

/// 模拟的插件延迟。
const LATENCY: u32 = 512;
/// 片段长度。
const CLIP: u64 = 2_400;

/// 混固定帧数，返回交错样本。
fn render_frames(project: &Project, frames: usize) -> Vec<f32> {
    let mut mixer = mixer(project, 0);
    let mut block = Vec::new();
    let mut all = Vec::with_capacity(frames * 2);
    let mut done = 0;
    while done < frames {
        let take = (frames - done).min(BLOCK_FRAMES);
        mixer.mix(&mut block, take).unwrap();
        all.extend_from_slice(&block);
        done += take;
    }
    all
}

/// 只留一条轨听得见：静音另一条，路径与补偿量都不变。
fn only(project: &Project, mute: u64, frames: usize) -> Vec<f32> {
    let mut copy = project.clone();
    copy.track_mut(mute).expect("轨不存在").mute = true;
    render_frames(&copy, frames)
}

/// 两轨同源素材：A 的素材从 [`LATENCY`] 帧开始，B 从 0 开始；A 的插入链自报
/// `latency` 帧延迟。
///
/// 真实插件会把 A 的信号整体推后这么多帧，这里改用「素材整体后移」代替：
/// 对混音器来说两者等价——A 的路径上多出 `latency` 帧。
///
/// `tag` 要各用例自己给：并行跑的用例共用一个进程，同名样本会互相覆盖。
fn two_tracks(latency: u32, tag: &str) -> (Project, u64, u64) {
    two_tracks_with(latency, LATENCY as u64, tag)
}

fn two_tracks_with(latency: u32, offset: u64, tag: &str) -> (Project, u64, u64) {
    let source = write_sine(tag, RATE, 1_000.0, 0.06, 0.3);
    let mut project = Project::new("延迟补偿", RATE);
    let a = project.add_track("A");
    let b = project.add_track("B");
    project.add_clip(a, Clip::new(source.clone(), offset, CLIP));
    project.add_clip(b, Clip::new(source, 0, CLIP));
    let slot = project.add_effect(a, EffectKind::Gain).unwrap();
    let slot = project
        .track_mut(a)
        .unwrap()
        .effects
        .iter_mut()
        .find(|item| item.id == slot)
        .unwrap();
    slot.latency_frames = latency;
    (project, a, b)
}

#[test]
fn the_delay_line_shifts_by_exactly_its_length() {
    let mut line = DelayLine::new(4);
    let mut block = vec![
        1.0, -1.0, 2.0, -2.0, 3.0, -3.0, 4.0, -4.0, 5.0, -5.0, 6.0, -6.0,
    ];
    line.process(&mut block);
    assert_eq!(
        &block[..12],
        &[0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, -1.0, 2.0, -2.0],
        "前 4 帧（8 个样本）是空的，材料顺延"
    );
    // 块与块之间要接得上：延迟线是跨块连续的。
    let mut next = vec![7.0, -7.0, 8.0, -8.0];
    line.process(&mut next);
    assert_eq!(next, vec![3.0, -3.0, 4.0, -4.0]);
}

#[test]
fn the_declared_latency_reaches_the_mixer() {
    let (project, a, _) = two_tracks(LATENCY, "pdc-declared");
    assert_eq!(mixer(&project, 0).latency(), LATENCY as u64);

    // 旁通的槽整段直通，不该再按它补延迟。
    let mut bypassed = project.clone();
    bypassed.track_mut(a).unwrap().effects[0].enabled = false;
    assert_eq!(mixer(&bypassed, 0).latency(), 0);
}

/// 插件自报的延迟真的能走到 PDC：用测试 CLAP 插件报的那个数（不是硬编码 512）
/// 建工程，再逐样本验两条路径仍然对齐。
#[test]
fn a_plugin_reported_latency_is_compensated_sample_exactly() {
    let reported = crate::plugin::tests::gain_plugin::LATENCY;
    // A 的素材整体后移「插件自报的帧数」，与它那条路径上的延迟正好相等。
    let (project, a, b) = two_tracks_with(reported, u64::from(reported), "pdc-plugin-reported");
    assert_eq!(mixer(&project, 0).latency(), u64::from(reported));

    let frames = 4_096;
    let a_only = only(&project, b, frames);
    let b_only = only(&project, a, frames);
    let both = render_frames(&project, frames);
    for index in 0..frames * 2 {
        assert!(
            (a_only[index] - b_only[index]).abs() < 1e-6,
            "第 {index} 个样本错位"
        );
        assert!((both[index] - 2.0 * a_only[index]).abs() < 1e-6);
    }
    let head = reported as usize * 2;
    assert!(both[..head].iter().all(|sample| sample.abs() < 1e-6));
}

#[test]
fn a_short_chain_waits_for_the_long_one() {
    let (project, a, b) = two_tracks(LATENCY, "pdc-align");
    let frames = 4_096;
    let a_only = only(&project, b, frames);
    let b_only = only(&project, a, frames);
    let both = render_frames(&project, frames);

    for index in 0..frames * 2 {
        assert!(
            (a_only[index] - b_only[index]).abs() < 1e-6,
            "第 {index} 个样本错位：{} vs {}",
            a_only[index],
            b_only[index]
        );
    }
    // 两轨同相：混音就是单轨的两倍，反过来证明它们没有互相错开。
    for index in 0..frames * 2 {
        assert!((both[index] - 2.0 * a_only[index]).abs() < 1e-6);
    }
    // 两条轨都从第 512 帧才开始出声。
    let head = LATENCY as usize * 2;
    assert!(both[..head].iter().all(|sample| sample.abs() < 1e-6));
    assert!(both[head..].iter().any(|sample| sample.abs() > 0.01));
}

/// 反例：没有声明延迟时两条轨确实错开，说明上一个用例测的不是「本来就对齐」。
#[test]
fn without_the_declaration_the_two_tracks_are_offset() {
    let (project, a, b) = two_tracks(0, "pdc-offset");
    let frames = 4_096;
    let head = LATENCY as usize * 2;
    let a_only = only(&project, b, frames);
    let b_only = only(&project, a, frames);
    assert!(a_only[..head].iter().all(|sample| sample.abs() < 1e-6));
    assert!(b_only[..head].iter().any(|sample| sample.abs() > 0.01));
}

/// 在某条轨上挂一个「自报 `latency` 帧」的槽。
///
/// 测试里没有真会拖延时的效果器：声明的数字只写进模型，于是下面的用例能观察到
/// 的正是**补偿量**本身。真实链路里那段差值由插件自己的延迟填上，两条支路就
/// 在同一帧相加；这里看到它们错开多少，就等于补偿量补了多少。
fn declare_latency(project: &mut Project, track: u64, latency: u32) {
    let slot = project.add_effect(track, EffectKind::Gain).unwrap();
    let slot = project
        .track_mut(track)
        .unwrap()
        .effects
        .iter_mut()
        .find(|item| item.id == slot)
        .unwrap();
    slot.latency_frames = latency;
}

/// 发送到「比主路由更长的辅助总线」：这条支路不能再被推后一次，
/// 否则它会比主路径更晚。
///
/// 旧实现把补偿量加在轨道缓冲上，主路径与发送共用同一个量：这里两条支路
/// 会被推同样多，差值成了 0——插件真拖延时就是「辅助声整整晚 512 帧」。
#[test]
fn a_send_to_a_longer_bus_is_not_delayed_twice() {
    let source = write_sine("pdc-send-long", RATE, 1_000.0, 0.06, 0.3);
    let mut project = Project::new("发送补偿", RATE);
    let track = project.add_track("干");
    project.add_clip(track, Clip::new(source, 0, CLIP));
    let aux = project.add_bus("辅助");
    project.add_send(track, aux, Some(0.0), false).unwrap();
    declare_latency(&mut project, aux, LATENCY);
    assert_eq!(
        mixer(&project, 0).latency(),
        LATENCY as u64,
        "发送支路也决定总延迟"
    );

    let frames = 4_096;
    // 只听干声：辅助总线静音，它的插入链照样算进规划里。
    let mut dry = project.clone();
    dry.track_mut(aux).unwrap().mute = true;
    let dry = render_frames(&dry, frames);

    // 只听发送：推子到底，用 pre-fader 发送把信号送出去。
    let mut wet = project.clone();
    wet.track_mut(track).unwrap().gain_db = MIN_GAIN_DB;
    wet.track_mut(track).unwrap().sends[0].pre_fader = true;
    let wet = render_frames(&wet, frames);

    // 干声要等辅助总线的插入链，发送支路不用：两者正好差一个 `LATENCY`。
    let head = LATENCY as usize * 2;
    assert!(dry[..head].iter().all(|sample| sample.abs() < 1e-6));
    assert!(wet[..head].iter().any(|sample| sample.abs() > 0.01));
    for index in head..frames * 2 {
        assert!(
            (dry[index] - wet[index - head]).abs() < 1e-6,
            "第 {index} 个样本对不上：发送支路应当正好少等 {LATENCY} 帧"
        );
    }
}

/// 反过来：主路由穿过长总线、发送去一条短辅助总线时，被推后的是发送支路。
///
/// 这一条钉住的是「补偿量按连接各算各的」：同一个轨道缓冲要同时满足两条
/// 长短不同的支路，按轨算一个量做不到。
#[test]
fn a_send_to_a_shorter_bus_waits_for_the_long_main_route() {
    let source = write_sine("pdc-send-short", RATE, 1_000.0, 0.06, 0.3);
    let mut project = Project::new("发送补偿", RATE);
    let track = project.add_track("干");
    project.add_clip(track, Clip::new(source, 0, CLIP));
    let long = project.add_bus("长总线");
    project.set_track_output(track, Some(long)).unwrap();
    declare_latency(&mut project, long, LATENCY);
    let short = project.add_bus("短辅助");
    project.add_send(track, short, Some(0.0), false).unwrap();
    assert_eq!(mixer(&project, 0).latency(), LATENCY as u64);

    let frames = 4_096;
    // 只听主路由：静音短辅助总线。
    let mut dry = project.clone();
    dry.track_mut(short).unwrap().mute = true;
    let dry = render_frames(&dry, frames);

    // 只听发送：静音长总线，主路由就没了出口。
    let mut wet = project.clone();
    wet.track_mut(long).unwrap().mute = true;
    let wet = render_frames(&wet, frames);

    let head = LATENCY as usize * 2;
    assert!(wet[..head].iter().all(|sample| sample.abs() < 1e-6));
    assert!(dry[..head].iter().any(|sample| sample.abs() > 0.01));
    for index in head..frames * 2 {
        assert!(
            (wet[index] - dry[index - head]).abs() < 1e-6,
            "第 {index} 个样本对不上：发送支路应当等主路由那条长链"
        );
    }
}

/// 渲染：长度按工程走，不被补偿拖长；开头的空档被跳过，末尾的素材不丢。
#[test]
fn rendering_skips_the_latency_without_losing_the_tail() {
    let (project, ..) = two_tracks(LATENCY, "pdc-render");
    let total = project.length();
    let cancel = AtomicBool::new(false);
    let samples = render_samples(&project, None, &cancel).unwrap();

    assert_eq!(
        samples.len() as u64,
        total * 2,
        "渲染长度要等于工程长度，不能被补偿量撑长"
    );
    // 开头就是素材：延迟的空档已经由预跑掉的那一段抵掉。
    assert!(
        samples[..200].iter().any(|sample| sample.abs() > 0.01),
        "开头多出一段空档，说明没有把整条混音的延迟抵掉"
    );
    // 素材整整 CLIP 帧都在，末尾一段不能被吞。
    let tail = (CLIP as usize - 200) * 2;
    assert!(
        samples[tail..].iter().any(|sample| sample.abs() > 0.01),
        "素材尾部被吞了"
    );
}
