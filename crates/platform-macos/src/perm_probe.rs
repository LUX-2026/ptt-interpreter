//! 系统音频录制权限探测的 macOS 实现（T-0013）。
//!
//! - `preflight`：`native()` 构造时经 dlsym 调私有 `TCCAccessPreflight("kTCCServiceAudioCapture")`
//!   （返回 0/1/2，见 adopted R-13 / hyprnote；`perms_sys.rs`），符号缺失或失败 → `Unavailable`，由上层回退到
//!   “尝试创建 tap”；符号在 14.6/15.x 上的返回值是否与系统设置一致待真机核实（见 README.md「已知限制」）。
//!   `new()`（测试/非 macOS）无来源，恒 `Unavailable`。
//! - `try_create_tap`：复用 `TapBackend::open/close` 创建排除自身的 tap 后立即销毁（纯逻辑，可用 fake 后端测试）。
//!   **局限**：无权限时 tap 可能创建成功但数据全零，故成功只返回 `TapProbe::Unverified`（→ `NotDetermined`），
//!   不断言 Granted；仅“被拒”错误映射为 Denied。真机核实 tap 拒绝权限时的返回为必过项（见 README.md「已知限制」）。

use crate::capture::TapBackend;
use ptt_platform::{CaptureOpts, PResult, SystemAudioPermProbe, TapProbe, TccPreflight};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// 私有预检的原始返回码来源：`Some(0/1/2)` 或 `None`（符号缺失/调用失败）。
pub type TccRawSource = Box<dyn Fn() -> Option<i32> + Send + Sync>;

pub struct MacSystemAudioPermProbe<B: TapBackend> {
    backend: Mutex<B>,
    tcc: TccRawSource,
    /// `verify_signal` 最长拉流时间。
    verify_window: Duration,
    /// 实时采集是否已收到非零数据（生产 = `capture::system_signal_seen`；测试默认恒 false，避免全局状态互相干扰）。
    live: fn() -> bool,
}

/// 真实探测拉流窗口（用户被告知“点重新检查后播放任意声音”）。
pub const VERIFY_WINDOW: Duration = Duration::from_millis(2_500);

impl<B: TapBackend> MacSystemAudioPermProbe<B> {
    /// 无私有预检来源（恒 `Unavailable`，由上层回退为“尝试创建 tap”）；测试与非 macOS 用。
    pub fn new(backend: B) -> Self {
        Self::with_tcc(backend, Box::new(|| None))
    }
    pub fn with_tcc(backend: B, tcc: TccRawSource) -> Self {
        Self {
            backend: Mutex::new(backend),
            tcc,
            verify_window: VERIFY_WINDOW,
            live: || false,
        }
    }
    /// 测试用：缩短真实探测窗口。
    #[must_use]
    pub fn with_verify_window(mut self, w: Duration) -> Self {
        self.verify_window = w;
        self
    }
    /// 真实私有 `TCCAccessPreflight("kTCCServiceAudioCapture")`（只读查询，不弹窗；符号不存在则回退）。
    #[cfg(target_os = "macos")]
    pub fn native(backend: B) -> Self {
        Self::with_tcc(
            backend,
            Box::new(crate::perms_sys::tcc_audio_capture_preflight),
        )
        .with_live_evidence(crate::capture::system_signal_seen)
    }
    #[must_use]
    pub fn with_live_evidence(mut self, f: fn() -> bool) -> Self {
        self.live = f;
        self
    }
}

impl<B: TapBackend> SystemAudioPermProbe for MacSystemAudioPermProbe<B> {
    fn preflight(&self) -> TccPreflight {
        (self.tcc)().map_or(TccPreflight::Unavailable, TccPreflight::from_raw)
    }

    fn try_create_tap(&self) -> PResult<TapProbe> {
        let mut b = self.backend.lock().unwrap_or_else(|e| e.into_inner());
        let opened = b.open(&CaptureOpts {
            exclude_self: true,
            apps: Vec::new(),
            trim_output_mic_channels: false,
        })?;
        b.close(opened.session);
        // 局限：无“系统音频录制”权限时 tap 也可能创建成功（只是数据全零），
        // 而这里不拉流验证数据，所以只能返回 Unverified（上层映射为 NotDetermined）。
        // 真机核实“tap 在权限被拒时的返回”前，不得据此断言 Granted（见 README.md「已知限制」）。
        Ok(TapProbe::Unverified)
    }

    fn live_signal_seen(&self) -> bool {
        (self.live)()
    }

