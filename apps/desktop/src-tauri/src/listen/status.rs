//! #153：听状态快照的纯逻辑（权限映射表 + 来源腿帧计数）。
//!
//! 权限映射刻意与 `MacPermissionManager::state_of` 分开（#155 不统一，原因写在这里）：
//! 1. 已经 `Denied` 的 preflight / tap 不会因为“历史见过非零信号”升级为 `granted`；
//! 2. preflight 不可用且没有证据时落 `unknown`（不是 `NotDetermined`）。
//!
//! “系统腿在收”只看 `permission.system_audio == granted`，不看有没有帧：被拒的 tap 仍会送全零帧。

use std::collections::VecDeque;

use ptt_platform::{PermKind, PlatformError, TapProbe, TccPreflight};

use crate::quick::{ListenSourceActual, PermissionSnap, StreamSnap, SystemAudioPermission};

/// 映射表（Work 1，逐行第一匹配）：
///
/// | # | Evidence | Result |
/// |---|---|---|
/// | 1 | tap returned `PermissionDenied(SystemAudio)` | `denied` |
/// | 2 | preflight `Denied` | `denied`（压过历史信号） |
/// | 3 | preflight `Granted` | `granted` |
/// | 4 | preflight `NotDetermined`（且从未见过非零信号） | `not_determined` |
/// | 5 | preflight `Unavailable` + `live_signal_seen()` | `granted` |
/// | 6 | preflight `Unavailable` + 无实时信号 + tap `Verified` | `granted` |
/// | 7 | preflight `Unavailable` + 无实时信号 + tap `Unverified` / 其它错误 | `unknown` |
///
/// `tap` = `None` 表示本次没尝试创建 tap（`ProbeMode::Passive`）：行 1/6 不参与，行 5→7 折叠。
/// `live_signal_seen` 是历史事实（本进程曾收到非零系统样本），只在行 1/2 之下、其它行之上生效，
/// 因此“已拒绝”不会被它翻案。
pub fn derive_permission(
    preflight: TccPreflight,
    tap: Option<&ptt_platform::PResult<TapProbe>>,
    live_signal_seen: bool,
) -> SystemAudioPermission {
    // 行 1：tap 明确被拒。
    if matches!(
        tap,
        Some(Err(PlatformError::PermissionDenied(PermKind::SystemAudio)))
    ) {
        return SystemAudioPermission::Denied;
    }
    match preflight {
        // 行 2：明确拒绝压过历史信号。
        TccPreflight::Denied => SystemAudioPermission::Denied,
        // 行 3：预检已授权。
        TccPreflight::Granted => SystemAudioPermission::Granted,
        // 行 4：只有它还能弹系统框；实时信号在来说明预检陈旧，按正向证据算授权。
        TccPreflight::NotDetermined => {
            if live_signal_seen {
                SystemAudioPermission::Granted
            } else {
                SystemAudioPermission::NotDetermined
            }
        }
        // 行 5–7：预检不可用。
        TccPreflight::Unavailable => {
            if live_signal_seen {
                SystemAudioPermission::Granted
            } else {
                match tap {
                    Some(Ok(TapProbe::Verified)) => SystemAudioPermission::Granted,
                    _ => SystemAudioPermission::Unknown,
                }
            }
        }
    }
}

/// 权限 → 快照外层。
pub fn permission_snap(system: SystemAudioPermission) -> PermissionSnap {
    PermissionSnap {
        system_audio: system,
    }
}

/// 来源腿最近一秒的帧事实（只在对应腿上更新；不与另一条腿混算）。
#[derive(Debug, Default, Clone)]
pub struct StreamCounters {
    /// `(到达毫秒, 是否非零, RMS)`；只保留最近 [`Self::WINDOW_MS`]。
    marks: VecDeque<(u64, bool, f32)>,
    first_frame_at: Option<u64>,
    last_frame_at: Option<u64>,
    last_nonzero_at: Option<u64>,
}

impl StreamCounters {
    pub const WINDOW_MS: u64 = 1_000;

    /// 一帧到达：记录时间、是否非零、RMS；滑出 1 秒窗口的标记丢掉。
    pub fn on_frame(&mut self, now_ms: u64, samples: &[f32]) {
        let mut sum_sq = 0.0_f64;
        let mut peak = 0.0_f32;
        for &s in samples {
            sum_sq += f64::from(s) * f64::from(s);
            peak = peak.max(s.abs());
        }
        let rms = if samples.is_empty() {
            0.0
        } else {
            (sum_sq / samples.len() as f64).sqrt() as f32
        };
        let nonzero = peak > 0.0;
        self.first_frame_at.get_or_insert(now_ms);
        self.last_frame_at = Some(now_ms);
        if nonzero {
            self.last_nonzero_at = Some(now_ms);
        }
        self.marks.push_back((now_ms, nonzero, rms));
        self.prune(now_ms);
    }

