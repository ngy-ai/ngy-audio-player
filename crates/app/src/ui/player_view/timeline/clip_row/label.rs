//! 片段上的文字与滚轮步数：纯函数，和布局无关。

use gpui_kit::ScrollWheelEvent;
use gpui_kit::*;

use ngy_daw::project::Clip;

use super::super::super::timeline_rate::{pitch_text, rate_text};

/// 片段标题：文件名，变速 / 变调后带上当前倍速与音程。
pub(super) fn clip_label(clip: &Clip) -> String {
    let mut label = clip
        .source
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| clip.source.display().to_string());
    if (clip.rate - 1.0).abs() > 1e-3 {
        label.push_str(&format!(" · {}×", rate_text(clip.rate)));
    }
    if clip.pitch_semitones.abs() > 1e-3 {
        label.push_str(&format!(" · {}", pitch_text(clip.pitch_semitones)));
    }
    label
}

/// 滚轮一格算几步：上滚加长，下滚缩短。
pub(super) fn scroll_steps(event: &ScrollWheelEvent) -> i32 {
    let dy = match event.delta {
        ScrollDelta::Pixels(delta) => f32::from(delta.y),
        ScrollDelta::Lines(delta) => delta.y * 20.0,
    };
    if dy > 0.0 {
        1
    } else if dy < 0.0 {
        -1
    } else {
        0
    }
}
