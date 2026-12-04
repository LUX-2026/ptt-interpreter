use super::*;

// ───────────── 套用与跳过规则 ─────────────

#[test]
fn scene_apply_changes_only_listed_keys_and_sets_last_scene_and_preset() {
    let cfg = Config::default();
    let sc = sample_scene(
        json!({"lang": {"peer": "zh", "mine": "en"}, "listen": {"voice": true},
        "subtitle": {"font_size": 24}}),
    );
    let a = apply_scene(&cfg, &sc, &NO_PACKS).unwrap();
    assert_eq!(a.config.get_str("lang.peer"), Some("zh"));
    assert_eq!(a.config.get_str("lang.mine"), Some("en"));
    assert_eq!(a.config.get_i64("subtitle.font_size"), Some(24));
    assert_eq!(a.config.get_str("last_scene"), Some("s1"));
    assert!(a.lang_changed);
    let keys: Vec<&str> = a.changes.iter().map(|c| c.key.as_str()).collect();
    assert_eq!(
        keys,
        vec![
            "lang.peer",
            "lang.mine",
            "listen.voice",
            "subtitle.font_size"
        ]
    );
    // preset 重判：careful + listen.voice=true 不再匹配任何预设
    assert_eq!(a.config.get_str("preset"), Some("custom"));
    // 撤销用的改动含附带键
    let ek: Vec<&str> = a.edits.iter().map(|c| c.key.as_str()).collect();
    assert!(ek.contains(&"last_scene") && ek.contains(&"preset"));
    // 其它键不动
    let mut expect = cfg.as_value().clone();
    for e in &a.edits {
        set_path(&mut expect, &e.key, e.after.clone());
    }
    assert_eq!(a.config.as_value(), &expect);
}

#[test]
fn scene_builtin_apply_equals_apply_preset() {
    let cur = cfg_with(|v| {
        v["subtitle"]["font_size"] = json!(30);
        v["hotkeys"]["hold"] = json!("Ctrl+Alt+H");
    });
    for b in builtin_scenes() {
        let id = PresetId::parse(b.id.strip_prefix(BUILTIN_PREFIX).unwrap()).unwrap();
        let via_scene = apply_scene(&cur, &b, &NO_PACKS).unwrap();
        let via_preset = apply_preset(&cur, id).unwrap();
        let mut a = via_scene.config.as_value().clone();
        a["last_scene"] = cur.as_value()["last_scene"].clone();
        assert_eq!(&a, via_preset.config.as_value(), "{}", b.id);
        assert_eq!(via_scene.config.get_str("last_scene"), Some(b.id.as_str()));
        assert_eq!(via_scene.config.get_str("preset"), Some(id.as_str()));
        let keys_s: Vec<&str> = via_scene.changes.iter().map(|c| c.key.as_str()).collect();
        let keys_p: Vec<&str> = via_preset.changes.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(keys_s, keys_p, "{}", b.id);
    }
    assert_eq!(builtin_scenes().len(), 4);
    assert!(builtin_scenes().iter().all(|s| s.builtin));
}

#[test]
fn scene_skip_backend_missing_and_keep_other_keys() {
    let cfg = Config::default();
    let sc = sample_scene(json!({"llm": {"tasks": {"translate": {
        "mode": "primary_fallback", "primary": "ghost", "fallback": "deepseek"}}},
        "subtitle": {"font_size": 22}}));
    let p = plan_apply(&cfg, &sc.values, &NO_PACKS);
    assert_eq!(
        p.skipped,
        vec![Skipped {
            key: "llm.tasks.translate.primary".into(),
            reason: SkipReason::BackendMissing
        }]
    );
    let keys: Vec<&str> = p.edits.iter().map(|e| e.key.as_str()).collect();
    assert!(keys.contains(&"subtitle.font_size") && keys.contains(&"llm.tasks.translate.mode"));
    assert!(!keys.contains(&"llm.tasks.translate.primary"));
}

#[test]
fn scene_voice_group_applies_fixed_voice_and_speed() {
    // v5（R7）取消克隆：场景的声音组只剩固定音色与语速，不再有声音包闸门。
    let cfg = Config::default();
    let vals = json!({"voice": {"fixed_voice": "alloy", "speed": 1.2}});
    let p = plan_apply(&cfg, &vals, &NO_PACKS);
    assert!(p.skipped.is_empty());
    assert!(p.edits.iter().any(|e| e.key == "voice.fixed_voice"));
    assert!(p.edits.iter().any(|e| e.key == "voice.speed"));
}

