//! 权限运行时检测与撤销引导（T-0035，adopted R-13、research ux-reliability R-08、state-machine「权限被撤销」、
//! errors.md E_PERM_MIC / E_PERM_SYSAUDIO / E_PERM_REVOKED）。
//!
//! 纯逻辑：时间由调用方注入；系统音频录制权限走 T-0013 的 `probe_system_audio`
//! （TCCAccessPreflight 优先，回退尝试创建 tap）。**`Unverified`/`Unavailable` 不得断言 Granted，也不得
//! 单凭“拿不到结论”断言被撤销**——此时只给“权限状态未知”，结合全零缓冲证据才提示“可能未授权”。
//! 输出只含权限种类、错误码与枚举，不含音频或文本。

use ptt_platform::notice::{Notice, NoticeReason, E_PERM_MIC, E_PERM_REVOKED, E_PERM_SYSAUDIO};
use ptt_platform::{
    probe_system_audio, CaptureEvent, PermEvent, PermKind, PermState, PermissionManager, ProbeMode,
    SystemAudioPermProbe,
};
use std::collections::{HashMap, HashSet};

pub type Ms = u64;

/// 受权限影响的链路（state-machine：撤销只暂停对应链路，另一条不受影响）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Chain {
    /// 旁听（系统音频）。
    Listen,
    /// 我说（麦克风）。
    Speak,
    /// 热键（辅助功能/输入监控，仅备用热键方案需要）。
    Hotkey,
}

pub fn chain_of(k: PermKind) -> Chain {
    match k {
        PermKind::SystemAudio => Chain::Listen,
        PermKind::Microphone => Chain::Speak,
        PermKind::Accessibility | PermKind::InputMonitoring => Chain::Hotkey,
    }
}

/// 面向 UI 的权限结论（比 `PermState` 多一档 `Unknown`/`Revoked`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermStatus {
    Granted,
    /// 从未授权（拒绝或未决定）。
    NotGranted,
    /// 曾经授权、运行中被撤销/重置。
    Revoked,
    /// 无法确认（私有预检不可用、tap 未验证）。不得显示为“已授权”。
    Unknown,
    NotApplicable,
}

/// 撤销引导：文案取自 UI设计 §14 / errors.md；前端以 zh-CN.json 为准（这里仅供测试与回退）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Guidance {
    pub kind: PermKind,
    pub notice: Notice,
    pub message: &'static str,
    pub open_settings: bool,
    /// 系统音频：给“再测一次”按钮（Active 探测，可能弹窗）。
    pub retest: bool,
}

