//! 播放引擎与 UI 之间唯一的共享面：全是原子量 / 短锁，音频回调里不加阻塞锁。
//!
//! 按用途拆开：值类型在 `types`，`Shared` 的字段与传输 / 设备方法在 `shared`，
//! 装载与寿命在 `load`——三者合起来才是对外的那一个 `Shared`。

mod load;
mod shared;
#[cfg(test)]
mod tests;
mod types;

pub use shared::Shared;
pub use types::{PlaybackState, QueueMode, Repeat, Snapshot};
