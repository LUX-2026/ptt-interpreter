use super::*;

#[test]
fn scene_undo_restores_only_latest_within_ttl() {
    let cfg = Config::default();
    let sc =
        sample_scene(json!({"lang": {"peer": "zh", "mine": "en"}, "subtitle": {"font_size": 30}}));
    let a = apply_scene(&cfg, &sc, &NO_PACKS).unwrap();
    let mut log = UndoLog::new();
    let r1 = log.record(
        OpKind::SceneApply,
        "已切到「线上大会」".into(),
        1_000,
        a.edits.clone(),
        None,
    );
    assert_eq!((r1.op_id, r1.expires_ms), (1, 10_000));
    assert_eq!(r1.kind.as_str(), "scene_apply");
    // 不是最近一次 → 过期
    let b = lang_swap(&a.config).unwrap();
    let r2 = log.record(OpKind::LangSwap, "语言已互换".into(), 2_000, b.1, None);
    assert_eq!(
        log.undo(&b.0, r1.op_id, 3_000).unwrap_err(),
        UndoError::Expired
    );
    // 最近一次可撤销
    let u = log.undo(&b.0, r2.op_id, 3_000).unwrap();
    assert!(u.conflicts.is_empty());
    assert_eq!(u.config.get_str("lang.peer"), Some("zh"));
    // 撤销后不能重复撤销
    assert_eq!(
        log.undo(&u.config, r2.op_id, 3_100).unwrap_err(),
        UndoError::Expired
    );
    // 回执有剩余时间，过期后消失
    let r3 = log.record(OpKind::Toggle, "x".into(), 5_000, vec![], None);
    let (live, left) = log.live(6_000).unwrap();
    assert_eq!((live.op_id, left), (r3.op_id, 9_000));
    assert!(log.live(15_000).is_none());
    assert_eq!(
        log.undo(&cfg, r3.op_id, 15_000).unwrap_err(),
        UndoError::Expired
    );
}

#[test]
fn scene_undo_does_not_overwrite_keys_changed_afterwards() {
    // 显式开旁听：默认配置（listen.enabled=false）不匹配任何预设，会被重判为 custom。
    let cfg = cfg_with(|v| v["listen"]["enabled"] = json!(true));
    let sc = sample_scene(
        json!({"lang": {"peer": "zh", "mine": "en"}, "subtitle": {"font_size": 30, "show": "trans"}}),
    );
    let a = apply_scene(&cfg, &sc, &NO_PACKS).unwrap();
    let mut log = UndoLog::new();
    let r = log.record(OpKind::SceneApply, "x".into(), 0, a.edits, None);
    // 用户随后把字号改成 36
    let (later, _) = set_leaf(&a.config, "subtitle.font_size", json!(36)).unwrap();
    let u = log.undo(&later, r.op_id, 1_000).unwrap();
    assert_eq!(
        u.config.get_i64("subtitle.font_size"),
        Some(36),
        "被后改的键不覆盖"
    );
    assert!(u.conflicts.contains(&"subtitle.font_size".to_string()));
    assert_eq!(u.config.get_str("lang.peer"), Some("en"));
    assert_eq!(u.config.get_str("subtitle.show"), Some("both"));
    assert!(u.restored.contains(&"lang.peer".to_string()));
    // 撤销后 preset 已重判（回到匹配的 careful）
    assert_eq!(u.config.get_str("preset"), Some("careful"));
}

#[test]
fn scene_undo_delete_restores_scene_or_reports_conflict() {
    let (cfg, a) = save(&Config::default(), &SaveReq::default(), 1).unwrap();
    let (after, d) = delete(&cfg, &a.id).unwrap();
    let mut log = UndoLog::new();
    let r = log.record(
        OpKind::SceneDelete,
        "已删除".into(),
        0,
        vec![],
        Some(d.clone()),
    );
    let u = log.undo(&after, r.op_id, 500).unwrap();
    assert!(u.restored.contains(&"scenes".to_string()) && u.conflicts.is_empty());
    assert_eq!(user_scenes(&u.config).len(), 1);
    // 又存了同名场景 → 冲突
    let (taken, _) = save(
        &after,
        &SaveReq {
            name: Some(a.name.clone()),
            ..Default::default()
        },
        5,
    )
    .unwrap();
    let r = log.record(OpKind::SceneDelete, "已删除".into(), 0, vec![], Some(d));
    let u = log.undo(&taken, r.op_id, 500).unwrap();
    assert_eq!(u.conflicts, vec!["scenes".to_string()]);
}

