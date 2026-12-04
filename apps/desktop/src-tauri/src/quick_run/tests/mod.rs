use super::*;
use crate::composition::quick_svc::{NowFn, QuickHost, QuickService};
use crate::composition::session::SpeakObs;
use crate::composition::Services;
use crate::quick::{QuickResult, ReceiptKind};
use ptt_core::UiEvent;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

struct FakeHost {
    visible: AtomicBool,
    unlocks: AtomicU64,
    /// `cmd.overlay.reset_pos` 触发次数（N-282）。
    resets: AtomicU64,
}

impl QuickHost for FakeHost {
    fn overlay_visible(&self) -> bool {
        self.visible.load(Ordering::SeqCst)
    }
    fn toggle_overlay(&self) -> Result<(), String> {
        self.visible.fetch_xor(true, Ordering::SeqCst);
        Ok(())
    }
    fn unlock_overlay(&self) -> Result<(), String> {
        self.unlocks.fetch_add(1, Ordering::SeqCst);
        self.visible.store(true, Ordering::SeqCst);
        Ok(())
    }
    fn reset_overlay_pos(&self) -> Result<(), String> {
        self.resets.fetch_add(1, Ordering::SeqCst);
        self.visible.store(true, Ordering::SeqCst);
        Ok(())
    }
}

struct Rig {
    state: AppState,
    clock: Arc<AtomicU64>,
    host: Arc<FakeHost>,
}

fn rig() -> Rig {
    let clock = Arc::new(AtomicU64::new(1_000_000));
    let c2 = Arc::clone(&clock);
    let now: NowFn = Arc::new(move || c2.load(Ordering::SeqCst));
    let mut svc = Services::in_memory();
    // 热键显示串经平台抽象取：装 mock 平台（模拟 macOS 的 ⌃⌥ 记法），与线上一致（T-0051）。
    let (mock_platform, _handles) = ptt_platform::mock::build();
    let _ = svc.hotkey.set(mock_platform.hotkey.clone());
    svc.quick = QuickService::new(None).with_clock(now);
    let host = Arc::new(FakeHost {
        visible: AtomicBool::new(true),
        unlocks: AtomicU64::new(0),
        resets: AtomicU64::new(0),
    });
    svc.quick.set_host(host.clone());
    Rig {
        state: AppState::with_services(svc),
        clock,
        host,
    }
}

impl Rig {
    fn cfg(&self) -> Config {
        self.state.services().config.get()
    }
    fn patch(&self, v: Value) {
        self.state.services().config.set_patch(&v).unwrap();
    }
    fn run(&self, id: &str) -> QuickResult {
        self.state.quick_run(id, None).result
    }
    fn run_full(&self, id: &str) -> QuickRun {
        self.state.quick_run(id, None)
    }
    fn undo_op(r: &QuickResult) -> u64 {
        r.toast
            .as_ref()
            .and_then(|t| t.undo.as_ref())
            .unwrap()
            .op_id
    }
}

fn has_scene_event(a: &Applied) -> Option<crate::quick::SceneChangedData> {
    a.events.iter().find_map(|o| match o {
        Outbound::Ui(UiOut::SceneChanged(e)) => Some(e.data.clone()),
        _ => None,
    })
}

mod on_start;
mod scenes;
mod spec_ids;
mod toggles_session;
mod tray_state;
mod u6b;
