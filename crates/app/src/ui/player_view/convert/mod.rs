//! 格式转换：文件菜单里的入口、对话框面板、后台任务与进度。
//!
//! 转换本身在 `ngy_audio_engine::convert` 里（不依赖 GPUI）；这里只负责：
//!
//! * 把「当前曲目 / 当前列表」整理成待转列表；
//! * 让用户在所有可编码的格式里挑一个（清单见 `TargetFormat::ALL`）；
//! * 在后台线程逐个转，界面每 120ms 轮询一次进度；
//! * 关掉对话框也不打断转换，完成后主窗口会留一条提示。
//!
//! 拆成五块：`job`（共享状态与取消）、`panel`（对话框的状态与派生量）、
//! `actions`（选目录、开跑）、`render`（面板绘制）、`dialog`（入口与收尾提示）。

mod actions;
mod dialog;
mod job;
mod panel;
mod render;

pub(in crate::ui::player_view) use job::Job;