#[test]
fn scene_undo_save_removes_new_scene_and_restores_last_scene() {
    let base = apply_scene(&Config::default(), &builtin_scenes()[0], &NO_PACKS)
        .unwrap()
        .config; // last_scene = builtin.subtitle_only
    let (saved_cfg, saved) = save(&base, &SaveReq::default(), 10).unwrap();
    let last_edit = KeyEdit {
        key: "last_scene".into(),
        before: json!("builtin.subtitle_only"),
        after: json!(saved.id),
    };
    let mut log = UndoLog::new();
    let r = log.record_save(
        "已存为「场景 1」".into(),
        0,
        vec![last_edit.clone()],
        saved.id.clone(),
    );
    assert_eq!(r.kind, OpKind::SceneSave);
    assert_eq!(r.kind.as_str(), "scene_save");
    let u = log.undo(&saved_cfg, r.op_id, 100).unwrap();
    assert!(user_scenes(&u.config).is_empty());
    assert_eq!(
        u.config.get_str("last_scene"),
        Some("builtin.subtitle_only")
    );
    assert!(u.conflicts.is_empty());
    // 场景已被用户删掉 → 冲突而不是报错
    let (gone, _) = delete(&saved_cfg, &saved.id).unwrap();
    let r = log.record_save("x".into(), 0, vec![last_edit], saved.id);
    let u = log.undo(&gone, r.op_id, 100).unwrap();
    assert!(u.conflicts.contains(&"scenes".to_string()));
}

// ───────────── 排序 / 循环 / MRU ─────────────

#[test]
fn scene_ordering_pinned_then_recent_and_cycle_user_before_builtin() {
    let mut cfg = Config::default();
    let mut ids = Vec::new();
    for (i, n) in ["甲", "乙", "丙"].iter().enumerate() {
        let (c, s) = save(
            &cfg,
            &SaveReq {
                name: Some((*n).into()),
                ..Default::default()
            },
            i64::try_from(i).unwrap(),
        )
        .unwrap();
        cfg = c;
        ids.push(s.id);
    }
    let (cfg2, _) = update(
        &cfg,
        &ids[2],
        &UpdateReq {
            pinned: Some(true),
            ..Default::default()
        },
    )
    .unwrap();
    let mut mru = Mru::new();
    mru.touch(&format!("scene.{}", ids[1]), 100);
    let names: Vec<String> = order_user_scenes(user_scenes(&cfg2), &mru)
        .into_iter()
        .map(|s| s.name)
        .collect();
    assert_eq!(names, vec!["丙", "乙", "甲"], "置顶 → 最近使用 → 原顺序");
    // 循环：用户场景在前，内置在后；末尾回到开头
    // 循环顺序是稳定的：置顶 → 存储顺序（不含最近使用），用户场景在前，内置在后；末尾回到开头
    let order: Vec<String> = cycle_order(&cfg2).into_iter().map(|s| s.id).collect();
    assert_eq!(order.len(), 7);
    assert_eq!(order[..3], [ids[2].clone(), ids[0].clone(), ids[1].clone()]);
    assert!(order[3..].iter().all(|i| i.starts_with(BUILTIN_PREFIX)));
    let at = |id: &str| {
        cfg_with(|v| {
            *v = cfg2.as_value().clone();
            v["last_scene"] = json!(id);
        })
    };
    assert_eq!(next_scene(&at(&order[0])).unwrap().id, order[1]);
    assert_eq!(next_scene(&at(&order[6])).unwrap().id, order[0], "循环");
    assert_eq!(next_scene(&at("ghost")).unwrap().id, order[0]);
    assert_eq!(
        next_scene(&Config::default()).unwrap().id,
        "builtin.subtitle_only"
    );
}

#[test]
fn scene_next_walks_every_scene_even_when_each_apply_touches_mru() {
    // 回归：循环顺序若含“最近使用”，套用后 touch 提到最前，会只在最近两个场景间来回。
    let mut cfg = Config::default();
    let mut user_ids = Vec::new();
    for (i, n) in ["甲", "乙", "丙"].iter().enumerate() {
        let (c, s) = save(
            &cfg,
            &SaveReq {
                name: Some((*n).into()),
                ..Default::default()
            },
            i64::try_from(i).unwrap(),
        )
        .unwrap();
        cfg = c;
        user_ids.push(s.id);
    }
    // 把 last_scene 清掉，从头走
    let mut v = cfg.as_value().clone();
    v["last_scene"] = Value::Null;
    cfg = Config::from_value(v).unwrap();
    let mut mru = Mru::new();
    let mut visited = Vec::new();
    for step in 0..16u64 {
        let next = next_scene(&cfg).unwrap();
        visited.push(next.id.clone());
        let applied = apply_scene(&cfg, &next, &NO_PACKS).unwrap();
        cfg = applied.config;
        mru.touch(&format!("scene.{}", next.id), 1000 + step); // 套用后 touch
    }
    // 走完一圈：先 3 个用户场景（存储顺序），再 4 个内置，再回到第一个
    assert_eq!(visited[..3], user_ids[..]);
    assert!(visited[3..7].iter().all(|i| i.starts_with(BUILTIN_PREFIX)));
    assert_eq!(visited[7], user_ids[0], "走完一圈回到开头");
    assert_eq!(visited[8], user_ids[1]);
    assert_eq!(visited[9], user_ids[2], "第二圈同序");
}

