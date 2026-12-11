//! 界面记忆状态（V2-1A，07 §G05；`state.json` 的 `ui` 子对象）：纯数据与白名单校验，不做 IO。
//!
//! 这些是"界面自己记一下"的小状态（关闭提示是否看过、上次看到的版本、设置页上次停在哪个标签……），
//! **不进 `config.json`**（不进导出、不随备份迁移、不污染 schema），统一放 `state.json.ui`（C-9）。
//! 写入只能经 [`UiState::apply_patch`]：**白名单键**，未知键 `InvalidKey`，类型/取值不对 `InvalidValue`，
//! 失败时整个补丁一个字都不生效（先在副本上试，成功才替换）。
//!
//! `state.json` 里还预留了 `selftest.last`、`recovery.last_abnormal`、`record.last_receipt` 三块，
//! 由各自的批次（8c/P2/1C-a）后端直接写，**不经 `ui_state_set`**；本模块读写 `ui` 时其余键原样保留。

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use thiserror::Error;

/// 设置页标签（与 07 §C-19 路由 `settings/<tab>` 同集合）。
pub const SETTINGS_TABS: [&str; 6] = ["translate", "speak", "voice", "subtitle", "keys", "adv"];
/// `last_seen_version` 的最大长度。
pub const MAX_VERSION_LEN: usize = 64;
/// `hints_seen` 的最大条数与单条最大长度（防止无限增长）。
pub const MAX_HINTS: usize = 64;
pub const MAX_HINT_LEN: usize = 64;

/// 一条“已看过的一次性提示”（票 #134 6.2）：`(hint id, version)`。
///
/// `version` = 用户看过该提示时的应用版本（“每个版本只提示一次”的判据）。
/// 旧文件里的 `hints_seen: ["id"]` 迁移为 `version: None`（看过、但没记版本），
/// [`UiState::hint_seen`] 对 `None` 一律算已看过——老用户升级后不会被重新打扰。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HintSeen {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

impl HintSeen {
    fn parse(v: &Value) -> Option<Self> {
        // 旧格式：纯字符串 id（迁移）。
        if let Some(id) = v.as_str() {
            return valid_id(id).then(|| Self {
                id: id.to_string(),
                version: None,
            });
        }
        let obj = v.as_object()?;
        let id = obj.get("id")?.as_str()?;
        if !valid_id(id) {
            return None;
        }
        let version = match obj.get("version") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if !s.is_empty() && s.chars().count() <= MAX_VERSION_LEN => {
                Some(s.clone())
            }
            Some(_) => return None,
        };
        Some(Self {
            id: id.to_string(),
            version,
        })
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.chars().count() <= MAX_HINT_LEN
}

/// `ui_state_set` 的失败。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum UiStateError {
    /// 补丁不是对象。
    #[error("patch is not an object")]
    NotObject,
    /// 白名单外的键（含"想借这个口子写别的状态"）。
    #[error("invalid_key:{0}")]
    InvalidKey(String),
    /// 键合法但取值类型/范围不对。
    #[error("invalid_value:{0}")]
    InvalidValue(String),
}

/// 界面记忆状态。字段全带默认；旧文件缺键即默认。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UiState {
    /// 关闭窗口时的"仍在菜单栏运行"提示是否已看过（主窗口，`close-hint` 气泡）。
    pub close_hint_seen: bool,
    /// 引导窗首次关窗 / Esc 的"仍在菜单栏运行"轻提示是否已看过（N-1186：与主窗口独立，互不影响）。
    pub wizard_close_hint_seen: bool,
    /// 上次看到的版本号（用于"升级后只提示一次"）；从没记过=None。
    pub last_seen_version: Option<String>,
    /// 已看过的一次性提示（`(hint id, version)`，去重保序）。“每个版本提示一次”按 id + 当前版本判定。
    pub hints_seen: Vec<HintSeen>,
    /// 设置页上次停留的标签（`translate|speak|voice|subtitle|keys|adv`）；没记过=None。
    pub settings_tab: Option<String>,
    /// 麦克风提示条是否已折叠。
    pub mic_hint_collapsed: bool,
}

impl UiState {
    /// 白名单键（`ui_state_set` 只认这些）。
    pub const KEYS: [&'static str; 6] = [
        "close_hint_seen",
        "wizard_close_hint_seen",
        "last_seen_version",
        "hints_seen",
        "settings_tab",
        "mic_hint_collapsed",
    ];

