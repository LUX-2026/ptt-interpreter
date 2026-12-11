//! 配置导出 / 导入（T-0046）。纯逻辑、无 IO：调用方（app 层）负责读写文件与备份。
//!
//! - 导出 [`config_export`]：与 `config.json` 同结构，剥除所有密钥类键（键名判定与诊断包 `redact_config` 同口径），
//!   URL 去掉 userinfo 与 `?query`；热词/快捷短语/会议背景是用户自己的设置，保留。
//! - 导入 [`config_import`]：大小 → JSON → 对象 → 丢弃文件内密钥并沿用当前同名后端的 Key → 版本/迁移 → schema 校验。
//!   任一步失败返回 [`ImportOutcome::Rejected`]，**不产出新配置**，调用方保持旧配置不动；逐条白话原因，
//!   不含错误码、不含用户填写的取值（热词等可能是用户文本）。

use crate::config::{Config, DetailedIssue, IssueKind, SCHEMA_VERSION};
use crate::diagnostics::{is_secret_path, strip_url};
use crate::migrate;
use serde::Serialize;
use serde_json::{Map, Value};

/// 导入文件大小上限（字节）。
pub const MAX_IMPORT_BYTES: usize = 1024 * 1024;
/// 一次最多返回的问题条数（其余计入 `truncated`）。
pub const MAX_ISSUES: usize = 50;

/// 不需要 Key 的后端：本地 LLM 与 macOS 系统翻译（system_mt，完全离线无凭据）。
const LOCAL_KINDS: &[&str] = &["ollama", "lmstudio", "system_mt"];

/// 导入失败的一条原因。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImportIssue {
    /// 点分路径（如 `speak.max_record_s`）；整个文件级问题为空串。
    pub path: String,
    /// 一句白话。
    pub message: String,
}

/// 导入成功。
#[derive(Debug, Clone, PartialEq)]
pub struct ImportApplied {
    pub config: Config,
    /// 发生迁移时的旧版本。
    pub migrated_from: Option<u32>,
    /// 文件里带了密钥，已被丢弃（沿用当前配置的 Key）。
    pub secrets_ignored: bool,
    /// 导入后仍缺 Key 的云后端名（需用户重新填写）。
    pub needs_key: Vec<String>,
}

/// 导入失败：当前配置未动。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImportRejected {
    pub issues: Vec<ImportIssue>,
    /// 问题多于 [`MAX_ISSUES`] 时为 true。
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ImportOutcome {
    Applied(ImportApplied),
    Rejected(ImportRejected),
}

/// 导出（美化 JSON 文本）。
pub fn config_export(cfg: &Config) -> String {
    let v = export_value(cfg.as_value());
    serde_json::to_string_pretty(&v).unwrap_or_default()
}

fn export_value(v: &Value) -> Value {
    export_value_at(v, "")
}

fn export_value_at(v: &Value, prefix: &str) -> Value {
    match v {
        Value::Object(m) => {
            let mut out = Map::new();
            for (k, val) in m {
                let path = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                // 只剥“值为字符串的叶子键”；用户自定义后端名（如 my_key）下的对象子树不能整棵丢。
                if is_secret_path(&path) && val.is_string() {
                    continue;
                }
                // 只对已知 URL 键（base_url 等）剥 userinfo/query；其它字符串（热词、短语、背景等自由文本）原样保留，
                // 否则 `see https://x/?a=1 then` 会被截断/占位。
                let new_val = match val {
                    Value::String(s) if is_url_key(k) && s.contains("://") => {
                        Value::String(strip_url(s))
                    }
                    other => export_value_at(other, &path),
                };
                out.insert(k.clone(), new_val);
            }
            Value::Object(out)
        }
        Value::Array(a) => Value::Array(a.iter().map(|x| export_value_at(x, prefix)).collect()),
        other => other.clone(),
    }
}

/// 值是 URL 的配置键（`base_url`、`endpoint_url`、`baseUrl`、`endpoint`…，不区分大小写）。
/// `carry_over_keys` 比较 `strip_url(当前 base_url) == 导入值`，导出走同一个 `strip_url`（幂等），语义不变。
fn is_url_key(k: &str) -> bool {
    let k = k.to_ascii_lowercase();
    ["url", "uri", "endpoint"].iter().any(|s| k.ends_with(s))
}

/// 递归删除密钥类键；删掉了非空取值则返回 true。
fn drop_secrets(v: &mut Value) -> bool {
    drop_secrets_at(v, "")
}

