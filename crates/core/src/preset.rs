//! 场景预设与“恢复推荐设置”（T-0046）。纯逻辑、无 IO。
//!
//! 预设表数据化（[`PRESETS`]）：只覆盖 `listen.enabled / listen.voice / speak.trigger / speak.confirm / speak.output`，
//! **不改 `llm.*`（路由）与 `hotkeys.*`**（功能设计 §17「预设不改路由」）。表同步登记在 spec/ipc.md
//! 「配置导入导出与预设」与 UI设计 §11；改表时三处同改（测试 `preset_table_matches_docs` 守护 ipc.md）。
//!
//! `custom` 不是可选预设而是状态：预设涉及的键不再匹配任何预设即为 `custom`（[`detect_preset`]）。

use crate::config::{Config, ConfigIssue};
use serde::Serialize;
use serde_json::{json, Value};

/// 可选预设（不含 `custom`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PresetId {
    SubtitleOnly,
    ListenVoice,
    Careful,
    Fast,
}

impl PresetId {
    pub const ALL: [PresetId; 4] = [
        PresetId::SubtitleOnly,
        PresetId::ListenVoice,
        PresetId::Careful,
        PresetId::Fast,
    ];

    /// 配置里 `preset` 键的取值。
    pub const fn as_str(self) -> &'static str {
        match self {
            PresetId::SubtitleOnly => "subtitle_only",
            PresetId::ListenVoice => "listen_voice",
            PresetId::Careful => "careful",
            PresetId::Fast => "fast",
        }
    }

    /// 解析；`custom` 与未知值返回 `None`。
    pub fn parse(s: &str) -> Option<PresetId> {
        PresetId::ALL.into_iter().find(|p| p.as_str() == s)
    }

    fn spec(self) -> &'static PresetSpec {
        // PRESETS 与 ALL 同序，见测试 preset_table_covers_all_ids。
        PRESETS.iter().find(|s| s.id == self).unwrap_or(&PRESETS[0])
    }
}

/// 预设覆盖的取值。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresetValue {
    Bool(bool),
    Str(&'static str),
}

impl PresetValue {
    fn to_json(self) -> Value {
        match self {
            PresetValue::Bool(b) => json!(b),
            PresetValue::Str(s) => json!(s),
        }
    }
}

/// 一条预设：覆盖的（点分路径，取值）。
#[derive(Debug)]
pub struct PresetSpec {
    pub id: PresetId,
    pub overrides: &'static [(&'static str, PresetValue)],
}

use PresetValue::{Bool, Str};

/// 预设表（权威数据；文档表见 spec/ipc.md）。
pub const PRESETS: &[PresetSpec] = &[
    PresetSpec {
        id: PresetId::SubtitleOnly,
        overrides: &[
            ("listen.enabled", Bool(true)),
            ("listen.voice", Bool(false)),
            ("speak.trigger", Str("off")),
        ],
    },
    PresetSpec {
        id: PresetId::ListenVoice,
        overrides: &[
            ("listen.enabled", Bool(true)),
            ("listen.voice", Bool(true)),
            ("speak.trigger", Str("off")),
        ],
    },
    PresetSpec {
        id: PresetId::Careful,
        overrides: &[
            ("listen.enabled", Bool(true)),
            ("listen.voice", Bool(false)),
            ("speak.trigger", Str("hold")),
            ("speak.confirm", Bool(true)),
            ("speak.output", Str("voice")),
        ],
    },
    PresetSpec {
        id: PresetId::Fast,
        overrides: &[
            ("listen.enabled", Bool(true)),
            ("listen.voice", Bool(false)),
            ("speak.trigger", Str("hold")),
            ("speak.confirm", Bool(false)),
            ("speak.output", Str("voice")),
        ],
    },
];

/// 一项实际变化（界面取前 3 项做提示）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PresetChange {
    pub key: String,
    pub before: Value,
    pub after: Value,
}

/// 应用预设的结果。
#[derive(Debug, Clone, PartialEq)]
pub struct PresetApplied {
    pub config: Config,
    pub changes: Vec<PresetChange>,
}

