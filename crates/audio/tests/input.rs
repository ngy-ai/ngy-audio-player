//! 真实输入设备上的采集测试。
//!
//! 没有麦克风（CI、无声卡容器、系统没给权限）时直接跳过，不报失败。
//! 拔设备 / 切默认设备后的恢复没法自动化，留给人工验证。

use std::time::{Duration, Instant};

use ngy_audio_engine::input;

#[test]
fn listing_input_devices_does_not_panic() {
    let devices = input::devices();
    println!("输入设备 {} 个：{devices:?}", devices.len());
    println!("默认输入：{:?}", input::default_device_name());
    // 枚举失败时返回空表，调用方按「没有设备」处理。
    assert!(devices.iter().all(|name| !name.is_empty()));
}

#[test]
fn captures_one_second_at_the_device_rate() {
    let mut producer = match input::open() {
        Ok(producer) => producer,
        Err(error) => {
            eprintln!("跳过：没有可用输入设备（{error:#}）");
            return;
        }
    };
    let config = producer.config().clone();
    println!("输入设备：{config:?}");
    assert!(config.rate > 0);
    assert!(config.channels > 0);

    // 采集 1 秒的帧数。缓冲 2 秒，读得及就不会丢。
    let target = config.rate as usize * 2;
    let mut pcm: Vec<f32> = Vec::with_capacity(target);
    let mut buffer = vec![0f32; 4096];
    let deadline = Instant::now() + Duration::from_secs(5);
    while pcm.len() < target && Instant::now() < deadline {
        let got = producer.read(&mut buffer);
        pcm.extend_from_slice(&buffer[..got]);
        std::thread::sleep(Duration::from_millis(5));
    }

    assert!(
        pcm.len() >= target,
        "5 秒内只采到 {} 帧（设备率 {} Hz），录音流可能没跑起来",
        pcm.len() / 2,
        config.rate
    );
    assert_eq!(pcm.len() % 2, 0, "对外必须是 2 声道交错、按帧对齐");
    assert!(
        pcm.iter().all(|sample| sample.is_finite()),
        "设备交上来的样本里出现了 NaN / 无穷"
    );
    assert!(
        pcm.iter().all(|sample| sample.abs() <= 1.0),
        "样本超出 [-1, 1]"
    );
    println!(
        "采到 {} 帧，缓冲剩余 {} 个样本，丢弃 {} 帧",
        pcm.len() / 2,
        producer.available(),
        producer.dropped_frames()
    );
}
