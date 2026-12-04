//! 组合根装配测试·浮层（U8 15a，覆盖「浮层 NSPanel」「⌃⌥L 解除穿透」）：
//! 真实 `compose` + mock 平台。热键 ⌃⌥L → 快捷操作 `cmd.overlay.unlock` → 窗口宿主（显示字幕窗）；
//! 位置记忆走真实配置服务；平台能力表在 macOS 上如实声明非激活浮层。
//!
//! 2026-11-25：字幕窗点击穿透已整体移除（票 speak-inline/02、10），原先针对穿透档位/顶边热区/
//! 取键期间不穿透的装配测试随实现一并删除。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use common::*;

use std::sync::{
    atomic::{AtomicU32, Ordering},
    Arc,
};

use ptt_app::composition::quick_svc::QuickHost;
use ptt_app::ipc::Outbound;
use ptt_app::listen::fakes::wait_until;
use ptt_app::quick_hotkeys::HK_UNLOCK_OVERLAY;

/// 与生产 `TauriQuickHost` 同构：⌃⌥L = 显示字幕窗（Tauri 部分在真机验收）。
#[derive(Default)]
struct Host {
    unlocks: AtomicU32,
}
impl QuickHost for Host {
    fn overlay_visible(&self) -> bool {
        true
    }
    fn toggle_overlay(&self) -> Result<(), String> {
        Ok(())
    }
    fn unlock_overlay(&self) -> Result<(), String> {
        self.unlocks.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[tokio::test]
async fn e2e_wiring_unlock_hotkey_reaches_the_overlay_host() {
    let r = rig(Opts::default()).await;
    let h = Arc::new(Host::default());
    r.root.state.services().quick.set_host(h.clone());

    assert!(r.mock.hotkey.press(HK_UNLOCK_OVERLAY, 1), "⌃⌥L 必须已注册");
    assert!(
        wait_until(5, || h.unlocks.load(Ordering::SeqCst) == 1).await,
        "按 ⌃⌥L 后宿主应收到一次“打开/解除”"
    );
    // 事件驱动等待（满载时 toast 可能晚于宿主动作到达；条件成立即返回，上限 8s）。
    assert!(
        r.wait(|o| matches!(o, Outbound::QuickToast(t) if t.text.contains("已打开")))
            .await,
        "应有可见反馈"
    );
    r.shutdown();
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn e2e_wiring_macos_caps_declare_nonactivating_overlay() {
    let r = rig(Opts {
        real_caps: true,
        ..Opts::default()
    })
    .await;
    let caps = ptt_app::platform::caps();
    assert!(caps.supports_nonactivating_overlay);
    r.shutdown();
}

// ───────── 前端整体设计批 0·第一优先级：字幕窗能拖动、能隐藏（N-180/181） ─────────

/// 拖动后的位置记忆走真实装配：`MoveSettle` 判定“用户移动完成”→ `persist_position` 写真实配置服务的 `subtitle.pos`
/// → 重启时 `saved_position_from_config` + `plan_restore` 还原同一位置；原显示器缺席时回落主屏并提示。
#[tokio::test]
async fn e2e_wiring_overlay_drag_persists_position_and_restores_with_fallback() {
    use ptt_app::overlay::{Monitor, Rect};
    use ptt_app::overlay_rt::{
        persist_position, plan_restore, saved_position_from_config, MoveSettle,
        PERSIST_STABLE_TICKS,
    };
    let r = rig(Opts::default()).await;
    let mons = vec![
        Monitor {
            id: "A".into(),
            frame: Rect {
                x: 0.0,
                y: 0.0,
                w: 1440.0,
                h: 900.0,
            },
            primary: true,
        },
        Monitor {
            id: "B".into(),
            frame: Rect {
                x: 1440.0,
                y: 0.0,
                w: 1920.0,
                h: 1080.0,
            },
            primary: false,
        },
    ];
    // 启动恢复后的几何当作已记忆；用户把窗口拖到副屏 B（几何变化）并停稳
    let mut settle = MoveSettle::default();
    let start = Rect {
        x: 360.0,
        y: 600.0,
        w: 720.0,
        h: 240.0,
    };
    settle.mark_persisted(start);
    let dragged = Rect {
        x: 1700.0,
        y: 500.0,
        w: 720.0,
        h: 240.0,
    };
    let mut moved = None;
    for _ in 0..=(PERSIST_STABLE_TICKS + 1) {
        if let Some(m) = settle.observe(dragged) {
            moved = Some(m);
        }
    }
    let moved = moved.expect("拖动停稳后必须触发写回");
    persist_position(&r.root.state, moved, &mons);
    let cfg = r.root.state.services().config.get();
    let saved = saved_position_from_config(&cfg).expect("subtitle.pos 必须已落盘");
    assert_eq!(saved.monitor_id, "B");
    // 重启：副屏在 → 回到拖到的位置
    let plan =
        plan_restore(Some(saved.clone()), (720.0, 240.0), &mons).expect("有记忆必须给出位置");
    assert_eq!((plan.placement.x, plan.placement.y), (1700.0, 500.0));
    assert!(!plan.notify_moved_to_main);
    // 副屏拔掉 → 回落主屏并提示（缺屏回落，N-039）
    let plan = plan_restore(Some(saved), (720.0, 240.0), &mons[..1]).expect("缺屏也要给出位置");
    assert!(plan.notify_moved_to_main);
    assert!(plan.placement.x >= 0.0 && plan.placement.x + 720.0 <= 1440.0);
    r.shutdown();
}

/// 隐藏/显示：手柄条 ✕ 走 `quick_run cmd.overlay.hide`（幂等，只在可见时才真的切换），再 `cmd.overlay.show` 恢复。
#[tokio::test]
async fn e2e_wiring_overlay_hide_button_and_restore_via_quick_run() {
    use std::sync::atomic::AtomicBool;
    struct H {
        visible: AtomicBool,
        toggles: AtomicU32,
    }
    impl QuickHost for H {
        fn overlay_visible(&self) -> bool {
            self.visible.load(Ordering::SeqCst)
        }
        fn toggle_overlay(&self) -> Result<(), String> {
            self.toggles.fetch_add(1, Ordering::SeqCst);
            self.visible.fetch_xor(true, Ordering::SeqCst);
            Ok(())
        }
        fn unlock_overlay(&self) -> Result<(), String> {
            Ok(())
        }
    }
    let r = rig(Opts::default()).await;
    let h = Arc::new(H {
        visible: AtomicBool::new(true),
        toggles: AtomicU32::new(0),
    });
    r.root.state.services().quick.set_host(h.clone());
    let st = &r.root.state;
    assert!(st.quick_run("cmd.overlay.hide", None).result.ok);
    assert!(!h.visible.load(Ordering::SeqCst));
    // 幂等：再隐藏不切换
    assert!(st.quick_run("cmd.overlay.hide", None).result.ok);
    assert_eq!(h.toggles.load(Ordering::SeqCst), 1);
    // 恢复
    assert!(st.quick_run("cmd.overlay.show", None).result.ok);
    assert!(h.visible.load(Ordering::SeqCst));
    assert!(st.quick_run("cmd.overlay.show", None).result.ok);
    assert_eq!(h.toggles.load(Ordering::SeqCst), 2);
    r.shutdown();
}

/// 拖动权限：overlay 的 capability 必须授予 `start-dragging`（缺它前端 startDragging/data-tauri-drag-region 全部静默失败，N-180 根因）。
#[test]
fn e2e_wiring_overlay_capability_grants_dragging() {
    let cap = include_str!("../capabilities/overlay-fit.json");
    assert!(cap.contains("\"overlay\""));
    assert!(cap.contains("core:window:allow-start-dragging"));
    assert!(cap.contains("core:window:allow-start-resize-dragging"));
}

// ───────── 前端整体设计批 0：键盘取还 + 键入/键盘入口热键 ─────────

/// ⌃⌥F（键盘入口）热键经真实组合根 → `quick_run` → 窗口宿主。
/// 打字已退役（票 08 speak-inline）：⌃⌥I 不再注册，`cmd.typed.open` 不再存在。
#[tokio::test]
async fn e2e_wiring_focus_overlay_hotkey_reaches_the_host() {
    use ptt_app::quick_hotkeys::HK_FOCUS_OVERLAY;
    #[derive(Default)]
    struct H {
        focus: AtomicU32,
    }
    impl QuickHost for H {
        fn overlay_visible(&self) -> bool {
            true
        }
        fn toggle_overlay(&self) -> Result<(), String> {
            Ok(())
        }
        fn unlock_overlay(&self) -> Result<(), String> {
            Ok(())
        }
        fn focus_overlay(&self) -> Result<(), String> {
            self.focus.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }
    let r = rig(Opts::default()).await;
    let h = Arc::new(H::default());
    r.root.state.services().quick.set_host(h.clone());
    assert!(r.mock.hotkey.press(HK_FOCUS_OVERLAY, 1), "⌃⌥F 必须已注册");
    assert!(
        wait_until(5, || h.focus.load(Ordering::SeqCst) == 1).await,
        "热键应触发一次宿主动作"
    );
    // 打字入口已不存在：quick_run 不得认识这个 id（未知 id 给出路，不执行任何打字动作）。
    let r2 = r.root.state.quick_run("cmd.typed.open", None);
    assert!(!r2.result.ok, "cmd.typed.open 已随打字退役");
    r.shutdown();
}
