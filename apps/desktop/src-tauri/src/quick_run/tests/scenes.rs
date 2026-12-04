//! 快捷操作：场景套用/撤销/保存/删除/循环。

use super::*;

// ───────────── 场景：套用 / 撤销 / 保存 / 删除 ─────────────

#[test]
fn quick_run_scene_apply_gives_summary_receipt_scene_changed_and_undo_restores() {
    let r = rig();
    let (saved, _) = r
        .state
        .scene_save(&crate::quick::SceneSaveArgs {
            name: Some("线上大会".into()),
            ..Default::default()
        })
        .unwrap();
    // 改几个键后再套用：先改成别的值，套用会改回
    r.patch(json!({"subtitle": {"font_size": 30}, "listen": {"output": "both"}}));
    let run = r.run_full(&format!("scene.{}", saved.id));
    assert!(run.result.ok);
    let toast = run.result.toast.as_ref().unwrap();
    // 点的是当前已勾选且有改动的场景：如实说“已还原”（不是“已切到”）
    assert!(
        toast.text.starts_with("已还原为「线上大会」"),
        "{}",
        toast.text
    );
    assert!(
        toast.text.contains("字幕大小 20") || toast.text.contains("朗读 关"),
        "{}",
        toast.text
    );
    let receipt = toast.undo.clone().unwrap();
    assert_eq!(receipt.kind, ReceiptKind::SceneApply);
    assert_eq!(receipt.expires_ms, 10_000);
    assert_eq!(r.cfg().get_i64("subtitle.font_size"), Some(20));
    let ev = has_scene_event(&run.applied).expect("scene_changed 事件");
    assert_eq!(ev.current_id.as_deref(), Some(saved.id.as_str()));
    assert!(!ev.dirty && ev.receipt.is_some() && ev.name.as_deref() == Some("线上大会"));
    // 10 秒内撤销：回到套用前
    let (u, applied) = r.state.quick_undo(receipt.op_id).unwrap();
    assert!(u.ok && u.conflicts.is_empty());
    assert_eq!(r.cfg().get_i64("subtitle.font_size"), Some(30));
    assert_eq!(r.cfg().get_bool("listen.voice"), Some(false));
    assert!(
        has_scene_event(&applied).is_some(),
        "撤销后场景状态变化也要通知"
    );
    // 只能撤销一次
    assert!(r.state.quick_undo(receipt.op_id).is_err());
}

#[test]
fn quick_run_undo_expires_after_ten_seconds_and_conflicts_are_not_overwritten() {
    let r = rig();
    let run = r.run("scene.builtin.listen_voice");
    let op = Rig::undo_op(&run);
    // 之后用户又改了其中一个键
    r.patch(json!({"listen": {"voice": false}}));
    let (u, _) = r.state.quick_undo(op).unwrap();
    assert!(u.conflicts.contains(&"listen.voice".to_string()), "{u:?}");
    assert_eq!(
        r.cfg().get_bool("listen.voice"),
        Some(false),
        "被后改的键不覆盖"
    );
    // 过期
    let run = r.run("cmd.lang.swap");
    let op = Rig::undo_op(&run);
    r.clock.fetch_add(10_001, Ordering::SeqCst);
    let e = r.state.quick_undo(op).unwrap_err();
    assert_eq!(e.detail.as_deref(), Some("undo_expired"));
    // cmd.undo_last：没有可撤销的 → 白话说明，不报错
    let none = r.run("cmd.undo_last");
    assert!(none.ok && none.toast.unwrap().text.contains("没有可撤销"));
}

#[test]
fn quick_run_builtin_scene_equals_apply_preset_and_sets_preset_key() {
    let r = rig();
    r.patch(json!({"subtitle": {"font_size": 33}}));
    let before = r.cfg();
    r.run("scene.builtin.fast");
    let after = r.cfg();
    let via_preset = ptt_core::preset::apply_preset(&before, ptt_core::preset::PresetId::Fast)
        .unwrap()
        .config;
    let mut a = after.as_value().clone();
    a["last_scene"] = before.as_value()["last_scene"].clone();
    assert_eq!(&a, via_preset.as_value());
    assert_eq!(after.get_str("preset"), Some("fast"));
    assert_eq!(after.get_str("last_scene"), Some("builtin.fast"));
    // 已经是该场景：不再给撤销，说明没有需要改的
    let again = r.run("scene.builtin.fast");
    assert!(again.toast.as_ref().unwrap().text.contains("没有需要改的"));
    assert!(again.toast.unwrap().undo.is_none());
}