fn drop_secrets_at(v: &mut Value, prefix: &str) -> bool {
    match v {
        Value::Object(m) => {
            let mut hit = false;
            let keys: Vec<String> = m
                .iter()
                .filter(|(k, v)| {
                    let path = if prefix.is_empty() {
                        (*k).clone()
                    } else {
                        format!("{prefix}.{k}")
                    };
                    is_secret_path(&path) && v.is_string()
                })
                .map(|(k, _)| k.clone())
                .collect();
            for k in keys {
                if let Some(old) = m.remove(&k) {
                    hit |= !matches!(&old, Value::String(s) if s.is_empty()) && !old.is_null();
                }
            }
            for (k, child) in m.iter_mut() {
                let path = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                hit |= drop_secrets_at(child, &path);
            }
            hit
        }
        Value::Array(a) => {
            let mut hit = false;
            for c in a.iter_mut() {
                hit |= drop_secrets_at(c, prefix);
            }
            hit
        }
        _ => false,
    }
}

fn reject(message: impl Into<String>) -> ImportOutcome {
    ImportOutcome::Rejected(ImportRejected {
        issues: vec![ImportIssue {
            path: String::new(),
            message: message.into(),
        }],
        truncated: false,
    })
}

/// 导入配置文本。`current` 是当前配置（用于沿用 Key）；失败时调用方不得改动 `current`。
pub fn config_import(current: &Config, text: &str) -> ImportOutcome {
    if text.len() > MAX_IMPORT_BYTES {
        return reject("文件太大（超过 1 MB），不像是设置文件。");
    }
    let mut value: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => {
            return reject(format!(
                "这个文件不是有效的设置文件：第 {} 行第 {} 列附近格式不对。",
                e.line(),
                e.column()
            ))
        }
    };
    if !value.is_object() {
        return reject("这个文件的最外层不是设置内容，不像是设置文件。");
    }
    migrate::strip_legacy_key_refs(&mut value);
    migrate::apply_click_through_removal(&mut value);
    let secrets_ignored = drop_secrets(&mut value);

    let ver = match value.get("schema_version").and_then(Value::as_u64) {
        Some(n) => match u32::try_from(n) {
            Ok(n) => n,
            Err(_) => return reject("设置版本号不正确，可能不是本软件导出的文件。"),
        },
        None => {
            return reject("文件里没有设置版本号（schema_version），可能不是本软件导出的文件。")
        }
    };
    if ver > SCHEMA_VERSION {
        return reject(format!(
            "这份设置来自更新版本的软件（版本 {ver}），当前软件读不了，请先升级软件。"
        ));
    }
    let mut migrated_from = None;
    if ver < SCHEMA_VERSION {
        match migrate::migrate_config(value, ver) {
            Ok(v) => {
                value = v;
                migrated_from = Some(ver);
            }
            Err(_) => return reject("这份旧版设置无法升级到当前版本，没有导入。"),
        }
    }
    // N-1126：与版本号无关、幂等——导入的旧配置若没有 `voice.engine`，同样按 `speak.voice`
    // 固化出声来源与 Kokoro 音色，避免「本机加载会迁移、导入却不迁移」的漂移。
    migrate::apply_voice_engine_migration(&mut value);

    match Config::from_value_detailed(value) {
        Ok(config) => {
            // 必须在默认值补齐之后再沿用 Key/base_url：文件缺 llm.backends 或缺某个后端时，
            // 补齐出的空 Key 不能覆盖当前 Key（spec/ipc.md：导入既不带入也不清除密钥）。
            let config = carry_over_keys(current, config);
            let needs_key = backends_missing_key(&config);
            ImportOutcome::Applied(ImportApplied {
                config,
                migrated_from,
                secrets_ignored,
                needs_key,
            })
        }
        Err(issues) => {
            let truncated = issues.len() > MAX_ISSUES;
            ImportOutcome::Rejected(ImportRejected {
                issues: issues.iter().take(MAX_ISSUES).map(to_issue).collect(),
                truncated,
            })
        }
    }
}

