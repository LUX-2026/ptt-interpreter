use super::*;

#[test]
fn scene_schema_leaf_matches_config() {
    let s = schema();
    let values = &s["properties"]["scenes"]["items"]["properties"]["values"];
    // 1) 场景 schema 的叶子集合 == 白名单（既不多也不少）
    let mut scene_leaves: Vec<String> = Vec::new();
    fn walk(n: &Value, prefix: &str, out: &mut Vec<String>) {
        match n.get("properties").and_then(Value::as_object) {
            Some(p) => {
                for (k, c) in p {
                    let path = if prefix.is_empty() {
                        k.clone()
                    } else {
                        format!("{prefix}.{k}")
                    };
                    walk(c, &path, out);
                }
            }
            None => out.push(prefix.to_string()),
        }
    }
    walk(values, "", &mut scene_leaves);
    scene_leaves.sort();
    let mut expect: Vec<String> = whitelist().iter().map(|k| (*k).to_string()).collect();
    expect.sort();
    assert_eq!(
        scene_leaves, expect,
        "场景 schema 叶子须与 scene::WHITELIST 一致"
    );
    // 2) 每个叶子：约束与 config 对应键一致，且不带 default
    for key in whitelist() {
        let sc = node(values, key);
        let cf = node(&s, key);
        assert!(sc.get("default").is_none(), "{key}: 场景叶子不得带 default");
        assert_eq!(
            constraints(sc),
            constraints(cf),
            "{key}: 场景叶子约束须与 config 一致"
        );
    }
    // 3) 对象层都禁止额外键（白名单由 schema 强制）
    assert_eq!(values["additionalProperties"], json!(false));
    for g in [
        "lang", "listen", "speak", "voice", "llm", "link", "subtitle",
    ] {
        assert_eq!(
            values["properties"][g]["additionalProperties"],
            json!(false),
            "{g}"
        );
    }
    for sub in ["listen", "speak", "cloud"] {
        assert_eq!(
            values["properties"]["link"]["properties"][sub]["additionalProperties"],
            json!(false),
            "link.{sub}"
        );
    }
}

#[test]
fn scene_whitelist_never_contains_secrets_or_machine_specific_keys() {
    for k in whitelist() {
        for banned in [
            "api_key",
            "backends",
            "budget",
            "never_cloud_fallback",
            "privacy",
            "hotkeys",
            "devices",
            "perf",
            "pos",
        ] {
            assert!(
                !k.split('.').any(|seg| seg == banned),
                "白名单不得含 {banned}：{k}"
            );
        }
    }
    // 即使当前配置里有 Key，截取结果也不含
    let cfg = cfg_with(|v| v["llm"]["backends"]["deepseek"]["api_key"] = json!("sk-SECRET-XYZ"));
    let vals = extract(&cfg, &Group::ALL);
    let text = vals.to_string();
    assert!(!text.contains("sk-SECRET-XYZ") && !text.contains("api_key"));
    assert!(vals.get("hotkeys").is_none() && vals.get("privacy").is_none());
    assert!(vals["subtitle"].get("pos").is_none());
}

#[test]
fn scene_schema_rejects_non_whitelisted_values_via_config_validation() {
    let bad = [
        json!({"hotkeys": {"hold": "Ctrl+Alt+H"}}),
        json!({"llm": {"backends": {}}}),
        json!({"llm": {"never_cloud_fallback": true}}),
        json!({"privacy": {"retention_days": 1}}),
        json!({"subtitle": {"pos": {"x": 1}}}),
        json!({"lang": {"peer": "en", "extra": 1}}),
    ];
    for values in bad {
        let r = Config::from_value(
            json!({"schema_version": crate::config::SCHEMA_VERSION, "scenes": [
            {"id": "s1", "name": "x", "values": values.clone()}]}),
        );
        assert!(r.is_err(), "应被拒绝：{values}");
    }
}

// ───────────── 提取与分组 ─────────────

#[test]
fn scene_extract_groups_take_only_their_keys() {
    let cfg = Config::default();
    let lang = extract(&cfg, &[Group::Lang]);
    assert_eq!(lang, json!({"lang": {"peer": "en", "mine": "zh"}}));
    let all = extract(&cfg, &Group::ALL);
    let got: Vec<String> = leaves(&all).into_iter().map(|(k, _)| k).collect();
    let want: Vec<String> = whitelist().iter().map(|k| (*k).to_string()).collect();
    assert_eq!(got, want, "全选分组=白名单全部键且顺序固定");
    assert_eq!(extract(&cfg, &[]), json!({}));
}

#[test]
fn scene_leaves_drop_unknown_keys_and_keep_null_leaf() {
    let v = json!({"llm": {"tasks": {"translate": {"fallback": null}}}, "hotkeys": {"hold": "x"}});
    let l = leaves(&v);
    assert_eq!(
        l,
        vec![("llm.tasks.translate.fallback".to_string(), Value::Null)]
    );
}

#[test]
fn scene_roundtrip_captures_and_applies_link_scheme_and_provider() {
    let cfg = cfg_with(|v| {
        v["link"]["listen"]["scheme"] = json!("cloud");
        v["link"]["speak"]["scheme"] = json!("local");
        v["link"]["cloud"]["provider"] = json!("doubao");
        v["link"]["cloud"]["consent"]["doubao"] = json!(true);
        v["link"]["cloud"]["doubao"]["api_key"] = json!("db-secret");
    });
    let (saved_cfg, s) = save(&cfg, &SaveReq::default(), 42).unwrap();
    assert_eq!(s.values["link"]["listen"]["scheme"], json!("cloud"));
    assert_eq!(s.values["link"]["speak"]["scheme"], json!("local"));
    assert_eq!(s.values["link"]["cloud"]["provider"], json!("doubao"));
    assert!(s.values["link"]["cloud"].get("consent").is_none());
    assert!(s.values["link"]["cloud"].get("doubao").is_none());

    // 导出再导入后场景中的 link 键值保留且可套用到默认配置
    let text = crate::config_io::config_export(&saved_cfg);
    let imp = match crate::config_io::config_import(&Config::default(), &text) {
        crate::config_io::ImportOutcome::Applied(a) => a.config,
        crate::config_io::ImportOutcome::Rejected(r) => panic!("导入应成功：{:?}", r.issues),
    };
    let s_imp = find(&imp, &s.id).expect("导入后场景应存在");
    let applied = apply_scene(&Config::default(), &s_imp, &NO_PACKS).unwrap();
    assert_eq!(applied.config.get_str("link.listen.scheme"), Some("cloud"));
    assert_eq!(applied.config.get_str("link.speak.scheme"), Some("local"));
    assert_eq!(
        applied.config.get_str("link.cloud.provider"),
        Some("doubao")
    );
}
