//! 播放写出的“领先量”节拍（N-863，用户真机反馈 B：对方听到的合成声音断续/卡顿）。
//!
//! 旧做法：每写一块（100ms）就 `sleep(100ms)`。这样**写入端永远只领先播放头 0~1 块**：
//! 每次睡眠超时 / `block_in_place` 调度 / 重采样一点点抖动，环形缓冲（虚拟麦写入端约 0.5s）就在块边界被抽干一小截，
//! 设备回调补零 → 每 100ms 一次微小的断音，听起来就是“卡”。治本：让写入端**稳定领先播放头 `lead_ms`**
//! （先连续写够，之后按墙钟节拍补写），抖动被这段领先量吸收。
//!
//! 纯逻辑、无时钟、无 IO：调用方传入“自播放开始起的毫秒”。播放途中等后续块造成欠载（播放头追上写入量）时，
//! 下一次写前 [`Pacer::before_write`] 自动重基准（不会为“补课”而连写一大堆）。

/// 写入端领先播放头的目标毫秒。须 + 一块（100ms）< 写入端环缓冲（0.5s），留足余量。
pub const WRITE_AHEAD_MS: u64 = 200;

#[derive(Debug, Clone)]
pub struct Pacer {
    lead_ms: u64,
    /// “写入量 0”对应的墙钟时刻（播放头 = now - base）。
    base_ms: u64,
    written_ms: u64,
}

impl Pacer {
    pub fn new(now_ms: u64, lead_ms: u64) -> Self {
        Self {
            lead_ms,
            base_ms: now_ms,
            written_ms: 0,
        }
    }

    /// 播放头已追上/超过写入量（欠载）：把基准挪到“现在”，领先量从 0 重新累计。
    pub fn before_write(&mut self, now_ms: u64) {
        if now_ms.saturating_sub(self.base_ms) > self.written_ms {
            self.base_ms = now_ms.saturating_sub(self.written_ms);
        }
    }

    /// 记一块写入；返回写完后应睡多久（领先量超出目标的部分）。
    pub fn after_write(&mut self, now_ms: u64, block_ms: u64) -> u64 {
        self.written_ms += block_ms;
        self.ahead_ms(now_ms).saturating_sub(self.lead_ms)
    }

    /// 当前领先播放头的毫秒（整句写完后，要再等这么久音频才真正播完）。
    pub fn ahead_ms(&self, now_ms: u64) -> u64 {
        self.written_ms
            .saturating_sub(now_ms.saturating_sub(self.base_ms))
    }
}

/// 这次取块等待是否真的**抽干设备缓冲、造成可听断音**（N-1046）。
///
/// `ahead_ms` = 进入等待时写入端仍领先播放头的毫秒，`waited_ms` = 实际等待毫秒。
/// 等待期间播放头继续前进；只有等待时长 ≥ 领先量时虚拟麦缓冲才会被吃空、设备侧出现静音填补。
/// `waited_ms < ahead_ms` 只是内部取块等待（听感无缺口），不应计入欠载。
pub fn starves_device(ahead_ms: u64, waited_ms: u64) -> bool {
    waited_ms >= ahead_ms
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_waits_that_drain_the_buffer_are_audible() {
        // 领先 200ms、只等了 0ms（R2 实测形态）：内部取块等待，不断音。
        assert!(!starves_device(200, 0));
        assert!(!starves_device(200, 199));
        // 等待追平/超过领先量：缓冲被吃空，设备侧出现静音填补。
        assert!(starves_device(200, 200));
        assert!(starves_device(200, 260));
        // 进入等待时已经没余量：无论等多久都算断音。
        assert!(starves_device(0, 0));
    }

    /// 模拟：每块写入后睡 `after_write` 返回的时长，且每次实际多睡 `jitter` ms（调度抖动）。
    /// 返回“写之前设备已经没数据可播”的次数（= 设备欠载次数）。
    fn underruns(lead: u64, jitter: u64, blocks: u32) -> u32 {
        let mut now = 0u64;
        let mut p = Pacer::new(now, lead);
        let mut under = 0;
        let mut written = 0u64;
        for i in 0..blocks {
            p.before_write(now);
            if i > 0 && now > written {
                under += 1;
            }
            written += 100;
            now += p.after_write(now, 100) + jitter;
        }
        under
    }

    #[test]
    fn old_zero_lead_pacing_underruns_on_every_block_with_any_jitter() {
        // lead=0 等价旧实现（写一块睡一块）：哪怕只有 2ms 抖动，几乎每块都欠载。
        assert!(underruns(0, 2, 50) >= 45);
    }

    #[test]
    fn lead_absorbs_scheduler_jitter_with_zero_underruns() {
        assert_eq!(underruns(WRITE_AHEAD_MS, 2, 200), 0);
        assert_eq!(underruns(WRITE_AHEAD_MS, 15, 200), 0, "15ms 抖动也不断音");
    }

    #[test]
    fn primes_lead_then_settles_to_real_time() {
        let mut p = Pacer::new(0, WRITE_AHEAD_MS);
        let mut now = 0;
        let mut sleeps = vec![];
        for _ in 0..6 {
            p.before_write(now);
            let s = p.after_write(now, 100);
            sleeps.push(s);
            now += s;
        }
        // 前两块（0→200ms 领先）不用睡，之后每块睡 100ms
        assert_eq!(sleeps, vec![0, 0, 100, 100, 100, 100]);
        assert_eq!(p.ahead_ms(now), WRITE_AHEAD_MS);
    }

    #[test]
    fn stall_waiting_for_next_chunk_rebases_instead_of_bursting() {
        let mut p = Pacer::new(0, WRITE_AHEAD_MS);
        p.before_write(0);
        p.after_write(0, 100);
        // 等后续块等了 1 秒（欠载）
        p.before_write(1_000);
        assert_eq!(p.ahead_ms(1_000), 0, "领先量归零，不会补课");
        // 之后又从 0 开始预写领先量，而不是一口气写 1 秒
        assert_eq!(p.after_write(1_000, 100), 0);
        assert_eq!(p.ahead_ms(1_000), 100);
    }

    // 写入端环 ≈ 500ms（platform-macos VmicWriter::new）：领先 + 一块必须留余量（编译期断言）。
    const _: () = assert!(WRITE_AHEAD_MS + 100 < 500);
}
