//! 频谱面板的动作：分析、重建、撤销、试听与导出。
//!
//! 所有重活（解码、FFT、写盘）都在后台线程跑，回到界面只改状态。取消靠
//! `AtomicBool`：关掉面板、换精度、重新分析时，上一轮任务自己会停。
//!
//! 按动作分了子模块：`analyze`（起分析 / 收结果）、`repair`（涂过的区域重建、
//! 摘掉一处）、`history`（撤销 / 重做 / 清空涂鸦）、`preview`（A/B 对比与整轨试听）、
//! `export`（写盘）、`paths`（临时文件与文件名的纯函数）。
//!
//! 这些动作会被布局、输入、测试各处调用，所以统一按 `pub(in crate::ui::player_view)`
//! 暴露，而不是 `pub(super)`——后者只到 `actions` 这一层，兄弟模块够不着。

mod analyze;
mod export;
mod history;
mod paths;
mod preview;
mod repair;
