//! 退出矩阵（P-03 / 票 27）：⌘Q、应用菜单、Dock 菜单、面板「退出」共用这一处判定。
//!
//! 只做纯决策，不碰窗口与库；四条入口（`RunEvent::ExitRequested`、托盘/原生菜单、Dock、前端命令）
//! 都调 [`decide`]，避免各写一套。文案由前端按 `reasons` / `subtitle_notice` 映射（L3-08 逐字）。

/// 退出会中断的事（可同时有 `Record` 与 `SpeakAuto`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuitReason {
    /// 记录中：这一场保存到目前为止。
    Record,
    /// 「一直说」开着：当前句不保留。
    SpeakAuto,
    /// 按住说话进行中：当前句不保留。
    SpeakHold,
}

impl QuitReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Record => "record",
            Self::SpeakAuto => "speak_auto",
            Self::SpeakHold => "speak_hold",
        }
    }
}

/// 一次退出判断的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuitDecision {
    /// true = 需要确认；false = 直接退出。
    pub confirm: bool,
    pub reasons: Vec<QuitReason>,
    /// WB-1：本次运行字幕有内容且记录关着 → 确认里多一句「这次的字幕不会保存」。
    pub subtitle_notice: bool,
}

impl QuitDecision {
    pub fn direct() -> Self {
        Self {
            confirm: false,
            reasons: Vec::new(),
            subtitle_notice: false,
        }
    }
}

/// 判定矩阵（spec/ipc/09-quick-ops-core.md「单一入口 quit_request」）。
///
/// 空闲（无记录、无一直说、无按住说话、无未保存字幕）→ 直接退出；任一有事 → 确认。
pub fn decide(
    recording: bool,
    speak_auto: bool,
    speak_hold: bool,
    subtitle_seen: bool,
) -> QuitDecision {
    let mut reasons = Vec::new();
    if recording {
        reasons.push(QuitReason::Record);
    }
    if speak_auto {
        reasons.push(QuitReason::SpeakAuto);
    } else if speak_hold {
        reasons.push(QuitReason::SpeakHold);
    }
    let subtitle_notice = subtitle_seen && !recording;
    QuitDecision {
        confirm: !reasons.is_empty() || subtitle_notice,
        reasons,
        subtitle_notice,
    }
}

/// 写库收尾失败 → 标准错误（`E_DISK_FULL` / `E_DB`）。
pub fn map_store_error(e: &ptt_store::StoreError) -> ptt_core::AppError {
    let code = if e.is_disk_full() {
        ptt_core::ErrorCode::DiskFull
    } else {
        ptt_core::ErrorCode::Db
    };
    ptt_core::AppError::with_detail(code, "session_end")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_quits_without_confirm() {
        let d = decide(false, false, false, false);
        assert!(!d.confirm);
        assert!(d.reasons.is_empty());
        assert!(!d.subtitle_notice);
    }

    #[test]
    fn recording_alone_confirms_with_record_reason() {
        let d = decide(true, false, false, false);
        assert!(d.confirm);
        assert_eq!(d.reasons, vec![QuitReason::Record]);
        assert!(!d.subtitle_notice, "记录中字幕会保存，不追加丢字幕告知");
    }

    #[test]
    fn always_say_alone_confirms() {
        let d = decide(false, true, false, false);
        assert!(d.confirm);
        assert_eq!(d.reasons, vec![QuitReason::SpeakAuto]);
    }

    #[test]
    fn hold_alone_confirms() {
        let d = decide(false, false, true, false);
        assert!(d.confirm);
        assert_eq!(d.reasons, vec![QuitReason::SpeakHold]);
    }

    #[test]
    fn record_and_always_say_both_listed() {
        let d = decide(true, true, false, true);
        assert_eq!(d.reasons, vec![QuitReason::Record, QuitReason::SpeakAuto]);
        assert!(!d.subtitle_notice);
    }

    #[test]
    fn subtitle_content_without_record_confirms_and_notices() {
        let d = decide(false, false, false, true);
        assert!(d.confirm, "看过但没记录的字幕不能静默丢掉");
        assert!(d.subtitle_notice);
        assert!(d.reasons.is_empty());
    }

    #[test]
    fn subtitle_content_while_recording_has_no_notice() {
        let d = decide(true, false, false, true);
        assert!(d.confirm);
        assert!(!d.subtitle_notice);
    }
}