#[test]
fn scene_skip_cloud_route_when_never_cloud_fallback() {
    let cfg = cfg_with(|v| {
        v["llm"]["never_cloud_fallback"] = json!(true);
        v["llm"]["backends"]["local1"] = json!({"kind": "ollama", "base_url": "http://127.0.0.1:11434", "model": "m", "api_key": ""});
        v["llm"]["tasks"]["translate"]["mode"] = json!("local");
        v["llm"]["tasks"]["translate"]["primary"] = json!("local1");
    });
    // 指向云后端：整组 AI 路由键都不套
    let cloud = json!({"llm": {"tasks": {"translate": {"mode": "cloud", "primary": "deepseek"}}},
        "subtitle": {"font_size": 26}});
    let p = plan_apply(&cfg, &cloud, &NO_PACKS);
    let blocked: Vec<&str> = p
        .skipped
        .iter()
        .filter(|s| s.reason == SkipReason::BlockedByPrivacy)
        .map(|s| s.key.as_str())
        .collect();
    assert_eq!(
        blocked,
        vec!["llm.tasks.translate.mode", "llm.tasks.translate.primary"]
    );
    assert_eq!(p.edits.len(), 1, "只剩字幕字号：{:?}", p.edits);
    // 仍指向本地后端：允许
    let local = json!({"llm": {"tasks": {"translate": {"mode": "local", "primary": "local1"}}}});
    assert!(plan_apply(&cfg, &local, &NO_PACKS).skipped.is_empty());
    // 主备里带云后端同样拒绝
    let pf = json!({"llm": {"tasks": {"translate": {"mode": "primary_fallback", "primary": "local1", "fallback": "deepseek"}}}});
    assert!(plan_apply(&cfg, &pf, &NO_PACKS)
        .skipped
        .iter()
        .all(|s| s.reason == SkipReason::BlockedByPrivacy));
    // 开关关闭时云路由照套
    let off = Config::default();
    assert!(plan_apply(&off, &cloud, &NO_PACKS).skipped.is_empty());
}

#[test]
fn scene_skip_live_without_confirm_unless_acked() {
    let cfg = Config::default();
    let vals = json!({"speak": {"trigger": "live", "confirm": false}});
    let p = plan_apply(&cfg, &vals, &NO_PACKS);
    assert_eq!(
        p.skipped,
        vec![Skipped {
            key: "speak.confirm".into(),
            reason: SkipReason::NeedsAck
        }]
    );
    let keys: Vec<&str> = p.edits.iter().map(|e| e.key.as_str()).collect();
    assert_eq!(keys, vec!["speak.trigger"], "保留确认，只切触发方式");
    // 场景只含 live、当前 confirm 已是 false：跳过 trigger
    let cur = cfg_with(|v| v["speak"]["confirm"] = json!(false));
    let p = plan_apply(&cur, &json!({"speak": {"trigger": "live"}}), &NO_PACKS);
    assert_eq!(p.skipped[0].key, "speak.trigger");
    assert!(p.edits.is_empty());
    // 已做过二次确认则放行
    let acked = cfg_with(|v| v["speak"]["live_auto_ack"] = json!(true));
    assert!(plan_apply(&acked, &vals, &NO_PACKS).skipped.is_empty());
}

#[test]
fn scene_skip_unsupported_language() {
    let cfg = Config::default();
    let p = plan_apply(
        &cfg,
        &json!({"lang": {"peer": "xx-nope", "mine": "zh"}}),
        &NO_PACKS,
    );
    assert_eq!(p.skipped.len(), 1);
    assert_eq!(p.skipped[0].key, "lang.peer");
    assert_eq!(p.skipped[0].reason, SkipReason::LangUnsupported);
    assert!(!p.lang_changed);
    let ok = plan_apply(&cfg, &json!({"lang": {"peer": "zh"}}), &NO_PACKS);
    assert!(ok.skipped.is_empty() && ok.lang_changed);
}

#[test]
fn scene_dry_run_plan_does_not_touch_config_and_reports_same_as_apply() {
    let cfg = Config::default();
    let sc = sample_scene(json!({"subtitle": {"font_size": 30, "show": "trans"}}));
    let before = cfg.clone();
    let p = plan_apply(&cfg, &sc.values, &NO_PACKS);
    assert_eq!(cfg, before);
    let a = apply_scene(&cfg, &sc, &NO_PACKS).unwrap();
    assert_eq!(p.edits, a.changes);
    assert_eq!(p.skipped, a.skipped);
}

// ───────────── 当前场景 / 已改动 ─────────────

#[test]
fn scene_state_current_and_dirty_follow_config() {
    let cfg = Config::default();
    assert_eq!(
        state(&cfg, &NO_PACKS),
        SceneState {
            current_id: None,
            dirty: false
        }
    );
    let (cfg, saved) = save(&cfg, &SaveReq::default(), 1000).unwrap();
    assert_eq!(cfg.get_str("last_scene"), Some(saved.id.as_str()));
    assert_eq!(
        state(&cfg, &NO_PACKS),
        SceneState {
            current_id: Some(saved.id.clone()),
            dirty: false
        }
    );
    // 改一个白名单键 → 已改动；改回 → 不再已改动
    let (cfg2, _) = set_leaf(&cfg, "subtitle.font_size", json!(33)).unwrap();
    assert!(state(&cfg2, &NO_PACKS).dirty);
    let (cfg3, _) = set_leaf(&cfg2, "subtitle.font_size", json!(20)).unwrap();
    assert!(!state(&cfg3, &NO_PACKS).dirty);
    // 改非白名单键（热键）不算改动
    let cfg4 = cfg_with(|v| {
        *v = cfg.as_value().clone();
        v["hotkeys"]["hold"] = json!("Ctrl+Alt+H");
    });
    assert!(!state(&cfg4, &NO_PACKS).dirty);
    // last_scene 指向不存在的场景 → 没有当前场景
    let ghost = cfg_with(|v| v["last_scene"] = json!("gone"));
    assert_eq!(state(&ghost, &NO_PACKS).current_id, None);
    // 内置预设也能成为当前场景
    let b = apply_scene(&Config::default(), &builtin_scenes()[1], &NO_PACKS).unwrap();
    assert_eq!(
        state(&b.config, &NO_PACKS).current_id.as_deref(),
        Some("builtin.listen_voice")
    );
}

// ───────────── 保存 / 更新 / 删除 ─────────────
