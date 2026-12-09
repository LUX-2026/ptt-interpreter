//! 采集链路中与 OS 无关、可单测的纯逻辑：恢复退避、全零检测、帧切分、重建决策。

use std::time::Duration;

/// 采集故障恢复参数（hyprnote recovery.rs：5s 无数据判故障，1/2/4s 退避）。
pub const DATA_TIMEOUT: Duration = Duration::from_secs(5);
pub const BACKOFF_STEPS: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
];
/// 退避用尽后的慢轮询间隔（T-04）：不再永久放弃，而是每 30s 再试一次。
/// 比“无限快速重试”省电、不刷日志；设备恢复（拔插/权限授予）后自动复原。
pub const SLOW_RETRY: Duration = Duration::from_secs(30);
/// 每帧时长 20ms（spec：容量 64 帧≈1.3s@20ms/帧）。
pub const FRAME_MS: u32 = 20;
/// 自启动起持续全零超过该时长，疑似无“系统音频录制”权限。
pub const PERMISSION_ZERO_WINDOW: Duration = Duration::from_secs(5);
/// 曾有信号后持续全零超过该时长，上报 Silence。
pub const SILENCE_WINDOW: Duration = Duration::from_secs(3);

/// 触发重建/恢复的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// 默认输出设备变化：立即重建（实测 77–455ms），并重置退避。
    DeviceChanged,
    /// 超过 5s 没有任何 IOProc 回调。
    DataTimeout,
    /// 创建 tap/聚合设备失败。
    OpenFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// 立即重建
    RebuildNow,
    /// 等待后重建
    RebuildAfter(Duration),
    /// 退避用尽：转慢轮询（每 [`SLOW_RETRY`] 一次），并上报一次降级（T-04）。
    Degraded,
}

/// 恢复状态机：连续失败按 1/2/4s 退避，用尽后转 30s 慢轮询（不永久放弃）；成功一次（收到数据）即清零。
#[derive(Debug, Clone)]
pub struct Recovery {
    steps: Vec<Duration>,
    slow: Duration,
    failures: usize,
}

impl Default for Recovery {
    fn default() -> Self {
        Self::new(BACKOFF_STEPS.to_vec())
    }
}

impl Recovery {
    pub fn new(steps: Vec<Duration>) -> Self {
        Self {
            steps,
            slow: SLOW_RETRY,
            failures: 0,
        }
    }

    /// 慢轮询间隔（默认 [`SLOW_RETRY`]，测试可缩短）。
    pub fn with_slow_retry(mut self, slow: Duration) -> Self {
        self.slow = slow;
        self
    }

    pub fn failures(&self) -> usize {
        self.failures
    }

    pub fn on_trigger(&mut self, t: Trigger) -> Decision {
        match t {
            Trigger::DeviceChanged => {
                self.failures = 0;
                Decision::RebuildNow
            }
            Trigger::DataTimeout | Trigger::OpenFailed => match self.steps.get(self.failures) {
                Some(d) => {
                    self.failures += 1;
                    Decision::RebuildAfter(*d)
                }
                None => Decision::Degraded,
            },
        }
    }

    /// 重建成功且收到数据后调用。
    pub fn on_healthy(&mut self) {
        self.failures = 0;
    }
}