pub fn guidance(kind: PermKind, revoked: bool) -> Guidance {
    let (code, reason, message) = match (kind, revoked) {
        (PermKind::Microphone, true) => (
            E_PERM_REVOKED,
            NoticeReason::PermissionRevoked,
            "麦克风权限被关闭了，没法录你的声音。",
        ),
        (PermKind::Microphone, false) => (
            E_PERM_MIC,
            NoticeReason::PermissionRevoked,
            "没有麦克风权限，无法录你的声音。",
        ),
        (PermKind::SystemAudio, true) => (
            E_PERM_REVOKED,
            NoticeReason::PermissionRevoked,
            "权限已被关闭，旁听已暂停。",
        ),
        (PermKind::SystemAudio, false) => (
            E_PERM_SYSAUDIO,
            NoticeReason::PermissionUnknown,
            "没有收到系统声音，可能没授权，或当前没有声音在播放。",
        ),
        (_, _) => (
            E_PERM_REVOKED,
            NoticeReason::PermissionRevoked,
            "权限已被关闭，部分快捷键功能不可用。",
        ),
    };
    Guidance {
        kind,
        notice: Notice::new(code, reason),
        message,
        open_settings: true,
        retest: kind == PermKind::SystemAudio,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermAction {
    /// 只暂停对应链路。
    PauseChain {
        chain: Chain,
        kind: PermKind,
    },
    /// 我说录音中麦克风被撤销：丢弃本句（sm_17）。
    DiscardCurrentUtterance,
    Notice(Notice),
    Guide(Guidance),
    /// 权限恢复：无需重启，自动恢复对应链路。
    ResumeChain {
        chain: Chain,
        kind: PermKind,
    },
}

/// 采集侧给的静音证据（来自 `ZeroDetector`/`CaptureEvent::Silence` 的汇总，调用方注入）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SilenceEvidence {
    /// 当前已连续全零的时长。
    pub zero_ms: Ms,
    /// 本次运行是否出现过非零信号。
    pub ever_had_signal: bool,
    /// 系统是否有进程在发声（未知为 `None`）。
    pub system_playing: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SilenceVerdict {
    /// 时间不够或有信号，不下结论。
    Inconclusive,
    /// 确实没人在发声（有授权或无法证伪时的“无声”），不是权限问题。
    Silent,
    /// 疑似未授权/被撤销（全零且有进程在发声，或从未有过信号）。
    PermissionSuspected,
    /// 预检明确 Denied。
    Denied,
}

pub const SILENCE_JUDGE_MS: Ms = 5_000;

/// 区分“无声（全零缓冲）”与“未授权”（T-0035）。
pub fn classify_silence(sys_audio: PermState, ev: SilenceEvidence) -> SilenceVerdict {
    if sys_audio == PermState::Denied {
        return SilenceVerdict::Denied;
    }
    if ev.zero_ms < SILENCE_JUDGE_MS {
        return SilenceVerdict::Inconclusive;
    }
    if sys_audio == PermState::Granted {
        return SilenceVerdict::Silent; // 预检确认已授权：全零就是没声音
    }
    match (ev.system_playing, ev.ever_had_signal) {
        (Some(false), _) => SilenceVerdict::Silent,
        (Some(true), _) => SilenceVerdict::PermissionSuspected,
        (None, false) => SilenceVerdict::PermissionSuspected,
        // 曾有信号、现在全零、不知是否有人在播：无法与撤销区分，不断言
        (None, true) => SilenceVerdict::Silent,
    }
}

/// 一次系统授权请求（WA-4）之后的界面走向：是否退化为打开系统设置、是否需要重启同传箱。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermFollowUp {
    /// 刚拿到系统声音权限：需要重启同传箱才生效（WA-5）。
    RestartApp,
    /// 已就绪，无需额外动作。
    Done,
    /// 被拒或此前已拒：退化为打开系统设置对应面板（不重复弹系统请求）。
    OpenSettings,
    /// 对话框未回应 / 仍无结论（麦克风、系统音频）：留在本行，让用户再试或直接跳过。
    /// 输入监控不会落到这里——请求只注册 app，随后仍需去系统设置打开开关。
    Retry,
}

/// 由“请求前/请求后”的状态决定下一步（纯逻辑；前端同口径）。
pub fn follow_up_after_request(
    kind: PermKind,
    before: PermState,
    after: PermState,
) -> PermFollowUp {
    if after == PermState::NotApplicable {
        return PermFollowUp::Done;
    }
    if after == PermState::Granted {
        if kind == PermKind::SystemAudio && before != PermState::Granted {
            return PermFollowUp::RestartApp;
        }
        return PermFollowUp::Done;
    }
    if matches!(after, PermState::Denied | PermState::NeedsSystemSettings) {
        return PermFollowUp::OpenSettings;
    }
    // 输入监控：`IOHIDRequestAccess` 只把 app 注册进“输入监控”列表，不会弹窗也不会授权；注册后用户仍要去
    // 列表里打开开关，所以请求后仍未授权（NotDetermined）应引导去系统设置，而不是留在本行“再试”。
    if kind == PermKind::InputMonitoring && after == PermState::NotDetermined {
        return PermFollowUp::OpenSettings;
    }
    PermFollowUp::Retry
}

/// 轮询调度：会中每 30s，或应用重新激活（用户从系统设置回来）立即复检。
#[derive(Debug)]
pub struct PollSchedule {
    interval_ms: Ms,
    last: Option<Ms>,
}
impl PollSchedule {
    pub fn new(interval_ms: Ms) -> Self {
        Self {
            interval_ms,
            last: None,
        }
    }
    pub fn due(&mut self, now: Ms, app_activated: bool) -> bool {
        let due = app_activated
            || self
                .last
                .is_none_or(|l| now.saturating_sub(l) >= self.interval_ms);
        if due {
            self.last = Some(now);
        }
        due
    }
}
impl Default for PollSchedule {
    fn default() -> Self {
        Self::new(30_000)
    }
}

#[derive(Debug, Default)]
pub struct PermissionWatcher {
    in_meeting: bool,
    speak_recording: bool,
    status: HashMap<PermKind, PermStatus>,
    ever_granted: HashSet<PermKind>,
    notified: HashSet<PermKind>,
}

/// 把“状态机读数”折成 [`PermStatus`]。`verified` 区分系统音频的 `NotDetermined` 是真未决定还是“无结论”。
fn to_status(kind: PermKind, st: PermState, was_granted: bool) -> PermStatus {
    match st {
        PermState::Granted => PermStatus::Granted,
        PermState::NotApplicable => PermStatus::NotApplicable,
        PermState::Denied | PermState::NeedsSystemSettings => {
            if was_granted {
                PermStatus::Revoked
            } else {
                PermStatus::NotGranted
            }
        }
        PermState::NotDetermined => {
            if kind == PermKind::SystemAudio {
                // 预检不可用/tap 未验证也会落到这里：无结论，既不是授权也不能断言撤销
                PermStatus::Unknown
            } else if was_granted {
                PermStatus::Revoked // 麦克风等：TCC 重置后回到 NotDetermined
            } else {
                PermStatus::NotGranted
            }
        }
    }
}

impl PermissionWatcher {
    pub fn new() -> Self {
        Self::default()
    }
    /// 进出会议。入会时若会议外已观察到撤销（状态 `Revoked` 且尚未提示），补发暂停链路与提示。
    pub fn set_in_meeting(&mut self, on: bool) -> Vec<PermAction> {
        let entering = on && !self.in_meeting;
        self.in_meeting = on;
        let mut out = Vec::new();
        if !entering {
            return out;
        }
        for kind in [
            PermKind::SystemAudio,
            PermKind::Microphone,
            PermKind::Accessibility,
            PermKind::InputMonitoring,
        ] {
            if self.status.get(&kind) == Some(&PermStatus::Revoked) && self.notified.insert(kind) {
                out.extend(self.revocation_actions(kind));
            }
        }
        out
    }
    pub fn set_speak_recording(&mut self, on: bool) {
        self.speak_recording = on;
    }
    pub fn status(&self, k: PermKind) -> Option<PermStatus> {
        self.status.get(&k).copied()
    }

    /// 输入一次权限读数，返回需要执行的动作。
    pub fn observe(&mut self, kind: PermKind, st: PermState) -> Vec<PermAction> {
        let was_granted = self.ever_granted.contains(&kind);
        let new = to_status(kind, st, was_granted);
        let old = self.status.insert(kind, new);
        if new == PermStatus::Granted {
            self.ever_granted.insert(kind);
            // 撤销后恢复：自动恢复链路，无需重启
            if self.notified.remove(&kind) {
                let chain = chain_of(kind);
                return if self.in_meeting {
                    vec![PermAction::ResumeChain { chain, kind }]
                } else {
                    vec![]
                };
            }
            return vec![];
        }
        if new != PermStatus::Revoked || old == Some(PermStatus::Revoked) {
            return vec![];
        }
        if !self.notified.insert(kind) || !self.in_meeting {
            // 会议外只更新状态；权限页自行展示，不弹会中提示
            if !self.in_meeting {
                self.notified.remove(&kind);
            }
            return vec![];
        }
        self.revocation_actions(kind)
    }

    fn revocation_actions(&self, kind: PermKind) -> Vec<PermAction> {
        let chain = chain_of(kind);
        let g = guidance(kind, true);
        let mut v = Vec::new();
        if chain != Chain::Hotkey {
            v.push(PermAction::PauseChain { chain, kind });
        }
        if kind == PermKind::Microphone && self.speak_recording {
            v.push(PermAction::DiscardCurrentUtterance);
        }
        v.push(PermAction::Notice(g.notice));
        v.push(PermAction::Guide(g));
        v
    }

    /// 平台权限事件。
    pub fn on_perm_event(&mut self, ev: PermEvent) -> Vec<PermAction> {
        match ev {
            PermEvent::Changed(k, st) => self.observe(k, st),
            // 快照事件：调用方需重读各权限后调用 `observe`
            PermEvent::Snapshot => vec![],
        }
    }

    /// 采集侧上报“疑似无权限”（`CaptureEvent::PermissionLost`）。它不区分未授权与撤销，
    /// 状态记为 `Unknown`，只给“可能未授权”引导，不暂停（采集侧已自行处理）。
    pub fn on_capture_event(&mut self, ev: &CaptureEvent) -> Vec<PermAction> {
        if *ev != CaptureEvent::PermissionLost || !self.in_meeting {
            return vec![];
        }
        let k = PermKind::SystemAudio;
        if self.status.get(&k) == Some(&PermStatus::Granted) {
            self.status.insert(k, PermStatus::Unknown); // 之前的授权结论已不可靠
        } else {
            self.status.entry(k).or_insert(PermStatus::Unknown);
        }
        if !self.notified.insert(k) {
            return vec![];
        }
        // 状态为 Unknown：不得断言“已被关闭”，统一用“可能未授权”文案与 E_PERM_SYSAUDIO
        let g = guidance(k, false);
        vec![PermAction::Notice(g.notice), PermAction::Guide(g)]
    }

    /// 静音证据 + 系统音频权限结论 → 动作。Silent 不是权限问题，不给权限引导。
    pub fn on_silence(&mut self, sys_audio: PermState, ev: SilenceEvidence) -> Vec<PermAction> {
        match classify_silence(sys_audio, ev) {
            SilenceVerdict::Denied => self.observe(PermKind::SystemAudio, PermState::Denied),
            SilenceVerdict::PermissionSuspected => {
                self.on_capture_event(&CaptureEvent::PermissionLost)
            }
            SilenceVerdict::Silent | SilenceVerdict::Inconclusive => vec![],
        }
    }
}

/// 一次性读取四项权限：系统音频走 `probe_system_audio`，其余走 `PermissionManager`（只读，不触发弹窗）。
pub fn read_permissions(
    perms: &dyn PermissionManager,
    sys_audio: &dyn SystemAudioPermProbe,
    required: &[PermKind],
    mode: ProbeMode,
) -> Vec<(PermKind, PermState)> {
    required
        .iter()
        .map(|&k| {
            let st = if k == PermKind::SystemAudio {
                probe_system_audio(sys_audio, mode)
            } else {
                perms.state(k)
            };
            (k, st)
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use ptt_platform::mock;
    use ptt_platform::{PlatformError, TapProbe, TccPreflight};

    fn meeting() -> PermissionWatcher {
        let mut w = PermissionWatcher::new();
        w.set_in_meeting(true);
        w
    }

    #[test]
    fn perm_follow_up_after_request_matches_wa4_wa5() {
        use PermFollowUp::{Done, OpenSettings, RestartApp, Retry};
        // 麦克风：首次请求通过 → 完成，不重启。
        assert_eq!(
            follow_up_after_request(
                PermKind::Microphone,
                PermState::NotDetermined,
                PermState::Granted
            ),
            Done
        );
        // 系统声音：刚授权 → 重启同传箱才生效；本来就已授权 → 完成。
        assert_eq!(
            follow_up_after_request(
                PermKind::SystemAudio,
                PermState::NotDetermined,
                PermState::Granted
            ),
            RestartApp
        );
        assert_eq!(
            follow_up_after_request(
                PermKind::SystemAudio,
                PermState::Granted,
                PermState::Granted
            ),
            Done
        );
        // 被拒 / 此前已拒 → 退化为打开系统设置。
        assert_eq!(
            follow_up_after_request(
                PermKind::Microphone,
                PermState::NotDetermined,
                PermState::Denied
            ),
            OpenSettings
        );
        assert_eq!(
            follow_up_after_request(
                PermKind::InputMonitoring,
                PermState::Denied,
                PermState::NeedsSystemSettings
            ),
            OpenSettings
        );
        // 输入监控请求后仍是未授权（请求只负责把 app 注册进列表）：引导去系统设置打开开关，不是“再试”。
        assert_eq!(
            follow_up_after_request(
                PermKind::InputMonitoring,
                PermState::NotDetermined,
                PermState::NotDetermined
            ),
            OpenSettings
        );
        // 对话框未回应 → 留在本行再试，不跳设置。
        assert_eq!(
            follow_up_after_request(
                PermKind::Microphone,
                PermState::NotDetermined,
                PermState::NotDetermined
            ),
            Retry
        );
    }

    #[test]
    fn permission_revoked_mic_pauses_only_speak_and_discards_utterance() {
        let mut w = meeting();
        assert!(w
            .observe(PermKind::Microphone, PermState::Granted)
            .is_empty());
        w.set_speak_recording(true);
        let a = w.observe(PermKind::Microphone, PermState::Denied);
        assert_eq!(
            a,
            vec![
                PermAction::PauseChain {
                    chain: Chain::Speak,
                    kind: PermKind::Microphone
                },
                PermAction::DiscardCurrentUtterance,
                PermAction::Notice(Notice::new(E_PERM_REVOKED, NoticeReason::PermissionRevoked)),
                PermAction::Guide(guidance(PermKind::Microphone, true)),
            ]
        );
        assert_eq!(w.status(PermKind::Microphone), Some(PermStatus::Revoked));
        assert!(
            !a.iter().any(|x| matches!(
                x,
                PermAction::PauseChain {
                    chain: Chain::Listen,
                    ..
                }
            )),
            "旁听不受影响"
        );
    }

    #[test]
    fn permission_revoked_sysaudio_pauses_only_listen_and_offers_retest() {
        let mut w = meeting();
        w.observe(PermKind::SystemAudio, PermState::Granted);
        let a = w.observe(PermKind::SystemAudio, PermState::Denied);
        assert!(a.contains(&PermAction::PauseChain {
            chain: Chain::Listen,
            kind: PermKind::SystemAudio
        }));
        assert!(!a.contains(&PermAction::DiscardCurrentUtterance));
        let g = a
            .iter()
            .find_map(|x| match x {
                PermAction::Guide(g) => Some(*g),
                _ => None,
            })
            .unwrap();
        assert!(g.open_settings && g.retest);
        assert_eq!(g.notice.code, Some(E_PERM_REVOKED));
    }

    #[test]
    fn permission_revocation_notified_once_until_restored() {
        let mut w = meeting();
        w.observe(PermKind::Microphone, PermState::Granted);
        assert!(!w
            .observe(PermKind::Microphone, PermState::Denied)
            .is_empty());
        assert!(
            w.observe(PermKind::Microphone, PermState::Denied)
                .is_empty(),
            "不重复弹"
        );
        // TCC 重置到 NotDetermined 仍视为同一次撤销
        assert!(w
            .observe(PermKind::Microphone, PermState::NotDetermined)
            .is_empty());
        // 用户从系统设置回来，权限恢复：自动恢复链路，无需重启
        let r = w.observe(PermKind::Microphone, PermState::Granted);
        assert_eq!(
            r,
            vec![PermAction::ResumeChain {
                chain: Chain::Speak,
                kind: PermKind::Microphone
            }]
        );
        // 再撤销会再次提示
        assert!(!w
            .observe(PermKind::Microphone, PermState::Denied)
            .is_empty());
    }

    #[test]
    fn permission_never_granted_is_not_a_revocation() {
        let mut w = meeting();
        assert!(w
            .observe(PermKind::Microphone, PermState::Denied)
            .is_empty());
        assert_eq!(w.status(PermKind::Microphone), Some(PermStatus::NotGranted));
        assert!(w
            .observe(PermKind::Microphone, PermState::NotDetermined)
            .is_empty());
    }

    #[test]
    fn permission_revocation_outside_meeting_updates_status_only() {
        let mut w = PermissionWatcher::new();
        w.observe(PermKind::Microphone, PermState::Granted);
        assert!(w
            .observe(PermKind::Microphone, PermState::Denied)
            .is_empty());
        assert_eq!(w.status(PermKind::Microphone), Some(PermStatus::Revoked));
        // 进入会议后读到的仍是撤销，不重复触发（状态未变）；恢复时不发 Resume（会议外无链路）
        assert!(w
            .observe(PermKind::Microphone, PermState::Granted)
            .is_empty());
    }

    #[test]
    fn permission_sysaudio_unknown_never_asserts_granted_or_revoked() {
        let mut w = meeting();
        w.observe(PermKind::SystemAudio, PermState::Granted);
        // 预检不可用 + tap 未验证 → probe 映射成 NotDetermined：无结论
        let a = w.observe(PermKind::SystemAudio, PermState::NotDetermined);
        assert!(a.is_empty(), "无结论不得断言撤销: {a:?}");
        assert_eq!(w.status(PermKind::SystemAudio), Some(PermStatus::Unknown));
        assert_ne!(w.status(PermKind::SystemAudio), Some(PermStatus::Granted));
    }

    #[test]
    fn permission_read_uses_probe_and_unverified_tap_is_not_granted() {
        let (s, h) = mock::build();
        let sys = mock::MockPermProbe::default();
        sys.set_preflight(TccPreflight::Unavailable);
        sys.set_tap_result(Ok(TapProbe::Unverified));
        h.perms.set_state(PermKind::Microphone, PermState::Granted);
        let req = [PermKind::Microphone, PermKind::SystemAudio];
        let r = read_permissions(s.perms.as_ref(), &sys, &req, ProbeMode::Active);
        assert_eq!(
            r,
            vec![
                (PermKind::Microphone, PermState::Granted),
                (PermKind::SystemAudio, PermState::NotDetermined)
            ]
        );
        // Passive 绝不创建 tap
        let calls = sys.tap_calls();
        read_permissions(s.perms.as_ref(), &sys, &req, ProbeMode::Passive);
        assert_eq!(sys.tap_calls(), calls);
        // 被拒：Denied
        sys.set_tap_result(Err(PlatformError::PermissionDenied(PermKind::SystemAudio)));
        let r = read_permissions(s.perms.as_ref(), &sys, &req, ProbeMode::Active);
        assert_eq!(r[1].1, PermState::Denied);
    }

    #[test]
    fn permission_mock_revoke_event_flows_to_actions() {
        let (s, h) = mock::build();
        let mut w = meeting();
        let mut rx = s.perms.events();
        w.observe(PermKind::Microphone, PermState::Granted);
        h.perms.set_state(PermKind::Microphone, PermState::Denied);
        let mut actions = vec![];
        while let Ok(ev) = rx.try_recv() {
            actions.extend(w.on_perm_event(ev));
        }
        assert!(actions.contains(&PermAction::PauseChain {
            chain: Chain::Speak,
            kind: PermKind::Microphone
        }));
    }

    fn ev(zero_ms: Ms, ever: bool, playing: Option<bool>) -> SilenceEvidence {
        SilenceEvidence {
            zero_ms,
            ever_had_signal: ever,
            system_playing: playing,
        }
    }

    #[test]
    fn permission_silence_vs_unauthorized_matrix() {
        use PermState::{Granted, NotDetermined};
        use SilenceVerdict::{Inconclusive, PermissionSuspected, Silent};
        // 不足 5s 不下结论
        assert_eq!(
            classify_silence(NotDetermined, ev(4_999, false, Some(true))),
            Inconclusive
        );
        // 预检明确拒绝：任何时长都是 Denied
        assert_eq!(
            classify_silence(PermState::Denied, ev(0, true, None)),
            SilenceVerdict::Denied
        );
        // 预检确认已授权：全零只是没声音
        assert_eq!(
            classify_silence(Granted, ev(60_000, false, Some(true))),
            Silent
        );
        // 无结论 + 有人在发声 + 全零 = 疑似未授权
        assert_eq!(
            classify_silence(NotDetermined, ev(5_000, true, Some(true))),
            PermissionSuspected
        );
        // 无结论 + 没人发声 = 无声
        assert_eq!(
            classify_silence(NotDetermined, ev(30_000, false, Some(false))),
            Silent
        );
        // 不知道有没有人发声：从未有过信号→疑似；曾有信号→不断言
        assert_eq!(
            classify_silence(NotDetermined, ev(5_000, false, None)),
            PermissionSuspected
        );
        assert_eq!(
            classify_silence(NotDetermined, ev(5_000, true, None)),
            Silent
        );
    }

    #[test]
    fn permission_silence_suspected_guides_once_without_pausing_or_asserting_revoked() {
        let mut w = meeting();
        let a = w.on_silence(PermState::NotDetermined, ev(5_000, false, None));
        assert_eq!(a.len(), 2);
        assert!(matches!(a[0], PermAction::Notice(n) if n.code == Some(E_PERM_SYSAUDIO)));
        assert!(!a.iter().any(|x| matches!(x, PermAction::PauseChain { .. })));
        assert_eq!(w.status(PermKind::SystemAudio), Some(PermStatus::Unknown));
        assert!(
            w.on_silence(PermState::NotDetermined, ev(9_000, false, None))
                .is_empty(),
            "只提示一次"
        );
    }

    #[test]
    fn permission_plain_silence_gives_no_permission_guidance() {
        let mut w = meeting();
        assert!(w
            .on_silence(PermState::Granted, ev(60_000, true, Some(true)))
            .is_empty());
        assert!(w
            .on_silence(PermState::NotDetermined, ev(60_000, true, Some(false)))
            .is_empty());
    }

    #[test]
    fn permission_silence_denied_after_grant_is_revocation() {
        let mut w = meeting();
        w.observe(PermKind::SystemAudio, PermState::Granted);
        let a = w.on_silence(PermState::Denied, ev(5_000, true, Some(true)));
        assert!(a.contains(&PermAction::PauseChain {
            chain: Chain::Listen,
            kind: PermKind::SystemAudio
        }));
    }

    #[test]
    fn permission_capture_permission_lost_after_verified_grant_downgrades_to_unknown() {
        let mut w = meeting();
        w.observe(PermKind::SystemAudio, PermState::Granted);
        let a = w.on_capture_event(&CaptureEvent::PermissionLost);
        assert_eq!(w.status(PermKind::SystemAudio), Some(PermStatus::Unknown));
        // 状态未证实：用 E_PERM_SYSAUDIO「可能未授权」文案，不断言被关闭、不暂停
        assert!(matches!(a[0], PermAction::Notice(n) if n.code == Some(E_PERM_SYSAUDIO)));
        assert!(matches!(a[1], PermAction::Guide(g) if g.message.contains("可能没授权")));
        assert!(!a.iter().any(|x| matches!(x, PermAction::PauseChain { .. })));
        assert!(w.on_capture_event(&CaptureEvent::Silence).is_empty());
    }

    #[test]
    fn permission_revoked_outside_meeting_then_enter_meeting_pauses_and_notifies() {
        let mut w = PermissionWatcher::new();
        w.observe(PermKind::Microphone, PermState::Granted);
        assert!(w
            .observe(PermKind::Microphone, PermState::Denied)
            .is_empty());
        let a = w.set_in_meeting(true);
        assert_eq!(
            a,
            vec![
                PermAction::PauseChain {
                    chain: Chain::Speak,
                    kind: PermKind::Microphone
                },
                PermAction::Notice(Notice::new(E_PERM_REVOKED, NoticeReason::PermissionRevoked)),
                PermAction::Guide(guidance(PermKind::Microphone, true)),
            ]
        );
        assert!(w.set_in_meeting(true).is_empty(), "重复入会不重复提示");
        // 恢复后会中自动 Resume
        assert_eq!(
            w.observe(PermKind::Microphone, PermState::Granted),
            vec![PermAction::ResumeChain {
                chain: Chain::Speak,
                kind: PermKind::Microphone
            }]
        );
    }

    #[test]
    fn permission_lost_then_granted_resumes_chain() {
        let mut w = meeting();
        let a = w.on_capture_event(&CaptureEvent::PermissionLost);
        assert_eq!(a.len(), 2);
        assert_eq!(
            w.observe(PermKind::SystemAudio, PermState::Granted),
            vec![PermAction::ResumeChain {
                chain: Chain::Listen,
                kind: PermKind::SystemAudio
            }]
        );
    }

    #[test]
    fn permission_hotkey_perms_guide_but_do_not_pause_chains() {
        let mut w = meeting();
        w.observe(PermKind::Accessibility, PermState::Granted);
        let a = w.observe(PermKind::Accessibility, PermState::Denied);
        assert!(!a.iter().any(|x| matches!(x, PermAction::PauseChain { .. })));
        assert!(a.iter().any(|x| matches!(x, PermAction::Guide(_))));
        assert_eq!(chain_of(PermKind::InputMonitoring), Chain::Hotkey);
    }

    #[test]
    fn permission_guidance_copy_matches_error_table() {
        let g = guidance(PermKind::Microphone, false);
        assert_eq!(g.notice.code, Some(E_PERM_MIC));
        assert!(g.open_settings && !g.retest);
        let g = guidance(PermKind::SystemAudio, false);
        assert_eq!(g.notice.code, Some(E_PERM_SYSAUDIO));
        assert!(g.message.contains("可能没授权"));
        assert!(guidance(PermKind::SystemAudio, true)
            .message
            .contains("旁听已暂停"));
    }

    #[test]
    fn permission_poll_schedule_30s_or_on_activation() {
        let mut p = PollSchedule::default();
        assert!(p.due(0, false));
        assert!(!p.due(29_999, false));
        assert!(p.due(30_000, false));
        assert!(p.due(30_100, true), "回到前台立即复检");
        assert!(!p.due(60_000, false), "激活复检后重新计时");
        assert!(p.due(60_100, false));
    }
}
