use super::*;
use serde_json::json;
use std::path::PathBuf;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/quick")
}

fn load(name: &str) -> Value {
    let p = dir().join(name);
    let text = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("读样例 {name} 失败：{e}"));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("样例 {name} 不是合法 JSON：{e}"))
}

/// 解析成类型再序列化回来，必须与样例逐字段相等（多/少/改名一个字段都会失败）。
fn roundtrip<T: Serialize + for<'de> Deserialize<'de>>(name: &str) -> T {
    let v = load(name);
    let t: T =
        serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("样例 {name} 解析失败：{e}"));
    let back = serde_json::to_value(&t).unwrap();
    assert_eq!(back, v, "样例 {name} 往返不一致");
    t
}

#[test]
fn quick_fixtures_tray_state_roundtrip() {
    let idle: TrayState = roundtrip("tray_state.idle.json");
    assert_eq!(idle.listen, ListenState::Off);
    assert!(idle.ai_unconfigured && idle.banner.is_some() && idle.undo.is_none());
    let meeting: TrayState = roundtrip("tray_state.meeting.json");
    assert_eq!(meeting.health, ListenHealth::TooQuiet);
    assert!(meeting.scene.dirty && meeting.scene.name.as_deref() == Some("线上大会"));
    assert_eq!(meeting.phrases.len(), 4);
    assert_eq!(meeting.undo.as_ref().map(|u| u.op_id), Some(7));
    let edge: TrayState = roundtrip("tray_state.edge.json");
    assert!(edge.speak.muted && edge.output_locked && edge.on_air && edge.offline);
    assert_eq!(edge.speak.phase, PhaseDto::Outputting);
    assert_eq!(
        edge.degraded.as_ref().map(|d| d.reason.as_str()),
        Some("translate_down")
    );
    assert!(edge.hotkeys.is_empty());
    // 其余枚举取值：降级原因 perf、横幅 vmic/model、健康 idle/asr_down
    let pv: TrayState = roundtrip("tray_state.perf_vmic.json");
    assert_eq!(
        pv.degraded.as_ref().map(|d| d.reason.as_str()),
        Some("perf")
    );
    assert_eq!(pv.banner.as_ref().map(|b| b.kind), Some(BannerKind::Vmic));
    assert_eq!(pv.health, ListenHealth::Idle);
    let md: TrayState = roundtrip("tray_state.model_asr_down.json");
    assert_eq!(md.banner.as_ref().map(|b| b.kind), Some(BannerKind::Model));
    assert_eq!(md.health, ListenHealth::AsrDown);
}

#[test]
fn quick_fixtures_cover_remaining_receipt_kinds_and_event_payloads() {
    let kinds: Vec<QuickReceipt> = roundtrip("quick_receipt.kinds.json");
    assert_eq!(
        kinds.iter().map(|r| r.kind).collect::<Vec<_>>(),
        vec![
            ReceiptKind::SceneSave,
            ReceiptKind::SceneDelete,
            ReceiptKind::Toggle
        ]
    );
    let ch: SceneChangedData = roundtrip("scene_changed.no_receipt.json");
    assert!(ch.receipt.is_none() && ch.dirty);
    let r: QuickResult = roundtrip("quick_result.blocked_no_open.json");
    assert!(!r.ok && r.open.is_none() && r.toast.is_some());
    let busy: crate::ipc_events::HotkeyBusyData = roundtrip("hotkey_busy.muted.json");
    assert_eq!(busy.reason, "muted");
    let cancelled: crate::ipc_events::HotkeyBusyData = roundtrip("hotkey_busy.cancelled.json");
    assert_eq!(cancelled.reason, "cancelled");
}

#[test]
fn quick_fixtures_listen_health_all_kinds_and_toast_and_open_roundtrip() {
    use crate::quick::ListenHealth as H;
    for (file, kind) in [
        ("listen_health.idle.json", H::Idle),
        ("listen_health.perm_lost.json", H::PermLost),
        ("listen_health.silent_frames.json", H::SilentFrames),
        ("listen_health.too_quiet.json", H::TooQuiet),
        ("listen_health.asr_down.json", H::AsrDown),
        ("listen_health.capture_failed.json", H::CaptureFailed),
        ("listen_health.sharing_hidden.json", H::SharingHidden),
    ] {
        let d: crate::ipc_events::ListenHealthData = roundtrip(file);
        assert_eq!(d.kind, kind, "{file}");
        assert!(d.since_ms > 0);
    }
    let toast: QuickToast = roundtrip("quick_toast.json");
    assert!(toast.text.starts_with("已切到") && toast.undo.is_some());
    let open: QuickOpen = roundtrip("quick_open.json");
    assert_eq!(
        (open.window.as_str(), open.route.as_str()),
        ("main", "settings/scenes")
    );
    // 路由只能是 spec 里的四个
    assert!(["home", "history", "settings", "settings/scenes"].contains(&open.route.as_str()));
}

