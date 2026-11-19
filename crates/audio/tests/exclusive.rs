//! 独占输出（X7-1）：真开一次流，验证「要么真的独占、要么如实回退并说明原因」。
//!
//! 这台机器没有输出设备时跳过；有设备时**不跳过**，因为「回退」本身也要断言。
//! 听感无法自动测，这里只盯时序与模式：播放时钟要往前走、drop 要立刻停流。

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use ngy_audio_engine::output::{self, OutputMode};
use ngy_audio_engine::state::Shared;
use ringbuf::traits::Producer as _;

#[test]
fn exclusive_open_either_works_or_explains_the_fallback() {
    let shared = Arc::new(Shared::new("独占测试".into()));
    let (stream, config, mut producer) = match output::open_with(&shared, OutputMode::Exclusive) {
        Ok(opened) => opened,
        Err(error) => {
            println!("跳过：这台机器连共享输出都打不开（{error:#}）");
            return;
        }
    };

    match config.mode {
        OutputMode::Exclusive => {
            println!("独占输出已打开：{} · {} Hz", config.device, config.rate);
            assert!(config.note.is_none(), "打开了独占就不该带回退原因");
            assert_eq!(config.channels, 2, "独占用 32 位浮点双声道");
        }
        OutputMode::Shared => {
            let note = config.note.as_deref().expect("回退共享时必须给出原因");
            println!("独占没打开，已回退共享：{note}");
            assert!(note.contains("共享"), "{note}");
        }
    }

    // 让回调真的跑起来：喂一段静音，看播放时钟是否按设备节奏前进。
    shared.set_device(config.rate, config.channels, config.device.clone());
    shared.active.store(true, Ordering::Relaxed);
    shared.paused.store(false, Ordering::Relaxed);
    let frames = (config.rate / 5) as usize;
    producer.push_slice(&vec![0.0f32; frames * 2]);

    let deadline = Instant::now() + Duration::from_millis(400);
    while Instant::now() < deadline && shared.position_ms.load(Ordering::Relaxed) == 0 {
        std::thread::sleep(Duration::from_millis(10));
    }
    let position = shared.position_ms.load(Ordering::Relaxed);
    assert!(position > 0, "输出流跑起来了，播放时钟却一直停在 0");

    // drop 必须把流停掉并放掉设备：独占模式下这是别的程序能不能出声的关键。
    let stopped = Instant::now();
    drop(stream);
    let elapsed = stopped.elapsed();
    assert!(
        elapsed < Duration::from_secs(2),
        "停流加释放设备用了 {elapsed:?}，太久了"
    );
}
