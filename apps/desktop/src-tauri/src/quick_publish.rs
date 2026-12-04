//! `tray_state` 发布器的触发判定（纯函数，无 Tauri 类型，T-0048 遗留 → T-0050A 抽出以便单测）。
//!
//! `lib.rs` 的 `TrayStatePublisher` 只负责持锁与执行；“要不要真发”“要不要补排撤销到期的再发一次”
//! 全在这里决定。合并节流（≤10Hz、变化后 ≤300ms）在 [`crate::quick::Coalescer`]。
//!
//! 哪些变化会触发发布（来源）：状态机分发（`emit_applied`）、`QuickService::set_health` /
//! `set_banner` 的实际变化（经 `set_on_change` 回调）、字幕窗显示/隐藏（托盘/快捷操作/`open_window`/
//! `close_window` 对 overlay 的操作）。

use crate::quick::TrayState;

/// 发布前的决定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishPlan {
    /// 本次是否要真的发出 `tray_state`。
    pub emit: bool,
    /// 需要在多少毫秒后补发一次（让“撤销：…”行在回执到期后消失）；`None` = 不用补排。
    pub expiry_in_ms: Option<u64>,
    /// 已为其安排过到期补发的回执 op_id（调用方存下来，避免重复排）。
    pub expiry_op: Option<u64>,
}

/// 到期补发的余量（毫秒）：略晚于回执到期，保证补发时撤销行已不在。
pub const EXPIRY_SLACK_MS: u64 = 50;

/// 依据“上次发出的状态 / 当前状态 / 已安排过到期补发的 op_id”决定本次动作。
///
/// - 内容与上次完全相同 → 不发（`undo.expires_ms` 是剩余毫秒，有撤销行时内容几乎每次都不同，所以会发）；
/// - 有撤销行且该回执还没排过到期补发 → 排一次（每个回执只排一次）。
pub fn plan_publish(
    last: Option<&TrayState>,
    cur: &TrayState,
    expiry_op: Option<u64>,
) -> PublishPlan {
    if last == Some(cur) {
        return PublishPlan {
            emit: false,
            expiry_in_ms: None,
            expiry_op,
        };
    }
    match &cur.undo {
        Some(u) if expiry_op != Some(u.op_id) => PublishPlan {
            emit: true,
            expiry_in_ms: Some(u64::from(u.expires_ms) + EXPIRY_SLACK_MS),
            expiry_op: Some(u.op_id),
        },
        _ => PublishPlan {
            emit: true,
            expiry_in_ms: None,
            expiry_op,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quick::{ListenHealth, UndoSnap};

    fn base() -> TrayState {
        let v: TrayState = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/quick/tray_state.idle.json"
        ))
        .unwrap();
        v
    }

    fn with_undo(mut s: TrayState, op: u64, left: u32) -> TrayState {
        s.undo = Some(UndoSnap {
            op_id: op,
            label: "x".into(),
            expires_ms: left,
        });
        s
    }

    #[test]
    fn listen_health_publish_first_state_is_emitted() {
        let p = plan_publish(None, &base(), None);
        assert_eq!(
            p,
            PublishPlan {
                emit: true,
                expiry_in_ms: None,
                expiry_op: None
            }
        );
    }

    #[test]
    fn listen_health_publish_identical_state_is_not_resent() {
        let s = base();
        let p = plan_publish(Some(&s), &s.clone(), Some(7));
        assert!(!p.emit);
        assert_eq!(p.expiry_in_ms, None);
        assert_eq!(p.expiry_op, Some(7), "不改已记录的 op_id");
    }

    #[test]
    fn listen_health_publish_health_change_is_emitted() {
        let a = base();
        let mut b = a.clone();
        b.health = ListenHealth::Idle;
        assert!(plan_publish(Some(&a), &b, None).emit);
    }

    #[test]
    fn listen_health_publish_overlay_toggle_and_banner_changes_are_emitted() {
        let a = base();
        let mut b = a.clone();
        b.toggles.overlay_visible = !a.toggles.overlay_visible;
        assert!(plan_publish(Some(&a), &b, None).emit, "字幕显隐要发");
        let mut c = a.clone();
        c.banner = Some(crate::quick::Banner {
            kind: crate::quick::BannerKind::Vmic,
            text: "t".into(),
            action: crate::quick::BannerAction {
                label: "l".into(),
                cmd: "cmd.window.settings".into(),
            },
        });
        assert!(plan_publish(Some(&a), &c, None).emit, "横幅变化要发");
    }

    #[test]
    fn listen_health_publish_schedules_undo_expiry_once_per_receipt() {
        let a = base();
        let b = with_undo(a.clone(), 5, 10_000);
        let p = plan_publish(Some(&a), &b, None);
        assert!(p.emit);
        assert_eq!(p.expiry_in_ms, Some(10_000 + EXPIRY_SLACK_MS));
        assert_eq!(p.expiry_op, Some(5));
        // 同一回执剩余时间变了（内容不同）：照发，但不重复排到期补发。
        let c = with_undo(a.clone(), 5, 6_000);
        let p2 = plan_publish(Some(&b), &c, p.expiry_op);
        assert!(p2.emit);
        assert_eq!(p2.expiry_in_ms, None);
        assert_eq!(p2.expiry_op, Some(5));
        // 新回执：重新排。
        let d = with_undo(a, 6, 10_000);
        let p3 = plan_publish(Some(&c), &d, p2.expiry_op);
        assert_eq!(p3.expiry_in_ms, Some(10_000 + EXPIRY_SLACK_MS));
        assert_eq!(p3.expiry_op, Some(6));
    }

    #[test]
    fn listen_health_publish_undo_disappearing_is_emitted_without_new_schedule() {
        let a = base();
        let b = with_undo(a.clone(), 5, 10);
        let p = plan_publish(Some(&b), &a, Some(5));
        assert!(p.emit);
        assert_eq!(p.expiry_in_ms, None);
    }
}
