//! 零用户动作的主动探测（spec/ipc/18）：麦克风底噪、系统声音回环、虚拟麦回环。
//!
//! 全部**阻塞**（调用方放 `spawn_blocking`），只经 platform trait（业务 crate 无 `cfg(target_os)`）。
//! 不要求用户说话或播放声音；自测音只在空闲、无会话时放、低音量、极短，**不改系统音量/设备/任何系统设置**。
//! 只产出数值与枚举，不产生任何文本；阈值为占位值（真机标定）。

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ptt_platform::{
    CaptureOpts, DeviceId, MicCapture, MicOpts, PermKind, PlatformError, SystemAudioCapture,
    VirtualMicOpener,
};
use tokio::sync::broadcast::error::TryRecvError;

use super::tone;

/// 麦克风探测窗口。
pub const MIC_WINDOW: Duration = Duration::from_millis(700);
/// 麦克风底噪高于此（dBFS）= 太吵（多半选错麦克风/环境嘈杂）。
pub const NOISY_DBFS: f32 = -35.0;
/// 麦克风窗口内至少要收到的样本数（16 kHz，约 0.25 秒）。
const MIC_MIN_SAMPLES: usize = 4_000;
/// 系统声音回环：放音前基线（毫秒）与放音后尾巴（毫秒）。
const CAP_PRE_MS: u64 = 250;
const CAP_TAIL_MS: u64 = 450;

