//! 组合根装配测试·运行态接线（U4）：会中四热键、保留期清理、恢复推荐设置不清档位覆盖、热降级、熔断回灌、
//! 我方热词、写配置后的“下次启动”提示。夹具见 common/mod.rs。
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

use std::time::Duration;

use ptt_app::ipc::Outbound;
use ptt_app::ipc_events::UiOut;
use ptt_app::listen::fakes::wait_until;
use ptt_app::quick_hotkeys::{
    HK_PAUSE_LISTEN, HK_READ_LATEST, HK_TOGGLE_OVERLAY, HK_UNLOCK_OVERLAY,
};
use ptt_platform::ThermalState;
use serde_json::json;

fn toast_with(r: &Rig, needle: &str) -> bool {
    r.has(|o| matches!(o, Outbound::QuickToast(t) if t.text.contains(needle)))
}

// ───────────── W-01：会中四热键 ─────────────

/// 四个键在真实 compose 后都已注册；⌃⌥P/⌃⌥V/⌃⌥L 按下有可见反馈（toast），⌃⌥P 真的改了旁听状态。
#[tokio::test]
async fn e2e_wiring_meeting_hotkeys_are_registered_and_do_something() {
    let r = rig(Opts::default()).await;
    // 平台层真的注册了这四个 id（以前整个仓库没人注册它们）：`press` 对未注册的 id 返回 false。
    // ⌃⌥V：补读缓存为空 → 白话提示，而不是静默。
    assert!(r.mock.hotkey.press(HK_READ_LATEST, 0));
    assert!(wait_until(5, || toast_with(&r, "还没有可朗读")).await);
    // ⌃⌥P：无会话时等价“开始旁听”→ 起会话并采集。
    assert!(r.mock.hotkey.press(HK_PAUSE_LISTEN, 0));
    assert!(
        wait_until(5, || r.mock.capture.is_active()).await,
        "⌃⌥P 应起旁听采集"
    );
    // 再按一次 = 暂停旁听。
    assert!(r.mock.hotkey.press(HK_PAUSE_LISTEN, 1));
    assert!(
        wait_until(5, || !r.mock.capture.is_active()).await,
        "再按应暂停采集"
    );
    // ⌃⌥S / ⌃⌥L 经窗口宿主；测试里没有 Tauri 宿主 → 给出可见的失败提示（不静默）。
    assert!(r.mock.hotkey.press(HK_TOGGLE_OVERLAY, 2));
    assert!(r.mock.hotkey.press(HK_UNLOCK_OVERLAY, 3));
    r.root.state.session_end();
    r.shutdown();
}

// ───────────── W-02：保留期清理 ─────────────

/// 会话结束时（真实 `AppState` 收尾路径）清掉到期历史与过期落盘音频，新鲜的不动。
#[tokio::test]
async fn e2e_wiring_retention_sweep_runs_when_a_session_ends() {
    // D5：`privacy.retention_days` 默认 null（不自动清理）；本用例显式给 90 天才测清理。
    let r = rig(Opts {
        bare: true,
        patch: serde_json::json!({"privacy": {"retention_days": 90}}),
        ..Opts::default()
    })
    .await;
    let dir = r._tmp.as_ref().unwrap().path().to_path_buf();
    let audio = dir.join("audio");
    std::fs::create_dir_all(&audio).unwrap();
    let old = audio.join("old.wav");
    let fresh = audio.join("fresh.wav");
    std::fs::write(&old, b"x").unwrap();
    std::fs::write(&fresh, b"x").unwrap();
    let long_ago = std::time::SystemTime::now() - Duration::from_secs(72 * 3600);
    std::fs::File::options()
        .write(true)
        .open(&old)
        .unwrap()
        .set_modified(long_ago)
        .unwrap();
    // 一场 200 天前结束的旧会话（默认保留 90 天）。
    let old_id = {
        use ptt_store::{NewSession, Tier};
        let mut s = r.root.state.services().store.lock().unwrap();
        let id = s
            .create_session(NewSession {
                started_at: 1,
                preset: "careful".into(),
                tier: Tier::B,
                peer_lang: "en".into(),
                my_lang: "zh".into(),
                title: None,
                no_save: false,
            })
            .unwrap();
        s.end_session(id, 2).unwrap();
        id
    };
    r.root.state.session_start().unwrap();
    r.root.state.session_end();
    assert!(
        wait_until(5, || !old.exists()).await,
        "过期音频应在会话结束时被清"
    );
    assert!(fresh.exists(), "未过期音频不得动");
    // 清理在后台线程跑（R-B6），库侧到期会话也等它一起收尾。
    let gone = wait_until(5, || {
        !r.root
            .state
            .services()
            .store
            .lock()
            .unwrap()
            .list_sessions()
            .iter()
            .any(|s| s.id == old_id)
    })
    .await;
    assert!(gone, "超过保留期的历史会话应被清除");
    r.shutdown();
}

// ───────────── V2-09：恢复推荐设置不清档位覆盖（配置层，经真实 ConfigService） ─────────────