#[test]
fn quick_run_scene_apply_dry_run_writes_nothing() {
    let r = rig();
    r.patch(json!({"subtitle": {"font_size": 33}}));
    let (saved, _) = r
        .state
        .scene_save(&crate::quick::SceneSaveArgs::default())
        .unwrap();
    r.patch(json!({"subtitle": {"font_size": 24}}));
    let before = r.cfg();
    let (d, a) = r.state.scene_apply(&saved.id, true).unwrap();
    assert_eq!(r.cfg(), before, "dry_run 不写盘");
    assert!(d.receipt.is_none());
    assert_eq!(d.changes.len(), 1);
    assert_eq!(d.changes[0].key, "subtitle.font_size");
    assert!(a.events.is_empty());
    assert!(
        r.state
            .services()
            .quick
            .with_undo(|l, n| l.live(n))
            .is_none(),
        "dry_run 不留撤销回执"
    );
}

#[test]
fn quick_run_scene_link_keys_in_session_receipt_says_next_sentence() {
    let r = rig();
    r.patch(json!({"scenes": [
        {"id": "cloud1", "name": "云端会议", "values": {
            "link": {"listen": {"scheme": "cloud"}, "cloud": {"provider": "gemini"}},
            "subtitle": {"font_size": 30}}},
        {"id": "local1", "name": "本地会议", "values": {
            "link": {"listen": {"scheme": "local"}},
            "subtitle": {"font_size": 26}}}
    ]}));
    // 非会中：写入照旧，回执维持原样（票 06：非会中行为不变）
    let idle = r.run_full("scene.cloud1");
    assert_eq!(r.cfg().get_str("link.listen.scheme"), Some("cloud"));
    let itext = &idle.result.toast.as_ref().unwrap().text;
    assert!(!itext.contains("下一句生效"), "非会中不提生效时点：{itext}");
    assert!(!itext.contains("重开应用"), "非会中不提重开：{itext}");

    // 会中套用含 link.* 的场景：照常写入（不跳过），回执说明「下一句生效」，不再说重开应用
    r.run("cmd.session.start");
    let run = r.run_full("scene.local1");
    assert!(run.result.ok);
    assert_eq!(
        r.cfg().get_str("link.listen.scheme"),
        Some("local"),
        "会中照常写入，不跳过"
    );
    assert_eq!(
        r.cfg().get_i64("subtitle.font_size"),
        Some(26),
        "其余键即时生效"
    );
    let text = &run.result.toast.as_ref().unwrap().text;
    assert!(
        text.contains("下一句生效"),
        "toast 必须说明生效时点：{text}"
    );
    assert!(!text.contains("重开应用"), "link.* 不再提示重开：{text}");
    let ev = has_scene_event(&run.applied).expect("scene_changed 事件");
    let label = ev.receipt.expect("回执").label;
    assert!(label.contains("下一句生效"), "回执同口径：{label}");
    assert!(!label.contains("重开应用"), "回执同口径：{label}");

    // 撤销同一批键：同样说明下一句生效（quick_undo 与套用同一口径）
    let undo = r.run("cmd.undo_last");
    assert_eq!(r.cfg().get_str("link.listen.scheme"), Some("cloud"));
    let utext = &undo.toast.unwrap().text;
    assert!(utext.contains("下一句生效"), "撤销同口径：{utext}");
    assert!(!utext.contains("重开应用"), "撤销同口径：{utext}");

    // 会中按场景热键（scene_next）走同一执行路径：同一口径
    let next = r.run("cmd.scene.next");
    assert_eq!(r.cfg().get_str("link.listen.scheme"), Some("local"));
    let ntext = &next.toast.unwrap().text;
    assert!(ntext.contains("下一句生效"), "热键同口径：{ntext}");
    assert!(!ntext.contains("重开应用"), "热键同口径：{ntext}");
}

