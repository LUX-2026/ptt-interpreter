//! 单生产者单消费者无锁环形缓冲（f32），底层为 [`rtrb`]（专为实时音频的 wait-free SPSC 环，
//! unsafe 由库负责，本文件无 unsafe）。
//!
//! 本层只做语义包装：
//! - 生产者 [`RingProducer`] 是 CoreAudio 实时 IOProc 线程（或虚拟麦写入侧）：只做原子读写与定长拷贝，
//!   **不分配、不加锁**。满了丢弃新数据并计入共享计数（不阻塞生产者）。
//! - 消费者 [`RingConsumer`] 是 worker 线程（或虚拟麦渲染回调）。
//! - 多声道交错写入按**整帧**丢弃，保证 L/R 永不错位。
//!
//! 线程安全划分由类型保证：两端的读写方法都要 `&mut self`，各端各自只能被一个线程独占使用。

use rtrb::{Consumer, Producer, RingBuffer};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// 创建容量为 `capacity` 个样本（至少 1）的环，返回生产者与消费者两端。
pub fn ring(capacity: usize) -> (RingProducer, RingConsumer) {
    let (p, c) = RingBuffer::<f32>::new(capacity.max(1));
    let dropped = Arc::new(AtomicU64::new(0));
    (
        RingProducer {
            inner: p,
            dropped: dropped.clone(),
        },
        RingConsumer { inner: c, dropped },
    )
}

pub struct RingProducer {
    inner: Producer<f32>,
    dropped: Arc<AtomicU64>,
}

impl RingProducer {
    fn count_dropped(&self, n: usize) {
        if n > 0 {
            self.dropped.fetch_add(n as u64, Ordering::Relaxed);
        }
    }

    /// 返回实际写入样本数；放不下的部分丢弃并计数（目前仅测试用；生产路径用按帧的写法）。
    #[cfg(test)]
    pub fn push_slice(&mut self, data: &[f32]) -> usize {
        let (pushed, _rest) = self.inner.push_partial_slice(data);
        let n = pushed.len();
        self.count_dropped(data.len() - n);
        n
    }

    /// 实时线程调用：按整帧写入交错样本。放不下时丢弃整帧（`n -= n % channels`），
    /// 保证 L/R 永不错位。返回实际写入样本数；丢弃的样本计入 `dropped`。
    pub fn push_frames(&mut self, data: &[f32], channels: usize) -> usize {
        let ch = channels.max(1);
        let mut n = data.len().min(self.inner.slots());
        n -= n % ch;
        let (pushed, _rest) = self.inner.push_partial_slice(&data[..n]);
        let written = pushed.len();
        self.count_dropped(data.len() - written);
        written
    }

    /// 实时线程调用：把非交错平面按帧交错写入；空间不足一整帧时整帧丢弃。
    /// 各平面长度不同时按最短者对齐。返回写入的帧数。
    pub fn push_planes(&mut self, planes: &[&[f32]]) -> usize {
        let ch = planes.len();
        if ch == 0 {
            return 0;
        }
        let total = planes.iter().map(|p| p.len()).min().unwrap_or(0);
        let frames = total.min(self.inner.slots() / ch);
        if frames > 0 {
            // write_chunk 只在环内预留 frames*ch 个槽位（不分配），交错填充后一次性提交。
            if let Ok(mut chunk) = self.inner.write_chunk(frames * ch) {
                let (one, two) = chunk.as_mut_slices();
                let split = one.len();
                for i in 0..frames {
                    for (c, p) in planes.iter().enumerate() {
                        let idx = i * ch + c;
                        let slot = if idx < split {
                            &mut one[idx]
                        } else {
                            &mut two[idx - split]
                        };
                        *slot = p[i];
                    }
                }
                chunk.commit_all();
            }
        }
        self.count_dropped((total - frames) * ch);
        frames
    }

    /// 写单个样本。满则丢弃并计数，返回是否写入（目前仅测试用）。
    #[cfg(test)]
    pub fn push_one(&mut self, v: f32) -> bool {
        self.push_slice(std::slice::from_ref(&v)) == 1
    }

