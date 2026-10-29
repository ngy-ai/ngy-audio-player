//! 单实例：同一时间只允许一个「声波」在跑。
//!
//! 做法是用 `127.0.0.1` 上的固定端口当门牌：谁先绑上谁就是第一个实例；后来的
//! 实例连上去把启动参数（资源管理器双击交来的文件）写过去，自己退出。已有窗口
//! 在下一次 [`crate::instance::take_requests`] 轮询时打开这批文件并提到前台。
//!
//! 为什么不按平台各写一套（Windows 命名互斥量 / Unix 锁文件）：锁只能回答
//! 「有没有人在跑」，回答不了「把哪个文件交给它」—— 而双击文件正是第二个实例
//! 最常见的来源，只退出不转交等于双击没反应。回环端口一套代码同时解决两件事，
//! 也不引入新的原生依赖。
//!
//! 代价有两个，都写在这里免得后来者当成 bug：
//! - 端口被别的程序占着时只能放弃互斥（宁可多开，也不能开不起来），控制台留一条日志；
//! - 多用户同时登录时大家共享同一份回环端口，第二个用户会被当成「已开着一个」。
//!   个人桌面播放器不处理这个场景。

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

/// 门牌端口。选一个不常见的值，避免和常见开发服务器撞上。
const PORT: u16 = 47613;
/// 协议标识：端口可能被别的程序监听，握手对不上就不认这个实例。
const MAGIC: &str = "ngy-audio/1";
/// 回执内容。收到它才算「文件确实交出去了」。
const REPLY: &[u8] = b"ok\n";
/// 回环连接 / 读写的超时。都发生在同一台机器上，正常情况是毫秒级。
const TIMEOUT: Duration = Duration::from_millis(500);
/// 一次请求最多带多少个文件，以及单行上限：防止端口被外人占着时把内存吃光。
const MAX_PATHS: usize = 256;
const MAX_LINE: usize = 8192;

/// 本进程与已有实例的关系。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Claim {
    /// 本进程拿到了唯一名额，照常开窗口。
    Primary,
    /// 已经有实例在跑：启动参数已经交给它，本进程应当直接退出。
    Forwarded,
}

/// 待处理的外部请求，每项是一批文件。空的一批表示「只是又点了一次图标」。
static PENDING: Mutex<Vec<Vec<PathBuf>>> = Mutex::new(Vec::new());

/// 抢占唯一实例名额。必须在 GPUI 初始化之前调用：被转发的实例不需要任何界面。
pub fn claim() -> Claim {
    claim_on(PORT)
}

/// 命令行交来的、真实存在的文件。双击文件关联与 `ngy-audio-player a.mp3` 都走这里。
pub fn launch_files() -> Vec<PathBuf> {
    std::env::args_os()
        .skip(1)
        .map(PathBuf::from)
        .filter(|path| path.is_file())
        .collect()
}

/// 取走积压的外部请求。窗口侧的定时任务每轮调用一次。
pub fn take_requests() -> Vec<Vec<PathBuf>> {
    let mut queue = PENDING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    std::mem::take(&mut *queue)
}

fn claim_on(port: u16) -> Claim {
    claim_on_with(port, launch_files())
}

fn claim_on_with(port: u16, paths: Vec<PathBuf>) -> Claim {
    // 先试连接：有人在应答就说明已经开着了，本次只负责转交参数。
    if forward(port, &paths) {
        return Claim::Forwarded;
    }

    match TcpListener::bind(addr(port)) {
        Ok(listener) => {
            let spawned = std::thread::Builder::new()
                .name("single-instance".into())
                .spawn(move || serve(listener));
            if let Err(error) = spawned {
                eprintln!("[single-instance] 接收线程启动失败: {error}");
            }
            Claim::Primary
        }
        Err(error) => {
            // 刚才的握手没通过，说明占着端口的是别的程序。此时放弃互斥继续启动：
            // 打不开程序比多开一个实例严重得多。
            eprintln!("[single-instance] 127.0.0.1:{port} 不可用，本次不做单实例检查: {error}");
            Claim::Primary
        }
    }
}

fn addr(port: u16) -> SocketAddr {
    SocketAddr::from((Ipv4Addr::LOCALHOST, port))
}

/// 把启动参数交给已有实例；成功拿到回执才返回 `true`。
fn forward(port: u16, paths: &[PathBuf]) -> bool {
    let Ok(mut stream) = TcpStream::connect_timeout(&addr(port), TIMEOUT) else {
        return false;
    };
    let _ = stream.set_write_timeout(Some(TIMEOUT));
    let _ = stream.set_read_timeout(Some(TIMEOUT));

    if stream.write_all(&encode_request(paths)).is_err() {
        return false;
    }

    let mut reply = [0u8; REPLY.len()];
    stream.read_exact(&mut reply).is_ok() && reply == *REPLY
}

fn serve(listener: TcpListener) {
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                std::thread::spawn(move || handle(stream));
            }
            // accept 失败通常是句柄耗尽，忙等只会更糟。
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

fn handle(mut stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(TIMEOUT));
    let _ = stream.set_write_timeout(Some(TIMEOUT));

    let paths = {
        let mut reader = BufReader::new(&mut stream);
        parse_request(&mut reader)
    };

    let Some(paths) = paths else {
        return;
    };
    // 先入队再回执：对方收到 ok 时，这批文件一定已经收下了。
    push_request(paths);
    let _ = stream.write_all(REPLY);
}

fn push_request(paths: Vec<PathBuf>) {
    let mut queue = PENDING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    queue.push(paths);
}

fn encode_request(paths: &[PathBuf]) -> Vec<u8> {
    // 换行是协议的分隔符。含换行的路径没法表示 —— Windows 文件名里不存在，
    // Unix 上极罕见，这里直接舍弃，不为了它把协议换成二进制长度前缀。
    let usable: Vec<&PathBuf> = paths
        .iter()
        .filter(|path| {
            let text = path.to_string_lossy();
            !text.contains('\n') && !text.contains('\r')
        })
        .collect();

    let mut out = String::from(MAGIC);
    out.push('\n');
    out.push_str(&usable.len().to_string());
    out.push('\n');
    for path in usable {
        out.push_str(&path.to_string_lossy());
        out.push('\n');
    }
    out.into_bytes()
}

fn parse_request(reader: &mut impl BufRead) -> Option<Vec<PathBuf>> {
    if read_line(reader)?.trim_end() != MAGIC {
        return None;
    }

    let count: usize = read_line(reader)?.trim().parse().ok()?;
    if count > MAX_PATHS {
        return None;
    }

    let mut paths = Vec::with_capacity(count);
    for _ in 0..count {
        let line = read_line(reader)?;
        let line = line.trim_end_matches(['\r', '\n']);
        if !line.is_empty() {
            paths.push(PathBuf::from(line));
        }
    }
    Some(paths)
}

/// 读一行，超过 [`MAX_LINE`] 还没读到换行就当作对端不是本程序。
fn read_line(reader: &mut impl BufRead) -> Option<String> {
    let mut bytes = Vec::new();
    let read = reader
        .by_ref()
        .take(MAX_LINE as u64)
        .read_until(b'\n', &mut bytes)
        .ok()?;
    if read == 0 || (read >= MAX_LINE && !bytes.ends_with(b"\n")) {
        return None;
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests;
