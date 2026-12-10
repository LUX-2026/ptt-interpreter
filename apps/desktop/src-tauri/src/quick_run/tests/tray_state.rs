//! 快捷操作：tray_state 快照与热键显示。

use super::*;

// ───────────── tray_state ─────────────

fn keys_of(v: &Value) -> Vec<String> {
    let mut k: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
    k.sort();
    k
}

/// 所有叶子路径（对象按键、数组按 `[]` 合并元素；空对象/空数组自身算叶子）。
fn leaf_paths(v: &Value, prefix: &str) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    match v {
        Value::Object(m) if !m.is_empty() => {
            for (k, c) in m {
                out.extend(leaf_paths(c, &format!("{prefix}.{k}")));
            }
        }
        Value::Array(a) if !a.is_empty() => {
            for c in a {
                out.extend(leaf_paths(c, &format!("{prefix}[]")));
            }
        }
        _ => {
            out.insert(prefix.to_string());
        }
    }
    out
}

#[test]
fn tray_state_default_matches_fixture_shape_and_has_no_text_or_secrets() {
    let r = rig();
    let st = r.state.tray_state();
    let mut json = serde_json::to_value(&st).unwrap();
    // V2-7：`pill` 输入汇总随装配实况变化（非默认值才序列化），形状由 tray::pill 夹具测试守护，这里不参与。
    json.as_object_mut().unwrap().remove("pill");
    let fixture: Value = serde_json::from_str(
        &std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../tests/fixtures/quick/tray_state.idle.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        keys_of(&json),
        keys_of(&fixture),
        "空闲态的键集合与共享样例一致"
    );
    // 完整字段树（所有叶子路径，数组按元素合并）与共享样例一致
    assert_eq!(
        leaf_paths(&json, ""),
        leaf_paths(&fixture, ""),
        "空闲态的完整字段树与共享样例一致"
    );
    // 不含密钥与任何识别/译文文本字段
    let text = serde_json::to_string(&json).unwrap();
    for banned in [
        "api_key",
        "apikey",
        "sk-",
        "text_src",
        "text_dst",
        "translated",
        "raw",
        "secret",
    ] {
        assert!(!text.contains(banned), "tray_state 不应出现 {banned}");
    }
    assert_eq!(st.status.id, "idle");
    assert!(st.ai_unconfigured);
    assert_eq!(
        st.banner.as_ref().map(|b| b.kind),
        Some(crate::quick::BannerKind::Ai)
    );
    assert_eq!(st.scenes.iter().filter(|s| s.builtin).count(), 4);
    assert_eq!(st.scene.current_id, None);
    assert_eq!(
        st.hotkeys.get("scene_next").map(String::as_str),
        Some("⌃⌥G")
    );
    assert_eq!(st.hotkeys.get("hold").map(String::as_str), Some("⌃⌥Return"));
    assert_eq!(st.hotkeys.get("cancel").map(String::as_str), Some("⌃⌥C"));
    // 票 01：字幕窗待确认按钮显示真实键位，必须出现在 tray_state.hotkeys。
    assert_eq!(
        st.hotkeys.get("confirm_send").map(String::as_str),
        Some("⌃⌥Y")
    );
    assert_eq!(
        st.hotkeys.get("confirm_discard").map(String::as_str),
        Some("⌃⌥N")
    );
    assert_eq!(
        st.hotkeys.get("confirm_retranslate").map(String::as_str),
        Some("⌃⌥R")
    );
    assert!(!st.meeting_active && st.elapsed_s.is_none() && st.undo.is_none());
    assert_eq!(st.preset.id, "careful");
    // 配了 Key 后不再提示。P2-4 起按方向 scheme 判定：云端文字 Key 只在 scheme=text 的方向生效。
    r.patch(json!({
        "llm": {"backends": {"deepseek": {"api_key": "sk-TEST-KEY-123"}}},
        "link": {"listen": {"scheme": "text"}, "speak": {"scheme": "text"}}
    }));
    let text = serde_json::to_string(&r.state.tray_state()).unwrap();
    assert!(!r.state.tray_state().ai_unconfigured);
    assert!(!text.contains("sk-TEST-KEY-123"), "不含任何密钥");
    assert!(r.state.tray_state().banner.is_none());
}

