//! 混音器的单元测试：公共夹具与按主题分文件。
//!
//! 这一份只放文档、`mod` 声明、共用的夹具（临时 WAV、整段混音、RMS）与 import；
//! 具体用例按主题分在 `blocks` / `master` / `params` / `effects` / `routing` /
//! `sends` / `automation` / `write` / `edit`。子模块用 `use super::*` 拿夹具，
//! 别各自再抄一份。

mod automation;
mod blocks;
mod edit;
mod effects;
mod master;
mod meter;
mod params;
mod pdc;
mod plugin_params;
mod rate;
mod routing;
mod sends;
mod take;
mod write;

use std::path::Path;
use std::sync::Arc;

use ngy_audio_engine::export::{BitDepth, WavSink};

use crate::engine::BLOCK_FRAMES;
use crate::engine::params::{ParamKey, ParamSnapshot, effect_param};
use crate::project::{Clip, EffectKind, FadeCurve, MIN_GAIN_DB, PluginRef, Project};
use crate::time::Frames;

use super::clip::ClipStream;
use super::master::soft_limit;
use super::mixdown::{Mixer, build_count};

const RATE: u32 = 48_000;

fn sample(name: &str) -> Option<std::path::PathBuf> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata")
        .join(name);
    path.is_file().then_some(path)
}

/// 不带参数快照的混音器，多数用例只关心结构。
fn mixer(project: &Project, from: Frames) -> Mixer {
    Mixer::new(project, from, Arc::new(ParamSnapshot::new()))
}

/// 现场生成一个正弦 WAV：拿它做数值断言，比「听着对」可靠。
///
/// `tag` 要各测试自己给：并行跑的用例共用进程 id，光靠频率会撞名。
fn write_sine(tag: &str, rate: u32, freq: f32, seconds: f32, amplitude: f32) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "ngy-daw-{}-sine-{tag}-{}.wav",
        std::process::id(),
        freq as u32
    ));
    let mut sink = WavSink::create(&path, rate, BitDepth::Bits16).unwrap();
    let frames = (rate as f64 * seconds as f64) as usize;
    let mut samples = Vec::with_capacity(frames * 2);
    for index in 0..frames {
        let phase = index as f64 / rate as f64 * freq as f64 * std::f64::consts::TAU;
        let value = (phase.sin() * amplitude as f64) as f32;
        samples.push(value);
        samples.push(value);
    }
    sink.write(&samples).unwrap();
    sink.finish().unwrap();
    path
}

fn mix_all(project: &Project) -> Vec<f32> {
    mix_all_with(mixer(project, 0), project)
}

/// 与 `mix_all` 同一套混法，只是允许先把混音器准备好（例如塞进一个测试插件实例）。
fn mix_all_with(mut mixer: Mixer, project: &Project) -> Vec<f32> {
    let mut out = Vec::new();
    let mut all = Vec::new();
    for _ in 0..project.length().div_ceil(BLOCK_FRAMES as u64) {
        mixer.mix(&mut out, BLOCK_FRAMES).unwrap();
        all.extend_from_slice(&out);
    }
    all
}

fn rms(samples: &[f32]) -> f32 {
    (samples.iter().map(|sample| sample * sample).sum::<f32>() / samples.len().max(1) as f32).sqrt()
}

/// 给某条轨挂一个压得很明显的压缩器，用来看「处理了几次」。
fn add_compressor(project: &mut Project, track: u64) {
    let slot = project.add_effect(track, EffectKind::Compressor).unwrap();
    let slot = project
        .track_mut(track)
        .unwrap()
        .effects
        .iter_mut()
        .find(|item| item.id == slot)
        .unwrap();
    slot.params.threshold_db = -20.0;
    slot.params.ratio = 20.0;
    slot.params.attack_ms = 1.0;
    slot.params.release_ms = 50.0;
}