    /// 该提示在 `version` 这一版是否已经看过（“每个 `(hint id, version)` 只提示一次”的唯一判据）。
    ///
    /// - 同 id 且版本相同 → 看过；
    /// - `version: None`（旧文件迁移来的条目 / 会话内共享标记）→ 一律算看过，老用户升级后不重新打扰；
    /// - 同 id 但版本不同 → 没看过，可在新版本再提示一次。
    pub fn hint_seen(&self, id: &str, version: &str) -> bool {
        self.hints_seen
            .iter()
            .any(|h| h.id == id && h.version.as_deref().is_none_or(|v| v == version))
    }

    /// 从 `state.json` 根对象读 `ui`（容错：缺失/类型不对/坏项都当缺省，不崩）。
    pub fn from_state(root: &Value) -> Self {
        let mut s = Self::default();
        let Some(ui) = root.get("ui").and_then(Value::as_object) else {
            return s;
        };
        // 复用写入口的校验：逐键尝试，坏的忽略（不让一个坏键毁掉其它键）。
        for (k, v) in ui {
            let one = json!({ k.clone(): v.clone() });
            let mut next = s.clone();
            if next.apply_patch(&one).is_ok() {
                s = next;
            }
        }
        s
    }

    /// 写回 `state.json` 根对象（只动 `ui`，其余键原样保留；根不是对象时不动）。
    pub fn write_into(&self, root: &mut Value) {
        let Some(obj) = root.as_object_mut() else {
            return;
        };
        // 已有的 `ui` 里若有本模块不认识的键（新版本写的）原样保留。
        let ui = obj.entry("ui").or_insert_with(|| Value::Object(Map::new()));
        if !ui.is_object() {
            *ui = Value::Object(Map::new());
        }
        if let (Some(dst), Ok(Value::Object(src))) =
            (ui.as_object_mut(), serde_json::to_value(self))
        {
            for (k, v) in src {
                dst.insert(k, v);
            }
        }
    }