    fn prune(&mut self, now_ms: u64) {
        let cutoff = now_ms.saturating_sub(Self::WINDOW_MS);
        while self.marks.front().is_some_and(|(at, _, _)| *at < cutoff) {
            self.marks.pop_front();
        }
    }

    /// 当前快照；`silent_frames_after_ms` 由调用方传入现有阈值。
    ///
    /// `silent_ms`：有非零样本时 = 距最近一次非零；从未有过非零但已经有帧时 = 距第一帧
    /// （与 `ListenHealth` 的 `zero_since` 同口径，来源腿从一启动就是全零也能在阈值后受限）；
    /// 连帧都还没到时 = `None`，此刻不足以断言静音超阈值。
    pub fn snapshot(&self, now_ms: u64, silent_frames_after_ms: u64) -> StreamSnap {
        let cutoff = now_ms.saturating_sub(Self::WINDOW_MS);
        let mut frames_1s = 0_u32;
        let (mut sq, mut n) = (0.0_f64, 0_u32);
        for (at, nonzero, rms) in &self.marks {
            if *at < cutoff {
                continue;
            }
            frames_1s = frames_1s.saturating_add(1);
            if *nonzero {
                sq += f64::from(*rms) * f64::from(*rms);
                n = n.saturating_add(1);
            }
        }
        let nonzero_rms_1s = if n == 0 {
            0.0
        } else {
            (sq / f64::from(n)).sqrt() as f32
        };
        StreamSnap {
            last_frame_at: self.last_frame_at,
            frames_1s,
            nonzero_rms_1s,
            silent_ms: self
                .last_nonzero_at
                .or(self.first_frame_at)
                .map(|t| now_ms.saturating_sub(t)),
            silent_frames_after_ms,
        }
    }

    /// 采集停止/重建：旧帧事实不再属于当前来源腿。
    pub fn clear(&mut self) {
        self.marks.clear();
        self.first_frame_at = None;
        self.last_frame_at = None;
        self.last_nonzero_at = None;
    }
}