/// 把当前配置里同名后端及云端同传供应商（Gemini / 豆包）的 Key 带到（已补齐默认值的）导入结果里；
/// 导出时 `base_url` 被 `strip_url` 去掉了 `?api-version=` 等参数，导入值恰等于当前值的剥离结果时沿用当前值。
/// 任何一步失败都回落到未改动的 `imported`。
fn carry_over_keys(current: &Config, imported: Config) -> Config {
    let mut value = imported.as_value().clone();
    let mut changed = false;

    if let (Some(cur), Some(dst)) = (
        current
            .as_value()
            .pointer("/llm/backends")
            .and_then(Value::as_object),
        value
            .pointer_mut("/llm/backends")
            .and_then(Value::as_object_mut),
    ) {
        for (name, be) in dst.iter_mut() {
            let (Some(c), Some(obj)) = (cur.get(name), be.as_object_mut()) else {
                continue;
            };
            if let Some(key) = c
                .get("api_key")
                .and_then(Value::as_str)
                .filter(|k| !k.is_empty())
            {
                obj.insert("api_key".into(), Value::String(key.to_string()));
                changed = true;
            }
            if let (Some(cur_url), Some(new_url)) = (
                c.get("base_url").and_then(Value::as_str),
                obj.get("base_url").and_then(Value::as_str),
            ) {
                if cur_url != new_url && strip_url(cur_url) == new_url {
                    obj.insert("base_url".into(), Value::String(cur_url.to_string()));
                    changed = true;
                }
            }
        }
    }

    for (ptr, key) in [
        ("/link/cloud/gemini", "api_key"),
        ("/link/cloud/doubao", "api_key"),
        ("/link/cloud/doubao", "app_key"),
        ("/link/cloud/doubao", "access_key"),
    ] {
        if let Some(val) = current
            .as_value()
            .pointer(ptr)
            .and_then(|o| o.get(key))
            .and_then(Value::as_str)
            .filter(|k| !k.is_empty())
        {
            if let Some(dst_obj) = value.pointer_mut(ptr).and_then(Value::as_object_mut) {
                dst_obj.insert(key.into(), Value::String(val.to_string()));
                changed = true;
            }
        }
    }

    if !changed {
        return imported;
    }
    Config::from_value(value).unwrap_or(imported)
}

fn backends_missing_key(cfg: &Config) -> Vec<String> {
    let mut out: Vec<String> = cfg
        .as_value()
        .pointer("/llm/backends")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .filter(|(_, be)| {
                    let kind = be.get("kind").and_then(Value::as_str).unwrap_or("");
                    let key = be.get("api_key").and_then(Value::as_str).unwrap_or("");
                    !LOCAL_KINDS.contains(&kind) && key.is_empty()
                })
                .map(|(n, _)| n.clone())
                .collect()
        })
        .unwrap_or_default();

    let cloud_active = cfg.get_str("link.listen.scheme") == Some("cloud")
        || cfg.get_str("link.speak.scheme") == Some("cloud");
    if cloud_active {
        match cfg.get_str("link.cloud.provider").unwrap_or("gemini") {
            "gemini" => {
                let auth = cfg.get_str("link.cloud.gemini.auth").unwrap_or("adc");
                let key = cfg
                    .get_str("link.cloud.gemini.api_key")
                    .unwrap_or("")
                    .trim();
                if auth == "api_key" && key.is_empty() {
                    out.push("cloud.gemini".to_string());
                }
            }
            "doubao" => {
                let api = cfg
                    .get_str("link.cloud.doubao.api_key")
                    .unwrap_or("")
                    .trim();
                let app = cfg
                    .get_str("link.cloud.doubao.app_key")
                    .unwrap_or("")
                    .trim();
                let access = cfg
                    .get_str("link.cloud.doubao.access_key")
                    .unwrap_or("")
                    .trim();
                let has_cred = !api.is_empty() || (!app.is_empty() && !access.is_empty());
                if !has_cred {
                    out.push("cloud.doubao".to_string());
                }
            }
            _ => {}
        }
    }

    out.sort();
    out
}

/// JSON 指针转点分路径。
fn dotted(path: &str) -> String {
    path.trim_start_matches('/').replace('/', ".")
}

