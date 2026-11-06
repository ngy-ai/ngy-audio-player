//! 一次录音的写盘会话。
//!
//! `written` 记的是**真正落盘**的帧数，而不是「塞进队列的帧数」：播放头按它推进，
//! 才不会出现「界面已经走了两秒、文件里只有一秒半」。反过来，队列满了就会丢帧，
//! 丢掉的计入 `dropped`，界面据此提示「录音有缺口」——磁盘跟不上时宁可告诉用户，
//! 也不要悄悄把时间轴压缩。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use ngy_audio_engine::export::{BitDepth, WavSink};
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};

use crate::engine::BLOCK_FRAMES;

/// 队列能存几秒。两秒足以抹平磁盘抖动，再大只是白占内存。
const QUEUE_SECS: usize = 2;
/// 写盘线程没数据时的睡眠间隔。2 ms 足够细，又不至于把 CPU 烧起来。
const IDLE_SLEEP: Duration = Duration::from_millis(2);

/// 一次录音落盘的结果：文件在哪儿、真正写进去多少帧。
#[derive(Debug, Clone)]
pub struct RecordedFile {
    pub path: PathBuf,
    pub frames: u64,
}

/// 正在进行的一次录音。
///
/// 会话在 `finish` / `abort` 之前必须一直活着；`Drop` 只会停掉写盘线程，
/// 不会删文件（半截文件留给上层决定要不要留）。
pub struct RecordSession {
    track: u64,
    path: PathBuf,
    producer: HeapProd<f32>,
    stop: Arc<AtomicBool>,
    written: Arc<AtomicU64>,
    dropped: Arc<AtomicU64>,
    error: Arc<Mutex<Option<String>>>,
    thread: Option<JoinHandle<()>>,
}

impl RecordSession {
    /// 建文件并起写盘线程。
    ///
    /// 文件在开始的那一刻就建出来：目录不存在、磁盘满这类问题要在按下录音时
    /// 就知道，而不是录了三分钟才发现写不进去。
    pub fn start(track: u64, path: impl Into<PathBuf>, rate: u32) -> Result<Self> {
        let path = path.into();
        let rate = rate.max(1);
        // 24 bit：录音不该叠抖动噪声，16 bit 的底噪留在成品导出那一步去处理。
        let sink = WavSink::create(&path, rate, BitDepth::Bits24)?;
        let capacity = (rate as usize * QUEUE_SECS).max(BLOCK_FRAMES) * 2;
        let (producer, consumer) = HeapRb::<f32>::new(capacity).split();

        let stop = Arc::new(AtomicBool::new(false));
        let written = Arc::new(AtomicU64::new(0));
        let dropped = Arc::new(AtomicU64::new(0));
        let error = Arc::new(Mutex::new(None));

        let thread = {
            let stop = stop.clone();
            let written = written.clone();
            let error = error.clone();
            thread::Builder::new()
                .name("daw-record".into())
                .spawn(move || writer_loop(consumer, sink, stop, written, error))
                .context("起写盘线程失败")?
        };

        Ok(Self {
            track,
            path,
            producer,
            stop,
            written,
            dropped,
            error,
            thread: Some(thread),
        })
    }

    /// 这次录音归属的轨道。
    pub fn track(&self) -> u64 {
        self.track
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// 混音线程调用：块是交错立体声，只入队。队列满时丢帧并记账。
    pub fn push(&mut self, block: &[f32]) {
        let pushed = self.producer.push_slice(block);
        if pushed < block.len() {
            let lost = (block.len() - pushed) / 2;
            self.dropped.fetch_add(lost as u64, Ordering::Relaxed);
        }
    }

    /// 已经落盘的帧数。播放头按它推进。
    pub fn written(&self) -> u64 {
        self.written.load(Ordering::Acquire)
    }

    /// 因为队列满而丢掉的帧数。
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// 收尾：等队列写完、回填 WAV 头，交出结果。
    pub fn finish(mut self) -> Result<RecordedFile> {
        self.stop_and_join();
        if let Some(cause) = self.error.lock().ok().and_then(|slot| slot.clone()) {
            bail!("录音写盘出错：{cause}");
        }
        Ok(RecordedFile {
            path: self.path.clone(),
            frames: self.written(),
        })
    }

    /// 放弃这次录音：停线程、删半截文件。
    pub fn abort(mut self) {
        self.stop_and_join();
        let _ = std::fs::remove_file(&self.path);
    }

    fn stop_and_join(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for RecordSession {
    fn drop(&mut self) {
        // 上层 panic 或忘了收尾时，至少别让线程挂着继续写。
        self.stop_and_join();
    }
}

/// 写盘线程：把队列里的样本搬进 WAV，搬完多少就报告多少。
fn writer_loop(
    mut consumer: HeapCons<f32>,
    mut sink: WavSink,
    stop: Arc<AtomicBool>,
    written: Arc<AtomicU64>,
    error: Arc<Mutex<Option<String>>>,
) {
    let mut buffer = vec![0.0f32; BLOCK_FRAMES * 2];
    loop {
        let read = consumer.pop_slice(&mut buffer);
        if read == 0 {
            if stop.load(Ordering::Acquire) {
                break;
            }
            thread::sleep(IDLE_SLEEP);
            continue;
        }
        if let Err(cause) = sink.write(&buffer[..read]) {
            if let Ok(mut slot) = error.lock() {
                *slot = Some(format!("{cause:#}"));
            }
            // 写不下去就别再消费了：继续只会把同一个错误刷满。
            return;
        }
        written.fetch_add((read / 2) as u64, Ordering::Release);
        if stop.load(Ordering::Acquire) && consumer.is_empty() {
            break;
        }
    }
    if let Err(cause) = sink.finish()
        && let Ok(mut slot) = error.lock()
    {
        *slot = Some(format!("{cause:#}"));
    }
}

#[cfg(test)]
mod tests;
