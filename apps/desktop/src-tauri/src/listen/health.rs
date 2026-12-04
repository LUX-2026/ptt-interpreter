//! 旁听健康检测（T-0050A / 2026-11-07 空闲与故障修订）：把“听不到声音”分成
//! `idle` / `perm_lost` / `silent_frames` / `playback_paused` / `too_quiet` / `asr_down` / `capture_failed` / `sharing_hidden`。
//!
//! 纯逻辑、无平台代码、无时钟依赖：所有方法都显式带 `now_ms`（单调毫秒），便于边界单测。
//! 只在分类**变化**时返回 `HealthChange`（`ok` 也算一次变化，表示恢复）。
//!
//! 判据（阈值均为**自拟初值，待真机标定**，已登记 git 历史）：
//! - `idle`：采集在跑（会话在、旁听开、未暂停），但连续 **> 3 秒**没有系统声音帧。
//!   **没有输出流时 tap 本来就不来帧**（见 git 历史），这是正常空闲，不是故障；
//! - `perm_lost`：采集报 `CaptureEvent::PermissionLost`（自启动起持续全零帧）：疑似“系统音频录制”未授权/授权未生效，UI 回读权限状态二次确认；
//! - `silent_frames`：有帧但连续 **≥ 60 秒**峰值全为 0（系统输出被静音，或授权未生效）；
//! - `too_quiet`：本次采集**已出现过** ≥ −50 dBFS 的帧之后，连续 **≥ 10 秒**每一帧峰值都 **< −50 dBFS 且不是全 0**；
//! - `asr_down`：识别引擎**连续 3 次**失败（任一次成功即清零）；
//! - `capture_failed`：采集报 `CaptureEvent::Snapshot`（重建/打开失败且退避用尽）。**不是终态**：平台转慢轮询
//!   自动重试、采集继续跑，UI 显示“采集暂时失败，正在自动重试”；恢复（`CaptureEvent::Recovered`）自动清除；
//! - `sharing_hidden`：因 `subtitle.hide_when_sharing` 隐藏了字幕窗（会话存续期间才报）；
//! - `playback_paused`：GA-3 外放退化——平台不能进程级排除本进程输出时，听译文播报期间暂停旁听采集。
//!   这是正常保护（不是故障、不降级托盘、无按钮），播完 + `audio.cooldown_ms` 后自动回 `ok`。
//!
//! 优先级（同一时刻只报一个）：
//! `capture_failed` > `asr_down` > `perm_lost` > `silent_frames` > `playback_paused` > `idle` > `too_quiet` > `sharing_hidden`。
//! “对方没说话”（帧正常到达、音量正常、只是没人讲话）不是故障：任何一条判据都不会因为 VAD 无语音而成立；
//! `idle` 只是等待态，不降级托盘状态、不弹故障横幅。

use crate::quick::ListenHealth;

/// `idle`：采集在跑时，连续无系统声音帧超过此毫秒数即判定（自拟初值，待标定）。
pub const IDLE_AFTER_MS: u64 = 3_000;
/// `silent_frames`：有帧但峰值全 0 连续达到此毫秒数即判定（自拟初值，待标定）。
pub const SILENT_FRAMES_AFTER_MS: u64 = 60_000;
/// `too_quiet`：连续低于 [`TOO_QUIET_DBFS`] 达到此毫秒数即判定（自拟初值，待标定）。
pub const TOO_QUIET_AFTER_MS: u64 = 10_000;
/// `too_quiet`：帧峰值低于此 dBFS 视为“太小”（自拟初值，待标定）。
pub const TOO_QUIET_DBFS: f32 = -50.0;
/// `asr_down`：识别连续失败此次数即判定（自拟初值，待标定）。
pub const ASR_DOWN_AFTER_FAILS: u32 = 3;

/// 阈值集合（生产用默认；测试可缩短）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HealthThresholds {
    pub idle_after_ms: u64,
    pub silent_frames_after_ms: u64,
    pub too_quiet_after_ms: u64,
    pub too_quiet_dbfs: f32,
    pub asr_down_after_fails: u32,
}

impl Default for HealthThresholds {
    fn default() -> Self {
        Self {
            idle_after_ms: IDLE_AFTER_MS,
            silent_frames_after_ms: SILENT_FRAMES_AFTER_MS,
            too_quiet_after_ms: TOO_QUIET_AFTER_MS,
            too_quiet_dbfs: TOO_QUIET_DBFS,
            asr_down_after_fails: ASR_DOWN_AFTER_FAILS,
        }
    }
}

/// 一次分类变化。`since_ms` = 该状况已持续多久（触发时刻量得；`ok` 恒 0）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HealthChange {
    pub kind: ListenHealth,
    pub since_ms: u32,
}

/// 峰值（线性，0..1）→ dBFS；0 → −∞。
pub fn peak_dbfs(peak: f32) -> f32 {
    20.0 * peak.max(0.0).log10()
}