pub(crate) fn set_path(root: &mut Value, path: &str, new: Value) {
    let mut cur = root;
    let mut it = path.split('.').peekable();
    while let Some(k) = it.next() {
        if !cur.is_object() {
            *cur = json!({});
        }
        let Some(obj) = cur.as_object_mut() else {
            return;
        };
        if it.peek().is_none() {
            obj.insert(k.to_string(), new);
            return;
        }
        cur = obj.entry(k.to_string()).or_insert_with(|| json!({}));
    }
}

pub(crate) fn get_path<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.').try_fold(root, |v, k| v.get(k))
}

/// 在 JSON 上写入预设（含 `preset` 键），返回变化项。
fn apply_to_value(v: &mut Value, id: PresetId) -> Vec<PresetChange> {
    let mut changes = Vec::new();
    for (path, val) in id.spec().overrides {
        let after = val.to_json();
        let before = get_path(v, path).cloned().unwrap_or(Value::Null);
        if before != after {
            changes.push(PresetChange {
                key: (*path).to_string(),
                before,
                after: after.clone(),
            });
        }
        set_path(v, path, after);
    }
    set_path(v, "preset", json!(id.as_str()));
    changes
}

/// 一键套用预设：只改预设表里的键与 `preset`，其余键（含 `llm.*`、`hotkeys.*`）原样不动。
pub fn apply_preset(cfg: &Config, id: PresetId) -> Result<PresetApplied, Vec<ConfigIssue>> {
    let mut v = cfg.as_value().clone();
    let changes = apply_to_value(&mut v, id);
    Ok(PresetApplied {
        config: Config::from_value(v)?,
        changes,
    })
}

/// 预设表里「非判定键」：apply 时按表写入，但判定 preset 身份时忽略。
///
/// `listen.enabled` 是翻译字幕的手动意愿（用户随时可开关），四个预设都置 true，无法区分预设。
const NON_IDENTITY_KEYS: &[&str] = &["listen.enabled"];

/// 当前取值匹配哪个预设；都不匹配返回 `None`（即 `custom`）。
pub fn matching_preset(cfg: &Config) -> Option<PresetId> {
    PRESETS
        .iter()
        .find(|s| {
            s.overrides
                .iter()
                .filter(|(p, _)| !NON_IDENTITY_KEYS.contains(p))
                .all(|(p, val)| get_path(cfg.as_value(), p) == Some(&val.to_json()))
        })
        .map(|s| s.id)
}

/// 判定应写入 `preset` 键的取值：匹配某预设则为其 id，否则 `custom`。
pub fn detect_preset(cfg: &Config) -> &'static str {
    matching_preset(cfg).map_or("custom", PresetId::as_str)
}

/// 改开关后重新判定并写回 `preset`（`set_config` 之后调用）。
pub fn with_detected_preset(cfg: &Config) -> Result<Config, Vec<ConfigIssue>> {
    let mut v = cfg.as_value().clone();
    set_path(&mut v, "preset", json!(detect_preset(cfg)));
    Config::from_value(v)
}

/// 设备档位（恢复推荐用；core 不依赖 capability，app 层把实测档位转成它）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TierLetter {
    A,
    B,
    C,
}

impl TierLetter {
    pub const fn as_str(self) -> &'static str {
        match self {
            TierLetter::A => "A",
            TierLetter::B => "B",
            TierLetter::C => "C",
        }
    }
    pub fn parse(s: &str) -> Option<TierLetter> {
        match s {
            "A" => Some(TierLetter::A),
            "B" => Some(TierLetter::B),
            "C" => Some(TierLetter::C),
            _ => None,
        }
    }
}

/// 档位推荐预设（功能设计 §3：A/B=稳妥发言，C=听+朗读；未检测按默认 `careful`）。
pub fn recommended_preset(tier: Option<TierLetter>) -> PresetId {
    match tier {
        Some(TierLetter::C) => PresetId::ListenVoice,
        _ => PresetId::Careful,
    }
}