/// N-1298：双方向云端实时不依赖本地翻译服务，不能报「翻译未配置」；单方向云端时提示要带方向。
#[test]
fn tray_cloud_schemes_do_not_report_local_translate_unconfigured() {
    let r = rig();
    r.patch(json!({"link": {"listen": {"scheme": "cloud"}, "speak": {"scheme": "cloud"}}}));
    let st = r.state.tray_state();
    assert!(
        !st.ai_unconfigured,
        "双方向云端实时：没填本地翻译 Key 也不算未配置"
    );
    assert!(st.banner.is_none(), "双方向云端实时不应出翻译未配置横幅");

    // 发言回到本地：发言腿仍要本地翻译服务，提示必须说明是哪个方向。
    r.patch(json!({"link": {"speak": {"scheme": "local"}}}));
    let st = r.state.tray_state();
    assert!(st.ai_unconfigured);
    let banner = st.banner.expect("单方向云端时本地腿未配置应提示");
    assert_eq!(banner.kind, crate::quick::BannerKind::Ai);
    assert_eq!(banner.text, "云端实时（旁听）· 发言仍需本地翻译服务");
}

/// R-B1：配了 Key 但云后端地址是 http://（局域网网关）→ 翻译装配失败；托盘/设置页提示要说明“地址需用 https”，
/// 而不是笼统的“还没设置”（此前原因被丢弃）。
#[test]
fn tray_banner_explains_insecure_ai_url_instead_of_generic_unconfigured() {
    let r = rig();
    r.patch(json!({"llm": {"backends": {"deepseek": {
        "api_key": "sk-TEST-KEY-123", "base_url": "http://lan-gw.example/v1/"
    }}}, "link": {"listen": {"scheme": "text"}, "speak": {"scheme": "text"}}}));
    let svc = r.state.services();
    assert!(
        r.state.tray_state().banner.is_none(),
        "有 Key 时按配置判断不会提示（问题只在路由器装配时才暴露）"
    );
    let hub = crate::composition::llm::LlmHub::new(
        std::sync::Arc::clone(&svc.translator),
        std::sync::Arc::clone(&svc.store),
        std::sync::Arc::clone(&svc.session_marker),
        std::sync::Arc::new(crate::speak::MonotonicClock::new()),
        std::sync::Arc::new(ptt_platform::mock::MockSystemMt::default()),
    );
    assert_eq!(
        hub.rebuild(&svc.config.get()),
        crate::composition::llm::Built::Invalid
    );
    let _ = svc.llm.set(hub);
    let st = r.state.tray_state();
    assert!(st.ai_unconfigured);
    let text = st.banner.map(|b| b.text).unwrap_or_default();
    assert!(text.contains("https"), "应说明地址需用 https，实际：{text}");
}

#[test]
fn tray_state_reflects_session_mute_scene_undo_and_elapsed() {
    let r = rig();
    r.run("cmd.session.start");
    // U-18 / N-1354：记录本身不是「听」消费者，默认全关先待命；显式开始旁听后状态才是在听。
    r.run("cmd.listen.pause_toggle");
    r.clock.fetch_add(125_000, Ordering::SeqCst);
    let st = r.state.tray_state();
    assert!(st.meeting_active && st.status.id == "listening");
    // 会话行的 started_at 是真实墙钟，这里只要求字段存在且非负
    assert!(st.elapsed_s.is_some());
    // 发言静音镜像（发言 actor 的 Notice 经 speak_observe 到达）
    assert!(!st.speak.muted);
    r.state
        .speak_observe(SpeakObs::Ui(UiEvent::SpeakMuteChanged { muted: true }));
    assert!(r.state.tray_state().speak.muted);
    // 静音不改配置、不翻转预设
    assert_eq!(r.cfg().get_str("preset"), Some("careful"));
    r.state
        .speak_observe(SpeakObs::Ui(UiEvent::SpeakMuteChanged { muted: false }));
    assert!(!r.state.tray_state().speak.muted);
    // 套场景后：当前场景、撤销一行（剩余毫秒递减，10 秒后消失）
    let run = r.run("scene.builtin.listen_voice");
    let st = r.state.tray_state();
    assert_eq!(st.scene.current_id.as_deref(), Some("builtin.listen_voice"));
    assert_eq!(st.scene.name.as_deref(), Some("听+朗读"));
    assert!(!st.scene.dirty);
    let u = st.undo.unwrap();
    assert_eq!(u.op_id, Rig::undo_op(&run));
    assert_eq!(u.expires_ms, 10_000);
    r.clock.fetch_add(4_000, Ordering::SeqCst);
    assert_eq!(r.state.tray_state().undo.unwrap().expires_ms, 6_000);
    r.clock.fetch_add(6_000, Ordering::SeqCst);
    assert!(r.state.tray_state().undo.is_none());
    // 改一个该场景包含的键 → 已改动
    r.run("toggle.listen_voice");
    assert!(r.state.tray_state().scene.dirty);
    // 会话结束复位静音镜像
    r.state
        .speak_observe(SpeakObs::Ui(UiEvent::SpeakMuteChanged { muted: true }));
    r.state.session_end();
    assert!(
        !r.state.tray_state().speak.muted,
        "会话结束：镜像复位（发言 actor 的 SessionEnd 同时复位标志）"
    );
}