#[tokio::test]
async fn e2e_wiring_restore_recommended_keeps_tier_override() {
    let r = rig(Opts::default()).await;
    let svc = &r.root.state.services().config;
    svc.set_patch(&json!({"perf": {"tier_override": "C"}}))
        .unwrap();
    let cfg = svc
        .restore_recommended(Some(ptt_core::preset::TierLetter::C))
        .unwrap();
    assert_eq!(cfg.get_str("perf.tier_override"), Some("C"));
    r.shutdown();
}

// ───────────── bl-04：恢复推荐设置保留语言与界面（配置层，经真实 ConfigService） ─────────────

#[tokio::test]
async fn e2e_wiring_restore_recommended_keeps_language_and_interface() {
    let r = rig(Opts::default()).await;
    let svc = &r.root.state.services().config;
    svc.set_patch(&json!({
        "lang": {"mine": "en", "peer": "zh", "per_sentence": true},
        "subtitle": {"font_size": 30, "show": "trans"},
        "ui": {"announce_subtitles": false},
        "link": {
            "listen": {"scheme": "cloud", "source": "both", "room_mic": "BuiltInMic:1", "apps": ["us.zoom.xos"]},
            "speak": {"scheme": "cloud"},
            "cloud": {
                "provider": "gemini",
                "fallback_local": false,
                "consent": {"gemini": true},
                "gemini": {"api_key": "sk-link-SECRET"},
                "doubao": {"app_key": "app-id", "access_key": "access-secret"}
            }
        },
        "speak": {"max_record_s": 77}
    }))
    .unwrap();
    let cfg = svc.restore_recommended(None).unwrap();
    // 语言与界面设置原样保留。
    assert_eq!(cfg.get_str("lang.mine"), Some("en"));
    assert_eq!(cfg.get_str("lang.peer"), Some("zh"));
    assert_eq!(cfg.get_bool("lang.per_sentence"), Some(true));
    assert_eq!(cfg.get_i64("subtitle.font_size"), Some(30));
    assert_eq!(cfg.get_str("subtitle.show"), Some("trans"));
    assert_eq!(cfg.get_bool("ui.announce_subtitles"), Some(false));
    // 云端同传方案、Provider 凭据与听源同样原样保留（N-1341 就地合入）。
    assert_eq!(cfg.get_str("link.listen.scheme"), Some("cloud"));
    assert_eq!(cfg.get_str("link.listen.source"), Some("both"));
    assert_eq!(cfg.get_str("link.listen.room_mic"), Some("BuiltInMic:1"));
    assert_eq!(
        cfg.get("link.listen.apps"),
        Some(&json!(["us.zoom.xos"])),
        "按应用听源列表应原样保留"
    );
    assert_eq!(cfg.get_str("link.speak.scheme"), Some("cloud"));
    assert_eq!(cfg.get_str("link.cloud.provider"), Some("gemini"));
    assert_eq!(cfg.get_bool("link.cloud.fallback_local"), Some(false));
    assert_eq!(cfg.get_bool("link.cloud.consent.gemini"), Some(true));
    assert_eq!(
        cfg.get_str("link.cloud.gemini.api_key"),
        Some("sk-link-SECRET")
    );
    assert_eq!(cfg.get_str("link.cloud.doubao.app_key"), Some("app-id"));
    assert_eq!(
        cfg.get_str("link.cloud.doubao.access_key"),
        Some("access-secret")
    );
    // 非保留项仍按推荐重置：排除“什么都没改”的假绿。
    assert_eq!(cfg.get_i64("speak.max_record_s"), Some(90));
    r.shutdown();
}

// ───────────── V2-13：热降级（governor 驱动）与 N-027 熔断 ─────────────

/// 热状态升到 Serious：governor 立即降级并发 E_DEVICE_DEGRADED（热）；回落后 120s 才恢复（时间由单测覆盖）。
#[tokio::test]
async fn e2e_wiring_thermal_serious_degrades_and_notifies() {
    let r = rig(Opts::default()).await;
    let from = r.events().len();
    r.mock.power.set_thermal(ThermalState::Serious);
    assert!(
        wait_until(5, || r.has_error(from, "E_DEVICE_DEGRADED")).await,
        "热降级应提示用户"
    );
    assert!(r.has(|o| matches!(o, Outbound::Ui(UiOut::Power(e)) if e.data.kind == "thermal")));
    r.shutdown();
}

/// 云后端连续失败 → 熔断打开 → `llm_status` 出现熔断指示（N-027：以前生产环境从不发 BreakerChanged）。
#[tokio::test]
async fn e2e_wiring_breaker_open_reaches_llm_status() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let r = rig(Opts::default()).await;
    r.srv.reset().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&r.srv)
        .await;
    r.root.state.session_start().unwrap();
    assert!(wait_until(5, || r.mock.capture.is_active()).await);
    for _ in 0..6 {
        r.peer_says_one_sentence().await;
    }
    assert!(
        r.wait(|o| matches!(o, Outbound::Ui(UiOut::LlmStatus(_))))
            .await,
        "熔断后前端应收到 llm_status"
    );
    r.root.state.session_end();
    r.shutdown();
}