    /// 合并补丁。失败时 `self` 不变（先在副本上试）。
    /// 键：`close_hint_seen`/`wizard_close_hint_seen`/`mic_hint_collapsed`（bool）、`last_seen_version`（字符串 ≤64 或 null）、
    /// `settings_tab`（6 个标签之一或 null）、`hints_seen`（每条 `{id, version?}` 或旧格式的纯 id 字符串；
    /// id ≤64 字符、version ≤64 字符；空 id 丢弃；按 `(id, version)` 去重保序；**去重后**超过 64 条时丢弃最早的）。
    pub fn apply_patch(&mut self, patch: &Value) -> Result<(), UiStateError> {
        let obj = patch.as_object().ok_or(UiStateError::NotObject)?;
        // 先整体验键，再赋值：未知键一个都不收。
        if let Some(k) = obj.keys().find(|k| !Self::KEYS.contains(&k.as_str())) {
            return Err(UiStateError::InvalidKey(k.clone()));
        }
        let mut next = self.clone();
        for (k, v) in obj {
            let bad = || UiStateError::InvalidValue(k.clone());
            match k.as_str() {
                "close_hint_seen" => next.close_hint_seen = v.as_bool().ok_or_else(bad)?,
                "wizard_close_hint_seen" => {
                    next.wizard_close_hint_seen = v.as_bool().ok_or_else(bad)?
                }
                "mic_hint_collapsed" => next.mic_hint_collapsed = v.as_bool().ok_or_else(bad)?,
                "last_seen_version" => {
                    next.last_seen_version = match v {
                        Value::Null => None,
                        Value::String(s)
                            if !s.is_empty() && s.chars().count() <= MAX_VERSION_LEN =>
                        {
                            Some(s.clone())
                        }
                        _ => return Err(bad()),
                    }
                }
                "settings_tab" => {
                    next.settings_tab = match v {
                        Value::Null => None,
                        Value::String(s) if SETTINGS_TABS.contains(&s.as_str()) => Some(s.clone()),
                        _ => return Err(bad()),
                    }
                }
                "hints_seen" => {
                    let arr = v.as_array().ok_or_else(bad)?;
                    let mut out: Vec<HintSeen> = Vec::with_capacity(arr.len());
                    // 去重按 `(id, version)`，用 HashSet 保 O(n)；`out` 保留首次出现的顺序。
                    let mut seen: std::collections::HashSet<(String, Option<String>)> =
                        std::collections::HashSet::with_capacity(arr.len());
                    for x in arr {
                        // 空 id 是旧数据/调用方的占位：丢弃，不算坏值。
                        let empty_id = x
                            .get("id")
                            .and_then(Value::as_str)
                            .is_some_and(str::is_empty)
                            || x.as_str().is_some_and(str::is_empty);
                        let Some(h) = HintSeen::parse(x) else {
                            if empty_id {
                                continue;
                            }
                            return Err(bad());
                        };
                        if seen.insert((h.id.clone(), h.version.clone())) {
                            out.push(h);
                        }
                    }
                    // 上限按去重后的条目数计；超过时丢弃最早的，保序保留其余（不是入参上限）。
                    if out.len() > MAX_HINTS {
                        out.drain(0..out.len() - MAX_HINTS);
                    }
                    next.hints_seen = out;
                }
                _ => return Err(UiStateError::InvalidKey(k.clone())),
            }
        }
        *self = next;
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn default_is_empty() {
        let s = UiState::default();
        assert!(!s.close_hint_seen && !s.wizard_close_hint_seen && !s.mic_hint_collapsed);
        assert!(s.last_seen_version.is_none() && s.settings_tab.is_none());
        assert!(s.hints_seen.is_empty());
        assert_eq!(UiState::from_state(&json!({})), s);
        assert_eq!(UiState::from_state(&json!({"ui": 3})), s);
    }

    #[test]
    fn patch_roundtrip_all_keys() {
        let mut s = UiState::default();
        s.apply_patch(&json!({
            "close_hint_seen": true,
            "wizard_close_hint_seen": true,
            "last_seen_version": "1.2.3",
            "hints_seen": ["a", "b", "a"],
            "settings_tab": "adv",
            "mic_hint_collapsed": true
        }))
        .unwrap();
        assert!(s.close_hint_seen && s.mic_hint_collapsed && s.wizard_close_hint_seen);
        assert_eq!(s.last_seen_version.as_deref(), Some("1.2.3"));
        assert_eq!(
            s.hints_seen,
            vec![
                HintSeen {
                    id: "a".into(),
                    version: None
                },
                HintSeen {
                    id: "b".into(),
                    version: None
                },
            ],
            "旧格式字符串迁移为 (id, 无版本)；去重保序"
        );
        assert_eq!(s.settings_tab.as_deref(), Some("adv"));
        // 写进 state.json 再读回
        let mut root = json!({"tier": "B", "quick_mru": [1], "ui": {"future_key": 1}});
        s.write_into(&mut root);
        assert_eq!(root["tier"], "B", "其它键原样保留");
        assert_eq!(root["ui"]["future_key"], 1, "ui 里不认识的键原样保留");
        assert_eq!(UiState::from_state(&root), s);
        // null 清除
        s.apply_patch(&json!({"settings_tab": null, "last_seen_version": null}))
            .unwrap();
        assert!(s.settings_tab.is_none() && s.last_seen_version.is_none());
    }

    #[test]
    fn whitelist_rejects_unknown_keys_and_applies_nothing() {
        let mut s = UiState::default();
        let before = s.clone();
        // 同一补丁里有合法键+未知键：整个不生效
        let e = s
            .apply_patch(&json!({"close_hint_seen": true, "selftest": {"last": 1}}))
            .unwrap_err();
        assert_eq!(e, UiStateError::InvalidKey("selftest".into()));
        assert_eq!(s, before);
        for k in [
            "record",
            "recovery",
            "benchmark",
            "tier",
            "quick_mru",
            "state_version",
            "window_frame",
            "ui",
        ] {
            assert_eq!(
                s.apply_patch(&json!({ k: 1 })),
                Err(UiStateError::InvalidKey(k.into())),
                "{k}"
            );
        }
        assert_eq!(s.apply_patch(&json!([1])), Err(UiStateError::NotObject));
    }

    #[test]
    fn invalid_values_are_rejected_atomically() {
        let mut s = UiState::default();
        let bad = [
            json!({"close_hint_seen": "yes"}),
            json!({"wizard_close_hint_seen": "yes"}),
            json!({"mic_hint_collapsed": 1}),
            json!({"last_seen_version": ""}),
            json!({"last_seen_version": 3}),
            json!({"settings_tab": "history"}),
            json!({"settings_tab": 1}),
            json!({"hints_seen": "a"}),
            json!({"hints_seen": [1]}),
            json!({"hints_seen": [{"id": "a", "version": ""}]}),
            json!({"hints_seen": [{"version": "1.0"}]}),
        ];
        for p in bad {
            let before = s.clone();
            assert!(
                matches!(s.apply_patch(&p), Err(UiStateError::InvalidValue(_))),
                "{p}"
            );
            assert_eq!(s, before, "{p} 不得部分生效");
        }
        for t in SETTINGS_TABS {
            s.apply_patch(&json!({ "settings_tab": t })).unwrap();
        }
    }

    #[test]
    fn close_hint_write_is_idempotent_and_shared() {
        // 票 37（WA-11）：主窗口与引导关窗/Esc 共用同一键；重复写为真必须保持为真、不报错。
        let mut s = UiState::default();
        assert!(!s.close_hint_seen);
        s.apply_patch(&json!({"close_hint_seen": true})).unwrap();
        assert!(s.close_hint_seen);
        s.apply_patch(&json!({"close_hint_seen": true})).unwrap();
        assert!(s.close_hint_seen, "已看过就是已看过，重复写入不得回退");
        // 写回 state.json 后再读，仍是已看过（两个入口下一次都读同一个值）。
        let mut root = json!({});
        s.write_into(&mut root);
        assert!(UiState::from_state(&root).close_hint_seen);
    }

    #[test]
    fn wizard_close_hint_is_independent_from_main_close_hint() {
        // N-1186：主窗口与引导各记各的；一边看过不影响另一边。
        let mut s = UiState::default();
        s.apply_patch(&json!({"close_hint_seen": true})).unwrap();
        assert!(s.close_hint_seen);
        assert!(
            !s.wizard_close_hint_seen,
            "主窗口看过不得让向导跳过自己的首次提示"
        );

        let mut s = UiState::default();
        s.apply_patch(&json!({"wizard_close_hint_seen": true}))
            .unwrap();
        assert!(s.wizard_close_hint_seen);
        assert!(!s.close_hint_seen, "向导看过不得让主窗口跳过自己的首次提示");

        // 落盘再读也保持互不影响。
        let mut root = json!({});
        s.write_into(&mut root);
        let again = UiState::from_state(&root);
        assert!(again.wizard_close_hint_seen && !again.close_hint_seen);
    }

    #[test]
    fn from_state_ignores_bad_keys_but_keeps_good_ones() {
        let root = json!({"ui": {"close_hint_seen": true, "wizard_close_hint_seen": true, "settings_tab": "nope", "hints_seen": ["a"], "zzz": 1}});
        let s = UiState::from_state(&root);
        assert!(s.close_hint_seen && s.wizard_close_hint_seen);
        assert_eq!(s.settings_tab, None);
        assert_eq!(
            s.hints_seen,
            vec![HintSeen {
                id: "a".into(),
                version: None
            }]
        );
    }

    // ───── HUD-2（票 #134 6.2）：一次性提示按 (hint id, version) 记录，每个版本最多提示一次 ─────

    #[test]
    fn hints_cap_counts_after_dedup_not_before() {
        let mut s = UiState::default();
        // 上限按去重后的条目数计：65 条里有一条重复 = 64 条，不能整批拒绝。
        let mut list: Vec<Value> = (0..MAX_HINTS)
            .map(|i| json!({"id": format!("h{i}"), "version": "1.0.0"}))
            .collect();
        list.push(json!({"id": "h0", "version": "1.0.0"}));
        s.apply_patch(&json!({"hints_seen": list}))
            .expect("去重后 64 条，不该整批拒绝");
        assert_eq!(s.hints_seen.len(), MAX_HINTS);
        assert_eq!(s.hints_seen[0].id, "h0", "去重保序");

        // 去重后仍超过 64：丢弃最早的，保留其余且保序。
        let many: Vec<Value> = (0..MAX_HINTS + 2)
            .map(|i| json!({"id": format!("n{i}"), "version": "1.0.0"}))
            .collect();
        s.apply_patch(&json!({"hints_seen": many})).unwrap();
        assert_eq!(s.hints_seen.len(), MAX_HINTS);
        assert_eq!(s.hints_seen[0].id, "n2", "最早的条目先丢");
        assert_eq!(
            s.hints_seen[MAX_HINTS - 1].id,
            format!("n{}", MAX_HINTS + 1),
            "保留最新的条目"
        );
    }

    /// 大输入：3 万条 id 必须线性完成（旧实现 O(n²) = 4.5 亿次比较，会在锁内卡住）。
    /// 断言条数上限与保留最新的 64 条；时间上限取宽裕的 2 秒，区分度远大于机器差异。
    #[test]
    fn hints_dedupe_scales_to_thirty_thousand_ids() {
        let list: Vec<Value> = (0..30_000)
            .map(|i| json!({"id": format!("hint-{i}"), "version": "1.0.0"}))
            .collect();
        let mut s = UiState::default();
        let started = std::time::Instant::now();
        s.apply_patch(&json!({"hints_seen": list})).unwrap();
        let elapsed = started.elapsed();
        assert_eq!(s.hints_seen.len(), MAX_HINTS);
        assert_eq!(s.hints_seen[0].id, format!("hint-{}", 30_000 - MAX_HINTS));
        assert_eq!(s.hints_seen[MAX_HINTS - 1].id, "hint-29999");
        assert!(
            elapsed < std::time::Duration::from_secs(2),
            "3 万条去重耗时过长：{elapsed:?}"
        );
    }

    #[test]
    fn hints_empty_ids_are_dropped_not_written() {
        let mut s = UiState::default();
        s.apply_patch(&json!({
            "hints_seen": ["", {"id": ""}, {"id": "a", "version": "1.0.0"}]
        }))
        .expect("空 id 是占位，丢弃而不是判坏值");
        assert_eq!(s.hints_seen.len(), 1);
        assert_eq!(s.hints_seen[0].id, "a");
        // 文件里的旧数据同样在迁移时丢弃空 id。
        let root = json!({"ui": {"hints_seen": ["", {"id": ""}, "b"]}});
        let migrated = UiState::from_state(&root);
        assert_eq!(migrated.hints_seen.len(), 1);
        assert!(migrated.hint_seen("b", "9.9.9"));
    }

    #[test]
    fn hud2_hint_is_once_per_id_and_version() {
        let mut s = UiState::default();
        // 两个提示分别在第 1、2 版被看过；互不影响。
        s.apply_patch(&json!({
            "hints_seen": [
                {"id": "a", "version": "1.0.0"},
                {"id": "b", "version": "2.0.0"}
            ]
        }))
        .unwrap();
        assert!(s.hint_seen("a", "1.0.0"), "同一版本不再提示");
        assert!(!s.hint_seen("a", "1.0.1"), "升级到下一版后再提示一次");
        assert!(!s.hint_seen("b", "1.0.0"), "另一个提示的版本独立");
        assert!(s.hint_seen("b", "2.0.0"));
        // 在新版本再次标记：原条目被替换为该版本，旧版本记录不再堆积。
        s.apply_patch(&json!({"hints_seen": [
            {"id": "a", "version": "1.0.1"},
            {"id": "b", "version": "2.0.0"}
        ]}))
        .unwrap();
        assert!(s.hint_seen("a", "1.0.1"));
        assert!(
            !s.hint_seen("a", "1.0.0"),
            "看过的那一版已经过去，不冒充本版"
        );
    }

    #[test]
    fn hud2_migration_keeps_legacy_dismissed_hints_hidden() {
        // 变更前的 state.json：hints_seen 是纯字符串数组。迁移后不得把用户已关掉的提示重新弹出来。
        let root = json!({"ui": {"hints_seen": ["subtitle_discovery", "menu_bar_hint"]}});
        let s = UiState::from_state(&root);
        assert!(s.hint_seen("subtitle_discovery", "9.9.9"));
        assert!(
            s.hint_seen("subtitle_discovery", "0.0.1"),
            "旧条目对所有版本都算看过"
        );
        assert!(s.hint_seen("menu_bar_hint", "9.9.9"));
        assert!(!s.hint_seen("never_seen", "9.9.9"));
        // 写回后再读仍是同一份（迁移不丢条目）。
        let mut back = json!({});
        s.write_into(&mut back);
        assert_eq!(UiState::from_state(&back), s);
    }
}