/// 缓冲是否全零（比特级 0.0；无权限时 tap 返回全零缓冲）。
pub fn is_all_zero(samples: &[f32]) -> bool {
    samples.iter().all(|s| *s == 0.0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZeroVerdict {
    None,
    /// 自启动起一直全零，疑似权限缺失
    PermissionSuspected,
    /// 曾有信号，随后持续静音
    Silence,
}

/// 全零检测：按帧累计时长，每段全零最多上报一次。
#[derive(Debug, Clone, Default)]
pub struct ZeroDetector {
    seen_signal: bool,
    zero_ms: u64,
    reported: bool,
    perm_window: Option<Duration>,
    silence_window: Option<Duration>,
}

impl ZeroDetector {
    pub fn new(perm_window: Duration, silence_window: Duration) -> Self {
        Self {
            perm_window: Some(perm_window),
            silence_window: Some(silence_window),
            ..Self::default()
        }
    }

    /// 重建后调用：新会话重新判断，但权限判定只在“从未出现过信号”时成立。
    pub fn reset_run(&mut self) {
        self.zero_ms = 0;
        self.reported = false;
    }

    pub fn feed(&mut self, samples: &[f32], dur_ms: u64) -> ZeroVerdict {
        if !is_all_zero(samples) {
            self.seen_signal = true;
            self.zero_ms = 0;
            self.reported = false;
            return ZeroVerdict::None;
        }
        self.zero_ms += dur_ms;
        if self.reported {
            return ZeroVerdict::None;
        }
        let perm = self
            .perm_window
            .unwrap_or(PERMISSION_ZERO_WINDOW)
            .as_millis() as u64;
        let sil = self.silence_window.unwrap_or(SILENCE_WINDOW).as_millis() as u64;
        if !self.seen_signal && self.zero_ms >= perm {
            self.reported = true;
            ZeroVerdict::PermissionSuspected
        } else if self.seen_signal && self.zero_ms >= sil {
            self.reported = true;
            ZeroVerdict::Silence
        } else {
            ZeroVerdict::None
        }
    }
}

/// 聚合设备实际采样率与 tap 自报格式不一致时以聚合设备为准（见 `coreaudio.rs` 的说明）；读不到（<1）回退 tap。
pub fn pick_rate(tap_rate: u32, agg_rate: f64) -> u32 {
    if agg_rate >= 1.0 {
        agg_rate.round() as u32
    } else {
        tap_rate
    }
}

/// 原生采样率/声道的 20ms 切帧器（交错 f32）。不重采样：规范化到 16k mono 由 audio crate 完成。
///
/// `keep` 是每帧保留的声道区间（AC-01）：输入按 `src_channels` 交错，输出按 `keep.len()` 交错。
/// 默认保留全部声道，行为与旧版一致。
#[derive(Debug, Clone)]
pub struct Chunker {
    sample_rate: u32,
    /// 输入帧的声道数。
    src_channels: u16,
    /// 输出帧的声道数（`keep.len()`）。
    channels: u16,
    keep: std::ops::Range<usize>,
    chunk_len: usize,
    pending: Vec<f32>,
    /// 上次 push 末尾不足一个源帧的输入样本（裁剪路径专用）：留到下次 push 拼在前面，
    /// 否则 `chunks_exact` 会静默丢掉这段尾帧（非对齐回调会丢音频）。
    tail: Vec<f32>,
}

impl Chunker {
    pub fn new(sample_rate: u32, channels: u16) -> Self {
        let ch = usize::from(channels.max(1));
        Self::with_keep(sample_rate, channels, 0..ch)
    }

    /// 只保留每帧的 `keep` 声道区间（AC-01：`C > N` 时裁掉前 N 个麦克风声道）。
    pub fn with_keep(sample_rate: u32, channels: u16, keep: std::ops::Range<usize>) -> Self {
        let src = usize::from(channels.max(1));
        let keep = keep.start.min(src)..keep.end.min(src).max(keep.start.min(src));
        let out = keep.len().max(1);
        let frames = (sample_rate as usize * FRAME_MS as usize) / 1000;
        Self {
            sample_rate,
            src_channels: channels,
            channels: u16::try_from(out).unwrap_or(u16::MAX),
            keep,
            chunk_len: frames.max(1) * out,
            pending: Vec::new(),
            tail: Vec::new(),
        }
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
    pub fn channels(&self) -> u16 {
        self.channels
    }
    pub fn chunk_len(&self) -> usize {
        self.chunk_len
    }

    /// 追加样本，对每个满 20ms 的块调用 `emit`。
    pub fn push(&mut self, data: &[f32], mut emit: impl FnMut(&[f32])) {
        if self.keep.len() == usize::from(self.src_channels.max(1)) {
            self.pending.extend_from_slice(data);
        } else {
            let src = usize::from(self.src_channels.max(1));
            // 回调不保证按源帧对齐（例如未来的后端）：把上次的尾帧拼到本次前面，凑满源帧才裁剪。
            let joined = (!self.tail.is_empty()).then(|| [self.tail.as_slice(), data].concat());
            let data = joined.as_deref().map_or(data, |j| j);
            let mut frames = data.chunks_exact(src);
            for fr in &mut frames {
                self.pending.extend_from_slice(&fr[self.keep.clone()]);
            }
            self.tail.clear();
            self.tail.extend_from_slice(frames.remainder());
        }
        let mut start = 0;
        while self.pending.len() - start >= self.chunk_len {
            emit(&self.pending[start..start + self.chunk_len]);
            start += self.chunk_len;
        }
        self.pending.drain(..start);
    }

    pub fn clear(&mut self) {
        self.pending.clear();
        self.tail.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pick_rate_prefers_aggregate_clock_over_tap_label() {
        // 蓝牙 HFP：tap 自报 48k，聚合设备实际 16k → 以 16k 为准（否则数据被当成 3 倍速）。
        assert_eq!(pick_rate(48_000, 16_000.0), 16_000);
        assert_eq!(pick_rate(48_000, 44_100.0), 44_100);
        // 读不到聚合设备采样率：回退 tap 自报。
        assert_eq!(pick_rate(48_000, 0.0), 48_000);
    }

    #[test]
    fn recovery_backoff_1_2_4_then_slow_retry() {
        let mut r = Recovery::default();
        assert_eq!(
            r.on_trigger(Trigger::OpenFailed),
            Decision::RebuildAfter(Duration::from_secs(1))
        );
        assert_eq!(
            r.on_trigger(Trigger::DataTimeout),
            Decision::RebuildAfter(Duration::from_secs(2))
        );
        assert_eq!(
            r.on_trigger(Trigger::OpenFailed),
            Decision::RebuildAfter(Duration::from_secs(4))
        );
        // T-04：退避用尽不再永久放弃，转慢轮询，持续可恢复。
        assert_eq!(r.on_trigger(Trigger::OpenFailed), Decision::Degraded);
        assert_eq!(r.on_trigger(Trigger::OpenFailed), Decision::Degraded);
        // 设备变化立即重建并清零；恢复成功后回到 1s 起步。
        assert_eq!(r.on_trigger(Trigger::DeviceChanged), Decision::RebuildNow);
        r.on_healthy();
        assert_eq!(
            r.on_trigger(Trigger::OpenFailed),
            Decision::RebuildAfter(Duration::from_secs(1))
        );
    }

    #[test]
    fn recovery_resets_on_healthy_and_device_change() {
        let mut r = Recovery::default();
        r.on_trigger(Trigger::OpenFailed);
        r.on_trigger(Trigger::OpenFailed);
        r.on_healthy();
        assert_eq!(r.failures(), 0);
        assert_eq!(
            r.on_trigger(Trigger::DataTimeout),
            Decision::RebuildAfter(Duration::from_secs(1))
        );
        assert_eq!(r.on_trigger(Trigger::DeviceChanged), Decision::RebuildNow);
        assert_eq!(r.failures(), 0);
    }

    #[test]
    fn zero_detection() {
        assert!(is_all_zero(&[0.0; 8]));
        assert!(is_all_zero(&[]));
        assert!(!is_all_zero(&[0.0, 1e-9]));
    }

    #[test]
    fn permission_suspected_when_never_any_signal() {
        let mut d = ZeroDetector::new(Duration::from_millis(100), Duration::from_millis(60));
        let z = [0.0f32; 4];
        let mut got = Vec::new();
        for _ in 0..10 {
            got.push(d.feed(&z, 20));
        }
        assert_eq!(
            got.iter()
                .filter(|v| **v == ZeroVerdict::PermissionSuspected)
                .count(),
            1
        );
        assert!(!got.contains(&ZeroVerdict::Silence));
    }

    #[test]
    fn silence_after_signal_and_rearms() {
        let mut d = ZeroDetector::new(Duration::from_millis(100), Duration::from_millis(60));
        assert_eq!(d.feed(&[0.1], 20), ZeroVerdict::None);
        assert_eq!(d.feed(&[0.0], 20), ZeroVerdict::None);
        assert_eq!(d.feed(&[0.0], 20), ZeroVerdict::None);
        assert_eq!(d.feed(&[0.0], 20), ZeroVerdict::Silence);
        assert_eq!(d.feed(&[0.0], 20), ZeroVerdict::None); // 只报一次
        assert_eq!(d.feed(&[0.2], 20), ZeroVerdict::None);
        d.feed(&[0.0], 20);
        d.feed(&[0.0], 20);
        assert_eq!(d.feed(&[0.0], 20), ZeroVerdict::Silence); // 重新武装
    }

    #[test]
    fn chunker_cuts_20ms_at_native_format() {
        let mut c = Chunker::new(48_000, 2);
        assert_eq!(c.chunk_len(), 960 * 2);
        let mut n = 0;
        c.push(&vec![0.5; 1000], |ch| {
            assert_eq!(ch.len(), 1920);
            n += 1;
        });
        assert_eq!(n, 0);
        c.push(&vec![0.5; 3000], |_| n += 1); // 累计 4000 → 2 块，余 160
        assert_eq!(n, 2);
        c.push(&vec![0.5; 1760], |_| n += 1);
        assert_eq!(n, 3);
    }

    #[test]
    fn chunker_44100_mono() {
        let c = Chunker::new(44_100, 1);
        assert_eq!(c.chunk_len(), 882);
    }

    /// AC-01 裁剪路径：回调块不按源帧对齐时，尾帧留到下次拼接；总帧数进 = 出（不丢、不重）。
    #[test]
    fn chunker_keeps_partial_source_frame_across_pushes() {
        let mut c = Chunker::with_keep(48_000, 4, 1..3);
        let src = 4usize;
        let chunk_len = c.chunk_len();
        assert_eq!(chunk_len, 960 * 2, "20ms × 保留的 2 声道");
        let frames = 960 * 2; // 正好两块 20ms，末尾没有半块
        let data: Vec<f32> = (0..frames * src).map(|i| i as f32).collect();
        // 期望输出：每源帧保留第 1、2 声道（keep = 1..3）。
        let expected: Vec<f32> = (0..frames)
            .flat_map(|f| [data[f * src + 1], data[f * src + 2]])
            .collect();

        let mut emitted: Vec<f32> = Vec::new();
        let mut lens: Vec<usize> = Vec::new();
        let sizes = [1usize, 3, 7, 1021, 13, 2003, 5, 401];
        let mut at = 0usize;
        let mut k = 0usize;
        while at < data.len() {
            let n = sizes[k % sizes.len()].min(data.len() - at);
            c.push(&data[at..at + n], |ch| {
                lens.push(ch.len());
                emitted.extend_from_slice(ch);
            });
            at += n;
            k += 1;
        }

        assert_eq!(lens, vec![chunk_len, chunk_len], "只输出整块，尾帧留下");
        assert_eq!(emitted, expected, "总帧数进 = 出：不丢样本、不重复");
    }
}

/// tap 声道裁剪：设备把麦克风混进输出时（tap 声道 C 多于设备输入声道 N），
/// 丢掉前 N 个麦克风声道、保留其余；否则保留全部。判断只看 C/N，与信号是否非零无关。
pub fn select_output_channels(tap_channels: u16, mic_channels: u16) -> std::ops::Range<usize> {
    let c = usize::from(tap_channels);
    let n = usize::from(mic_channels).min(c);
    if c > n {
        n..c
    } else {
        0..c
    }
}

#[cfg(test)]
mod select_output_channels_tests {
    use super::select_output_channels;

    #[test]
    fn drops_leading_mic_channels_only_when_tap_has_more() {
        assert_eq!(select_output_channels(4, 1), 1..4);
        assert_eq!(select_output_channels(2, 2), 0..2);
        assert_eq!(select_output_channels(2, 0), 0..2);
        // 防御：N > C 时不越界，保留全部。
        assert_eq!(select_output_channels(1, 3), 0..1);
    }
}