#[test]
fn tray_state_toggles_langs_health_and_banner_override() {
    let r = rig();
    let st = r.state.tray_state();
    assert!(st.toggles.overlay_visible && !st.toggles.listen_voice && st.toggles.speak_confirm);
    r.patch(json!({"listen": {"voice": true}, "lang": {"peer": "zh", "mine": "en"}}));
    let st = r.state.tray_state();
    assert!(st.toggles.listen_voice);
    assert_eq!((st.lang.peer.as_str(), st.lang.mine.as_str()), ("zh", "en"));
    assert_eq!(st.health, crate::quick::ListenHealth::Ok);
    r.state
        .services()
        .quick
        .set_health(crate::quick::ListenHealth::Idle);
    assert_eq!(
        r.state.tray_state().health,
        crate::quick::ListenHealth::Idle
    );
    r.state
        .services()
        .quick
        .set_banner(Some(crate::quick::Banner {
            kind: crate::quick::BannerKind::Perm,
            text: "x".into(),
            action: crate::quick::BannerAction {
                label: "y".into(),
                cmd: "cmd.window.settings".into(),
            },
        }));
    assert_eq!(
        r.state.tray_state().banner.map(|b| b.kind),
        Some(crate::quick::BannerKind::Perm),
        "外部错误横幅优先于“去设置 AI”提示"
    );
}

#[test]
fn tray_state_phrases_recent_first_and_onboarding_remaining() {
    let r = rig();
    r.patch(json!({"speak": {"phrases": [
        {"id": "p1", "label": "甲", "text": "甲甲", "lang": "auto"},
        {"id": "p2", "label": "乙", "text": "乙乙", "lang": "auto"},
        {"id": "p3", "label": "丙", "text": "丙丙", "lang": "auto"}]}}));
    let ids = |s: &TrayState| s.phrases.iter().map(|p| p.id.clone()).collect::<Vec<_>>();
    let st = r.state.tray_state();
    assert_eq!(ids(&st), vec!["p1", "p2", "p3"]);
    assert!(st.phrases.iter().all(|p| p.state == "missing"));
    r.state.services().quick.touch("phrase.p3");
    r.clock.fetch_add(10, Ordering::SeqCst);
    r.state.services().quick.touch("phrase.p2");
    assert_eq!(ids(&r.state.tray_state()), vec!["p2", "p3", "p1"]);
    // 向导未完成：给剩余步数；完成后无“稍后”项则不给
    assert!(r.state.tray_state().onboarding.remaining.is_some());
    r.patch(json!({"onboarding": {"done": true, "later_steps": ["vmic", "voice"], "done_steps": ["vmic"]}}));
    let ob = r.state.tray_state().onboarding;
    assert_eq!((ob.done, ob.remaining), (true, Some(1)));
    r.patch(json!({"onboarding": {"done_steps": ["vmic", "voice"]}}));
    assert_eq!(r.state.tray_state().onboarding.remaining, None);
}

