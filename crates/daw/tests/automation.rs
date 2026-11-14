//! 自动化回放的端到端用例：曲线真的在离线渲染里生效。
//!
//! 盯三件事：斜坡画出来的包络和曲线一致；模式关掉之后参数立刻回到手动值；
//! 空曲线等于没写自动化。实时路径与离线共用同一份求值，这里验的就是那一份。

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use ngy_audio_engine::decode;
use ngy_daw::automation::{PARAM_GAIN, PARAM_PAN, effect, value_at};
use ngy_daw::engine::render_wav;
use ngy_daw::project::{
    AutomationMode, AutomationPoint, Clip, Curve, EffectKind, ParamTarget, Project, fader_factor,
};

const RATE: u32 = 48_000;

fn sample(name: &str) -> Option<PathBuf> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata")
        .join(name);
    path.is_file().then_some(path)
}

/// 一秒的工程：一条轨、一段样本。调用方自己往上加自动化。
fn one_second_project() -> Option<Project> {
    let tone = sample("tone.wav")?;
    let mut project = Project::new("自动化", RATE);
    let track = project.add_track("轨");
    project.add_clip(track, Clip::new(tone, 0, RATE as u64));
    Some(project)
}

fn track_id(project: &Project) -> u64 {
    project.tracks[0].id
}

/// 给第 0 条轨的某个参数画一条从 `from` 到 `to` 的线性曲线。
fn ramp(project: &mut Project, param: &str, from: f32, to: f32) -> u64 {
    let track = track_id(project);
    let lane = project.add_automation(ParamTarget::track_param(track, param));
    let lane = project
        .automation
        .iter_mut()
        .find(|item| item.id == lane)
        .unwrap();
    lane.points = vec![
        AutomationPoint::new(0, from),
        AutomationPoint {
            position: RATE as u64,
            value: to,
            curve: Curve::Linear,
        },
    ];
    lane.id
}

fn render(project: &Project, tag: &str) -> Vec<f32> {
    let path = std::env::temp_dir().join(format!(
        "ngy-daw-automation-{}-{tag}.wav",
        std::process::id()
    ));
    render_wav(project, None, &path, &AtomicBool::new(false), |_| {}).unwrap();
    let mut decoder = decode::open(&path, RATE).unwrap();
    let mut samples = Vec::new();
    while let Some(chunk) = decoder.next_chunk().unwrap() {
        samples.extend_from_slice(&chunk);
    }
    let _ = std::fs::remove_file(&path);
    samples
}

/// 把整段按帧切成 `count` 段，返回每段的峰值。
fn window_peaks(samples: &[f32], count: usize) -> Vec<f32> {
    let frames = samples.len() / 2;
    let step = frames / count;
    (0..count)
        .map(|index| {
            let start = index * step * 2;
            let end = ((index + 1) * step * 2).min(samples.len());
            samples[start..end]
                .iter()
                .fold(0.0f32, |peak, s| peak.max(s.abs()))
        })
        .collect()
}

#[test]
fn a_gain_ramp_shapes_the_rendered_envelope() {
    let Some(mut project) = one_second_project() else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    // -40 dB → 0 dB：低处还在 16 bit 的分辨率之上，峰值随曲线单调爬升。
    ramp(&mut project, PARAM_GAIN, -40.0, 0.0);
    let peaks = window_peaks(&render(&project, "ramp"), 8);

    for pair in peaks.windows(2) {
        assert!(
            pair[1] > pair[0],
            "推子曲线是单调上升的，包络也该单调：{peaks:?}"
        );
    }
    assert!(
        peaks[0] < peaks[7] * 0.05,
        "开头应当明显小过结尾（-40 dB 与 0 dB 差 100 倍）：{peaks:?}"
    );
}

#[test]
fn moving_a_point_changes_the_rendered_envelope_at_every_sample() {
    // A2-4 的验收：界面上拖完点，离线渲染的包络要跟新曲线逐点吻合。
    // 界面折线本身也是 `value_at` 采出来的（见 app 的 geometry 单测），
    // 所以这条同时把「界面画的」和「离线听到的」对齐了。
    let Some(mut project) = one_second_project() else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let lane = ramp(&mut project, PARAM_GAIN, -6.0, -6.0);
    let before = window_peaks(&render(&project, "before"), 8);

    let curve = project
        .automation
        .iter_mut()
        .find(|item| item.id == lane)
        .unwrap();
    // 相当于把末点从 -6 dB 往下拖到 -18 dB。
    curve.points[1].value = -18.0;
    let expected: Vec<f32> = (0..8)
        .map(|index| {
            let frames = (index * RATE as usize / 8) as u64;
            // 每段取左端点：这是一条递减斜坡，窗口峰值就落在开头。
            fader_factor(value_at(&project.automation[0], frames).unwrap()) / fader_factor(-6.0)
        })
        .collect();
    let after = window_peaks(&render(&project, "after"), 8);

    for index in 0..8 {
        let actual = after[index] / before[index];
        assert!(
            (actual - expected[index]).abs() < 0.05,
            "第 {index} 段的包络和曲线对不上：渲染 {actual}，曲线 {expected:?}"
        );
    }
    assert!(after[7] < before[7] * 0.4, "末点拖低之后结尾应当明显变轻");
}