#[test]
fn scene_skip_cloud_primary_even_when_mode_is_local() {
    // 回归：{mode:"local", primary:"deepseek"} 不得绕过 never_cloud_fallback。
    let cfg = cfg_with(|v| {
        v["llm"]["never_cloud_fallback"] = json!(true);
        v["llm"]["backends"]["local1"] = json!({"kind": "ollama", "base_url": "http://127.0.0.1:11434", "model": "m", "api_key": ""});
        v["llm"]["tasks"]["translate"]["mode"] = json!("local");
        v["llm"]["tasks"]["translate"]["primary"] = json!("local1");
    });
    let bypass = json!({"llm": {"tasks": {"translate": {"mode": "local", "primary": "deepseek"}}},
        "subtitle": {"font_size": 26}});
    let p = plan_apply(&cfg, &bypass, &NO_PACKS);
    assert!(
        p.skipped
            .iter()
            .any(|s| s.reason == SkipReason::BlockedByPrivacy),
        "{:?}",
        p.skipped
    );
    assert!(p.edits.iter().all(|e| !e.key.starts_with("llm.")));
}

#[test]
fn scene_needs_ack_not_recorded_when_scene_does_not_carry_the_key() {
    // 当前配置已是 live + 不确认（历史状态），场景只改字幕：不应凭空报 speak.trigger 被跳过。
    let cur = cfg_with(|v| {
        v["speak"]["trigger"] = json!("live");
        v["speak"]["confirm"] = json!(false);
    });
    let p = plan_apply(&cur, &json!({"subtitle": {"font_size": 26}}), &NO_PACKS);
    assert!(p.skipped.is_empty(), "{:?}", p.skipped);
    assert_eq!(p.edits.len(), 1);
}

#[test]
fn scene_reserved_ids_are_rejected_by_schema_and_never_generated() {
    for bad in ["next", "save_current"] {
        let sc = json!({"id": bad, "name": "x", "values": {}});
        assert!(
            Config::from_value({
                let mut v = Config::default().as_value().clone();
                v["scenes"] = json!([sc]);
                v
            })
            .is_err(),
            "{bad} 应被拒绝"
        );
        assert!(is_reserved_id(bad));
    }
    assert!(!is_reserved_id("s1a2b"));
    // 生成永远不会撞保留字（即使已有场景占满常规候选也一样）
    let (_, s) = save(&Config::default(), &SaveReq::default(), 1).unwrap();
    assert!(!is_reserved_id(&s.id));
}

#[test]
fn scene_mru_from_state_dedups_non_adjacent_duplicates() {
    let state = json!({"quick_mru": [
        {"id": "scene.a", "last_used_ms": 10, "count": 1},
        {"id": "scene.b", "last_used_ms": 20, "count": 1},
        {"id": "scene.a", "last_used_ms": 30, "count": 2},
    ]});
    let m = Mru::from_state(&state);
    let ids: Vec<&str> = m.entries().iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, vec!["scene.a", "scene.b"], "保留最近的一条");
    assert_eq!(m.last_used("scene.a"), Some(30));
}

#[test]
fn scene_mru_touch_orders_dedups_caps_and_roundtrips_state_json() {
    let mut m = Mru::new();
    m.touch("scene.a", 10);
    m.touch("scene.b", 20);
    m.touch("scene.a", 30);
    assert_eq!(m.entries()[0].id, "scene.a");
    assert_eq!(m.entries()[0].count, 2);
    assert_eq!(m.last_used("scene.b"), Some(20));
    for i in 0..40u64 {
        m.touch(&format!("phrase.{i}"), 100 + i);
    }
    assert_eq!(m.entries().len(), MRU_MAX);
    assert_eq!(m.entries()[0].id, "phrase.39");
    // state.json 往返：其它键原样保留；坏项被忽略
    let mut state = json!({"state_version": 1, "tier": "B", "quick_mru": [{"id": "x"}, "junk"]});
    assert!(Mru::from_state(&state).entries().is_empty());
    m.write_into(&mut state);
    assert_eq!(state["tier"], json!("B"));
    assert_eq!(Mru::from_state(&state), m);
    let mut not_obj = json!([1]);
    m.write_into(&mut not_obj);
    assert!(not_obj.get("quick_mru").is_some());
}

#[test]
fn scene_mru_tracks_only_scene_and_phrase_ids() {
    assert!(
        mru_tracked("scene.s1") && mru_tracked("scene.builtin.fast") && mru_tracked("phrase.p1")
    );
    assert!(!mru_tracked("scene.save_current"));
    assert!(!mru_tracked("cmd.session.start") && !mru_tracked("font.inc"));
}

#[test]
fn scene_config_value_roundtrip_through_schema() {
    let sc = Scene {
        id: "abc".into(),
        name: "访谈".into(),
        builtin: false,
        pinned: true,
        hotkey: Some("Ctrl+Alt+Digit1".into()),
        created_at: Some(1_700_000_000_000),
        values: json!({"lang": {"peer": "ja"}, "llm": {"tasks": {"translate": {"fallback": null}}}}),
    };
    let cfg = cfg_with(|v| v["scenes"] = json!([sc.to_config_value()]));
    assert_eq!(user_scenes(&cfg), vec![sc]);
}
