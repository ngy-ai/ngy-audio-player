//! 波形与导出：选区、增益、淡入淡出、峰值归一化，导出成 WAV。
//!
//! 编辑是非破坏性的：源文件不动，处理只发生在导出这一遍。波形来自
//! `ngy_audio_engine::waveform` 的峰值缓存，扫描在后台线程跑。
//!
//! 拆成五块：`panel`（状态与派生量：选区、时长、滑块）、`waveform`（峰值重采样与
//! 画法）、`render`（面板布局）、`export`（单曲 / 批量导出）、`dialog`（打开面板）。
//! `EditorPanel` 只在本模块内部使用，所以留在 `panel` 里，不往上再导一层。

mod dialog;
mod export;
mod panel;
mod render;
mod waveform;
