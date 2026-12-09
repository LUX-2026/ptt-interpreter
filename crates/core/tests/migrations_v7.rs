//! config v6 → v7 迁移的表驱动夹具测试（spec/migrations.md；夹具 `tests/fixtures/migrations/v7/cases.json`）。
//!
//! 走真实入口 `Config::load_str`：验存储值等于旧默认（4 / 400）才按档位改、字符预算 = derive(轮数)、
//! 迁移自己解析别名键（权威键优先）、迁移后能被 v7 schema 接受、重复加载无变化。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ptt_core::config::LoadOutcome;
use serde_json::Value;

fn cases() -> Vec<Value> {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/migrations/v7/cases.json");
    let text = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("读夹具 {p:?}：{e}"));
    let v: Value = serde_json::from_str(&text).expect("夹具是合法 JSON");
    v["cases"].as_array().expect("cases 数组").clone()
}

fn leaf<'a>(config: &'a ptt_core::Config, dotted: &str) -> Option<&'a Value> {
    let ptr = format!("/{}", dotted.replace('.', "/"));
    config.as_value().pointer(&ptr)
}

#[test]
fn migrate_v6_to_v7_fixture_cases() {
    let cases = cases();
    assert!(cases.len() >= 8, "夹具被误删了？");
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
        assert_eq!(migrated_from, Some(6), "{name}");
        assert_eq!(
            config.get_i64("schema_version"),
            Some(i64::from(ptt_core::config::SCHEMA_VERSION)),
            "{name}"
        );
        for (path, want) in c["expect"].as_object().unwrap() {
            assert_eq!(leaf(&config, path), Some(want), "{name}: {path}");
        }
        // 重复加载：已是 v7，不再迁移，内容不变（幂等）。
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
