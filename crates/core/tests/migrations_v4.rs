//! config v3 → v4 迁移的表驱动夹具测试（V2-11，spec/migrations.md；夹具 `tests/fixtures/migrations/v4/cases.json`）。
//!
//! 走真实入口 `Config::load_str`：既验 `onboarding.step` 的旧→新映射，也验迁移后文件能被 schema 接受、重复加载无变化。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ptt_core::config::LoadOutcome;
use serde_json::Value;

fn cases() -> Vec<Value> {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/migrations/v4/cases.json");
    let text = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("读夹具 {p:?}：{e}"));
    let v: Value = serde_json::from_str(&text).expect("夹具是合法 JSON");
    v["cases"].as_array().expect("cases 数组").clone()
}

#[test]
fn v3_files_upgrade_to_v4_with_expected_onboarding_values() {
    let cases = cases();
    assert!(cases.len() >= 6, "夹具被误删了？");
    for c in cases {
        let name = c["name"].as_str().unwrap();
        let input = &c["input"];
        let LoadOutcome::Ok {
            config,
            migrated_from,
        } = ptt_core::Config::load_str(&input.to_string())
        else {
            panic!("{name}: 应成功加载");
        };
        assert_eq!(migrated_from, Some(3), "{name}");
        assert_eq!(
            config.get_i64("schema_version"),
            Some(i64::from(ptt_core::config::SCHEMA_VERSION)),
            "{name}"
        );
        for (path, want) in c["expect"].as_object().unwrap() {
            assert_eq!(config.get(path), Some(want), "{name}: {path}");
        }
        match ptt_core::Config::load_str(&config.to_json_string()) {
            LoadOutcome::Ok {
                config: again,
                migrated_from: m2,
            } => {
                assert_eq!(m2, None, "{name}");
                assert_eq!(again, config, "{name}");
            }
            other => panic!("{name}: 重复加载 {other:?}"),
        }
    }
}