/// 为什么本次不主动探测（不是失败）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipWhy {
    /// 有会话/发言非空闲/麦克风近期有声/旁听在跑等：不打扰。
    Busy,
    /// 别的应用正在用虚拟麦：绝不往里写测试音。
    InUse,
    /// 默认输出就是虚拟声卡：自测音会进虚拟麦。
    OutputIsVirtual,
    /// 没有可用的默认输出/写入端。
    NoOutput,
    /// 权限还没明确授权：不触发系统授权弹窗。
    PermPending,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MicProbe {
    /// 帧在持续到达，底噪合理。
    Ok {
        floor_dbfs: f32,
    },
    /// 帧在到但底噪过高。
    Noisy {
        floor_dbfs: f32,
    },
    /// 帧在到但数字全零。
    Silent,
    /// 流打开了但窗口内几乎没收到帧。
    NoFrames,
    /// 流打不开（权限被拒另见 `auth.microphone`）。
    OpenFailed {
        permission: bool,
    },
    Skipped(SkipWhy),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CaptureProbe {
    /// 自测音被系统声音采集通路收回。
    Heard {
        band_dbfs: f32,
    },
    /// 帧在来，但没收到自测音（授权没生效/旧签名，或系统输出异常）。
    ToneNotHeard,
    /// 采集流打开了但没有帧。
    NoFrames,
    /// 采集流打不开。
    StartFailed {
        permission: bool,
    },
    Skipped(SkipWhy),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VmicProbe {
    /// 写入的自测音从虚拟设备输入端收回，峰值 dBFS。
    Level(f32),
    /// 写了，但输入端什么也没收到。
    Silent,
    /// 虚拟设备不在。
    NoDevice,
    Skipped(SkipWhy),
}

fn drain(
    rx: &mut tokio::sync::broadcast::Receiver<ptt_platform::AudioFrame>,
    mono: &mut Vec<f32>,
    rate: &mut u32,
) {
    loop {
        match rx.try_recv() {
            Ok(f) => {
                *rate = f.sample_rate;
                mono.extend(tone::to_mono(&f.samples, f.channels));
            }
            Err(TryRecvError::Lagged(_)) => {}
            Err(TryRecvError::Empty | TryRecvError::Closed) => break,
        }
    }
}

/// 在 `until` 之前持续收帧（每 15 ms 一轮），取消标志置位即提前返回。
fn collect_until(
    rx: &mut tokio::sync::broadcast::Receiver<ptt_platform::AudioFrame>,
    mono: &mut Vec<f32>,
    rate: &mut u32,
    until: Instant,
    cancel: &AtomicBool,
) {
    while Instant::now() < until && !cancel.load(Ordering::Acquire) {
        drain(rx, mono, rate);
        std::thread::sleep(Duration::from_millis(15));
    }
    drain(rx, mono, rate);
}

/// 麦克风通路：打开所选麦克风约 0.7 秒，数帧并算底噪；不要求任何人声。
pub fn run_mic_probe(
    mic: &dyn MicCapture,
    device: Option<DeviceId>,
    window: Duration,
    cancel: &AtomicBool,
) -> MicProbe {
    let _self_use = crate::meeting_detect::SelfMicGuard::acquire();
    let mut rx = mic.frames();
    let handle = match mic.start(MicOpts { device, aec: false }) {
        Ok(h) => h,
        Err(e) => {
            return MicProbe::OpenFailed {
                permission: matches!(e, PlatformError::PermissionDenied(_)),
            }
        }
    };
    let (mut mono, mut rate) = (Vec::new(), ptt_platform::MIC_FRAME_RATE);
    collect_until(
        &mut rx,
        &mut mono,
        &mut rate,
        Instant::now() + window,
        cancel,
    );
    let _ = mic.stop(handle);
    judge_mic(&mono, rate)
}

/// 纯判定：收到的单声道样本 → 麦克风结论。
pub fn judge_mic(mono: &[f32], rate: u32) -> MicProbe {
    if mono.len() < MIC_MIN_SAMPLES.min(rate as usize / 4) {
        return MicProbe::NoFrames;
    }
    let floor = tone::noise_floor_dbfs(mono, rate);
    if floor <= -119.0 {
        MicProbe::Silent
    } else if floor > NOISY_DBFS {
        MicProbe::Noisy { floor_dbfs: floor }
    } else {
        MicProbe::Ok { floor_dbfs: floor }
    }
}

/// 系统声音回环：独立采集（`exclude_self:false`）→ 放自测音（默认输出写入端）→ 频谱比对。调用方保证旁听没在跑、已授权、闸门通过。
pub fn run_capture_probe(
    capture: &dyn SystemAudioCapture,
    out: &dyn VirtualMicOpener,
    cancel: &AtomicBool,
) -> CaptureProbe {
    let writer = match out.open() {
        Ok(w) => w,
        Err(PlatformError::DriverMissing | PlatformError::DeviceNotFound(_)) => {
            return CaptureProbe::Skipped(SkipWhy::NoOutput)
        }
        Err(_) => return CaptureProbe::Skipped(SkipWhy::NoOutput),
    };
    let mut rx = capture.frames();
    let handle = match capture.start(CaptureOpts {
        exclude_self: false,
        apps: Vec::new(),
        trim_output_mic_channels: false,
    }) {
        Ok(h) => h,
        Err(e) => {
            return CaptureProbe::StartFailed {
                permission: matches!(e, PlatformError::PermissionDenied(PermKind::SystemAudio)),
            }
        }
    };
    let (mut pre, mut rate) = (Vec::new(), 48_000u32);
    collect_until(
        &mut rx,
        &mut pre,
        &mut rate,
        Instant::now() + Duration::from_millis(CAP_PRE_MS),
        cancel,
    );
    let _ = writer.push_pcm24k(&tone::tone_24k());
    let _ = writer.flush();
    let mut during = Vec::new();
    collect_until(
        &mut rx,
        &mut during,
        &mut rate,
        Instant::now() + Duration::from_millis(tone::TONE_MS as u64 + CAP_TAIL_MS),
        cancel,
    );
    let _ = capture.stop(handle);
    drop(writer);
    judge_capture(&pre, &during, rate)
}

/// 纯判定：放音前基线 + 放音期间样本 → 系统声音回环结论。
pub fn judge_capture(pre: &[f32], during: &[f32], rate: u32) -> CaptureProbe {
    // 放音期间连 100 ms 的样本都没有 = 采集流没出帧。
    if during.len() < rate as usize / 10 {
        return CaptureProbe::NoFrames;
    }
    let r = tone::detect(pre, during, rate, tone::TONE_HZ);
    if r.heard {
        CaptureProbe::Heard {
            band_dbfs: r.band_dbfs,
        }
    } else {
        CaptureProbe::ToneNotHeard
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use ptt_platform::mock::{build, MockHandles};
    use ptt_platform::{AudioFrame, FrameSource, PResult, VirtualMicWriter};
    use std::sync::{Arc, Mutex};

    fn noise(n: usize, amp: f32) -> Vec<f32> {
        let mut x = 777u32;
        (0..n)
            .map(|_| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((x >> 8) as f32 / 8_388_608.0 - 1.0) * amp
            })
            .collect()
    }

    #[test]
    fn mic_judging_covers_ok_noisy_silent_and_missing_frames() {
        assert_eq!(judge_mic(&[], 16_000), MicProbe::NoFrames);
        assert!(matches!(
            judge_mic(&noise(11_200, 0.005), 16_000),
            MicProbe::Ok { .. }
        ));
        assert!(matches!(
            judge_mic(&noise(11_200, 0.3), 16_000),
            MicProbe::Noisy { .. }
        ));
        assert_eq!(judge_mic(&vec![0.0; 11_200], 16_000), MicProbe::Silent);
    }

    fn feed_mic(h: &MockHandles, samples: Vec<f32>) -> std::thread::JoinHandle<()> {
        let mic = Arc::clone(&h.mic);
        std::thread::spawn(move || {
            // 等探测把流打开，再分块送“底噪”。
            while !mic.is_active() {
                std::thread::sleep(Duration::from_millis(5));
            }
            for c in samples.chunks(1_600) {
                mic.push_samples(c.to_vec());
                std::thread::sleep(Duration::from_millis(10));
            }
        })
    }

    #[test]
    fn mic_probe_opens_stream_counts_frames_and_closes_without_any_voice() {
        // `run_mic_probe` 会持 `SelfMicGuard`（进程级全局）：与 meeting_detect 的用例互斥。
        let _mic = crate::meeting_detect::mic_test_lock();
        let (p, h) = build();
        let t = feed_mic(&h, noise(11_200, 0.004));
        let r = run_mic_probe(
            &*p.mic,
            None,
            Duration::from_millis(600),
            &AtomicBool::new(false),
        );
        t.join().unwrap();
        assert!(matches!(r, MicProbe::Ok { .. }), "{r:?}");
        assert!(!h.mic.is_active(), "探测完必须关流");
        assert_eq!((h.mic.start_count(), h.mic.stop_count()), (1, 1));
    }

    #[test]
    fn mic_probe_reports_no_frames_and_open_failures() {
        // `run_mic_probe` 会持 `SelfMicGuard`（进程级全局）：与 meeting_detect 的用例互斥。
        let _mic = crate::meeting_detect::mic_test_lock();
        let (p, h) = build();
        let r = run_mic_probe(
            &*p.mic,
            None,
            Duration::from_millis(80),
            &AtomicBool::new(false),
        );
        assert_eq!(r, MicProbe::NoFrames);
        h.mic
            .fail_next_start(PlatformError::DeviceNotFound("x".into()));
        assert_eq!(
            run_mic_probe(
                &*p.mic,
                None,
                Duration::from_millis(20),
                &AtomicBool::new(false)
            ),
            MicProbe::OpenFailed { permission: false }
        );
        h.perms
            .set_state(PermKind::Microphone, ptt_platform::PermState::Denied);
        assert_eq!(
            run_mic_probe(
                &*p.mic,
                None,
                Duration::from_millis(20),
                &AtomicBool::new(false)
            ),
            MicProbe::OpenFailed { permission: true }
        );
    }

    /// 假“默认输出写入端”：收到自测音 → 记录，并把它（按 48k 立体声）喂回系统采集 mock，模拟回环通路。
    struct LoopWriter {
        cap: Arc<ptt_platform::mock::MockCapture>,
        wrote: Arc<Mutex<usize>>,
        deliver: bool,
    }
    impl VirtualMicWriter for LoopWriter {
        fn push_pcm24k(&self, pcm: &[i16]) -> usize {
            *self.wrote.lock().unwrap() += pcm.len();
            let cap = Arc::clone(&self.cap);
            let deliver = self.deliver;
            let up: Vec<f32> = pcm
                .iter()
                .flat_map(|s| {
                    let v = f32::from(*s) / f32::from(i16::MAX);
                    [v, v] // 24k→48k 最近邻
                })
                .collect();
            std::thread::spawn(move || {
                for c in up.chunks(4_800) {
                    let samples: Vec<f32> = if deliver {
                        c.iter().flat_map(|v| [*v, *v]).collect()
                    } else {
                        vec![0.0; c.len() * 2]
                    };
                    cap.push_frame(AudioFrame {
                        samples: samples.into(),
                        sample_rate: 48_000,
                        channels: 2,
                        ts_mono_ns: 0,
                        source: FrameSource::SystemMix,
                    });
                    std::thread::sleep(Duration::from_millis(10));
                }
            });
            0
        }
        fn flush(&self) -> usize {
            0
        }
        fn check_alive(&self) -> PResult<()> {
            Ok(())
        }
    }
    struct LoopOpener(Arc<LoopWriter>);
    impl VirtualMicOpener for LoopOpener {
        fn open(&self) -> PResult<Arc<dyn VirtualMicWriter>> {
            Ok(self.0.clone())
        }
    }

    /// 系统声音采集持续送“静音底噪”帧（模拟没在播放的系统），直到被停。
    fn feed_system_floor(h: &MockHandles) -> (Arc<AtomicBool>, std::thread::JoinHandle<()>) {
        let stop = Arc::new(AtomicBool::new(false));
        let (s2, cap) = (Arc::clone(&stop), Arc::clone(&h.capture));
        let t = std::thread::spawn(move || {
            while !s2.load(Ordering::Acquire) {
                cap.push_frame(AudioFrame {
                    samples: vec![0.0005f32; 4_800].into(),
                    sample_rate: 48_000,
                    channels: 2,
                    ts_mono_ns: 0,
                    source: FrameSource::SystemMix,
                });
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        (stop, t)
    }

    #[test]
    fn capture_probe_hears_own_tone_through_the_loop_with_zero_user_action() {
        let (p, h) = build();
        let wrote = Arc::new(Mutex::new(0usize));
        let opener = LoopOpener(Arc::new(LoopWriter {
            cap: Arc::clone(&h.capture),
            wrote: Arc::clone(&wrote),
            deliver: true,
        }));
        let (stop, feeder) = feed_system_floor(&h);
        let r = run_capture_probe(&*p.capture, &opener, &AtomicBool::new(false));
        stop.store(true, Ordering::Release);
        feeder.join().unwrap();
        assert!(matches!(r, CaptureProbe::Heard { .. }), "{r:?}");
        assert!(*wrote.lock().unwrap() > 24 * 200, "应放了一段自测音");
        assert!(!h.capture.is_active(), "探测完必须停采集");
    }

    #[test]
    fn capture_probe_says_tone_not_heard_when_system_delivers_silence() {
        let (p, h) = build();
        let opener = LoopOpener(Arc::new(LoopWriter {
            cap: Arc::clone(&h.capture),
            wrote: Arc::new(Mutex::new(0)),
            deliver: false,
        }));
        let (stop, feeder) = feed_system_floor(&h);
        let r = run_capture_probe(&*p.capture, &opener, &AtomicBool::new(false));
        stop.store(true, Ordering::Release);
        feeder.join().unwrap();
        assert_eq!(r, CaptureProbe::ToneNotHeard);
    }

    #[test]
    fn capture_probe_reports_no_frames_and_start_failures() {
        let (p, h) = build();
        let opener = LoopOpener(Arc::new(LoopWriter {
            cap: Arc::clone(&h.capture),
            wrote: Arc::new(Mutex::new(0)),
            deliver: true,
        }));
        // 没人往采集里送帧：放音期间一个样本都没有。
        assert_eq!(
            judge_capture(&[], &[], 48_000),
            CaptureProbe::NoFrames,
            "纯判定"
        );
        h.capture.revoke_permission();
        let r = run_capture_probe(&*p.capture, &opener, &AtomicBool::new(false));
        assert!(matches!(r, CaptureProbe::StartFailed { .. }), "{r:?}");
    }
}
