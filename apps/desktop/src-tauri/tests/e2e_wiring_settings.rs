//! 组合根装配测试·设置/向导/权限入口（U6）：缺项横幅的落点细分（B364②）、
//! 套场景的“跳过项”带回（B416）。都走真实 `compose`，夹具见 common/mod.rs。
//! R7（2026-11-11）起声音包相关契约已删除，原播种/闸门用例随之移除。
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

use ptt_app::listen::fakes::wait_until;
use ptt_platform::{PermKind, PermState};
use serde_json::json;

// ───────────── B364②：缺项横幅的落点细分 ─────────────

#[tokio::test]
async fn e2e_wiring_missing_item_banners_point_at_their_own_page() {
    let dir = tempfile::tempdir().unwrap();
    let r = rig(Opts {
        model_root: Some(dir.path().to_path_buf()),
        patch: json!({"onboarding": {"guided": true, "done": true, "pending": ["models"]}}),
        ..Opts::default()
    })
    .await;
    let banner = || r.root.state.tray_state().banner;
    // 麦克风没授权：横幅优先级最高，出路 = 向导的权限步骤。
    assert!(
        wait_until(5, || banner()
            .is_some_and(|b| b.action.cmd == "cmd.window.permissions"))
        .await,
        "缺权限横幅应指向 cmd.window.permissions：{:?}",
        banner()
    );
    let res = r
        .root
        .state
        .quick_run("cmd.window.permissions", None)
        .result;
    let open = res.open.unwrap();
    assert_eq!(
        (open.window.as_str(), open.route.as_str()),
        ("wizard", "wizard/permissions")
    );
    // 授权后轮到“模型”：出路 = 设置→模型页。
    // 入口判定按四项地基取权限卡：麦克风与系统声音都满足才轮到模型。
    r.mock
        .perms
        .set_state(PermKind::Microphone, PermState::Granted);
    r.mock
        .perms
        .set_state(PermKind::SystemAudio, PermState::Granted);
    assert!(
        wait_until(5, || banner()
            .is_some_and(|b| b.action.cmd == "cmd.window.models"))
        .await,
        "缺模型横幅应指向 cmd.window.models：{:?}",
        banner()
    );
    let open = r
        .root
        .state
        .quick_run("cmd.window.models", None)
        .result
        .open
        .unwrap();
    assert_eq!(
        (open.window.as_str(), open.route.as_str()),
        ("main", "settings/models")
    );
    r.shutdown();
}

// ───────────── B416：套场景的跳过项随 QuickResult 带回 ─────────────

#[tokio::test]
async fn e2e_wiring_scene_apply_returns_skipped_keys_for_exit_buttons() {
    let r = rig(Opts {
        patch: json!({"scenes": [{"id": "x1", "name": "云", "values": {
            "llm": {"tasks": {"translate": {"primary": "ghost"}}},
            "subtitle": {"font_size": 26}}}]}),
        ..Opts::default()
    })
    .await;
    let res = r.root.state.quick_run("scene.x1", None).result;
    assert!(res.ok);
    let skipped = res.skipped.expect("跳过项要带回，前端才能给出路按钮");
    assert_eq!(skipped.len(), 1);
    assert_eq!(skipped[0].key, "llm.tasks.translate.primary");
    // 序列化形状：有跳过项时带 `skipped`（key + reason），前端按 reason 映射出路。
    let v = serde_json::to_value(&skipped).unwrap();
    assert_eq!(v[0]["reason"], "backend_missing");
    r.shutdown();
}