#[test]
fn quick_run_in_session_receipt_still_says_restart_needed_for_perf_keys() {
    // 场景 values 白名单不含 perf.*（spec/config.schema.json），无法构造含 perf 的合法场景；
    // 这里用真实会中状态 + 同一回执格式器守住 restart 判据（含 perf.diarization 的改动仍提示重开）。
    let r = rig();
    r.run("cmd.session.start");
    let done = crate::quick::SceneApplied {
        config: r.cfg().as_value().clone(),
        changes: vec![crate::quick::Change {
            key: "perf.diarization".into(),
            before: json!("high"),
            after: json!("off"),
        }],
        skipped: Vec::new(),
        receipt: None,
    };
    let run = r
        .state
        .scene_run_result("省电会议", done, r.state.dispatch_none(), false);
    let text = &run.result.toast.as_ref().unwrap().text;
    assert!(text.contains("重开应用"), "perf.* 仍须提示重开：{text}");
    assert!(!text.contains("下一句生效"), "perf.* 不是热切换：{text}");
}

#[test]
fn quick_run_scene_apply_skips_missing_backend_and_reports_it() {
    let r = rig();
    r.patch(json!({"scenes": [{"id": "x1", "name": "云", "values": {
        "llm": {"tasks": {"translate": {"primary": "ghost"}}},
        "subtitle": {"font_size": 26}}}]}));
    let (d, _) = r.state.scene_apply("x1", false).unwrap();
    assert_eq!(d.skipped.len(), 1);
    assert_eq!(d.skipped[0].key, "llm.tasks.translate.primary");
    assert_eq!(r.cfg().get_i64("subtitle.font_size"), Some(26));
    assert_eq!(
        r.cfg().get_str("llm.tasks.translate.primary"),
        Some("deepseek"),
        "未套用"
    );
    let run = r.run("scene.x1");
    assert!(run.ok);
    // B416：被跳过的键随 QuickResult 带回，前端据 reason 给出路按钮（这里没套用成功的那一项）。
    let skipped = run.skipped.as_ref().expect("QuickResult 应带 skipped");
    assert_eq!(skipped.len(), 1);
    assert_eq!(skipped[0].key, "llm.tasks.translate.primary");
    assert!(
        matches!(skipped[0].reason, crate::quick::SkipReason::BackendMissing),
        "ghost 后端不存在 → backend_missing"
    );
    // 未知场景：白话 + 出路，不死胡同
    let miss = r.run("scene.nope");
    assert!(
        !miss.ok
            && miss
                .open
                .as_ref()
                .is_some_and(|o| o.route == "settings/scenes")
    );
}

#[test]
fn quick_run_save_current_auto_names_gives_undo_that_removes_it() {
    let r = rig();
    let run = r.run_full("scene.save_current");
    assert!(run.result.ok);
    let t = run.result.toast.as_ref().unwrap();
    assert_eq!(t.text, "已存为「场景 1」");
    let receipt = t.undo.clone().unwrap();
    assert_eq!(receipt.kind, ReceiptKind::SceneSave);
    assert_eq!(sc::user_scenes(&r.cfg()).len(), 1);
    assert!(has_scene_event(&run.applied).is_some());
    let second = r.run("scene.save_current");
    assert_eq!(second.toast.unwrap().text, "已存为「场景 2」");
    // 撤销最近一次（第二个）
    // 第一个回执已被第二次覆盖：不是最近一次 → 过期
    let e = r.state.quick_undo(receipt.op_id).unwrap_err();
    assert_eq!(
        e.detail.as_deref(),
        Some("undo_expired"),
        "只有最近一次可撤销"
    );
    let last = r
        .state
        .services()
        .quick
        .with_undo(|l, n| l.live(n))
        .unwrap()
        .0;
    let (u, _) = r.state.quick_undo(last.op_id).unwrap();
    assert!(u.restored.contains(&"scenes".to_string()));
    assert_eq!(sc::user_scenes(&r.cfg()).len(), 1);
    assert_eq!(
        r.cfg().get_str("last_scene"),
        sc::user_scenes(&r.cfg()).first().map(|s| s.id.as_str())
    );
}

