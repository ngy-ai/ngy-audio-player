use std::io::Cursor;
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use super::*;

/// 请求队列是进程级全局状态：用它断言「谁收到了什么」的测试必须串行，
/// 否则并行跑时每个测试都会看见别人转发的文件。
static QUEUE_LOCK: Mutex<()> = Mutex::new(());

fn queue_guard() -> MutexGuard<'static, ()> {
    QUEUE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 让系统给一个当前没人用的端口。取到与用上之间理论上有竞态，测试里够用。
fn free_port() -> u16 {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("绑定临时端口");
    let port = listener.local_addr().expect("读临时端口").port();
    drop(listener);
    port
}

fn sample_paths() -> Vec<PathBuf> {
    vec![
        PathBuf::from(r"D:\音乐\第一首.flac"),
        PathBuf::from("/tmp/second track.mp3"),
    ]
}

#[test]
fn request_round_trips() {
    let paths = sample_paths();
    let encoded = encode_request(&paths);
    let parsed = parse_request(&mut Cursor::new(encoded)).expect("应当解析成功");
    assert_eq!(parsed, paths);
}

#[test]
fn empty_request_round_trips() {
    let encoded = encode_request(&[]);
    let parsed = parse_request(&mut Cursor::new(encoded)).expect("应当解析成功");
    assert!(parsed.is_empty());
}

#[test]
fn foreign_protocol_is_rejected() {
    let raw = b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n";
    assert!(parse_request(&mut Cursor::new(raw.to_vec())).is_none());
}

#[test]
fn too_many_paths_are_rejected() {
    let mut raw = format!("{MAGIC}\n{}\n", MAX_PATHS + 1);
    raw.push_str("/tmp/a.mp3\n");
    assert!(parse_request(&mut Cursor::new(raw.into_bytes())).is_none());
}

#[test]
fn oversized_line_is_rejected() {
    let mut raw = format!("{MAGIC}\n");
    raw.push_str(&"9".repeat(MAX_LINE + 1));
    assert!(parse_request(&mut Cursor::new(raw.into_bytes())).is_none());
}

#[test]
fn second_claim_forwards_instead_of_listening() {
    let _serial = queue_guard();
    let port = free_port();
    assert_eq!(claim_on_with(port, Vec::new()), Claim::Primary);

    let paths = sample_paths();
    assert_eq!(claim_on_with(port, paths.clone()), Claim::Forwarded);
    assert_eq!(take_requests(), vec![paths]);
}

#[test]
fn bare_second_claim_only_asks_for_attention() {
    let _serial = queue_guard();
    let port = free_port();
    assert_eq!(claim_on_with(port, Vec::new()), Claim::Primary);
    assert_eq!(claim_on_with(port, Vec::new()), Claim::Forwarded);
    // 没有文件，但也要通知已有实例「有人又点了一次」。
    assert_eq!(take_requests(), vec![Vec::<PathBuf>::new()]);
}

#[test]
fn occupied_port_does_not_block_startup() {
    let port = free_port();
    // 占着端口却不按协议应答：既不能让本进程当成「已有实例」，也不能让它起不来。
    let _squatter = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).expect("占住端口");
    assert_eq!(claim_on_with(port, Vec::new()), Claim::Primary);
}