#[test]
fn tray_state_onboarding_done_follows_pending_and_degrades() {
    let r = rig();
    // 已经引导过、曾经四项全通；环境退化（模型被删/权限失效）后 pending 非空：
    // 角标要看有效 done=false，不能继续显示持久化的 done=true。
    r.patch(json!({"onboarding": {"done": true, "guided": true, "pending": ["models"]}}));
    let ob = r.state.tray_state().onboarding;
    assert!(!ob.done, "pending 非空 → done=false");
    assert_eq!(ob.remaining, Some(1), "guided 后按缺口数给剩余");
    // 补齐后自动恢复，不依赖用户重走向导。
    r.patch(json!({"onboarding": {"pending": []}}));
    assert!(r.state.tray_state().onboarding.done);
}

#[test]
fn scene_changed_event_only_when_state_changes_or_receipt() {
    let r = rig();
    // 第一次总要发（状态未知）
    assert!(r.state.scene_changed_outbound(None).is_some());
    assert!(
        r.state.scene_changed_outbound(None).is_none(),
        "没变化不重复发"
    );
    r.run("scene.builtin.fast");
    let a = r.state.scene_changed_outbound(None);
    assert!(a.is_none(), "run 里已经发过，状态相同不重复");
    // 带回执一定发
    let rec = crate::quick::QuickReceipt {
        op_id: 1,
        kind: ReceiptKind::Toggle,
        label: "x".into(),
        expires_ms: 10_000,
    };
    assert!(r.state.scene_changed_outbound(Some(rec)).is_some());
}

/// T-0051：热键显示串经平台抽象 `format_hotkey_display` 取，不在 app 层直接调 macOS 格式化函数。
#[test]
fn hotkey_display_goes_through_platform_abstraction() {
    let cfg = Config::default();
    // 未装配平台服务：中性规范写法
    let neutral = hotkey_display(&cfg, None);
    assert_eq!(
        neutral.get("hold").map(String::as_str),
        Some("Ctrl+Alt+Return")
    );
    // mock 平台（模拟 macOS）：⌃⌥ 记法，Enter 记作 Return
    let (p, _h) = ptt_platform::mock::build();
    let mac = hotkey_display(&cfg, Some(p.hotkey.as_ref()));
    assert_eq!(mac.get("hold").map(String::as_str), Some("⌃⌥Return"));
    assert_eq!(mac.get("cancel").map(String::as_str), Some("⌃⌥C"));
    // 非法键位原样回退
    let bad =
        Config::from_value(json!({"schema_version": ptt_core::config::SCHEMA_VERSION, "hotkeys": {"hold": "Ctrl+Alt+"}})).unwrap();
    assert_eq!(
        hotkey_display(&bad, None).get("hold").map(String::as_str),
        Some("Ctrl+Alt+")
    );
}

/// P2-24：「上一场已保存会话」全表扫描按 TTL 缓存，会话起止显式失效。
/// 计数断言：高频构建（同一波次多次 dispatch）只扫一次；新会话结束后缓存立即换成真值。
#[test]
fn tray_state_last_session_scan_is_cached_and_invalidated_by_session_boundaries() {
    let r = rig();
    r.run("cmd.session.start");
    r.clock.fetch_add(60_000, Ordering::SeqCst);
    r.state.session_end();

    let scans_before = r.state.tray_last_session_scan_count();
    let st = r.state.tray_state();
    let last = st.last_session.expect("刚结束的会话应作为「上一场」");
    let after_first = r.state.tray_last_session_scan_count();
    assert_eq!(after_first - scans_before, 1, "首次构建扫描一次拿真值");

    // TTL 内连续构建：不再全表扫描，结果与真值一致。
    for i in 0..10 {
        let again = r.state.tray_state();
        assert_eq!(
            again.last_session.as_ref().map(|s| s.id),
            Some(last.id),
            "第 {i} 次高频构建的「上一场」应与真值一致"
        );
    }
    assert_eq!(
        r.state.tray_last_session_scan_count(),
        after_first,
        "TTL 内 10 次构建不得重复全表扫描"
    );

    // 新一轮会话结束是显式失效点：下一场结束后「上一场」立即换成新会话（不能吃旧缓存）。
    r.run("cmd.session.start");
    r.clock.fetch_add(30_000, Ordering::SeqCst);
    r.state.session_end();
    let after = r.state.tray_state().last_session.expect("仍有上一场");
    assert_ne!(
        after.id, last.id,
        "会话结束后「上一场」必须是新结束的那一场，而不是缓存里的旧会话"
    );
}

