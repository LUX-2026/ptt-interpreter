use super::*;
use crate::preset::apply_preset;
use serde_json::json;

const NO_PACKS: ApplyEnv<'static> = ApplyEnv {
    _marker: std::marker::PhantomData,
};

fn cfg_with(f: impl FnOnce(&mut Value)) -> Config {
    let mut v = Config::default().as_value().clone();
    f(&mut v);
    Config::from_value(v).unwrap()
}

fn sample_scene(values: Value) -> Scene {
    Scene {
        id: "s1".into(),
        name: "线上大会".into(),
        builtin: false,
        pinned: false,
        hotkey: None,
        created_at: Some(1),
        values,
    }
}

// ───────────── 白名单与 schema 一致性 ─────────────

fn schema() -> Value {
    serde_json::from_str(include_str!("../../../../../spec/config.schema.json")).unwrap()
}

fn node<'a>(root: &'a Value, path: &str) -> &'a Value {
    path.split('.').fold(root, |n, k| {
        n.get("properties")
            .and_then(|p| p.get(k))
            .unwrap_or_else(|| panic!("schema 缺 {path} 的 {k}"))
    })
}

/// 叶子上“约束取值”的那些关键字（`maxLength` 是场景专属的防御上限，不参与对照）。
const CONSTRAINT_KEYS: [&str; 5] = ["type", "enum", "minimum", "maximum", "exclusiveMinimum"];

fn constraints(n: &Value) -> Vec<(&'static str, Value)> {
    CONSTRAINT_KEYS
        .iter()
        .filter_map(|k| n.get(*k).map(|v| (*k, v.clone())))
        .collect()
}

mod apply;
mod save_update;
mod schema_extract;
mod undo_order;