fn to_issue(i: &DetailedIssue) -> ImportIssue {
    let key = dotted(&i.path);
    let name = if key.is_empty() {
        "设置".to_string()
    } else {
        format!("“{key}”")
    };
    let message = match &i.kind {
        IssueKind::Unknown => {
            format!("{name}不是本软件的设置项（可能来自别的软件或更新的版本）。")
        }
        IssueKind::TooSmall(l) => format!("{name}的值太小，不能小于 {l}。"),
        IssueKind::TooLarge(l) => format!("{name}的值太大，不能大于 {l}。"),
        IssueKind::BadChoice(opts) if !opts.is_empty() => {
            format!("{name}的取值不在可选范围内，可选：{}。", opts.join("、"))
        }
        IssueKind::BadChoice(_) => format!("{name}的取值不在可选范围内。"),
        IssueKind::WrongType => format!("{name}的值类型不对（例如该填数字却填了文字）。"),
        IssueKind::Missing => format!("{name}缺少必需的内容。"),
        IssueKind::Other => format!("{name}的值不符合要求。"),
    };
    ImportIssue { path: key, message }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const KEY: &str = "sk-test-SECRET-0001";

    fn with_key() -> Config {
        let mut v = Config::default().as_value().clone();
        v["llm"]["backends"]["deepseek"]["api_key"] = json!(KEY);
        v["llm"]["backends"]["deepseek"]["base_url"] =
            json!("https://u:p@api.example.com/v1/?key=abc");
        Config::from_value(v).unwrap()
    }

    fn rejected(o: ImportOutcome) -> ImportRejected {
        match o {
            ImportOutcome::Rejected(r) => r,
            ImportOutcome::Applied(_) => panic!("应被拒绝"),
        }
    }
    fn applied(o: ImportOutcome) -> ImportApplied {
        match o {
            ImportOutcome::Applied(a) => a,
            ImportOutcome::Rejected(r) => panic!("应成功：{r:?}"),
        }
    }

    #[test]
    fn config_import_export_never_contains_secrets() {
        let cfg = with_key();
        let text = config_export(&cfg);
        assert!(!text.contains(KEY), "导出含 Key：{text}");
        assert!(!text.contains("api_key"), "导出含密钥键");
        assert!(
            !text.contains("u:p@") && !text.contains("?key=abc"),
            "URL 未清理"
        );
        assert!(text.contains("api.example.com"));
        // 热词/短语属于用户设置，保留
        let mut v = cfg.as_value().clone();
        v["hotwords"]["peer"] = json!([{ "term": "Kubernetes", "on": true }]);
        let cfg2 = Config::from_value(v).unwrap();
        assert!(config_export(&cfg2).contains("Kubernetes"));
    }

    #[test]
    fn config_import_export_roundtrip_keeps_current_key() {
        let cfg = with_key();
        let text = config_export(&cfg);
        let a = applied(config_import(&cfg, &text));
        assert_eq!(a.config.get_str("llm.backends.deepseek.api_key"), Some(KEY));
        assert!(!a.secrets_ignored);
        assert!(a.needs_key.is_empty());
        // 导入到没有 Key 的新机器：照常成功，提示需重填
        let b = applied(config_import(&Config::default(), &text));
        assert_eq!(b.config.get_str("llm.backends.deepseek.api_key"), Some(""));
        assert_eq!(b.needs_key, vec!["deepseek".to_string()]);
    }

    #[test]
    fn config_import_export_ignores_keys_inside_file() {
        let mut v = Config::default().as_value().clone();
        v["llm"]["backends"]["deepseek"]["api_key"] = json!("sk-from-file-9999");
        let a = applied(config_import(&Config::default(), &v.to_string()));
        assert!(a.secrets_ignored);
        assert_eq!(a.config.get_str("llm.backends.deepseek.api_key"), Some(""));
        assert!(!a.config.to_json_string().contains("sk-from-file-9999"));
        // 当前已有 Key 时沿用当前的
        let b = applied(config_import(&with_key(), &v.to_string()));
        assert_eq!(b.config.get_str("llm.backends.deepseek.api_key"), Some(KEY));
    }

    #[test]
    fn config_import_export_partial_file_keeps_current_key() {
        // 文件里没有 llm（或没有 backends）：默认值补出空 Key，不能覆盖当前 Key。
        for text in [
            r#"{"schema_version":2,"preset":"listen_voice"}"#.to_string(),
            r#"{"schema_version":2,"llm":{}}"#.to_string(),
        ] {
            let a = applied(config_import(&with_key(), &text));
            assert_eq!(
                a.config.get_str("llm.backends.deepseek.api_key"),
                Some(KEY),
                "{text}"
            );
            assert!(a.needs_key.is_empty(), "{text}");
        }
    }

    #[test]
    fn config_import_export_missing_same_name_backend_still_carries_key() {
        // 当前有 deepseek 与自定义 mine 两个后端；文件只带 mine（缺 deepseek）。
        let mut v = with_key().as_value().clone();
        v["llm"]["backends"]["mine"] = json!({
            "kind": "openai_compat", "base_url": "https://m.example.com/v1/",
            "model": "m", "api_key": "sk-mine-0002"
        });
        let cur = Config::from_value(v).unwrap();
        let mut f = Config::default().as_value().clone();
        f["llm"]["backends"] = json!({
            "mine": { "kind": "openai_compat", "base_url": "https://m.example.com/v1/", "model": "m2" }
        });
        let a = applied(config_import(&cur, &f.to_string()));
        assert_eq!(
            a.config.get_str("llm.backends.mine.api_key"),
            Some("sk-mine-0002")
        );
        assert_eq!(a.config.get_str("llm.backends.mine.model"), Some("m2"));
        // 文件没有的后端不会凭空补出（导入以文件为准）。
        assert!(a.config.get("llm.backends.deepseek").is_none());
    }

    #[test]
    fn config_import_export_keeps_current_base_url_with_query_params() {
        let mut v = with_key().as_value().clone();
        v["llm"]["backends"]["deepseek"]["base_url"] =
            json!("https://x.openai.azure.com/v1/?api-version=2024-02-01");
        let cur = Config::from_value(v).unwrap();
        let text = config_export(&cur);
        assert!(!text.contains("api-version"));
        let a = applied(config_import(&cur, &text));
        assert_eq!(
            a.config.get_str("llm.backends.deepseek.base_url"),
            Some("https://x.openai.azure.com/v1/?api-version=2024-02-01")
        );
        // 导入值与当前不同源（用户确实想换地址）：用导入值。
        let mut f = cur.as_value().clone();
        f["llm"]["backends"]["deepseek"]["base_url"] = json!("https://other.example.com/v1/");
        let b = applied(config_import(&cur, &f.to_string()));
        assert_eq!(
            b.config.get_str("llm.backends.deepseek.base_url"),
            Some("https://other.example.com/v1/")
        );
    }

    #[test]
    fn config_import_export_url_strip_only_on_known_url_keys() {
        // 自由文本（热词/短语等）里的 URL 样子的内容不得被 strip_url 改写/截断。
        let free = "see https://x.example.com/?a=1 then";
        let mut v = with_key().as_value().clone();
        v["hotwords"]["peer"] = json!([{ "term": free, "on": true }]);
        v["custom_note"] = json!(free);
        let cfg = Config::from_value(v.clone()).unwrap_or_else(|_| with_key());
        let text = config_export(&cfg);
        let out: Value = serde_json::from_str(&text).unwrap();
        if cfg.as_value().get("custom_note").is_some() {
            assert_eq!(out["custom_note"], json!(free));
        }
        let hw = out.pointer("/hotwords/peer/0/term");
        if let Some(t) = hw {
            assert_eq!(t, &json!(free));
        }
        // 已知 URL 键仍被剥离，且无法解析的 URL 不回落放过
        assert!(!text.contains("?key=abc") && !text.contains("u:p@"));
        let mut v2 = with_key().as_value().clone();
        v2["llm"]["backends"]["deepseek"]["base_url"] = json!("https://u:PWONE/PWTWO@h/v1");
        if let Ok(c) = Config::from_value(v2) {
            let t = config_export(&c);
            assert!(!t.contains("PWONE") && !t.contains("PWTWO"), "{t}");
        }
        // 导出值直接检查（不依赖 schema 是否接受自由键）
        let raw = export_value(&json!({
            "base_url": "https://u:p@h.example.com/v1?key=abc",
            "note": free,
            "nested": {"endpoint_url": "https://u:p@h2.example.com/?k=1", "text": free}
        }));
        assert_eq!(raw["base_url"], json!("https://h.example.com/v1"));
        assert_eq!(raw["note"], json!(free));
        assert_eq!(raw["nested"]["text"], json!(free));
        assert_eq!(
            raw["nested"]["endpoint_url"],
            json!("https://h2.example.com/")
        );
        // 幂等：导出值再 strip 不变（carry_over_keys 的比较语义）
        assert_eq!(
            strip_url(raw["base_url"].as_str().unwrap()),
            raw["base_url"].as_str().unwrap()
        );
    }

    #[test]
    fn config_import_export_secret_key_only_strips_string_leaves() {
        // 用户自定义后端名叫 my_key / x-token：对象子树不能整棵被删。
        let mut v = Config::default().as_value().clone();
        for name in ["my_key", "x-token"] {
            v["llm"]["backends"][name] = json!({
                "kind": "openai_compat", "base_url": "https://c.example.com/v1/",
                "model": "m", "api_key": "sk-custom-0003"
            });
        }
        let cfg = Config::from_value(v).unwrap();
        let text = config_export(&cfg);
        assert!(!text.contains("sk-custom-0003"));
        let ev: Value = serde_json::from_str(&text).unwrap();
        for name in ["my_key", "x-token"] {
            assert_eq!(
                ev["llm"]["backends"][name]["model"],
                json!("m"),
                "{name} 子树被误删"
            );
            assert!(ev["llm"]["backends"][name].get("api_key").is_none());
        }
        // 导入同理：文件里的 Key 被丢弃，但自定义后端保留。
        let a = applied(config_import(&Config::default(), &cfg.to_json_string()));
        assert!(a.secrets_ignored);
        assert_eq!(a.config.get_str("llm.backends.my_key.model"), Some("m"));
        assert_eq!(a.config.get_str("llm.backends.x-token.api_key"), Some(""));
    }

    #[test]
    fn config_import_export_rejects_invalid_json_and_shapes() {
        let cur = with_key();
        for (text, want) in [
            ("{not json", "格式不对"),
            ("[1,2]", "最外层"),
            ("42", "最外层"),
            (r#"{"preset":"fast"}"#, "版本号"),
            (r#"{"schema_version":"2"}"#, "版本号"),
            (r#"{"schema_version":99}"#, "更新版本"),
        ] {
            let r = rejected(config_import(&cur, text));
            assert_eq!(r.issues.len(), 1, "{text}");
            assert!(
                r.issues[0].message.contains(want),
                "{text} -> {:?}",
                r.issues
            );
        }
        let big = format!(
            r#"{{"schema_version":2,"x":"{}"}}"#,
            "a".repeat(MAX_IMPORT_BYTES)
        );
        assert!(rejected(config_import(&cur, &big)).issues[0]
            .message
            .contains("太大"));
    }

    #[test]
    fn config_import_export_rejects_out_of_range_and_unknown_with_plain_messages() {
        let cur = with_key();
        let before = cur.clone();
        let mut v = Config::default().as_value().clone();
        v["speak"]["max_record_s"] = json!(9999);
        v["speak"]["trigger"] = json!("sideways");
        v["subtitle"]["font_size"] = json!(1);
        v["speak"]["confirm"] = json!("yes");
        v["totally_unknown"] = json!(true);
        v["listen"]["mystery"] = json!(1);
        let r = rejected(config_import(&cur, &v.to_string()));
        assert_eq!(cur, before, "旧配置必须原样保留");
        let msgs: Vec<&str> = r.issues.iter().map(|i| i.message.as_str()).collect();
        let has = |p: &str, w: &str| {
            r.issues
                .iter()
                .any(|i| i.path == p && i.message.contains(w))
        };
        assert!(has("speak.max_record_s", "不能大于"), "{msgs:?}");
        assert!(has("speak.trigger", "可选："), "{msgs:?}");
        assert!(has("subtitle.font_size", "不能小于"), "{msgs:?}");
        assert!(has("speak.confirm", "类型不对"), "{msgs:?}");
        assert!(has("totally_unknown", "不是本软件的设置项"), "{msgs:?}");
        assert!(has("listen.mystery", "不是本软件的设置项"), "{msgs:?}");
        for m in &msgs {
            assert!(!m.contains("E_"), "白话文案不得含错误码：{m}");
        }
        // 不含用户填写的取值
        assert!(!msgs
            .iter()
            .any(|m| m.contains("sideways") || m.contains("9999")));
    }

    #[test]
    fn config_import_export_truncates_long_issue_lists() {
        let mut v = Config::default().as_value().clone();
        for i in 0..(MAX_ISSUES + 10) {
            v[format!("junk_{i}")] = json!(1);
        }
        let r = rejected(config_import(&Config::default(), &v.to_string()));
        assert_eq!(r.issues.len(), MAX_ISSUES);
        assert!(r.truncated);
    }

    #[test]
    fn config_import_export_migrates_old_version() {
        let old = r#"{"schema_version":1,"preset":"fast"}"#;
        let a = applied(config_import(&Config::default(), old));
        assert_eq!(a.migrated_from, Some(1));
        assert_eq!(a.config.get_str("preset"), Some("fast"));
        assert_eq!(
            a.config.get_i64("schema_version"),
            Some(i64::from(SCHEMA_VERSION))
        );
    }

    fn with_scenes() -> Config {
        let mut v = Config::default().as_value().clone();
        v["scenes"] = json!([
            {"id": "s1", "name": "线上大会", "pinned": true, "hotkey": "Ctrl+Alt+Digit1",
             "created_at": 1, "values": {"lang": {"peer": "zh", "mine": "en"},
             "subtitle": {"font_size": 24},
             "llm": {"tasks": {"translate": {"mode": "local", "primary": "gone", "fallback": null}}}}},
            {"id": "s2", "name": "访谈", "values": {"listen": {"voice": true}}}
        ]);
        v["last_scene"] = json!("s1");
        v["scene_on_start"] = json!("last");
        v["hotkeys"]["scene_next"] = json!("Ctrl+Alt+J");
        Config::from_value(v).unwrap()
    }

    #[test]
    fn config_import_export_scenes_roundtrip_keeps_all_new_keys() {
        let cfg = with_scenes();
        let text = config_export(&cfg);
        // 场景本不含密钥；热键/场景名都是用户设置，原样导出
        assert!(text.contains("线上大会") && text.contains("Ctrl+Alt+Digit1"));
        assert!(!text.contains("api_key"));
        let a = applied(config_import(&Config::default(), &text));
        assert_eq!(a.config.get("scenes"), cfg.get("scenes"));
        assert_eq!(a.config.get_str("last_scene"), Some("s1"));
        assert_eq!(a.config.get_str("scene_on_start"), Some("last"));
        assert_eq!(a.config.get_str("hotkeys.scene_next"), Some("Ctrl+Alt+J"));
        // 引用了不存在后端的场景照样保留（套用时才逐键跳过）
        assert_eq!(
            a.config
                .get("scenes")
                .and_then(|s| s.pointer("/0/values/llm/tasks/translate/primary"))
                .and_then(Value::as_str),
            Some("gone")
        );
    }

    #[test]
    fn config_import_export_scenes_missing_keys_default_in() {
        // 老版本文件没有这些键：靠 schema 默认值补齐，不升 schema_version
        let a = applied(config_import(
            &Config::default(),
            &format!(r#"{{"schema_version":{SCHEMA_VERSION},"preset":"fast"}}"#),
        ));
        assert_eq!(a.config.get("scenes"), Some(&json!([])));
        assert_eq!(a.config.get("last_scene"), Some(&Value::Null));
        assert_eq!(a.config.get_str("scene_on_start"), Some(""));
        assert_eq!(a.config.get_str("hotkeys.scene_next"), Some("Ctrl+Alt+G"));
        assert_eq!(a.config.get_str("hotkeys.cancel"), Some("Ctrl+Alt+C"));
        assert_eq!(a.migrated_from, None);
    }

    #[test]
    fn config_import_export_scenes_invalid_items_rejected_one_by_one() {
        let mut v = with_scenes().as_value().clone();
        v["scenes"][0]["values"]["subtitle"]["font_size"] = json!(1); // 越界
        v["scenes"][0]["values"]["hotkeys"] = json!({"hold": "x"}); // 白名单外
        v["scenes"][1]["values"]["listen"]["voice"] = json!("sideways"); // 非法取值
        v["scenes"][1]["name"] = json!("这个名字实在是太长".to_string() + &"太长".repeat(8)); // 超 20 字
        let cur = Config::default();
        let before = cur.clone();
        let r = rejected(config_import(&cur, &v.to_string()));
        assert_eq!(cur, before, "旧配置必须原样保留");
        let paths: Vec<&str> = r.issues.iter().map(|i| i.path.as_str()).collect();
        for want in [
            "scenes.0.values.subtitle.font_size",
            "scenes.0.values.hotkeys",
            "scenes.1.values.listen.voice",
            "scenes.1.name",
        ] {
            assert!(paths.contains(&want), "缺 {want}：{paths:?}");
        }
        for i in &r.issues {
            assert!(!i.message.contains("E_"), "{}", i.message);
            assert!(!i.message.contains("sideways"), "不得回显取值");
        }
        // 超过 12 个场景同样拒绝
        let mut v = Config::default().as_value().clone();
        v["scenes"] = json!((0..13)
            .map(|i| json!({"id": format!("s{i}"), "name": format!("n{i}"), "values": {}}))
            .collect::<Vec<_>>());
        assert!(matches!(
            config_import(&Config::default(), &v.to_string()),
            ImportOutcome::Rejected(_)
        ));
    }

    #[test]
    fn config_import_export_fills_missing_keys_and_drops_legacy_key_ref() {
        let text = r#"{"schema_version":2,"preset":"listen_voice","llm":{"backends":{"deepseek":{"kind":"deepseek","api_key_ref":"keychain:x"}}}}"#;
        let a = applied(config_import(&Config::default(), text));
        assert_eq!(a.config.get_str("preset"), Some("listen_voice"));
        assert!(a.config.get("speak.trigger").is_some());
        assert!(!a.config.to_json_string().contains("api_key_ref"));
    }

    #[test]
    fn config_import_applies_voice_engine_migration_and_keeps_kokoro_choice() {
        // 同版本旧文件：没有 `voice.engine`，旧用户用 speak.voice=fixed（Kokoro）并显式选了 46。
        let text = r#"{"schema_version":6,"speak":{"voice":"fixed"},"voice":{"fixed_voice":"46"}}"#;
        let a = applied(config_import(&Config::default(), text));
        assert_eq!(a.config.get_str("voice.engine"), Some("kokoro"));
        assert_eq!(a.config.get_str("voice.zh_kokoro_voice"), Some("46"));
        assert_eq!(a.config.get_str("voice.en_kokoro_voice"), Some("46"));

        // 非 fixed 的老配置按新装默认 auto；已有 voice.engine 的文件不动。
        let auto = applied(config_import(
            &Config::default(),
            r#"{"schema_version":6,"speak":{"voice":"cloned"}}"#,
        ));
        assert_eq!(auto.config.get_str("voice.engine"), Some("auto"));
        let explicit = applied(config_import(
            &Config::default(),
            r#"{"schema_version":6,"voice":{"engine":"melo","zh_kokoro_voice":"82"}}"#,
        ));
        assert_eq!(explicit.config.get_str("voice.engine"), Some("melo"));
        assert_eq!(explicit.config.get_str("voice.zh_kokoro_voice"), Some("82"));
    }

    #[test]
    fn config_import_export_preserves_gemini_auth_and_carries_cloud_credentials() {
        let mut v = Config::default().as_value().clone();
        v["link"]["listen"]["scheme"] = json!("cloud");
        v["link"]["cloud"]["provider"] = json!("gemini");
        v["link"]["cloud"]["gemini"]["auth"] = json!("api_key");
        v["link"]["cloud"]["gemini"]["api_key"] = json!("gem-secret-1");
        v["link"]["cloud"]["doubao"]["api_key"] = json!("db-api-1");
        v["link"]["cloud"]["doubao"]["app_key"] = json!("db-app-1");
        v["link"]["cloud"]["doubao"]["access_key"] = json!("db-acc-1");
        let cfg = Config::from_value(v).unwrap();

        let text = config_export(&cfg);
        assert!(!text.contains("gem-secret-1"));
        assert!(!text.contains("db-api-1"));
        assert!(!text.contains("db-app-1"));
        assert!(!text.contains("db-acc-1"));
        let exported: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            exported["link"]["cloud"]["gemini"]["auth"],
            json!("api_key"),
            "非密钥枚举 link.cloud.gemini.auth 应随导出保留"
        );

        // 1) 同配置导入：沿用云端凭据且不误报 secrets_ignored / needs_key
        let same = applied(config_import(&cfg, &text));
        assert!(!same.secrets_ignored);
        assert_eq!(
            same.config.get_str("link.cloud.gemini.auth"),
            Some("api_key")
        );
        assert_eq!(
            same.config.get_str("link.cloud.gemini.api_key"),
            Some("gem-secret-1")
        );
        assert_eq!(
            same.config.get_str("link.cloud.doubao.api_key"),
            Some("db-api-1")
        );
        assert_eq!(
            same.config.get_str("link.cloud.doubao.app_key"),
            Some("db-app-1")
        );
        assert_eq!(
            same.config.get_str("link.cloud.doubao.access_key"),
            Some("db-acc-1")
        );
        assert!(!same.needs_key.contains(&"cloud.gemini".to_string()));
        assert!(!same.needs_key.contains(&"cloud.doubao".to_string()));

        // 2) 空白配置导入（auth=api_key 且启用云端）：needs_key 含 cloud.gemini
        let blank = applied(config_import(&Config::default(), &text));
        assert_eq!(
            blank.config.get_str("link.cloud.gemini.auth"),
            Some("api_key")
        );
        assert!(blank.needs_key.contains(&"cloud.gemini".to_string()));

        // 3) auth=adc 时不报 cloud.gemini 缺 Key
        let mut adc_v = exported.clone();
        adc_v["link"]["cloud"]["gemini"]["auth"] = json!("adc");
        let adc = applied(config_import(&Config::default(), &adc_v.to_string()));
        assert!(!adc.needs_key.contains(&"cloud.gemini".to_string()));

        // 4) doubao 启用且三项皆空 → needs_key 含 cloud.doubao；仅配 app_key+access_key 时不报缺 Key
        let mut db_v = exported.clone();
        db_v["link"]["cloud"]["provider"] = json!("doubao");
        let db_missing = applied(config_import(&Config::default(), &db_v.to_string()));
        assert!(db_missing.needs_key.contains(&"cloud.doubao".to_string()));

        let mut legacy_cur_v = Config::default().as_value().clone();
        legacy_cur_v["link"]["cloud"]["doubao"]["app_key"] = json!("app-only");
        legacy_cur_v["link"]["cloud"]["doubao"]["access_key"] = json!("acc-only");
        let legacy_cur = Config::from_value(legacy_cur_v).unwrap();
        let db_ok = applied(config_import(&legacy_cur, &db_v.to_string()));
        assert!(!db_ok.needs_key.contains(&"cloud.doubao".to_string()));
        assert_eq!(
            db_ok.config.get_str("link.cloud.doubao.app_key"),
            Some("app-only")
        );
        assert_eq!(
            db_ok.config.get_str("link.cloud.doubao.access_key"),
            Some("acc-only")
        );

        // 5) 导入文件里夹带云端凭据时：丢弃并标 secrets_ignored=true
        let mut dirty = exported;
        dirty["link"]["cloud"]["gemini"]["api_key"] = json!("foreign-secret");
        let ignored = applied(config_import(&Config::default(), &dirty.to_string()));
        assert!(ignored.secrets_ignored);
        assert_eq!(
            ignored.config.get_str("link.cloud.gemini.api_key"),
            Some("")
        );
    }
}