#[test]
fn quick_toast_for_fills_key_placeholder_and_maps_muted_busy_event() {
    let t = toast_for("rec_locked", Some("⌃⌥C"));
    assert_eq!(t.text, "已锁定录音，再按一次结束，⌃⌥C 取消");
    assert_eq!(toast_for("rec_cancelled", None).text, "已取消本次录音");
    assert!(toast_for("cancel_key_failed", None)
        .text
        .contains("取消键被占用"));
    // 票 71：提示音耳机守卫的说明逐字可用（前端 toast 直接显示这段 text）。
    assert_eq!(
        toast_for("cue_output_not_headphone", None).text,
        "提示音只能从耳机出，已为你关闭（换回耳机后可在设置里打开）。"
    );
    // 缺键回落键名（便于一眼发现缺文案）
    assert_eq!(toast_for("nope", None).text, "quick.toast.nope");
    // 被静音挡住的按键 → 一行白话；其它忙碌原因不重复提示
    use crate::ipc_events::{map_ui_event, Env};
    use ptt_core::state::BusyReason;
    use ptt_core::{Chain, UiEvent};
    let env = || Env {
        seq: 1,
        chain: crate::ipc::ChainTag::Speak,
        gen: 0,
        ts: 0,
    };
    let muted = map_ui_event(
        Chain::Speak,
        &UiEvent::HotkeyBusy {
            reason: BusyReason::Muted,
        },
        env,
    )
    .unwrap();
    assert!(toast_for_ui(&muted).unwrap().text.contains("静音状态"));
    // 静音提示必须带 [恢复]（点了 = speak_mute{muted:false}，见 波 4b-E）。
    assert_eq!(
        toast_for_ui(&muted).unwrap().action.as_deref(),
        Some(crate::quick::ACTION_SPEAK_UNMUTE)
    );
    let busy = map_ui_event(
        Chain::Speak,
        &UiEvent::HotkeyBusy {
            reason: BusyReason::Processing,
        },
        env,
    )
    .unwrap();
    // P3-v2-08-1：处理中的忙碌原因也给一行白话（无 [恢复] 按钮）。
    let t = toast_for_ui(&busy).unwrap();
    assert!(t.text.contains("还在处理") && t.action.is_none());
    // 同室收音互斥（ADR-0023）与云端挂起拦截（05 册）：各给一行原因 + 出路，不带操作按钮。
    for (reason, needle) in [
        (BusyReason::RoomMic, "同室收音中"),
        (BusyReason::RoomMicUnset, "还没选房间麦克风"),
        (BusyReason::CloudConsent, "确认告知"),
        (BusyReason::CloudDegraded, "重试云端"),
    ] {
        let ev = map_ui_event(Chain::Speak, &UiEvent::HotkeyBusy { reason }, env).unwrap();
        let t = toast_for_ui(&ev).unwrap();
        assert!(t.text.contains(needle), "{reason:?}: {}", t.text);
        assert!(t.action.is_none());
    }
}

#[test]
fn quick_fixtures_scene_and_result_types_roundtrip() {
    let full: SceneApplied = roundtrip("scene_applied.full.json");
    assert_eq!(full.changes.len(), 4);
    let reasons: Vec<SkipReason> = full.skipped.iter().map(|s| s.reason).collect();
    assert_eq!(
        reasons,
        vec![
            SkipReason::BackendMissing,
            SkipReason::BlockedByPrivacy,
            SkipReason::NeedsAck,
            SkipReason::LangUnsupported
        ],
        "样例覆盖全部四种跳过原因"
    );
    assert_eq!(full.receipt.as_ref().map(|r| r.expires_ms), Some(10_000));
    let dry: SceneApplied = roundtrip("scene_applied.dry_run.json");
    assert!(dry.receipt.is_none() && dry.changes.is_empty());
    let list: SceneList = roundtrip("scene_list.json");
    assert_eq!(list.builtin.len(), 2);
    assert!(list.user[0].pinned == Some(true) && list.user[1].hotkey.is_none());
    let ok: QuickResult = roundtrip("quick_result.ok_toast_undo.json");
    assert!(ok.ok && ok.toast.as_ref().and_then(|t| t.undo.as_ref()).is_some());
    let confirm: QuickResult = roundtrip("quick_result.needs_confirm.json");
    assert_eq!(confirm.needs_confirm, Some(true));
    let blocked: QuickResult = roundtrip("quick_result.blocked_with_open.json");
    assert!(!blocked.ok);
    assert_eq!(
        blocked.open.as_ref().map(|o| o.route.as_str()),
        Some("settings")
    );
    let min: QuickResult = roundtrip("quick_result.minimal.json");
    assert_eq!(min, QuickResult::ok());
    let undo: QuickUndoResult = roundtrip("quick_undo.conflict.json");
    assert_eq!(undo.conflicts, vec!["subtitle.font_size".to_string()]);
    let ch: SceneChangedData = roundtrip("scene_changed.json");
    assert_eq!(
        ch.receipt.as_ref().map(|r| r.kind),
        Some(ReceiptKind::LangSwap)
    );
}

