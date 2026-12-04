use super::*;

#[test]
fn scene_save_auto_names_smallest_free_and_limits_to_twelve() {
    let mut cfg = Config::default();
    for i in 1..=12u64 {
        let (c, s) = save(&cfg, &SaveReq::default(), i64::try_from(i).unwrap()).unwrap();
        assert_eq!(s.name, format!("场景 {i}"));
        cfg = c;
    }
    assert_eq!(
        save(&cfg, &SaveReq::default(), 99).unwrap_err(),
        SceneError::Limit
    );
    // 删掉“场景 3”后，下一个自动名补上最小空位
    let id3 = user_scenes(&cfg)[2].id.clone();
    let (cfg, _) = delete(&cfg, &id3).unwrap();
    let (_, s) = save(&cfg, &SaveReq::default(), 100).unwrap();
    assert_eq!(s.name, "场景 3");
}

#[test]
fn scene_save_name_rules() {
    let cfg = Config::default();
    let named = |n: &str| SaveReq {
        name: Some(n.into()),
        ..Default::default()
    };
    assert_eq!(
        save(&cfg, &named("  "), 1).unwrap_err(),
        SceneError::NameInvalid
    );
    assert_eq!(
        save(&cfg, &named(&"长".repeat(21)), 1).unwrap_err(),
        SceneError::NameInvalid
    );
    assert!(save(&cfg, &named(&"长".repeat(20)), 1).is_ok());
    let (cfg, _) = save(&cfg, &named("Online Meeting"), 1).unwrap();
    // 忽略大小写不可重名；内置场景名也占用
    assert_eq!(
        save(&cfg, &named("online meeting"), 2).unwrap_err(),
        SceneError::NameTaken
    );
    assert_eq!(
        save(&cfg, &named("稳妥发言"), 2).unwrap_err(),
        SceneError::NameTaken
    );
}

#[test]
fn scene_save_groups_subset_and_no_groups_rejected() {
    let cfg = Config::default();
    let req = SaveReq {
        groups: Some(vec![Group::Lang, Group::Subtitle]),
        ..Default::default()
    };
    let (_, s) = save(&cfg, &req, 5).unwrap();
    assert!(s.values.get("lang").is_some() && s.values.get("subtitle").is_some());
    assert!(s.values.get("speak").is_none() && s.values.get("llm").is_none());
    let none = SaveReq {
        groups: Some(vec![]),
        ..Default::default()
    };
    assert_eq!(save(&cfg, &none, 5).unwrap_err(), SceneError::NoGroups);
}

#[test]
fn scene_save_refuses_to_capture_live_without_confirm() {
    let cfg = cfg_with(|v| {
        v["speak"]["trigger"] = json!("live");
        v["speak"]["confirm"] = json!(false);
    });
    assert_eq!(
        save(&cfg, &SaveReq::default(), 1).unwrap_err(),
        SceneError::LiveUnconfirmed
    );
    // 不含“听与说”分组时可存
    let req = SaveReq {
        groups: Some(vec![Group::Lang]),
        ..Default::default()
    };
    assert!(save(&cfg, &req, 1).is_ok());
    // 已二次确认则可存
    let acked = cfg_with(|v| {
        v["speak"]["trigger"] = json!("live");
        v["speak"]["confirm"] = json!(false);
        v["speak"]["live_auto_ack"] = json!(true);
    });
    assert!(save(&acked, &SaveReq::default(), 1).is_ok());
}

#[test]
fn scene_save_overwrite_updates_values_in_place_and_keeps_pinned() {
    let (cfg, s) = save(&Config::default(), &SaveReq::default(), 1).unwrap();
    let (cfg, _) = update(
        &cfg,
        &s.id,
        &UpdateReq {
            pinned: Some(true),
            ..Default::default()
        },
    )
    .unwrap();
    let (cfg, _) = set_leaf(&cfg, "subtitle.font_size", json!(40)).unwrap();
    let req = SaveReq {
        overwrite_id: Some(s.id.clone()),
        ..Default::default()
    };
    let (cfg, s2) = save(&cfg, &req, 2).unwrap();
    assert_eq!(s2.id, s.id);
    assert_eq!(s2.name, s.name);
    assert!(s2.pinned);
    assert_eq!(s2.values["subtitle"]["font_size"], json!(40));
    assert_eq!(user_scenes(&cfg).len(), 1);
    // 内置/不存在的不能覆盖
    let b = SaveReq {
        overwrite_id: Some("builtin.fast".into()),
        ..Default::default()
    };
    assert_eq!(save(&cfg, &b, 3).unwrap_err(), SceneError::BuiltinReadonly);
    let n = SaveReq {
        overwrite_id: Some("nope".into()),
        ..Default::default()
    };
    assert_eq!(save(&cfg, &n, 3).unwrap_err(), SceneError::NotFound);
}