    fn verify_signal(&self) -> bool {
        let mut b = self.backend.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(mut opened) = b.open(&CaptureOpts {
            exclude_self: true,
            apps: Vec::new(),
            trim_output_mic_channels: false,
        }) else {
            return false;
        };
        let mut buf = vec![0.0_f32; 4096];
        let end = Instant::now() + self.verify_window;
        let mut seen = false;
        while !seen && Instant::now() < end {
            loop {
                let n = opened.ring.pop_slice(&mut buf);
                if n == 0 {
                    break;
                }
                if !crate::logic::is_all_zero(&buf[..n]) {
                    seen = true;
                    break;
                }
            }
            if !seen {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        b.close(opened.session);
        seen
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::OpenedTap;
    use crate::ring::ring;
    use ptt_platform::{probe_system_audio, PermKind, PermState, PlatformError, ProbeMode};
    use std::sync::atomic::AtomicU64;
    use std::sync::Arc;

    struct Fake {
        fail: Option<PlatformError>,
        closed: Arc<AtomicU64>,
    }
    impl TapBackend for Fake {
        type Session = ();
        fn open(&mut self, opts: &CaptureOpts) -> PResult<OpenedTap<()>> {
            assert!(opts.exclude_self, "权限探测必须排除自身");
            if let Some(e) = self.fail.clone() {
                return Err(e);
            }
            Ok(OpenedTap {
                session: (),
                sample_rate: 48_000,
                channels: 2,
                tap_channels: 2,
                mic_channels: 0,
                probe_ok: false,
                ring: ring(16).1,
                callbacks: Arc::new(AtomicU64::new(0)),
            })
        }
        fn close(&mut self, _: ()) {
            self.closed
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        fn take_device_changed(&mut self) -> bool {
            false
        }
    }

    #[test]
    fn stub_preflight_is_unavailable_and_successful_tap_is_unverified() {
        let closed = Arc::new(AtomicU64::new(0));
        let p = MacSystemAudioPermProbe::new(Fake {
            fail: None,
            closed: closed.clone(),
        });
        assert_eq!(p.preflight(), TccPreflight::Unavailable);
        // tap 创建成功但未验证数据（无权限时同样会成功、只是全零）：不得断言 Granted
        assert_eq!(p.try_create_tap(), Ok(TapProbe::Unverified));
        assert_eq!(
            probe_system_audio(&p, ProbeMode::Active),
            PermState::NotDetermined
        );
        assert_eq!(closed.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert_eq!(
            probe_system_audio(&p, ProbeMode::Passive),
            PermState::NotDetermined
        );
    }

    #[test]
    fn tcc_raw_codes_drive_preflight_without_creating_a_tap() {
        for (raw, want) in [
            (Some(0), PermState::Granted),
            (Some(1), PermState::Denied),
            (Some(2), PermState::NotDetermined),
        ] {
            let closed = Arc::new(AtomicU64::new(0));
            let p = MacSystemAudioPermProbe::with_tcc(
                Fake {
                    fail: Some(PlatformError::DeviceLost),
                    closed: closed.clone(),
                },
                Box::new(move || raw),
            );
            assert_eq!(probe_system_audio(&p, ProbeMode::Active), want);
            assert_eq!(closed.load(std::sync::atomic::Ordering::SeqCst), 0);
        }
        // -1（调用失败）→ Unavailable → 被动模式不弹窗
        let p = MacSystemAudioPermProbe::with_tcc(
            Fake {
                fail: None,
                closed: Arc::new(AtomicU64::new(0)),
            },
            Box::new(|| Some(-1)),
        );
        assert_eq!(p.preflight(), TccPreflight::Unavailable);
        assert_eq!(
            probe_system_audio(&p, ProbeMode::Passive),
            PermState::NotDetermined
        );
    }

    #[test]
    fn denied_tap_maps_to_denied_and_does_not_close() {
        let closed = Arc::new(AtomicU64::new(0));
        let p = MacSystemAudioPermProbe::new(Fake {
            fail: Some(PlatformError::PermissionDenied(PermKind::SystemAudio)),
            closed: closed.clone(),
        });
        assert_eq!(probe_system_audio(&p, ProbeMode::Active), PermState::Denied);
        assert_eq!(closed.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[test]
    fn other_tap_errors_are_not_determined() {
        let p = MacSystemAudioPermProbe::new(Fake {
            fail: Some(PlatformError::DeviceLost),
            closed: Arc::new(AtomicU64::new(0)),
        });
        assert_eq!(
            probe_system_audio(&p, ProbeMode::Active),
            PermState::NotDetermined
        );
    }

    /// 真实探测：窗口内环里出现非零样本 = true；一直全零 = false；两种都要关 tap。
    #[test]
    fn verify_signal_sees_nonzero_data_and_ignores_zeros() {
        use crate::ring::ring;
        struct Feed {
            data: f32,
            closed: Arc<AtomicU64>,
        }
        impl TapBackend for Feed {
            type Session = ();
            fn open(&mut self, _: &CaptureOpts) -> PResult<OpenedTap<()>> {
                let (mut p, c) = ring(4096);
                p.push_slice(&vec![self.data; 960]);
                Ok(OpenedTap {
                    session: (),
                    sample_rate: 48_000,
                    channels: 2,
                    tap_channels: 2,
                    mic_channels: 0,
                    probe_ok: false,
                    ring: c,
                    callbacks: Arc::new(AtomicU64::new(0)),
                })
            }
            fn close(&mut self, _: ()) {
                self.closed
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            fn take_device_changed(&mut self) -> bool {
                false
            }
        }
        for (data, want) in [(0.2_f32, true), (0.0_f32, false)] {
            let closed = Arc::new(AtomicU64::new(0));
            let p = MacSystemAudioPermProbe::with_tcc(
                Feed {
                    data,
                    closed: closed.clone(),
                },
                Box::new(|| Some(2)),
            )
            .with_verify_window(Duration::from_millis(150));
            assert_eq!(p.verify_signal(), want, "data={data}");
            assert_eq!(closed.load(std::sync::atomic::Ordering::SeqCst), 1);
        }
    }
}
