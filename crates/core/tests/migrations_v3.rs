//! config v2 → v3 迁移的表驱动夹具测试（V2-1A，spec/migrations.md；夹具 `tests/fixtures/migrations/v3/cases.json`）。
//!
//! 走真实入口 `Config::load_str`（解析 → 版本判断 → 迁移 → 补齐 → schema 校验），不是直接调迁移函数：
//! 既验迁移结果，也验“迁移后的文件能被 schema 接受”“重复加载无变化”“有效发言模式迁移前后不变”。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ptt_core::config::LoadOutcome;
use ptt_core::{Config, SpeakMode};
use serde_json::Value;

fn cases() -> Vec<Value> {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/migrations/v3/cases.json");
    let text = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("读夹具 {p:?}：{e}"));
    let v: Value = serde_json::from_str(&text).expect("夹具是合法 JSON");
    v["cases"].as_array().expect("cases 数组").clone()
}

/// 升级前的有效发言模式（旧读法：`mode=auto` 或 `trigger=live` → auto；`trigger=off` → off；否则 hold）。
fn old_effective(input: &Value) -> &'static str {
    let mode = input.pointer("/speak/mode").and_then(Value::as_str);
    let trigger = input.pointer("/speak/trigger").and_then(Value::as_str);
    match (mode, trigger) {
        (Some("auto"), _) | (_, Some("live")) => "auto",
        (_, Some("off")) => "off",
        _ => "hold",
    }
}

#[test]
fn v2_files_upgrade_to_v3_with_expected_values_and_unchanged_effective_mode() {
    let cases = cases();
    assert!(cases.len() >= 8, "夹具被误删了？");
    for c in cases {
        let name = c["name"].as_str().unwrap();
        let input = &c["input"];
        let LoadOutcome::Ok {
            config,
            migrated_from,
        } = Config::load_str(&input.to_string())
        else {
            panic!("{name}: 应成功加载");
        };
        assert_eq!(migrated_from, Some(2), "{name}");
        assert_eq!(
            config.get_i64("schema_version"),
            Some(i64::from(ptt_core::config::SCHEMA_VERSION)),
            "{name}"
        );
        for (path, want) in c["expect"].as_object().unwrap() {
            assert_eq!(config.get(path), Some(want), "{name}: {path}");
        }
        // 有效模式：夹具声明值 == 升级前的旧读法 == 升级后的新读法（迁移前后不变）
        let want = c["effective_mode"].as_str().unwrap();
        assert_eq!(old_effective(input), want, "{name}: 夹具声明与旧读法不符");
        let got = match config.speak_mode() {
            SpeakMode::Off => "off",
            SpeakMode::Hold => "hold",
            SpeakMode::Auto => "auto",
        };
        assert_eq!(got, want, "{name}: 升级后有效模式必须不变");
        // 重复加载：已是 v3，不再迁移，内容不变（幂等）
        match Config::load_str(&config.to_json_string()) {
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

#[test]
fn fresh_install_defaults_to_off_and_is_not_migrated() {
    let d = Config::default();
    assert_eq!(
        d.get_i64("schema_version"),
        Some(i64::from(ptt_core::config::SCHEMA_VERSION))
    );
    assert_eq!(d.speak_mode(), SpeakMode::Off);
    // 2026-11-11 裁定砍掉悬浮球：默认配置里不得再有球键。
    assert!(d.get("subtitle").and_then(|v| v.get("ball")).is_none());
    match Config::load_str(&d.to_json_string()) {
        LoadOutcome::Ok { migrated_from, .. } => assert_eq!(migrated_from, None),
        other => panic!("{other:?}"),
    }
}

#[test]
fn corrupt_version_is_not_migrated_but_reported() {
    for text in [
        r#"{"schema_version":"2","speak":{"trigger":"live"}}"#,
        r#"{"schema_version":-1}"#,
        r#"{"speak":{"trigger":"live"}}"#,
    ] {
        match Config::load_str(text) {
            LoadOutcome::Corrupt { error, config, .. } => {
                assert_eq!(error.code, ptt_core::ErrorCode::ConfigCorrupt, "{text}");
                // 不迁移：落到推荐配置（全新默认），而不是半迁移的内容
                assert_eq!(config, Config::default(), "{text}");
            }
            other => panic!("{text}: {other:?}"),
        }
    }
}

#[test]
fn newer_version_is_read_only_not_migrated() {
    match Config::load_str(r#"{"schema_version":8,"speak":{"mode":"future"}}"#) {
        LoadOutcome::ReadOnlyNewer { found, .. } => assert_eq!(found, 8),
        other => panic!("{other:?}"),
    }
}