#[test]
fn scene_id_matches_schema_pattern_and_is_unique() {
    let mut cfg = Config::default();
    for _ in 0..3 {
        let (c, s) = save(&cfg, &SaveReq::default(), 123_456).unwrap(); // 同一毫秒
        assert!(s.id.len() <= 32 && !s.id.starts_with(BUILTIN_PREFIX));
        assert!(s
            .id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-'));
        cfg = c;
    }
    let ids: Vec<String> = user_scenes(&cfg).into_iter().map(|s| s.id).collect();
    let mut dedup = ids.clone();
    dedup.sort();
    dedup.dedup();
    assert_eq!(ids.len(), dedup.len());
}

#[test]
fn scene_update_rename_pin_hotkey_and_builtin_readonly() {
    let (cfg, a) = save(
        &Config::default(),
        &SaveReq {
            name: Some("甲".into()),
            ..Default::default()
        },
        1,
    )
    .unwrap();
    let (cfg, b) = save(
        &cfg,
        &SaveReq {
            name: Some("乙".into()),
            ..Default::default()
        },
        2,
    )
    .unwrap();
    let req = UpdateReq {
        name: Some("丙".into()),
        pinned: Some(true),
        hotkey: Some("Ctrl+Alt+Digit1".into()),
    };
    let (cfg, s) = update(&cfg, &a.id, &req).unwrap();
    assert_eq!(
        (s.name.as_str(), s.pinned, s.hotkey.as_deref()),
        ("丙", true, Some("Ctrl+Alt+Digit1"))
    );
    assert_eq!(
        update(
            &cfg,
            &b.id,
            &UpdateReq {
                name: Some("丙".into()),
                ..Default::default()
            }
        )
        .unwrap_err(),
        SceneError::NameTaken
    );
    // 改成自己现在的名字不算重名
    assert!(update(
        &cfg,
        &a.id,
        &UpdateReq {
            name: Some("丙".into()),
            ..Default::default()
        }
    )
    .is_ok());
    // 空串清除热键
    let (cfg, s) = update(
        &cfg,
        &a.id,
        &UpdateReq {
            hotkey: Some(String::new()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(s.hotkey, None);
    assert!(find(&cfg, &a.id).unwrap().hotkey.is_none());
    assert_eq!(
        update(&cfg, "builtin.fast", &UpdateReq::default()).unwrap_err(),
        SceneError::BuiltinReadonly
    );
    assert_eq!(
        update(&cfg, "zzz", &UpdateReq::default()).unwrap_err(),
        SceneError::NotFound
    );
}

#[test]
fn scene_delete_clears_last_and_on_start_and_restore_puts_it_back() {
    let (cfg, a) = save(
        &Config::default(),
        &SaveReq {
            name: Some("甲".into()),
            ..Default::default()
        },
        1,
    )
    .unwrap();
    let (cfg, b) = save(
        &cfg,
        &SaveReq {
            name: Some("乙".into()),
            ..Default::default()
        },
        2,
    )
    .unwrap();
    let cfg = cfg_with(|v| {
        *v = cfg.as_value().clone();
        v["scene_on_start"] = json!(a.id);
        v["last_scene"] = json!(a.id);
    });
    let (after, d) = delete(&cfg, &a.id).unwrap();
    assert_eq!(after.get("last_scene"), Some(&Value::Null));
    assert_eq!(after.get_str("scene_on_start"), Some(""));
    assert_eq!((d.index, d.was_last, d.was_on_start), (0, true, true));
    assert_eq!(user_scenes(&after).len(), 1);
    let back = restore_deleted(&after, &d).unwrap();
    assert_eq!(user_scenes(&back)[0].id, a.id, "回到原位置");
    assert_eq!(back.get_str("last_scene"), Some(a.id.as_str()));
    assert_eq!(back.get_str("scene_on_start"), Some(a.id.as_str()));
    // 名字被占用（又存了同名场景）→ 不恢复
    let (taken, _) = save(
        &after,
        &SaveReq {
            name: Some("甲".into()),
            ..Default::default()
        },
        9,
    )
    .unwrap();
    assert!(restore_deleted(&taken, &d).is_none());
    assert_eq!(
        delete(&cfg, "builtin.careful").unwrap_err(),
        SceneError::BuiltinReadonly
    );
    assert!(!delete(&cfg, &b.id).map(|(_, d)| d.was_last).unwrap());
    assert_eq!(delete(&cfg, "ghost").unwrap_err(), SceneError::NotFound);
}

// ───────────── 语言互换 ─────────────

#[test]
fn scene_lang_swap_swaps_and_is_noop_when_equal() {
    // 显式开旁听 + 语言互换；preset 仍匹配 careful，改动只有两个语言键。
    let cfg = cfg_with(|v| v["listen"]["enabled"] = json!(true));
    let (c, edits) = lang_swap(&cfg).unwrap();
    assert_eq!(
        (c.get_str("lang.peer"), c.get_str("lang.mine")),
        (Some("zh"), Some("en"))
    );
    assert_eq!(edits.len(), 2);
    let same = cfg_with(|v| v["lang"]["mine"] = json!("en"));
    let (c, edits) = lang_swap(&same).unwrap();
    assert_eq!(c, same);
    assert!(edits.is_empty());
}

#[test]
fn scene_listen_voice_toggle_target() {
    let c = |on: bool| cfg_with(|v| v["listen"]["voice"] = json!(on));
    assert!(listen_voice_target(&c(false)));
    assert!(!listen_voice_target(&c(true)));
}

// ───────────── 撤销 ─────────────