#[test]
fn quick_run_scene_commands_limit_rename_delete_and_restore() {
    let r = rig();
    for _ in 0..12 {
        r.run("scene.save_current");
    }
    let full = r.run("scene.save_current");
    assert!(!full.ok, "满 12 个：白话 + 出路");
    assert!(full.toast.unwrap().text.contains("12"));
    let list = r.state.scene_list();
    assert_eq!(list.user.len(), 12);
    assert_eq!(list.builtin.len(), 4);
    let id = list.user[3].id.clone();
    let (s, _) = r
        .state
        .scene_update(&crate::quick::SceneUpdateArgs {
            id: id.clone(),
            name: Some("改名了".into()),
            pinned: Some(true),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(s.name, "改名了");
    assert_eq!(r.state.scene_list().user[0].id, id, "置顶在前");
    // 重名被拒
    let dup = r.state.scene_update(&crate::quick::SceneUpdateArgs {
        id: list.user[5].id.clone(),
        name: Some("改名了".into()),
        ..Default::default()
    });
    assert_eq!(dup.unwrap_err().detail.as_deref(), Some("scene_name_taken"));
    // 内置只读
    let ro = r.state.scene_delete("builtin.fast");
    assert_eq!(
        ro.unwrap_err().detail.as_deref(),
        Some("scene_builtin_readonly")
    );
    // 删除 + 撤销
    let (receipt, a) = r.state.scene_delete(&id).unwrap();
    assert_eq!(receipt.kind, ReceiptKind::SceneDelete);
    assert!(has_scene_event(&a).is_some());
    assert_eq!(r.state.scene_list().user.len(), 11);
    let (u, _) = r.state.quick_undo(receipt.op_id).unwrap();
    assert!(u.ok);
    assert_eq!(r.state.scene_list().user.len(), 12);
}

#[test]
fn quick_run_scene_update_hotkey_conflict_is_rejected_and_keeps_config() {
    let r = rig();
    let (a, _) = r.state.scene_save(&Default::default()).unwrap();
    let before = r.cfg();
    // 撞 hotkeys.hold（⌃⌥Return）
    let e = r
        .state
        .scene_update(&crate::quick::SceneUpdateArgs {
            id: a.id.clone(),
            hotkey: Some("Ctrl+Alt+Return".into()),
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::HotkeyConflict);
    assert_eq!(
        e.detail.as_deref(),
        Some(format!("hotkey:scene_{}:app", a.id).as_str()),
        "detail 带原因（T-0051）"
    );
    assert_eq!(r.cfg(), before);
    // 仅 Option 的组合（macOS 15 起无法注册）：拒绝并带 option_only
    let e = r
        .state
        .scene_update(&crate::quick::SceneUpdateArgs {
            id: a.id.clone(),
            hotkey: Some("Alt+Shift+K".into()),
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::HotkeyConflict);
    assert_eq!(
        e.detail.as_deref(),
        Some(format!("hotkey:scene_{}:option_only", a.id).as_str())
    );
    assert_eq!(r.cfg(), before);
    // 撞常用语键 ⌃⌥1
    let e = r
        .state
        .scene_update(&crate::quick::SceneUpdateArgs {
            id: a.id.clone(),
            hotkey: Some("Ctrl+Alt+1".into()),
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::HotkeyConflict);
    // 非法键位（没有修饰键）
    assert!(r
        .state
        .scene_update(&crate::quick::SceneUpdateArgs {
            id: a.id.clone(),
            hotkey: Some("K".into()),
            ..Default::default()
        })
        .is_err());
    // 合法且不冲突：保存
    let (s, _) = r
        .state
        .scene_update(&crate::quick::SceneUpdateArgs {
            id: a.id.clone(),
            hotkey: Some("Ctrl+Alt+K".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(s.hotkey.as_deref(), Some("Ctrl+Alt+K"));
    // 清除
    let (s, _) = r
        .state
        .scene_update(&crate::quick::SceneUpdateArgs {
            id: a.id,
            hotkey: Some(String::new()),
            ..Default::default()
        })
        .unwrap();
    assert!(s.hotkey.is_none());
}

#[test]
fn quick_hotkeys_check_covers_scene_next_cancel_and_scene_keys() {
    let c = |f: fn(&mut Value)| {
        let mut v = Config::default().as_value().clone();
        f(&mut v);
        Config::from_value(v).unwrap()
    };
    assert!(crate::meeting_ux::check_hotkey_config(&Config::default()).is_empty());
    // scene_next 与 cancel 撞键
    let i = crate::meeting_ux::check_hotkey_config(&c(|v| {
        v["hotkeys"]["cancel"] = json!("Ctrl+Alt+G")
    }));
    assert!(i.iter().any(|x| x.key == "scene_next") && i.iter().any(|x| x.key == "cancel"));
    // 两个场景同热键
    let i = crate::meeting_ux::check_hotkey_config(&c(|v| {
        v["scenes"] = json!([
            {"id": "a", "name": "a", "hotkey": "Ctrl+Alt+K", "values": {}},
            {"id": "b", "name": "b", "hotkey": "Ctrl+Alt+K", "values": {}}]);
    }));
    assert!(i.iter().any(|x| x.key == "scene_a") && i.iter().any(|x| x.key == "scene_b"));
    // 场景热键撞 scene_next
    let i = crate::meeting_ux::check_hotkey_config(&c(|v| {
        v["scenes"] = json!([{"id": "a", "name": "a", "hotkey": "Ctrl+Alt+G", "values": {}}]);
    }));
    assert!(i.iter().any(|x| x.key == "scene_a"));
    // ⌃⌥Digit1 与常用语键 ⌃⌥1 是同一个键，必须被发现
    let i = crate::meeting_ux::check_hotkey_config(&c(|v| {
        v["scenes"] = json!([{"id": "a", "name": "a", "hotkey": "Ctrl+Alt+Digit1", "values": {}}]);
    }));
    assert!(
        i.iter().any(|x| x.key == "scene_a"),
        "Digit1 与 1 应视为同一键：{i:?}"
    );
}

#[test]
fn quick_run_scene_next_cycles_user_then_builtin() {
    let r = rig();
    let (a, _) = r
        .state
        .scene_save(&crate::quick::SceneSaveArgs {
            name: Some("甲".into()),
            ..Default::default()
        })
        .unwrap();
    // 当前场景 = 刚存的甲 → 下一个 = 第一个内置
    let run = r.state.scene_next().unwrap();
    assert!(run.result.ok);
    assert_eq!(r.cfg().get_str("last_scene"), Some("builtin.subtitle_only"));
    for want in [
        "builtin.listen_voice",
        "builtin.careful",
        "builtin.fast",
        a.id.as_str(),
    ] {
        r.state.scene_next().unwrap();
        assert_eq!(r.cfg().get_str("last_scene"), Some(want));
    }
}

#[test]
fn quick_run_lang_swap_in_session_writes_both_langs_and_labels_the_context_reset() {
    // 只验“互换写了两个键 + 回执文案提到上下文已清空”；
    // “旁听 actor 真的清了翻译上下文”的断言在 listen/tests/chain.rs `lang_pair_change_clears_translation_context_…`。
    let r = rig();
    r.run("cmd.session.start");
    let (receipt, a) = r.state.lang_swap().unwrap();
    assert!(a.tray.session_active);
    assert!(receipt.label.contains("翻译上下文"));
    assert_eq!(
        (r.cfg().get_str("lang.peer"), r.cfg().get_str("lang.mine")),
        (Some("zh"), Some("en"))
    );
}

#[test]
fn quick_run_scene_next_concurrent_presses_never_lose_a_step() {
    // 回归：读 last_scene 与写回在同一把配置锁内，快速连按/并发都按顺序前进，不会两次读到同一个当前场景。
    let r = rig();
    let n = sc::cycle_order(&r.cfg()).len();
    assert_eq!(n, 4);
    std::thread::scope(|s| {
        for _ in 0..3 {
            s.spawn(|| {
                r.state.scene_next().unwrap();
            });
        }
    });
    // 起点无当前场景：第 1 步=索引0，之后每步 +1，3 步后停在索引 2
    assert_eq!(r.cfg().get_str("last_scene"), Some("builtin.careful"));
}

#[test]
fn quick_run_scene_next_walks_all_user_scenes_then_builtin_even_though_apply_touches_mru() {
    let r = rig();
    let mut ids = Vec::new();
    for n in ["甲", "乙", "丙"] {
        let (s, _) = r
            .state
            .scene_save(&crate::quick::SceneSaveArgs {
                name: Some(n.into()),
                ..Default::default()
            })
            .unwrap();
        ids.push(s.id);
    }
    r.patch(json!({"last_scene": null}));
    let mut seen = Vec::new();
    for _ in 0..8 {
        r.state.scene_next().unwrap();
        seen.push(r.cfg().get_str("last_scene").unwrap().to_string());
    }
    assert_eq!(seen[..3], ids[..]);
    assert!(seen[3..7].iter().all(|i| i.starts_with("builtin.")));
    assert_eq!(seen[7], ids[0]);
}
