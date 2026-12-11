//! config v4 → v5 迁移的表驱动夹具测试（R7 / X15，spec/migrations.md；夹具 `tests/fixtures/migrations/v5/cases.json`）。
//!
//! 走真实入口 `Config::load_str`：验旧克隆键全部剔除、`speak.voice` 缺省或 `clone` → `fixed`、
//! `onboarding` 去 `selftest`、其余键值不变、迁移后文件能被 schema 接受、重复加载无变化。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ptt_core::config::LoadOutcome;
use serde_json::Value;

fn cases() -> Vec<Value> {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/migrations/v5/cases.json");
    let text = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("读夹具 {p:?}：{e}"));
    let v: Value = serde_json::from_str(&text).expect("夹具是合法 JSON");
    v["cases"].as_array().expect("cases 数组").clone()
}

fn leaf<'a>(config: &'a ptt_core::Config, dotted: &str) -> Option<&'a Value> {
    let ptr = format!("/{}", dotted.replace('.', "/"));
    config.as_value().pointer(&ptr)
}

#[test]
fn migrate_v4_to_v5_fixture_cases() {
    let cases = cases();
    assert!(cases.len() >= 3, "夹具被误删了？");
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
        assert_eq!(migrated_from, Some(4), "{name}");
        assert_eq!(
            config.get_i64("schema_version"),
            Some(i64::from(ptt_core::config::SCHEMA_VERSION)),
            "{name}"
        );
        for path in c["absent"].as_array().cloned().unwrap_or_default() {
            let path = path.as_str().unwrap();
            assert!(leaf(&config, path).is_none(), "{name}: {path} 应被剔除");
        }
        for (path, want) in c["expect"].as_object().unwrap() {
            assert_eq!(leaf(&config, path), Some(want), "{name}: {path}");
        }
        // 重复加载：已是 v5，不再迁移，内容不变（幂等）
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