/// “恢复推荐设置”保留不动的顶层/子树（点分路径）：密钥与 AI 路由、用户数据、历史、热键、设备、
/// 语言与界面、云端同传方案与听源、实测写入的档位表。历史库本身不在配置里，更不会被触碰。
pub const RESTORE_PRESERVED: &[&str] = &[
    "llm",
    "hotwords",
    "speak.phrases",
    "voice",
    // 语言与界面（bl-04）：语言对、字幕显示、窗口/无障碍偏好都是用户的明确选择，不被“恢复推荐”覆盖。
    "lang",
    "subtitle",
    "ui",
    // 云端同传（bl-04 合入 N-1341）：方案选择、Provider 凭据、首次告知与听源都是用户明确配置；
    // `link` 下没有按档位推荐的项，整棵保留（与 `llm` 保留 Key/路由同一口径）。
    "link",
    "privacy",
    "hotkeys",
    "devices",
    "device",
    "tier_defaults",
    "downloads",
    // 手动档位覆盖（V2-09/N-014）：产品文档约定“恢复推荐设置不清除覆盖”，“恢复自动”是另一个动作。
    "perf.tier_override",
    "background",
    "onboarding",
    // 快捷操作体系（T-0048）：用户场景与“上次/开会时套用”都是用户数据，恢复推荐设置时保留。
    "scenes",
    "last_scene",
    "scene_on_start",
];