#[derive(Debug, Clone)]
pub struct ListenHealthTracker {
    th: HealthThresholds,
    /// 会话在不在（`sharing_hidden` 只在会话存续期间报）。
    session: bool,
    /// 采集开始（含重启）的时刻；`None` = 采集没在跑（未开/暂停/已停）。
    active_at: Option<u64>,
    last_frame: Option<u64>,
    /// 当前这段“连续太小”的起点。
    quiet_since: Option<u64>,
    /// 当前这段“连续全零帧”的起点（有帧但峰值为 0）。
    zero_since: Option<u64>,
    /// 采集报 `PermissionLost` 的时刻（保持到采集重启/停止）。
    perm_lost_at: Option<u64>,
    /// 采集报 `Snapshot`（退避用尽已停）的时刻；只有“重新检测/恢复授权”重启采集才清。
    capture_failed_at: Option<u64>,
    /// 本次采集是否出现过“音量正常”的帧（≥ −50 dBFS）。没出现过就不可能报 `too_quiet`：
    /// 系统输出一开始就静音/对方沉默不是“声音太小”，由 `idle` 与识别空结果兜底。
    heard_signal: bool,
    asr_fails: u32,
    asr_first_fail: Option<u64>,
    sharing_since: Option<u64>,
    /// GA-3 外放退化：播报暂停采集的时刻（`None` = 未暂停）。
    playback_paused_at: Option<u64>,
    cur: ListenHealth,
}

impl ListenHealthTracker {
    pub fn new(th: HealthThresholds) -> Self {
        Self {
            th,
            session: false,
            active_at: None,
            last_frame: None,
            quiet_since: None,
            zero_since: None,
            perm_lost_at: None,
            capture_failed_at: None,
            heard_signal: false,
            asr_fails: 0,
            asr_first_fail: None,
            sharing_since: None,
            playback_paused_at: None,
            cur: ListenHealth::Ok,
        }
    }

    /// 当前已对外报出的分类。
    pub fn current(&self) -> ListenHealth {
        self.cur
    }

    pub fn session_started(&mut self, now: u64) -> Option<HealthChange> {
        self.session = true;
        self.eval(now)
    }

    /// 会话结束：一切复位（`sharing_hidden` 的底层事实保留，下个会话仍成立时再报）。
    pub fn session_ended(&mut self, now: u64) -> Option<HealthChange> {
        self.session = false;
        self.clear_capture();
        self.playback_paused_at = None;
        self.capture_failed_at = None;
        self.eval(now)
    }

    /// 采集真正跑起来（开始/恢复/设备重建后重启）：给 `idle` 一个新的宽限起点。
    pub fn capture_started(&mut self, now: u64) -> Option<HealthChange> {
        self.clear_capture();
        self.capture_failed_at = None;
        self.active_at = Some(now);
        self.eval(now)
    }

    /// 采集停了（暂停/停止/失败）：`idle`/`silent_frames`/`perm_lost`/`too_quiet`/`asr_down` 复位。
    pub fn capture_stopped(&mut self, now: u64) -> Option<HealthChange> {
        self.clear_capture();
        self.playback_paused_at = None;
        self.capture_failed_at = None;
        self.eval(now)
    }

    /// 采集层报“疑似权限失效”（自启动起持续全零帧）。
    pub fn on_perm_lost(&mut self, now: u64) -> Option<HealthChange> {
        self.perm_lost_at = Some(now);
        self.eval(now)
    }

    /// 采集层报 `Snapshot`：重建/打开失败且退避用尽，平台转慢轮询自动重试（采集未停）。
    /// 保持到 `Recovered`（自动清除）、用户暂停/会话结束（`capture_stopped`/`session_ended`）或重启采集（`capture_started`）。
    pub fn on_capture_failed(&mut self, now: u64) -> Option<HealthChange> {
        self.clear_capture();
        self.capture_failed_at = Some(now);
        self.eval(now)
    }

    /// 采集层报 `Recovered`：降级慢轮询重新打开成功。清除“暂时失败、正在自动重试”，
    /// 并给 `idle` 一个新的宽限起点（故障期间没有帧，不能一恢复就误报空闲/全零）。
    pub fn on_capture_recovered(&mut self, now: u64) -> Option<HealthChange> {
        self.capture_failed_at = None;
        self.clear_capture();
        self.active_at = Some(now);
        self.eval(now)
    }

    /// 收到一帧系统声音（`peak` 为该帧线性峰值）。
    pub fn on_frame(&mut self, now: u64, peak: f32) -> Option<HealthChange> {
        self.active_at?;
        self.last_frame = Some(now);
        if peak > 0.0 {
            self.zero_since = None;
        } else {
            // 有帧但样本全 0：输出静音，或“系统音频录制”授权未生效。
            self.zero_since.get_or_insert(now);
        }
        let db = peak_dbfs(peak);
        if db >= self.th.too_quiet_dbfs {
            self.heard_signal = true;
            self.quiet_since = None;
        } else if self.heard_signal && peak > 0.0 {
            // 听到过正常声音之后变得很小（但不是全 0）：才计“太小”。
            self.quiet_since.get_or_insert(now);
        } else {
            // 没出现过正常音量，或数字静音（全 0 = 对方沉默/输出静音）：不是“声音偏小”。
            self.quiet_since = None;
        }
        self.eval(now)
    }

