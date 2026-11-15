//! 录音会话：输入样本 → 写盘线程 → 临时 WAV。
//!
//! 分工与输出侧一致：混音线程只负责把块塞进队列（不分配、不加锁、不做 IO），
//! 落盘在自己的线程里。会话本身不认识工程——`finish` 只交出一个文件和帧数，
//! 登记成哪个轨道、哪个片段由调用方决定。

mod lap;
mod punch;
mod session;
mod tap;

pub(crate) use lap::LapFold;
pub use punch::Punch;
pub(crate) use punch::PunchTrim;
pub use session::{RecordSession, RecordedFile};
pub(crate) use tap::RecordTap;