/// P2-4：`ai_configured` 按当前方向 scheme 取对应主后端，不能永远只读 `llm.tasks.translate.primary`。
/// 纯本地（`link.*.scheme=local`，默认）配好 `llm.local.primary` 后，托盘不得再报「未设置 AI 翻译」；
/// 反过来，只配云端文字任务表也不能替代本地主后端。
#[test]
fn tray_ai_configured_follows_direction_scheme_and_local_primary() {
    let r = rig();
    // 默认：local.primary 空、tasks 指向 deepseek 但无 Key → 未配置（首启提示保留）。
    assert!(r.state.tray_state().ai_unconfigured);

    // 纯本地配置好：tasks 仍未填 Key，local.primary 指向本机 ollama → 已配置。
    r.patch(json!({
        "llm": {
            "local": {"primary": "ollama"},
            "backends": {"ollama": {
                "kind": "ollama",
                "base_url": "http://127.0.0.1:11434",
                "model": "qwen2.5"
            }}
        }
    }));
    let st = r.state.tray_state();
    assert!(
        !st.ai_unconfigured,
        "纯本地 llm.local.primary 非空应视为已配置（不再误报未设置 AI 翻译）"
    );
    assert!(st.banner.is_none(), "已配置时不应出翻译未配置横幅");

    // local 方向不借用云端文字路由：tasks 有 Key、local.primary 仍空 → 仍算未配置。
    r.patch(json!({
        "llm": {
            "local": {"primary": ""},
            "tasks": {"translate": {"primary": "deepseek"}},
            "backends": {"deepseek": {"api_key": "sk-TEST-KEY-123"}}
        }
    }));
    assert!(
        r.state.tray_state().ai_unconfigured,
        "纯本地方向不得把 llm.tasks.translate 当作已配置"
    );

    // 两方向都是云端文字（scheme=text）：此时走任务表，有 Key → 已配置。
    r.patch(json!({
        "link": {"listen": {"scheme": "text"}, "speak": {"scheme": "text"}}
    }));
    assert!(
        !r.state.tray_state().ai_unconfigured,
        "scheme=text 方向应按 llm.tasks.translate 判定"
    );
}

/// PERM-8：胶囊的麦克风权限只取权限事实，不从直通状态推断。
/// 直通关着（`ConfigOff`）时被拒仍要报 denied；设备打不开（`NoMic`）但权限已给，不得冒充“没授权”。
#[test]
fn pill_mic_perm_reads_permission_not_passthrough_state() {
    use crate::quick::PillPerm;
    use crate::speak::passthrough::{PassController, PassMode, PassReason, PassState};
    use ptt_platform::{PermKind, PermState};

    let (platform, handles) = ptt_platform::mock::build();
    let svc = Services::in_memory();
    svc.perms.set(platform.perms.clone()).ok();
    let ctrl = PassController::new(Arc::new(|| 0));
    ctrl.set_mode(PassMode::Off);
    svc.passthrough.set(ctrl.clone()).ok();
    let state = AppState::with_services(svc);
    assert_eq!(
        state.passthrough_state(),
        PassState::Off(Some(PassReason::ConfigOff))
    );

    // 直通关着 + 麦克风被拒：权限事实不能被“关闭”掩盖成 unknown。
    handles
        .perms
        .set_state(PermKind::Microphone, PermState::Denied);
    assert_eq!(
        state.tray_state().pill.mic_perm,
        PillPerm::Denied,
        "直通关着也要如实报“麦克风被拒”"
    );

    // 设备缺失/打不开（NoMic）但权限已给：不是“没授权”，就绪与否由 mic_ready 单独表达。
    handles
        .perms
        .set_state(PermKind::Microphone, PermState::Granted);
    ctrl.set_mode(PassMode::On);
    ctrl.set_mic_ok(false);
    assert_eq!(
        state.passthrough_state(),
        PassState::Off(Some(PassReason::NoMic))
    );
    let st = state.tray_state();
    assert_eq!(st.pill.mic_perm, PillPerm::Granted);
    assert!(!st.pill.mic_ready, "设备缺失是就绪的独立原因");
}