    /// 当前是否判定为 `asr_down`（B365：重启采集时据此丢弃并重建识别引擎）。
    pub fn is_asr_down(&self) -> bool {
        self.cur == ListenHealth::AsrDown
    }

    /// 一次识别结果（`ok=false` = 引擎失败；识别出空文本仍算成功）。
    pub fn on_asr(&mut self, now: u64, ok: bool) -> Option<HealthChange> {
        self.active_at?;
        if ok {
            self.asr_fails = 0;
            self.asr_first_fail = None;
        } else {
            self.asr_fails = self.asr_fails.saturating_add(1);
            self.asr_first_fail.get_or_insert(now);
        }
        self.eval(now)
    }

    /// 字幕窗是否因共享屏幕被隐藏。
    pub fn set_sharing_hidden(&mut self, now: u64, hidden: bool) -> Option<HealthChange> {
        match (hidden, self.sharing_since.is_some()) {
            (true, false) => self.sharing_since = Some(now),
            (false, true) => self.sharing_since = None,
            _ => {}
        }
        self.eval(now)
    }

    /// GA-3 外放退化：听译文播报开始，采集暂停送帧。采集没在跑时不报（暂停/停止另有语义）。
    pub fn pause_for_playback(&mut self, now: u64) -> Option<HealthChange> {
        self.playback_paused_at = self.active_at.map(|_| now);
        self.eval(now)
    }

    /// GA-3 外放退化：播完 + 冷却后恢复采集；重新给 `idle` 一个宽限起点。
    pub fn resume_after_playback(&mut self, now: u64) -> Option<HealthChange> {
        self.playback_paused_at = None;
        if self.active_at.is_some() {
            self.last_frame = Some(now);
            self.zero_since = None;
            self.quiet_since = None;
        }
        self.eval(now)
    }

    /// 定时复核（`idle`/`silent_frames`/`too_quiet` 靠时间推进成立）。
    pub fn tick(&mut self, now: u64) -> Option<HealthChange> {
        self.eval(now)
    }

    fn clear_capture(&mut self) {
        self.active_at = None;
        self.last_frame = None;
        self.quiet_since = None;
        self.zero_since = None;
        self.perm_lost_at = None;
        self.heard_signal = false;
        self.asr_fails = 0;
        self.asr_first_fail = None;
    }

    fn classify(&self, now: u64) -> (ListenHealth, u64) {
        // 采集已放弃（退避用尽）：最严重的采集类故障，压过其余判据。
        if let Some(at) = self.capture_failed_at {
            return (ListenHealth::CaptureFailed, now.saturating_sub(at));
        }
        if let Some(active_at) = self.active_at {
            if self.asr_fails >= self.th.asr_down_after_fails {
                let from = self.asr_first_fail.unwrap_or(now);
                return (ListenHealth::AsrDown, now.saturating_sub(from));
            }
            if let Some(at) = self.perm_lost_at {
                return (ListenHealth::PermLost, now.saturating_sub(at));
            }
            if let Some(z) = self.zero_since {
                let zero_for = now.saturating_sub(z);
                if zero_for >= self.th.silent_frames_after_ms {
                    return (ListenHealth::SilentFrames, zero_for);
                }
            }
            // GA-3：播报期间采集暂停（正常保护，不是故障）。压在 idle/too_quiet 之上，免得暂停被误报成空闲。
            if let Some(at) = self.playback_paused_at {
                return (ListenHealth::PlaybackPaused, now.saturating_sub(at));
            }
            let from = self.last_frame.unwrap_or(active_at);
            let silent_for = now.saturating_sub(from);
            // T-09：与 `silent_frames`/`too_quiet` 统一用 `>=`：阈值定义的是“达到即算”，
            // 避免同一 tick 因比较口径不同而互相覆盖。
            if silent_for >= self.th.idle_after_ms {
                return (ListenHealth::Idle, silent_for);
            }
            if let Some(q) = self.quiet_since {
                let quiet_for = now.saturating_sub(q);
                if quiet_for >= self.th.too_quiet_after_ms {
                    return (ListenHealth::TooQuiet, quiet_for);
                }
            }
        }
        if self.session {
            if let Some(s) = self.sharing_since {
                return (ListenHealth::SharingHidden, now.saturating_sub(s));
            }
        }
        (ListenHealth::Ok, 0)
    }

    fn eval(&mut self, now: u64) -> Option<HealthChange> {
        let (kind, since) = self.classify(now);
        if kind == self.cur {
            return None;
        }
        self.cur = kind;
        Some(HealthChange {
            kind,
            since_ms: u32::try_from(since).unwrap_or(u32::MAX),
        })
    }
}

#[cfg(test)]
mod tests;