#[test]
fn switching_automation_off_falls_back_to_the_manual_value() {
    let Some(mut project) = one_second_project() else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let manual = render(&project, "manual");

    let lane = ramp(&mut project, PARAM_GAIN, -40.0, 0.0);
    assert_ne!(render(&project, "on"), manual, "开着自动化时包络应当变了");

    let lane = project
        .automation
        .iter_mut()
        .find(|item| item.id == lane)
        .unwrap();
    lane.mode = AutomationMode::Off;
    assert_eq!(
        render(&project, "off"),
        manual,
        "关掉之后要立刻回到手动值，不能卡在最后一帧的自动化值上"
    );
}

#[test]
fn an_empty_curve_behaves_like_no_automation() {
    let Some(mut project) = one_second_project() else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let manual = render(&project, "plain");
    // 建了轨但一个点都没有：等于没写自动化。
    let track = track_id(&project);
    project.add_automation(ParamTarget::track_param(track, PARAM_GAIN));
    assert_eq!(render(&project, "empty"), manual);
}

/// 主推子：主总线不是轨道，曲线照样要落到它身上。
///
/// 这一条同时钉住校验（`validate` 过去只认轨道 owner，主总线的曲线会被判成
/// 「指向不存在的轨道」而拒绝加载）。
#[test]
fn a_master_gain_ramp_shapes_the_rendered_envelope() {
    let Some(mut project) = one_second_project() else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    // 轨道保持 0 dB，只让主推子从 -40 dB 抬到 0 dB。
    let lane = project.add_automation(ParamTarget::master_param(PARAM_GAIN));
    let lane = project
        .automation
        .iter_mut()
        .find(|item| item.id == lane)
        .unwrap();
    lane.points = vec![
        AutomationPoint::new(0, -40.0),
        AutomationPoint::new(RATE as u64, 0.0),
    ];

    project
        .validate()
        .expect("主总线的曲线是合法工程，不该被校验拦下");

    let peaks = window_peaks(&render(&project, "master-ramp"), 8);
    for pair in peaks.windows(2) {
        assert!(
            pair[1] > pair[0],
            "主推子曲线单调上升，包络也该单调：{peaks:?}"
        );
    }
    assert!(
        peaks[0] < peaks[7] * 0.05,
        "开头应当明显小过结尾（-40 dB 与 0 dB 差 100 倍）：{peaks:?}"
    );
}

/// 主链上的效果参数也能画曲线：定位与轨道上的槽是同一套。
#[test]
fn a_master_effect_param_curve_is_applied() {
    let Some(mut project) = one_second_project() else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    let slot = project.add_master_effect(EffectKind::Gain);
    let lane = project.add_automation(ParamTarget::master_slot_param(slot, effect::GAIN));
    let lane = project
        .automation
        .iter_mut()
        .find(|item| item.id == lane)
        .unwrap();
    lane.points = vec![
        AutomationPoint::new(0, -40.0),
        AutomationPoint::new(RATE as u64, 0.0),
    ];
    project.validate().expect("主链槽参数的曲线同样合法");

    let peaks = window_peaks(&render(&project, "master-slot"), 8);
    assert!(
        peaks[0] < peaks[7] * 0.05,
        "主链增益从 -40 dB 抬到 0 dB，包络该跟着走：{peaks:?}"
    );
}

/// 校验仍然要挡住「指向主总线上不存在的槽」的曲线。
#[test]
fn validation_rejects_a_lane_pointing_at_a_missing_master_slot() {
    let Some(mut project) = one_second_project() else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    project.add_automation(ParamTarget::master_slot_param(9_999, effect::GAIN));
    let error = project.validate().expect_err("槽不存在，应当拒绝加载");
    assert!(error.contains("主总线"), "原因里要说清是主总线：{error}");
}

/// 一段交错样本里左右声道各自的峰值。
fn channel_peaks(samples: &[f32]) -> (f32, f32) {
    samples
        .chunks_exact(2)
        .fold((0.0f32, 0.0f32), |(left, right), frame| {
            (left.max(frame[0].abs()), right.max(frame[1].abs()))
        })
}

#[test]
fn a_pan_ramp_moves_the_signal_across_the_stereo_field() {
    let Some(mut project) = one_second_project() else {
        eprintln!("跳过：缺少 testdata/tone.wav");
        return;
    };
    // 全左 → 全右：开头左声道响，结尾右声道响。
    ramp(&mut project, PARAM_PAN, -1.0, 1.0);
    let samples = render(&project, "pan");
    let frames = samples.len() / 2;
    let quarter = frames / 4;

    let (left, right) = channel_peaks(&samples[..quarter * 2]);
    assert!(
        left > right,
        "曲线从全左开始，开头应当左声道更响：左 {left}，右 {right}"
    );

    // 下标是交错样本，帧数要乘 2；少乘一次会落到曲子中间，测出来当然不对。
    let (left, right) = channel_peaks(&samples[(frames - quarter) * 2..]);
    assert!(
        right > left,
        "曲线走到全右，结尾应当右声道更响：左 {left}，右 {right}"
    );
}