/// 来源腿解析（ruling 3）：`granted` 的系统腿才算在收；否则看房间麦；都不在收 = `none`。
/// `listening_source_room` = 配置听源是 `room`（不需要系统音频权限，权限字段固定 `not_applicable`）。
pub fn resolve_source(
    listening_source_room: bool,
    permission: SystemAudioPermission,
    room_leg_collecting: bool,
    room_mode_collecting: bool,
) -> ListenSourceActual {
    if listening_source_room {
        return if room_mode_collecting {
            ListenSourceActual::Microphone
        } else {
            ListenSourceActual::None
        };
    }
    if permission == SystemAudioPermission::Granted {
        ListenSourceActual::SystemAudio
    } else if room_leg_collecting {
        ListenSourceActual::Microphone
    } else {
        ListenSourceActual::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ptt_platform::{PResult, TapProbe, TccPreflight};

    fn denied_tap() -> PResult<TapProbe> {
        Err(PlatformError::PermissionDenied(PermKind::SystemAudio))
    }

    /// AUD-6：Work 1 表第 1–7 行逐行。每行一个独立输入组合，不允许退化成“每种 TccPreflight 一条”。
    #[test]
    fn aud6_work1_rows_map_one_by_one() {
        use SystemAudioPermission::*;
        // 行 1：tap 明确被拒（即使 preflight 不可用、甚至历史有信号）。
        let tap_denied = denied_tap();
        assert_eq!(
            derive_permission(TccPreflight::Unavailable, Some(&tap_denied), false),
            Denied,
            "row 1"
        );
        assert_eq!(
            derive_permission(TccPreflight::Unavailable, Some(&tap_denied), true),
            Denied,
            "row 1 beats historical signal"
        );
        // 行 2：preflight Denied，压过历史信号。
        assert_eq!(
            derive_permission(TccPreflight::Denied, None, true),
            Denied,
            "row 2 beats historical signal"
        );
        // 行 3：preflight Granted 直接通过。
        assert_eq!(
            derive_permission(TccPreflight::Granted, None, false),
            Granted,
            "row 3"
        );
        // 行 4：preflight NotDetermined（无实时信号）。
        assert_eq!(
            derive_permission(TccPreflight::NotDetermined, None, false),
            NotDetermined,
            "row 4"
        );
        // 行 4 的例外：NotDetermined 叠「本进程见过非零样本」→ granted（预检陈旧）。
        assert_eq!(
            derive_permission(TccPreflight::NotDetermined, None, true),
            Granted,
            "row 4 with live signal"
        );
        // 行 5：Unavailable + 实时信号；包括 tap 失败（非拒绝）。
        assert_eq!(
            derive_permission(TccPreflight::Unavailable, None, true),
            Granted,
            "row 5 no tap"
        );
        let tap_other = Err(PlatformError::DeviceLost);
        assert_eq!(
            derive_permission(TccPreflight::Unavailable, Some(&tap_other), true),
            Granted,
            "row 5 tap failed + live signal"
        );
        // 行 6：Unavailable + 无信号 + tap Verified。
        let tap_verified = Ok(TapProbe::Verified);
        assert_eq!(
            derive_permission(TccPreflight::Unavailable, Some(&tap_verified), false),
            Granted,
            "row 6"
        );
        // 行 7：Unavailable + 无信号 + Unverified / 其它错误。
        let tap_unverified = Ok(TapProbe::Unverified);
        assert_eq!(
            derive_permission(TccPreflight::Unavailable, Some(&tap_unverified), false),
            Unknown,
            "row 7 unverified"
        );
        assert_eq!(
            derive_permission(TccPreflight::Unavailable, Some(&tap_other), false),
            Unknown,
            "row 7 other error"
        );
        // Unverified 没有实时信号时永不当 granted。
        assert_ne!(
            derive_permission(TccPreflight::Unavailable, Some(&tap_unverified), false),
            Granted,
            "row 7: unverified never granted without live signal"
        );
    }

    /// AUD-6：Passive 折叠（不建 tap）：Unavailable + 实时信号 → granted，否则 unknown。
    #[test]
    fn aud6_passive_collapse_without_tap() {
        use SystemAudioPermission::*;
        assert_eq!(
            derive_permission(TccPreflight::Unavailable, None, true),
            Granted
        );
        assert_eq!(
            derive_permission(TccPreflight::Unavailable, None, false),
            Unknown
        );
    }

    /// AUD-6：unknown 绝不由 preflight NotDetermined 产出。
    #[test]
    fn aud6_unknown_never_from_not_determined() {
        assert_ne!(
            derive_permission(TccPreflight::NotDetermined, None, false),
            SystemAudioPermission::Unknown
        );
    }

    /// ruling 3：系统腿在收只看 granted，不看帧；room 模式固定走麦克风（或不收）。
    #[test]
    fn source_resolution() {
        use ListenSourceActual::*;
        use SystemAudioPermission as P;
        assert_eq!(
            resolve_source(false, P::Granted, false, false),
            SystemAudio,
            "granted 的系统腿在收，即使全零帧"
        );
        assert_eq!(
            resolve_source(false, P::Denied, true, false),
            Microphone,
            "系统腿不算在收 → 房间麦兜底"
        );
        assert_eq!(
            resolve_source(false, P::NotDetermined, false, false),
            None,
            "两条腿都不在收"
        );
        assert_eq!(
            resolve_source(true, P::NotApplicable, false, true),
            Microphone,
            "room 模式用户自己选的麦克风"
        );
        assert_eq!(resolve_source(true, P::NotApplicable, false, false), None);
    }

    /// 帧计数：1 秒窗口、非零 RMS、silent_ms 从最近一次非零起算。
    #[test]
    fn stream_counters_window_and_silence() {
        let mut c = StreamCounters::default();
        c.on_frame(0, &[0.5; 10]);
        c.on_frame(400, &[0.0; 10]);
        c.on_frame(900, &[0.0; 10]);
        let s = c.snapshot(1_000, 60_000);
        assert_eq!(s.frames_1s, 3);
        assert_eq!(s.silent_ms, Some(1_000));
        assert!(s.nonzero_rms_1s > 0.0);
        assert_eq!(s.last_frame_at, Some(900));
        // 跨过 1 秒窗口：0/400ms 的帧不再计入，只剩 900ms 一帧；非零样本已滑出。
        let s = c.snapshot(1_500, 60_000);
        assert_eq!(s.frames_1s, 1);
        assert_eq!(s.nonzero_rms_1s, 0.0);
        assert_eq!(s.silent_ms, Some(1_500));
        // 从未有过非零样本：从第一帧起算（与 health 的 zero_since 同口径），不返回 null。
        let mut z = StreamCounters::default();
        z.on_frame(10, &[0.0; 4]);
        assert_eq!(z.snapshot(20, 60_000).silent_ms, Some(10));
        // 连帧都没到：null，不能据此断言越阈值。
        assert_eq!(
            StreamCounters::default().snapshot(20, 60_000).silent_ms,
            None
        );
    }
}