/// `MenuModel` 的 Rust 类型归 T-0049（platform crate）；这里先把它的 JSON 形状钉死：
/// `MenuItem{id,label,enabled,kind}`，`kind` 内联标签：`item|check{checked}|submenu{children}|separator`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct MenuModelShape {
    items: Vec<MenuItemShape>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct MenuItemShape {
    id: String,
    label: String,
    enabled: bool,
    #[serde(flatten)]
    kind: MenuKindShape,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum MenuKindShape {
    Item,
    Check { checked: bool },
    Submenu { children: Vec<MenuItemShape> },
    Separator,
}

fn count(items: &[MenuItemShape], f: &dyn Fn(&MenuItemShape) -> bool) -> usize {
    items
        .iter()
        .map(|i| {
            usize::from(f(i))
                + match &i.kind {
                    MenuKindShape::Submenu { children } => count(children, f),
                    _ => 0,
                }
        })
        .sum()
}

#[test]
fn quick_fixtures_menu_model_shape_roundtrip_and_invariants() {
    let full: MenuModelShape = roundtrip("menu_model.full.json");
    let min: MenuModelShape = roundtrip("menu_model.minimal.json");
    // 状态行不可点；分隔线 id 为 "-"；动态场景项 id 形如 scene.<id>
    assert!(!full.items[0].enabled && full.items[0].id == "status");
    assert!(
        count(&full.items, &|i| i.kind == MenuKindShape::Separator
            && i.id == "-")
            >= 3
    );
    assert!(count(&full.items, &|i| i.id.starts_with("scene.")) >= 3);
    assert!(
        count(&full.items, &|i| matches!(
            i.kind,
            MenuKindShape::Check { checked: true }
        )) >= 2
    );
    assert!(
        count(&full.items, &|i| matches!(
            i.kind,
            MenuKindShape::Submenu { .. }
        )) >= 2
    );
    // 不可用项仍在（点击给出路），不是被删掉
    assert!(count(&full.items, &|i| !i.enabled && i.label.contains("需先装")) == 1);
    // 最小回落菜单：状态行 + 打开主窗口 + 退出，且这两项可点（入口永不丢）
    let by = |id: &str| min.items.iter().find(|i| i.id == id);
    assert!(by("open_main").is_some_and(|i| i.enabled));
    assert!(by("quit").is_some_and(|i| i.enabled));
    assert!(by("status").is_some_and(|i| !i.enabled));
    // 菜单点击 id 必须是 quick_run 能识别的（动态/命令/开关）或既有托盘 id
    let known = |id: &str| {
        id == "-"
            || [
                "status",
                "privacy",
                "scenes",
                "scenes.builtin",
                "open_main",
                "quit",
            ]
            .contains(&id)
            || is_known_quick_id(id)
    };
    assert_eq!(count(&full.items, &|i| !known(&i.id)), 0);
}

/// `quick_run` 的 id 命名空间（`spec/ipc.md`）：这里的判定与后端执行器共用同一份常量。
fn is_known_quick_id(id: &str) -> bool {
    crate::quick_run::QUICK_IDS.contains(&id)
        || id.starts_with("scene.")
        || id.starts_with("phrase.")
        || id.starts_with("subtitle.show.")
}

#[test]
fn quick_fixtures_directory_has_no_untested_file() {
    let covered = [
        "tray_state.idle.json",
        "tray_state.meeting.json",
        "tray_state.edge.json",
        "scene_applied.full.json",
        "scene_applied.dry_run.json",
        "scene_list.json",
        "quick_result.ok_toast_undo.json",
        "quick_result.needs_confirm.json",
        "quick_result.blocked_with_open.json",
        "quick_result.minimal.json",
        "quick_undo.conflict.json",
        "scene_changed.json",
        "menu_model.full.json",
        "menu_model.minimal.json",
        "tray_state.perf_vmic.json",
        "tray_state.model_asr_down.json",
        "quick_receipt.kinds.json",
        "scene_changed.no_receipt.json",
        "quick_result.blocked_no_open.json",
        "hotkey_busy.muted.json",
        "hotkey_busy.cancelled.json",
        "listen_health.idle.json",
        "listen_health.perm_lost.json",
        "listen_health.silent_frames.json",
        "listen_health.too_quiet.json",
        "listen_health.asr_down.json",
        "listen_health.capture_failed.json",
        "listen_health.sharing_hidden.json",
        "quick_toast.json",
        "quick_open.json",
    ];
    let mut on_disk: Vec<String> = std::fs::read_dir(dir())
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    on_disk.sort();
    let mut want: Vec<String> = covered.iter().map(|s| (*s).to_string()).collect();
    want.sort();
    assert_eq!(on_disk, want, "样例目录与往返测试覆盖清单必须一致");
}

#[test]
fn quick_fixtures_contain_no_secret_or_recognized_text_fields() {
    for f in std::fs::read_dir(dir()).unwrap().filter_map(|e| e.ok()) {
        let text = std::fs::read_to_string(f.path()).unwrap();
        for banned in [
            "api_key",
            "sk-",
            "\"raw\"",
            "\"translated\"",
            "\"text_src\"",
        ] {
            assert!(!text.contains(banned), "{:?} 含 {banned}", f.file_name());
        }
    }
}

// ───────────── 合并发出（≤10Hz、变化后 ≤300ms） ─────────────

#[test]
fn quick_tray_coalescer_first_change_emits_immediately() {
    let mut c = Coalescer::new();
    assert_eq!(c.request(1_000), Decision::EmitNow);
    // 100ms 之后的下一次又可立即发
    assert_eq!(c.request(1_100), Decision::EmitNow);
}

#[test]
fn quick_tray_coalescer_burst_collapses_to_one_trailing_emit_within_gap() {
    let mut c = Coalescer::new();
    assert_eq!(c.request(0), Decision::EmitNow);
    // 突发 50 次变化：只排一个尾随发出，等待时间不超过一个间隔（远小于 300ms）
    let mut scheduled = 0;
    for t in 1..=50u64 {
        match c.request(t) {
            Decision::Defer { wait_ms, schedule } => {
                assert!((1..=TRAY_MIN_GAP_MS).contains(&wait_ms));
                scheduled += usize::from(schedule);
            }
            Decision::EmitNow => panic!("间隔内不得再立即发出"),
        }
    }
    assert_eq!(scheduled, 1, "只安排一次尾随发出");
    assert!(c.fire(100), "到点发出合并后的最新状态");
    assert!(!c.fire(101), "没有新变化不重复发");
}

#[test]
fn quick_tray_coalescer_rate_never_exceeds_ten_per_second() {
    let mut c = Coalescer::new();
    let mut emits: Vec<u64> = Vec::new();
    let mut pending_at: Option<u64> = None;
    // 每毫秒一次变化，持续 3 秒；到点触发尾随
    for t in 0..3_000u64 {
        if pending_at == Some(t) {
            if c.fire(t) {
                emits.push(t);
            }
            pending_at = None;
        }
        match c.request(t) {
            Decision::EmitNow => emits.push(t),
            Decision::Defer { wait_ms, schedule } => {
                if schedule {
                    pending_at = Some(t + wait_ms);
                }
            }
        }
    }
    assert!(emits.len() <= 31, "3 秒内最多约 30 次：{}", emits.len());
    for w in emits.windows(2) {
        assert!(
            w[1] - w[0] >= TRAY_MIN_GAP_MS,
            "间隔 {} < 100ms",
            w[1] - w[0]
        );
    }
}

#[test]
fn quick_result_helpers_shape() {
    let r = QuickResult::blocked("不可用", Some("settings/ai"));
    assert!(!r.ok && r.open.as_ref().is_some_and(|o| o.window == "main"));
    assert_eq!(QuickResult::confirm_needed("x").needs_confirm, Some(true));
    assert_eq!(
        serde_json::to_value(QuickResult::ok_toast("好", None)).unwrap(),
        json!({"ok": true, "toast": {"text": "好"}})
    );
}

/// HUD-1（票 #134 6.1）：四态阶段由链路相位派生；发言链优先，旁听开着但没有句子仍算「旁听中」。
#[test]
fn hud_phase_maps_four_states_and_prefers_speak_chain() {
    use crate::ipc::PhaseDto as P;
    use crate::quick::{HudPhase as H, ListenState as L};

    assert_eq!(H::of(L::Off, P::Idle, P::Idle), H::Idle);
    assert_eq!(H::of(L::Paused, P::Idle, P::Idle), H::Idle);
    assert_eq!(
        H::of(L::On, P::Idle, P::Idle),
        H::Listening,
        "在听、还没内容"
    );
    assert_eq!(H::of(L::On, P::Recognizing, P::Idle), H::Listening);
    assert_eq!(H::of(L::On, P::Translating, P::Idle), H::Translating);
    assert_eq!(H::of(L::On, P::Synthesizing, P::Idle), H::Translating);
    assert_eq!(H::of(L::On, P::Outputting, P::Idle), H::Speaking);
    // 发言链非 idle 时盖过旁听链（用户自己这句话最需要知道）。
    assert_eq!(H::of(L::On, P::Translating, P::Recognizing), H::Listening);
    assert_eq!(H::of(L::On, P::Idle, P::Outputting), H::Speaking);
    // 等确认 / 撤回窗口仍属处理中，不冒充「正在送出」。
    assert_eq!(H::of(L::Off, P::Idle, P::AwaitConfirm), H::Translating);
    assert_eq!(H::of(L::Off, P::Idle, P::Holding), H::Translating);
}

/// HUD-1：旁听状态机整场停在 Capturing；有在途句（等识别/翻译）时必须报「翻译中」而不是「旁听中」。
/// 没有在途句时仍是「旁听中」；发言链非 idle 时优先级不变。
#[test]
fn hud_phase_listen_pending_translation_is_translating() {
    use crate::ipc::PhaseDto as P;
    use crate::quick::{HudPhase as H, ListenState as L};

    assert_eq!(
        H::of_with_pending(L::On, P::Capturing, P::Idle, true),
        H::Translating
    );
    assert_eq!(
        H::of_with_pending(L::On, P::Capturing, P::Idle, false),
        H::Listening
    );
    assert_eq!(
        H::of_with_pending(L::On, P::Capturing, P::Capturing, true),
        H::Listening,
        "发言链非 idle 时仍以发言为准"
    );
    assert_eq!(H::of_with_pending(L::Off, P::Idle, P::Idle, true), H::Idle);
}

/// HUD-1：翻译一直不返回（夹具停在 translating）时阶段保持 translating，绝不落回 listening。
#[test]
fn hud_phase_stalled_translator_stays_translating() {
    use crate::ipc::PhaseDto as P;
    use crate::quick::{HudPhase as H, ListenState as L};
    for _ in 0..10 {
        assert_eq!(H::of(L::On, P::Translating, P::Idle), H::Translating);
    }
    assert_ne!(H::of(L::On, P::Translating, P::Idle), H::Listening);
}

/// 四态都有既有文案；`idle` 是默认值，旧快照/夹具序列化后不新增字段。
#[test]
fn hud_phase_labels_exist_and_idle_is_not_serialized() {
    use crate::quick::{HudPhase as H, TrayState};
    for (phase, key) in [
        (H::Idle, "status.idle"),
        (H::Listening, "status.listening"),
        (H::Translating, "status.translating"),
        (H::Speaking, "status.speaking"),
    ] {
        assert_eq!(phase.label(), crate::tray::text(key));
        assert_ne!(phase.label(), key, "{key} 缺文案");
    }
    let mut st: TrayState = serde_json::from_value(load("tray_state.idle.json")).unwrap();
    st.phase = H::Idle;
    assert!(serde_json::to_value(&st).unwrap().get("phase").is_none());
    st.phase = H::Translating;
    assert_eq!(
        serde_json::to_value(&st).unwrap().get("phase"),
        Some(&json!("translating"))
    );
}

/// #153：`stream.silent_ms` 一帧未到时缺省（`skip_serializing_if`），与模块约定一致。
#[test]
fn stream_snap_omits_silent_ms_when_no_frame_arrived() {
    let snap = StreamSnap {
        last_frame_at: None,
        frames_1s: 0,
        nonzero_rms_1s: 0.0,
        silent_ms: None,
        silent_frames_after_ms: 60_000,
    };
    let v = serde_json::to_value(&snap).unwrap();
    assert!(v.get("silent_ms").is_none(), "silent_ms 缺省时不出现：{v}");
    assert_eq!(v["silent_frames_after_ms"], 60_000);
    assert_eq!(
        serde_json::from_value::<StreamSnap>(v).unwrap().silent_ms,
        None
    );
}