    pub fn dropped_samples(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

pub struct RingConsumer {
    inner: Consumer<f32>,
    dropped: Arc<AtomicU64>,
}

impl RingConsumer {
    /// 消费者调用：读出至多 `out.len()` 个样本。
    pub fn pop_slice(&mut self, out: &mut [f32]) -> usize {
        let (popped, _rest) = self.inner.pop_partial_slice(out);
        popped.len()
    }

    /// 生产者因缓冲满而累计丢弃的样本数。
    pub fn dropped_samples(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_read_returns_zero() {
        let (_p, mut c) = ring(4);
        let mut o = [9.0; 4];
        assert_eq!(c.pop_slice(&mut o), 0);
        assert_eq!(o, [9.0; 4]);
    }

    #[test]
    fn fifo_and_wraparound() {
        let (mut p, mut c) = ring(4);
        assert_eq!(p.push_slice(&[1.0, 2.0, 3.0]), 3);
        let mut o = [0.0; 2];
        assert_eq!(c.pop_slice(&mut o), 2);
        assert_eq!(o, [1.0, 2.0]);
        assert_eq!(p.push_slice(&[4.0, 5.0, 6.0]), 3); // 环绕
        let mut o = [0.0; 8];
        assert_eq!(c.pop_slice(&mut o), 4);
        assert_eq!(&o[..4], &[3.0, 4.0, 5.0, 6.0]);
    }

    #[test]
    fn full_drops_and_counts_without_blocking() {
        let (mut p, c) = ring(3);
        assert_eq!(p.push_slice(&[1.0, 2.0, 3.0, 4.0, 5.0]), 3);
        assert_eq!(c.dropped_samples(), 2);
        assert!(!p.push_one(9.0));
        assert_eq!(c.dropped_samples(), 3);
        assert_eq!(p.dropped_samples(), 3);
    }

    #[test]
    fn full_drops_new_data_keeps_old() {
        let (mut p, mut c) = ring(2);
        assert_eq!(p.push_slice(&[1.0, 2.0]), 2);
        assert_eq!(p.push_slice(&[3.0]), 0);
        let mut o = [0.0; 4];
        assert_eq!(c.pop_slice(&mut o), 2);
        assert_eq!(&o[..2], &[1.0, 2.0]);
    }

    #[test]
    fn zero_capacity_is_clamped_to_one() {
        let (mut p, mut c) = ring(0);
        assert!(p.push_one(1.0));
        assert!(!p.push_one(2.0));
        let mut o = [0.0; 2];
        assert_eq!(c.pop_slice(&mut o), 1);
    }

    #[test]
    fn full_drops_whole_frames_keeping_channel_alignment() {
        let (mut p, mut c) = ring(5);
        // 剩余 5 个样本，立体声：只能写 2 帧(4 样本)，第 3 帧整帧丢弃
        assert_eq!(p.push_frames(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0], 2), 4);
        assert_eq!(c.dropped_samples(), 2);
        let mut o = [0.0; 2];
        assert_eq!(c.pop_slice(&mut o), 2);
        // 释放 2，剩余空间 3：下一次只写 1 帧，且起点仍在 L
        assert_eq!(p.push_frames(&[7.0, 8.0, 9.0, 10.0], 2), 2);
        let mut o = [0.0; 8];
        let n = c.pop_slice(&mut o);
        assert_eq!(&o[..n], &[3.0, 4.0, 7.0, 8.0]);
    }

    #[test]
    fn planes_drop_whole_frames_and_interleave() {
        let (mut p, mut c) = ring(5);
        let l = [1.0, 2.0, 3.0];
        let r = [10.0, 20.0, 30.0];
        assert_eq!(p.push_planes(&[&l, &r]), 2);
        assert_eq!(c.dropped_samples(), 2);
        let mut o = [0.0; 8];
        let n = c.pop_slice(&mut o);
        assert_eq!(&o[..n], &[1.0, 10.0, 2.0, 20.0]);
    }

    #[test]
    fn planes_interleave_across_wraparound() {
        let (mut p, mut c) = ring(6);
        assert_eq!(p.push_slice(&[0.0; 4]), 4);
        let mut o = [0.0; 4];
        assert_eq!(c.pop_slice(&mut o), 4);
        // 写指针在 4：3 帧立体声(6 样本)必跨越环尾
        let l = [1.0, 2.0, 3.0];
        let r = [10.0, 20.0, 30.0];
        assert_eq!(p.push_planes(&[&l, &r]), 3);
        let mut o = [0.0; 8];
        let n = c.pop_slice(&mut o);
        assert_eq!(&o[..n], &[1.0, 10.0, 2.0, 20.0, 3.0, 30.0]);
        assert_eq!(c.dropped_samples(), 0);
    }

    #[test]
    fn planes_uneven_lengths_align_to_shortest() {
        let (mut p, mut c) = ring(16);
        assert_eq!(p.push_planes(&[&[1.0, 2.0, 3.0], &[10.0, 20.0]]), 2);
        assert_eq!(p.push_planes(&[]), 0);
        let mut o = [0.0; 8];
        let n = c.pop_slice(&mut o);
        assert_eq!(&o[..n], &[1.0, 10.0, 2.0, 20.0]);
    }

    #[test]
    fn spsc_threads_preserve_order() {
        let (mut p, mut c) = ring(64);
        let t = std::thread::spawn(move || {
            let mut i = 0u32;
            while i < 5000 {
                if p.push_one(i as f32) {
                    i += 1;
                } else {
                    std::thread::yield_now();
                }
            }
        });
        let mut next = 0u32;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut o = [0.0; 16];
        while next < 5000 && std::time::Instant::now() < deadline {
            let n = c.pop_slice(&mut o);
            for v in &o[..n] {
                assert_eq!(*v, next as f32);
                next += 1;
            }
            if n == 0 {
                std::thread::yield_now();
            }
        }
        // 允许丢弃：等待后台任务/线程结束，结果不参与断言
        let _ = t.join();
        assert_eq!(next, 5000);
    }
}
