//! 面板里的一次性提示：几秒后自己消失，错误一直留着直到有结果。

use std::time::{Duration, Instant};

use super::panel::SpectralPanel;

/// 提示的存活时间。短到不碍事，长到够读完一句「已应用衰减，共 3 处」。
const NOTICE_TTL: Duration = Duration::from_secs(6);

pub(in crate::ui::player_view) fn fresh_notice(text: impl Into<String>) -> (String, Instant) {
    (text.into(), Instant::now())
}

pub(in crate::ui::player_view) fn notice_text(panel: &SpectralPanel) -> Option<String> {
    panel
        .notice
        .as_ref()
        .filter(|(_, at)| at.elapsed() < NOTICE_TTL)
        .map(|(text, _)| text.clone())
        .or_else(|| panel.error.clone())
}
