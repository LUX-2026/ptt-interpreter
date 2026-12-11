use super::*;

fn r(x: f64, y: f64, w: f64, h: f64) -> Rect {
    Rect { x, y, w, h }
}

const WIN: fn() -> Rect = || r(100.0, 100.0, 600.0, 200.0);

#[test]
fn move_settle_persists_only_user_moves_once_stable() {
    let mut s = MoveSettle::default();
    s.mark_persisted(WIN());
    for _ in 0..40 {
        assert_eq!(s.observe(WIN()), None, "启动位置不是用户移动");
    }
    let moved = r(300.0, 120.0, 600.0, 200.0);
    let mut out = None;
    for _ in 0..(PERSIST_STABLE_TICKS + 2) {
        if let Some(x) = s.observe(moved) {
            out = Some(x);
        }
    }
    assert_eq!(out, Some(moved));
    for _ in 0..40 {
        assert_eq!(s.observe(moved), None, "同一位置不重复写");
    }
    // 拖动过程中（每次都变）不写
    for i in 0..40 {
        assert_eq!(s.observe(r(f64::from(i), 0.0, 600.0, 200.0)), None);
    }
}

#[test]
fn persist_size_records_per_screen_and_keeps_other_screens() {
    // 票 07 验收 P1-5：宽度/字号按屏各一套 → 尺寸记忆按显示器标识分别落盘。
    let state = crate::ipc::AppState::new();
    persist_size(&state, (800, 300), Some("B"));
    let cfg = state.services().config.get();
    assert_eq!(
        cfg.get_f64("subtitle.size.w"),
        Some(800.0),
        "全局值仍写最新（回退与兼容）"
    );
    assert_eq!(
        cfg.get("subtitle.screen_sizes")
            .and_then(|m| m.get("B"))
            .and_then(|v| v.get("h"))
            .and_then(|v| v.as_f64()),
        Some(300.0),
        "B 屏记住自己的尺寸"
    );

    persist_size(&state, (1000, 320), Some("A"));
    let cfg = state.services().config.get();
    assert_eq!(cfg.get_f64("subtitle.size.w"), Some(1000.0));
    let screens = cfg.get("subtitle.screen_sizes").expect("按屏记忆应存在");
    assert_eq!(
        screens
            .get("B")
            .and_then(|v| v.get("w"))
            .and_then(|v| v.as_f64()),
        Some(800.0),
        "写 A 屏不能覆盖 B 屏"
    );
    assert_eq!(
        screens
            .get("A")
            .and_then(|v| v.get("w"))
            .and_then(|v| v.as_f64()),
        Some(1000.0)
    );

    // 同值重复写：不报错、内容不变（内层去抖）。
    persist_size(&state, (1000, 320), Some("A"));
    let cfg = state.services().config.get();
    assert_eq!(cfg.get_f64("subtitle.size.w"), Some(1000.0));
}

#[test]
fn persist_size_without_monitor_only_updates_global() {
    let state = crate::ipc::AppState::new();
    persist_size(&state, (820, 280), None);
    let cfg = state.services().config.get();
    assert_eq!(cfg.get_f64("subtitle.size.w"), Some(820.0));
    assert_eq!(
        cfg.get("subtitle.screen_sizes")
            .and_then(|m| m.as_object())
            .map(|m| m.len()),
        Some(0),
        "不知道在哪块屏时不伪造按屏条目"
    );
}

#[test]
fn click_through_key_is_gone_from_schema_and_legacy_value_is_dropped() {
    // 2026-11-25：点击穿透已彻底移除——契约里不再有该键；旧 `subtitle.click_through`
    // 遗留配置读到即删（迁移见 `ptt_core::migrate::apply_click_through_removal`）。
    let schema = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../spec/config.schema.json"),
    )
    .expect("读 spec/config.schema.json");
    assert!(
        !schema.contains("click_through"),
        "schema 不应再有字幕窗点击穿透键"
    );
    let cfg = ptt_core::Config::from_value(serde_json::json!({
        "subtitle": {"click_through": "full", "hide_when_sharing": true,
                     "pos": {"monitor_id": "A", "rel_x": 10.0, "rel_y": 20.0}}
    }))
    .unwrap();
    assert_eq!(cfg.get_str("subtitle.click_through"), None, "旧键读入即删");
    assert!(hide_from_capture(&cfg));
    assert_eq!(
        saved_position_from_config(&cfg),
        Some(SavedPosition {
            monitor_id: "A".into(),
            rel_x: 10.0,
            rel_y: 20.0
        })
    );
}

#[test]
fn restore_to_missing_monitor_notifies_once_and_lands_on_primary() {
    let mons = vec![crate::overlay::Monitor {
        id: "A".into(),
        frame: r(0.0, 0.0, 1920.0, 1080.0),
        primary: true,
    }];
    let saved = Some(SavedPosition {
        monitor_id: "GONE".into(),
        rel_x: 50.0,
        rel_y: 60.0,
    });
    let p = plan_restore(saved, (600.0, 200.0), &mons).unwrap();
    assert!(p.notify_moved_to_main);
    assert!(p.placement.x >= 0.0 && p.placement.x + 600.0 <= 1920.0);
}
