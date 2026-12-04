//! 组合根装配测试·识别器共享/省内存模式（spec/audio-pipeline/01 §2d）：真实 `compose()` + 真实 `tune_snapshot`（档位/`perf.asr_share`）
//! + 旁听 actor + 发言 actor；只有识别引擎是计数替身（真模型内存要真机）。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use common::*;

/// UX-8（2026-11-11）：旁听默认关；这些 e2e 用例沿用“显式开启旁听”的旧路径。
async fn rig(opts: Opts) -> Rig {
    let mut opts = opts;
    let mut patch = opts.patch.clone();
    if let Some(obj) = patch.as_object_mut() {
        let listen = obj.entry("listen").or_insert_with(|| serde_json::json!({}));
        if let Some(l) = listen.as_object_mut() {
            l.insert("enabled".into(), serde_json::json!(true));
        }
    }
    opts.patch = patch;
    common::rig(opts).await
}

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use ptt_app::listen::fakes::wait_until;
use ptt_app::listen::ports::{AsrFactory, AsrOut, AsrRole, ListenAsr};
use serde_json::json;

/// 记录每次创建的角色；引擎恒返回同一文本。
struct RoleAsr {
    roles: Arc<Mutex<Vec<AsrRole>>>,
    n: AtomicU32,
}

struct Eng;
impl ListenAsr for Eng {
    fn transcribe(&mut self, _: &[f32], _: u32) -> Result<AsrOut, ptt_asr::AsrError> {
        Ok(AsrOut {
            text: "大家好我们开始开会".into(),
            lang: Some("<|zh|>".into()),
        })
    }
}

impl AsrFactory for RoleAsr {
    fn create(&self) -> Result<Box<dyn ListenAsr>, ptt_asr::AsrError> {
        self.create_for(AsrRole::Listen)
    }
    fn create_for(&self, role: AsrRole) -> Result<Box<dyn ListenAsr>, ptt_asr::AsrError> {
        self.roles.lock().unwrap().push(role);
        self.n.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(Eng))
    }
}

async fn run(hardware: ptt_capability::HardwareInfo, patch: serde_json::Value) -> Vec<AsrRole> {
    let roles = Arc::new(Mutex::new(Vec::new()));
    let r = rig(Opts {
        hardware,
        patch,
        asr: Some(Arc::new(RoleAsr {
            roles: roles.clone(),
            n: AtomicU32::new(0),
        })),
        ..Opts::default()
    })
    .await;
    r.root.state.session_start().unwrap();
    assert!(wait_until(5, || r.mock.capture.is_active()).await);
    r.hold_and_speak(600).await;
    assert!(
        wait_until(8, || !r.confirm_requests().is_empty()).await,
        "发言应走完识别并出确认面板"
    );
    let v = roles.lock().unwrap().clone();
    v
}

/// C 档（Intel）默认省内存：旁听与发言共用同一个识别器实例（只创建一次，角色 Shared）。
#[tokio::test]
async fn e2e_wiring_c_tier_shares_one_recognizer_between_listen_and_speak() {
    let roles = run(hw(ptt_capability::Chip::Intel, 32), json!({})).await;
    assert_eq!(roles, vec![AsrRole::Shared], "只建一个共享实例：{roles:?}");
}

/// A 档默认各一个实例（旁听 + 发言），行为与改动前一致。
#[tokio::test]
async fn e2e_wiring_a_tier_keeps_separate_listen_and_speak_recognizers() {
    let mut roles = run(hw(ptt_capability::Chip::AppleSilicon, 32), json!({})).await;
    roles.sort_by_key(|r| format!("{r:?}"));
    assert_eq!(roles, vec![AsrRole::Listen, AsrRole::Speak], "{roles:?}");
}

/// `perf.asr_share=on` 能在 A 档强开；`off` 能在 C 档强关。
#[tokio::test]
async fn e2e_wiring_asr_share_override_beats_the_tier() {
    let on = run(
        hw(ptt_capability::Chip::AppleSilicon, 32),
        json!({"perf": {"asr_share": "on"}}),
    )
    .await;
    assert_eq!(on, vec![AsrRole::Shared]);
    let mut off = run(
        hw(ptt_capability::Chip::Intel, 32),
        json!({"perf": {"asr_share": "off"}}),
    )
    .await;
    off.sort_by_key(|r| format!("{r:?}"));
    assert_eq!(off, vec![AsrRole::Listen, AsrRole::Speak]);
}