/// 恢复推荐设置：以 schema 默认值为底，保留 [`RESTORE_PRESERVED`]，`perf` 取当前档 `tier_defaults`，
/// 预设取该档推荐。
pub fn restore_recommended(
    cfg: &Config,
    tier: Option<TierLetter>,
) -> Result<Config, Vec<ConfigIssue>> {
    let mut v = Config::default().as_value().clone();
    for path in RESTORE_PRESERVED {
        if let Some(keep) = get_path(cfg.as_value(), path) {
            set_path(&mut v, path, keep.clone());
        }
    }
    if let Some(t) = tier {
        let tier_path = format!("tier_defaults.{}", t.as_str());
        let defaults = get_path(&v, &tier_path)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for (k, val) in defaults {
            set_path(&mut v, &format!("perf.{k}"), val);
        }
    }
    apply_to_value(&mut v, recommended_preset(tier));
    Config::from_value(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "sk-test-SECRET-0002";

    fn user_cfg() -> Config {
        let mut v = Config::default().as_value().clone();
        v["llm"]["backends"]["deepseek"]["api_key"] = json!(KEY);
        v["llm"]["tasks"]["translate"]["mode"] = json!("local");
        v["hotkeys"]["hold"] = json!("Ctrl+Alt+H");
        v["hotwords"]["peer"] = json!([{ "term": "Kubernetes", "on": true }]);
        v["speak"]["phrases"] = json!([{ "id": "p1", "label": "好的", "text": "好的，没问题" }]);
        v["privacy"]["retention_days"] = json!(7);
        v["privacy"]["save_history"] = json!(false);
        v["subtitle"]["font_size"] = json!(30);
        v["perf"]["denoise"] = json!(true);
        v["speak"]["max_record_s"] = json!(77);
        Config::from_value(v).unwrap()
    }

    #[test]
    fn preset_table_covers_all_ids_and_is_valid() {
        assert_eq!(PRESETS.len(), PresetId::ALL.len());
        for (s, id) in PRESETS.iter().zip(PresetId::ALL) {
            assert_eq!(s.id, id, "PRESETS 与 ALL 须同序");
            assert_eq!(PresetId::parse(id.as_str()), Some(id));
            let a = apply_preset(&Config::default(), id).unwrap();
            assert_eq!(a.config.get_str("preset"), Some(id.as_str()));
            assert_eq!(matching_preset(&a.config), Some(id));
        }
        assert_eq!(PresetId::parse("custom"), None);
        // 各预设互不相同
        for a in PresetId::ALL {
            for b in PresetId::ALL {
                if a != b {
                    let ca = apply_preset(&Config::default(), a).unwrap().config;
                    assert_ne!(matching_preset(&ca), Some(b));
                }
            }
        }
    }

    #[test]
    fn preset_table_matches_docs() {
        let doc = crate::version::ipc_spec_all();
        for s in PRESETS {
            let row = doc
                .lines()
                .find(|l| l.starts_with(&format!("  | `{}` |", s.id.as_str())))
                .unwrap_or_else(|| panic!("ipc.md 缺预设 {} 的表行", s.id.as_str()));
            for (_, val) in s.overrides {
                let cell = match val {
                    Bool(b) => b.to_string(),
                    Str(s) => (*s).to_string(),
                };
                assert!(row.contains(&cell), "ipc.md 行 {row} 缺取值 {cell}");
            }
        }
    }

    #[test]
    fn preset_overrides_only_listed_keys_and_keeps_rest() {
        let cur = user_cfg();
        let a = apply_preset(&cur, PresetId::SubtitleOnly).unwrap();
        // 差异只在预设表的键与 preset 上
        let mut expect = cur.as_value().clone();
        for (p, val) in PRESETS[0].overrides {
            set_path(&mut expect, p, val.to_json());
        }
        expect["preset"] = json!("subtitle_only");
        assert_eq!(a.config.as_value(), &expect);
        // 路由、热键、密钥不变
        assert_eq!(a.config.get("llm"), cur.get("llm"));
        assert_eq!(a.config.get("hotkeys"), cur.get("hotkeys"));
        assert_eq!(a.config.get_str("llm.backends.deepseek.api_key"), Some(KEY));
        assert_eq!(a.config.get_i64("subtitle.font_size"), Some(30));
        assert_eq!(a.config.get_i64("speak.max_record_s"), Some(77));
    }

    #[test]
    fn preset_changes_list_only_real_differences() {
        let base = Config::default();
        // 默认 listen.enabled=false（UX-8/GC-1），而预设表四个预设都显式开旁听；careful 只剩这一项变化。
        let a = apply_preset(&base, PresetId::Careful).unwrap();
        let keys: Vec<&str> = a.changes.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(
            keys,
            vec!["listen.enabled"],
            "已是稳妥发言：{:?}",
            a.changes
        );
        let b = apply_preset(&base, PresetId::ListenVoice).unwrap();
        let keys: Vec<&str> = b.changes.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(
            keys,
            vec!["listen.enabled", "listen.voice", "speak.trigger"]
        );
        assert_eq!(b.changes[1].before, json!(false));
        assert_eq!(b.changes[1].after, json!(true));
        let f = apply_preset(&base, PresetId::Fast).unwrap();
        let keys: Vec<&str> = f.changes.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(keys, vec!["listen.enabled", "speak.confirm"]);
    }

    #[test]
    fn preset_detect_custom_when_switch_changed() {
        let a = apply_preset(&Config::default(), PresetId::Fast)
            .unwrap()
            .config;
        assert_eq!(detect_preset(&a), "fast");
        let mut v = a.as_value().clone();
        v["speak"]["confirm"] = json!(true); // 变成稳妥发言的取值
        let b = with_detected_preset(&Config::from_value(v).unwrap()).unwrap();
        assert_eq!(b.get_str("preset"), Some("careful"));
        let mut v = a.as_value().clone();
        v["listen"]["voice"] = json!(true); // 不匹配任何预设（fast 是翻译字幕、不朗读）
        let c = with_detected_preset(&Config::from_value(v).unwrap()).unwrap();
        assert_eq!(c.get_str("preset"), Some("custom"));
        // 改预设之外的键不影响
        let mut v = a.as_value().clone();
        v["subtitle"]["font_size"] = json!(40);
        let d = with_detected_preset(&Config::from_value(v).unwrap()).unwrap();
        assert_eq!(d.get_str("preset"), Some("fast"));
    }

    #[test]
    fn preset_detection_ignores_listen_enabled() {
        // ① 全新默认配置（listen.enabled=false，UX-8/GC-1）判为 careful。
        assert_eq!(detect_preset(&Config::default()), "careful");

        // ③ apply_preset 仍按表把 listen.enabled 置 true。
        let applied = apply_preset(&Config::default(), PresetId::Careful)
            .unwrap()
            .config;
        assert_eq!(applied.get_bool("listen.enabled"), Some(true));

        // ② 关掉 listen.enabled 后仍判 careful（它是传输开关，不是预设身份）。
        let mut v = applied.as_value().clone();
        v["listen"]["enabled"] = json!(false);
        let off = Config::from_value(v).unwrap();
        assert_eq!(detect_preset(&off), "careful");

        // ④ 改动 speak.confirm 后判 fast。
        let mut v = applied.as_value().clone();
        v["speak"]["confirm"] = json!(false);
        let fast = Config::from_value(v).unwrap();
        assert_eq!(detect_preset(&fast), "fast");
    }

    #[test]
    fn preset_recommended_by_tier() {
        assert_eq!(recommended_preset(Some(TierLetter::A)), PresetId::Careful);
        assert_eq!(recommended_preset(Some(TierLetter::B)), PresetId::Careful);
        assert_eq!(
            recommended_preset(Some(TierLetter::C)),
            PresetId::ListenVoice
        );
        assert_eq!(recommended_preset(None), PresetId::Careful);
        assert_eq!(TierLetter::parse("B"), Some(TierLetter::B));
        assert_eq!(TierLetter::parse("D"), None);
    }

    #[test]
    fn restore_recommended_keeps_secrets_history_and_user_data() {
        let cur = user_cfg();
        for tier in [None, Some(TierLetter::A), Some(TierLetter::C)] {
            let r = restore_recommended(&cur, tier).unwrap();
            assert_eq!(r.get_str("llm.backends.deepseek.api_key"), Some(KEY));
            assert_eq!(r.get("llm"), cur.get("llm"));
            assert_eq!(r.get("hotkeys"), cur.get("hotkeys"));
            assert_eq!(r.get("hotwords"), cur.get("hotwords"));
            assert_eq!(r.get("speak.phrases"), cur.get("speak.phrases"));
            assert_eq!(r.get("privacy"), cur.get("privacy"));
            assert_eq!(r.get("voice"), cur.get("voice"));
            assert_eq!(r.get("onboarding"), cur.get("onboarding"));
        }
    }

    #[test]
    fn restore_recommended_keeps_language_and_interface_settings() {
        let mut v = user_cfg().as_value().clone();
        v["lang"]["mine"] = json!("en");
        v["lang"]["peer"] = json!("zh");
        v["lang"]["per_sentence"] = json!(true);
        v["lang"]["uncertain"] = json!("drop");
        v["subtitle"]["font_size"] = json!(30);
        v["subtitle"]["show"] = json!("trans");
        v["subtitle"]["opacity"] = json!(0.9);
        v["ui"]["announce_subtitles"] = json!(false);
        v["ui"]["window_frame"]["main"] = json!({
            "monitor_id": 1, "rel_x": 0.1, "rel_y": 0.2, "w": 900, "h": 640
        });
        let cur = Config::from_value(v).unwrap();
        let r = restore_recommended(&cur, Some(TierLetter::C)).unwrap();
        for path in ["lang", "subtitle", "ui"] {
            assert_eq!(r.get(path), cur.get(path), "{path} 应原样保留");
        }
        // 推荐项仍会重置：确认不是“整份配置没动”的假绿。
        assert_eq!(
            r.get_i64("speak.max_record_s"),
            Config::default().get_i64("speak.max_record_s")
        );
    }

    #[test]
    fn restore_recommended_keeps_cloud_link_settings() {
        let mut v = user_cfg().as_value().clone();
        v["link"]["listen"]["scheme"] = json!("cloud");
        v["link"]["listen"]["source"] = json!("both");
        v["link"]["listen"]["room_mic"] = json!("BuiltInMic:1");
        v["link"]["listen"]["apps"] = json!(["us.zoom.xos"]);
        v["link"]["speak"]["scheme"] = json!("cloud");
        v["link"]["cloud"]["provider"] = json!("doubao");
        v["link"]["cloud"]["fallback_local"] = json!(false);
        v["link"]["cloud"]["consent"]["doubao"] = json!(true);
        v["link"]["cloud"]["gemini"]["api_key"] = json!("sk-link-SECRET");
        v["link"]["cloud"]["doubao"]["app_key"] = json!("app-id");
        v["link"]["cloud"]["doubao"]["access_key"] = json!("access-secret");
        let cur = Config::from_value(v).unwrap();
        let r = restore_recommended(&cur, Some(TierLetter::C)).unwrap();
        assert_eq!(
            r.get("link"),
            cur.get("link"),
            "云端同传方案/凭据/听源应原样保留"
        );
        assert_eq!(
            r.get_str("link.cloud.gemini.api_key"),
            Some("sk-link-SECRET")
        );
        assert_eq!(r.get_str("link.listen.source"), Some("both"));
        // 反向断言：非保留项仍按推荐重置。
        assert_eq!(
            r.get_i64("speak.max_record_s"),
            Config::default().get_i64("speak.max_record_s")
        );
    }

    #[test]
    fn restore_recommended_keeps_scenes_and_scene_bookkeeping() {
        let mut v = user_cfg().as_value().clone();
        v["scenes"] =
            json!([{ "id": "s1", "name": "线上大会", "values": {"subtitle": {"font_size": 30}} }]);
        v["last_scene"] = json!("s1");
        v["scene_on_start"] = json!("last");
        v["hotkeys"]["scene_next"] = json!("Ctrl+Alt+J");
        let cur = Config::from_value(v).unwrap();
        let r = restore_recommended(&cur, None).unwrap();
        assert_eq!(r.get("scenes"), cur.get("scenes"));
        assert_eq!(r.get_str("last_scene"), Some("s1"));
        assert_eq!(r.get_str("scene_on_start"), Some("last"));
        assert_eq!(r.get_str("hotkeys.scene_next"), Some("Ctrl+Alt+J"));
    }

    #[test]
    fn restore_recommended_resets_other_settings_and_applies_tier() {
        let cur = user_cfg();
        let def = Config::default();
        let a = restore_recommended(&cur, Some(TierLetter::A)).unwrap();
        assert_eq!(
            a.get_i64("speak.max_record_s"),
            def.get_i64("speak.max_record_s")
        );
        assert_eq!(a.get("perf.forced"), Some(&json!([])));
        assert_eq!(a.get_str("preset"), Some("careful"));
        let c = restore_recommended(&cur, Some(TierLetter::C)).unwrap();
        assert_eq!(c.get_str("perf.diarization"), Some("low"));
        assert_eq!(c.get_str("preset"), Some("listen_voice"));
        assert_eq!(c.get_bool("listen.voice"), Some(true));
        assert_eq!(c.get_str("speak.trigger"), Some("off"));
        // 未检测档位：perf 回到 schema 默认
        let n = restore_recommended(&cur, None).unwrap();
        assert_eq!(n.get_bool("perf.denoise"), Some(false));
    }

    #[test]
    fn restore_recommended_keeps_tier_override() {
        let mut v = user_cfg().as_value().clone();
        v["perf"]["tier_override"] = json!("C");
        let cur = Config::from_value(v).unwrap();
        let r = restore_recommended(&cur, Some(TierLetter::C)).unwrap();
        assert_eq!(r.get_str("perf.tier_override"), Some("C"));
        // 默认 auto 保持 auto
        let r2 = restore_recommended(&user_cfg(), None).unwrap();
        assert_eq!(r2.get_str("perf.tier_override"), Some("auto"));
    }

    #[test]
    fn restore_recommended_uses_measured_tier_defaults_from_config() {
        let mut v = user_cfg().as_value().clone();
        v["tier_defaults"]["B"]["diarization"] = json!("off");
        let cur = Config::from_value(v).unwrap();
        let r = restore_recommended(&cur, Some(TierLetter::B)).unwrap();
        assert_eq!(r.get_str("perf.diarization"), Some("off"));
        assert_eq!(r.get("tier_defaults"), cur.get("tier_defaults"));
    }
}
