//! 场景（Scene）与快捷操作的纯逻辑（T-0048a）。零平台、无 IO、非测试代码不 `unwrap`。
//!
//! 契约：`spec/ipc.md`「快捷操作体系」、`spec/config.schema.json`（`scenes`/`last_scene`/`scene_on_start`）、
//! `PRODUCT.md` §3。本模块只做“配置 → 配置”的纯函数：
//! - [`extract`]：按白名单（五个分组）从当前配置截取子集；
//! - [`plan_apply`]/[`apply_scene`]：逐键跳过规则（后端不存在/声音包缺失/隐私/需确认/语言不支持）后一次性写入；
//! - [`is_dirty`]/[`state`]：“当前场景（已改动）”判定；
//! - [`UndoLog`]：仅最近一次、10 秒、被后改的键不覆盖的撤销回执；
//! - 场景增删改（[`save`]/[`update`]/[`delete`]/[`restore_deleted`]）与 [`lang_swap`]；
//! - 内置场景 = 预设表常量（复用 [`crate::preset::PRESETS`]，`builtin.x` 等价 `apply_preset`）；
//! - [`Mru`]：`state.json.quick_mru`（最近使用）的纯数据与排序。
//!
//! 白名单由 `config.schema.json` 的 `scenes[].values`（`additionalProperties:false`）强制；这里的 [`WHITELIST`]
//! 与它一致（测试 `scene_schema_leaf_matches_config` 守护：叶子约束与对应 config 键一致且不带 `default`）。

use crate::config::{Config, ConfigIssue};
use crate::langs::LangRegistry;
use crate::preset::{self, get_path, set_path, PresetId, PresetValue, PRESETS};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

/// 用户场景上限。
pub const MAX_SCENES: usize = 12;
/// 名字长度上限（字符数）。
pub const MAX_NAME_CHARS: usize = 20;
/// 撤销回执有效期（毫秒）。
pub const UNDO_TTL_MS: u64 = 10_000;
/// `quick_mru` 最多保留条数。
pub const MRU_MAX: usize = 30;
/// 内置场景 id 前缀。
pub const BUILTIN_PREFIX: &str = "builtin.";

// ───────────── 白名单与分组 ─────────────

/// 场景保存/套用的五个分组（`scene_save{groups}` 的取值）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Group {
    Lang,
    Io,
    Voice,
    Ai,
    Subtitle,
}

impl Group {
    pub const ALL: [Group; 5] = [
        Group::Lang,
        Group::Io,
        Group::Voice,
        Group::Ai,
        Group::Subtitle,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Group::Lang => "lang",
            Group::Io => "io",
            Group::Voice => "voice",
            Group::Ai => "ai",
            Group::Subtitle => "subtitle",
        }
    }

    /// 该分组包含的配置键（点分路径）。
    pub const fn keys(self) -> &'static [&'static str] {
        match self {
            Group::Lang => &["lang.peer", "lang.mine"],
            Group::Io => &[
                "listen.enabled",
                "listen.voice",
                "speak.trigger",
                "speak.confirm",
                "speak.output",
            ],
            Group::Voice => &["speak.voice", "voice.fixed_voice", "voice.speed"],
            Group::Ai => &[
                "llm.tasks.translate.mode",
                "llm.tasks.translate.primary",
                "llm.tasks.translate.fallback",
                "link.listen.scheme",
                "link.speak.scheme",
                "link.cloud.provider",
            ],
            Group::Subtitle => &[
                "subtitle.mode",
                "subtitle.show",
                "subtitle.font_size",
                "subtitle.font_size_raw",
                "subtitle.opacity",
                "subtitle.max_lines",
                "subtitle.speaker_style",
            ],
        }
    }
}

/// 全部白名单键（按分组顺序）。
pub fn whitelist() -> Vec<&'static str> {
    Group::ALL
        .iter()
        .flat_map(|g| g.keys().iter().copied())
        .collect()
}

fn order_of(key: &str) -> usize {
    whitelist()
        .iter()
        .position(|k| *k == key)
        .unwrap_or(usize::MAX)
}

/// 把嵌套对象展平成（点分路径，叶子值）。对象递归，其余（含数组、null）都是叶子。
fn flatten(v: &Value, prefix: &str, out: &mut Vec<(String, Value)>) {
    match v {
        Value::Object(m) => {
            for (k, c) in m {
                let p = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                flatten(c, &p, out);
            }
        }
        leaf => out.push((prefix.to_string(), leaf.clone())),
    }
}

/// 场景 `values` 的叶子（按白名单顺序；不在白名单内的键会被丢弃）。
pub fn leaves(values: &Value) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    flatten(values, "", &mut out);
    out.retain(|(k, _)| order_of(k) != usize::MAX);
    out.sort_by_key(|(k, _)| order_of(k));
    out
}

/// 按分组从当前配置截取子集（只含当前配置里存在的白名单键）。
pub fn extract(cfg: &Config, groups: &[Group]) -> Value {
    let mut v = json!({});
    for g in Group::ALL {
        if !groups.contains(&g) {
            continue;
        }
        for k in g.keys() {
            if let Some(val) = get_path(cfg.as_value(), k) {
                set_path(&mut v, k, val.clone());
            }
        }
    }
    v
}

// ───────────── 场景 ─────────────

/// 一个场景（内置或用户）。
#[derive(Debug, Clone, PartialEq)]
pub struct Scene {
    pub id: String,
    pub name: String,
    pub builtin: bool,
    pub pinned: bool,
    pub hotkey: Option<String>,
    /// 创建时间（Unix 毫秒；内置场景为 None）。
    pub created_at: Option<i64>,
    /// 配置子集（与 config 同形，可直接当 merge patch）。
    pub values: Value,
}

impl Scene {
    /// 配置里的存储形态（schema `scenes[]` 的一项；不含 `builtin`）。
    pub fn to_config_value(&self) -> Value {
        let mut m = Map::new();
        m.insert("id".into(), json!(self.id));
        m.insert("name".into(), json!(self.name));
        if self.pinned {
            m.insert("pinned".into(), json!(true));
        }
        if let Some(h) = &self.hotkey {
            m.insert("hotkey".into(), json!(h));
        }
        if let Some(c) = self.created_at {
            m.insert("created_at".into(), json!(c));
        }
        m.insert("values".into(), self.values.clone());
        Value::Object(m)
    }

    /// 从配置里的一项读出（缺字段按空处理；调用方的配置已过 schema 校验）。
    pub fn from_config_value(v: &Value) -> Option<Scene> {
        Some(Scene {
            id: v.get("id")?.as_str()?.to_string(),
            name: v.get("name")?.as_str()?.to_string(),
            builtin: false,
            pinned: v.get("pinned").and_then(Value::as_bool).unwrap_or(false),
            hotkey: v
                .get("hotkey")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            created_at: v.get("created_at").and_then(Value::as_i64),
            values: v.get("values").cloned().unwrap_or_else(|| json!({})),
        })
    }
}

/// 内置场景显示名（与 `settings.preset.*` 文案一致）。
pub const fn builtin_name(id: PresetId) -> &'static str {
    match id {
        PresetId::SubtitleOnly => "只看字幕",
        PresetId::ListenVoice => "听+朗读",
        PresetId::Careful => "稳妥发言",
        PresetId::Fast => "快速发言",
    }
}

/// 内置场景 id（`builtin.<预设 id>`）。
pub fn builtin_id(id: PresetId) -> String {
    format!("{BUILTIN_PREFIX}{}", id.as_str())
}

/// 4 个内置场景（固定顺序；`values` 即预设表覆盖的键）。
pub fn builtin_scenes() -> Vec<Scene> {
    PresetId::ALL
        .iter()
        .filter_map(|id| {
            let spec = PRESETS.iter().find(|s| s.id == *id)?;
            let mut values = json!({});
            for (path, val) in spec.overrides {
                let j = match val {
                    PresetValue::Bool(b) => json!(b),
                    PresetValue::Str(s) => json!(s),
                };
                set_path(&mut values, path, j);
            }
            Some(Scene {
                id: builtin_id(*id),
                name: builtin_name(*id).to_string(),
                builtin: true,
                pinned: false,
                hotkey: None,
                created_at: None,
                values,
            })
        })
        .collect()
}

/// 配置里的用户场景（按存储顺序）。
pub fn user_scenes(cfg: &Config) -> Vec<Scene> {
    cfg.get("scenes")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Scene::from_config_value).collect())
        .unwrap_or_default()
}

/// 按 id 找场景（内置或用户）。
pub fn find(cfg: &Config, id: &str) -> Option<Scene> {
    if id.starts_with(BUILTIN_PREFIX) {
        return builtin_scenes().into_iter().find(|s| s.id == id);
    }
    user_scenes(cfg).into_iter().find(|s| s.id == id)
}

/// 用户场景排序：置顶 → 最近使用（`quick_mru`）→ 原存储顺序。
pub fn order_user_scenes(scenes: Vec<Scene>, mru: &Mru) -> Vec<Scene> {
    let mut keyed: Vec<(usize, Scene)> = scenes.into_iter().enumerate().collect();
    keyed.sort_by(|(ia, a), (ib, b)| {
        let la = mru.last_used(&format!("scene.{}", a.id)).unwrap_or(0);
        let lb = mru.last_used(&format!("scene.{}", b.id)).unwrap_or(0);
        b.pinned.cmp(&a.pinned).then(lb.cmp(&la)).then(ia.cmp(ib))
    });
    keyed.into_iter().map(|(_, s)| s).collect()
}

/// 循环切换的稳定顺序：用户场景在前（置顶 → 存储顺序，**不含最近使用**），内置预设在后。
///
/// 不能含 MRU：套用后 `touch` 会把刚套用的场景提到最前，循环就只会在最近两个之间来回。
pub fn cycle_order(cfg: &Config) -> Vec<Scene> {
    let mut users = user_scenes(cfg);
    users.sort_by_key(|s| std::cmp::Reverse(s.pinned)); // 稳定排序：同组保持存储顺序
    users.extend(builtin_scenes());
    users
}

/// `hotkeys.scene_next` 的目标：当前场景的下一个（无当前场景则取第一个）。
pub fn next_scene(cfg: &Config) -> Option<Scene> {
    let all = cycle_order(cfg);
    if all.is_empty() {
        return None;
    }
    let cur = cfg
        .get("last_scene")
        .and_then(Value::as_str)
        .and_then(|id| all.iter().position(|s| s.id == id));
    let idx = cur.map_or(0, |i| (i + 1) % all.len());
    all.get(idx).cloned()
}

// ───────────── 套用 ─────────────

/// 套用时的环境（预留扩展位；当前无外部依赖）。
#[derive(Debug, Clone, Copy, Default)]
pub struct ApplyEnv<'a> {
    _marker: std::marker::PhantomData<&'a ()>,
}

/// 被跳过的原因（前端按 reason 映射白话与出路按钮）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    BackendMissing,
    BlockedByPrivacy,
    NeedsAck,
    LangUnsupported,
}

impl SkipReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            SkipReason::BackendMissing => "backend_missing",
            SkipReason::BlockedByPrivacy => "blocked_by_privacy",
            SkipReason::NeedsAck => "needs_ack",
            SkipReason::LangUnsupported => "lang_unsupported",
        }
    }
}

/// 一条被跳过的键。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skipped {
    pub key: String,
    pub reason: SkipReason,
}

/// 一次键的改动（撤销用；`before` 缺失记为 null）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeyEdit {
    pub key: String,
    pub before: Value,
    pub after: Value,
}

/// 套用计划（不改配置）。
#[derive(Debug, Clone, PartialEq)]
pub struct ApplyPlan {
    /// 真正会改变的叶子（不含 `last_scene`/`preset` 这类附带键）。
    pub edits: Vec<KeyEdit>,
    pub skipped: Vec<Skipped>,
    /// 语言对是否改变（需要清空翻译上下文）。
    pub lang_changed: bool,
}

/// 后端是否本地/离线（本地后端 base_url 只允许回环地址；system_mt 完全离线，均不算云）。
fn is_local_kind(kind: &str) -> bool {
    matches!(kind, "ollama" | "lmstudio" | "system_mt")
}

fn backend_exists(cfg: &Config, name: &str) -> bool {
    cfg.get("llm.backends")
        .and_then(Value::as_object)
        .is_some_and(|m| m.contains_key(name))
}

fn backend_is_cloud(cfg: &Config, name: &str) -> bool {
    let kind = cfg
        .get("llm.backends")
        .and_then(|b| b.get(name))
        .and_then(|b| b.get("kind"))
        .and_then(Value::as_str)
        .unwrap_or("deepseek");
    !is_local_kind(kind)
}

/// 计算把 `values` 套到 `cfg` 上会发生什么（逐键跳过规则，见 `快捷操作体系.md` §3.3）。
pub fn plan_apply(cfg: &Config, values: &Value, _env: &ApplyEnv<'_>) -> ApplyPlan {
    let mut accepted: Vec<(String, Value)> = Vec::new();
    let mut skipped: Vec<Skipped> = Vec::new();
    let registry = LangRegistry::builtin().ok();
    for (k, v) in leaves(values) {
        let skip = |reason| Skipped {
            key: k.clone(),
            reason,
        };
        let bad = match k.as_str() {
            "lang.peer" | "lang.mine" => {
                let ok = match (registry, v.as_str()) {
                    (Some(r), Some(code)) => r.require_enabled(code).is_ok(),
                    _ => false,
                };
                (!ok).then(|| skip(SkipReason::LangUnsupported))
            }
            "llm.tasks.translate.primary" | "llm.tasks.translate.fallback" => match v.as_str() {
                Some(name) if !backend_exists(cfg, name) => Some(skip(SkipReason::BackendMissing)),
                _ => None,
            },
            _ => None,
        };
        match bad {
            Some(s) => skipped.push(s),
            None => accepted.push((k, v)),
        }
    }

    let pick = |accepted: &[(String, Value)], key: &str| -> Option<Value> {
        accepted
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
            .or_else(|| get_path(cfg.as_value(), key).cloned())
    };

    // 隐私：never_cloud_fallback 开启时，场景不得把翻译路由指向云后端（整组 AI 路由键都不套）。
    if cfg.get_bool("llm.never_cloud_fallback").unwrap_or(false)
        && accepted.iter().any(|(k, _)| k.starts_with("llm."))
    {
        let mode = pick(&accepted, "llm.tasks.translate.mode");
        let primary = pick(&accepted, "llm.tasks.translate.primary");
        let fallback = pick(&accepted, "llm.tasks.translate.fallback");
        let cloud = |v: &Option<Value>| {
            v.as_ref()
                .and_then(Value::as_str)
                .is_some_and(|n| backend_is_cloud(cfg, n))
        };
        // 比路由器更严（有意保守）：不看 mode 字符串，主后端是云就拒绝（mode=local + 云 primary 也不放行）。
        let routes_cloud = cloud(&primary)
            || (mode.as_ref().and_then(Value::as_str) == Some("primary_fallback")
                && cloud(&fallback));
        if routes_cloud {
            accepted.retain(|(k, _)| {
                if k.starts_with("llm.") {
                    skipped.push(Skipped {
                        key: k.clone(),
                        reason: SkipReason::BlockedByPrivacy,
                    });
                    false
                } else {
                    true
                }
            });
        }
    }

    // 需确认：live + 不确认直接发 且 未做过二次确认 → 保留确认（跳过 confirm；confirm 不在场景里则跳过 trigger）。
    let confirm = pick(&accepted, "speak.confirm").and_then(|v| v.as_bool());
    let trigger = pick(&accepted, "speak.trigger");
    if confirm == Some(false)
        && trigger.as_ref().and_then(Value::as_str) == Some("live")
        && !cfg.get_bool("speak.live_auto_ack").unwrap_or(false)
    {
        let in_scene =
            |accepted: &[(String, Value)], key: &str| accepted.iter().any(|(k, _)| k == key);
        let drop_key = if in_scene(&accepted, "speak.confirm") {
            "speak.confirm"
        } else {
            "speak.trigger"
        };
        // 只有被丢弃的键确实来自该场景时才记（否则是当前配置的历史状态，与场景无关）。
        if in_scene(&accepted, drop_key) {
            accepted.retain(|(k, _)| k != drop_key);
            skipped.push(Skipped {
                key: drop_key.to_string(),
                reason: SkipReason::NeedsAck,
            });
        }
    }

    let mut edits = Vec::new();
    for (k, v) in accepted {
        let before = get_path(cfg.as_value(), &k).cloned().unwrap_or(Value::Null);
        if before != v {
            edits.push(KeyEdit {
                key: k,
                before,
                after: v,
            });
        }
    }
    let lang_changed = edits.iter().any(|e| e.key.starts_with("lang."));
    ApplyPlan {
        edits,
        skipped,
        lang_changed,
    }
}

/// “已改动”：套用该场景还会改变当前配置（被跳过的键不算）。
pub fn is_dirty(cfg: &Config, scene: &Scene, env: &ApplyEnv<'_>) -> bool {
    !plan_apply(cfg, &scene.values, env).edits.is_empty()
}

/// 场景状态（`SceneState`）：`current_id` = 仍存在的 `last_scene`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SceneState {
    pub current_id: Option<String>,
    pub dirty: bool,
}

/// 当前场景状态；`last_scene` 指向已不存在的场景时视为没有当前场景。
pub fn state(cfg: &Config, env: &ApplyEnv<'_>) -> SceneState {
    let found = cfg
        .get_str("last_scene")
        .filter(|s| !s.is_empty())
        .and_then(|id| find(cfg, id));
    match found {
        Some(s) => SceneState {
            dirty: is_dirty(cfg, &s, env),
            current_id: Some(s.id),
        },
        None => SceneState {
            current_id: None,
            dirty: false,
        },
    }
}

fn issues_to_vec(is: Vec<ConfigIssue>) -> Vec<String> {
    is.into_iter().map(|i| i.path).collect()
}

/// 套用结果。
#[derive(Debug, Clone, PartialEq)]
pub struct SceneApplied {
    pub config: Config,
    /// 面向用户的改动（至多界面取前 3 项）；不含 `last_scene`/`preset`。
    pub changes: Vec<KeyEdit>,
    pub skipped: Vec<Skipped>,
    /// 撤销用的全部键改动（含 `last_scene`/`preset`）。
    pub edits: Vec<KeyEdit>,
    pub lang_changed: bool,
}

/// 写入某些叶子并刷新 `preset`，返回新配置与附带键的改动。
fn commit_edits(
    cfg: &Config,
    leaf_edits: &[KeyEdit],
    last_scene: Option<Value>,
) -> Result<(Config, Vec<KeyEdit>), Vec<String>> {
    let mut v = cfg.as_value().clone();
    let mut all: Vec<KeyEdit> = leaf_edits.to_vec();
    for e in leaf_edits {
        set_path(&mut v, &e.key, e.after.clone());
    }
    if let Some(ls) = last_scene {
        let before = get_path(&v, "last_scene").cloned().unwrap_or(Value::Null);
        if before != ls {
            all.push(KeyEdit {
                key: "last_scene".into(),
                before,
                after: ls.clone(),
            });
        }
        set_path(&mut v, "last_scene", ls);
    }
    let prev_preset = get_path(&v, "preset").cloned().unwrap_or(Value::Null);
    let cand = Config::from_value(v).map_err(issues_to_vec)?;
    let next = preset::with_detected_preset(&cand).map_err(issues_to_vec)?;
    let now_preset = next.get("preset").cloned().unwrap_or(Value::Null);
    if now_preset != prev_preset {
        all.push(KeyEdit {
            key: "preset".into(),
            before: prev_preset,
            after: now_preset,
        });
    }
    Ok((next, all))
}

/// 套用一个场景：逐键跳过后一次写入，写 `last_scene` 并重判 `preset`。
///
/// `builtin.x` 与 [`preset::apply_preset`] 等价（同一套键；另多写一个 `last_scene`）。
pub fn apply_scene(
    cfg: &Config,
    scene: &Scene,
    env: &ApplyEnv<'_>,
) -> Result<SceneApplied, Vec<String>> {
    let plan = plan_apply(cfg, &scene.values, env);
    let (config, edits) = commit_edits(cfg, &plan.edits, Some(json!(scene.id)))?;
    Ok(SceneApplied {
        config,
        changes: plan.edits,
        skipped: plan.skipped,
        edits,
        lang_changed: plan.lang_changed,
    })
}

/// 互换 `lang.peer` / `lang.mine`（带撤销用的改动；两者相同则无改动）。
pub fn lang_swap(cfg: &Config) -> Result<(Config, Vec<KeyEdit>), Vec<String>> {
    let peer = cfg.get_str("lang.peer").unwrap_or("en").to_string();
    let mine = cfg.get_str("lang.mine").unwrap_or("zh").to_string();
    if peer == mine {
        return Ok((cfg.clone(), Vec::new()));
    }
    let edits = vec![
        KeyEdit {
            key: "lang.peer".into(),
            before: json!(peer),
            after: json!(mine),
        },
        KeyEdit {
            key: "lang.mine".into(),
            before: json!(mine),
            after: json!(peer),
        },
    ];
    commit_edits(cfg, &edits, None)
}

/// 单个键的切换（开关类快捷项用）：返回新配置与改动。
pub fn set_leaf(
    cfg: &Config,
    key: &str,
    after: Value,
) -> Result<(Config, Vec<KeyEdit>), Vec<String>> {
    let before = get_path(cfg.as_value(), key)
        .cloned()
        .unwrap_or(Value::Null);
    if before == after {
        return Ok((cfg.clone(), Vec::new()));
    }
    commit_edits(
        cfg,
        &[KeyEdit {
            key: key.to_string(),
            before,
            after,
        }],
        None,
    )
}

/// 「听译文」开关的目标值：已开 → 关；否则 → 开（独立布尔，不再有「仅朗读」三态）。
pub fn listen_voice_target(cfg: &Config) -> bool {
    !cfg.get_bool("listen.voice").unwrap_or(false)
}

// ───────────── 场景增删改 ─────────────

/// 场景操作失败（`detail` 是固定标签，直接进 `E_INTERNAL.detail`）。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SceneError {
    #[error("scene_name_invalid")]
    NameInvalid,
    #[error("scene_name_taken")]
    NameTaken,
    #[error("scene_limit")]
    Limit,
    #[error("scene_not_found")]
    NotFound,
    #[error("scene_builtin_readonly")]
    BuiltinReadonly,
    #[error("scene_live_unconfirmed")]
    LiveUnconfirmed,
    #[error("scene_no_groups")]
    NoGroups,
    #[error("scene_invalid")]
    Invalid(Vec<String>),
}

impl SceneError {
    /// 固定标签（诊断包用，不含用户文本）。
    pub fn detail(&self) -> &'static str {
        match self {
            SceneError::NameInvalid => "scene_name_invalid",
            SceneError::NameTaken => "scene_name_taken",
            SceneError::Limit => "scene_limit",
            SceneError::NotFound => "scene_not_found",
            SceneError::BuiltinReadonly => "scene_builtin_readonly",
            SceneError::LiveUnconfirmed => "scene_live_unconfirmed",
            SceneError::NoGroups => "scene_no_groups",
            SceneError::Invalid(_) => "scene_invalid",
        }
    }
}

fn norm_name(s: &str) -> String {
    s.trim().to_lowercase()
}

fn check_name(name: &str, others: &[Scene]) -> Result<String, SceneError> {
    let name = name.trim();
    let n = name.chars().count();
    if n == 0 || n > MAX_NAME_CHARS || name.chars().any(char::is_control) {
        return Err(SceneError::NameInvalid);
    }
    let key = norm_name(name);
    let taken_builtin = builtin_scenes().iter().any(|b| norm_name(&b.name) == key);
    if taken_builtin || others.iter().any(|s| norm_name(&s.name) == key) {
        return Err(SceneError::NameTaken);
    }
    Ok(name.to_string())
}

/// 自动命名“场景 N”（N 取最小未占用序号）。
pub fn auto_name(existing: &[Scene]) -> String {
    (1..)
        .map(|n| format!("场景 {n}"))
        .find(|c| {
            let k = norm_name(c);
            !existing.iter().any(|s| norm_name(&s.name) == k)
        })
        .unwrap_or_else(|| "场景".to_string())
}

/// 场景 id 保留字（与 `hotkeys.scene_<id>` 的 `scene_next`/`scene_save_current` 冲突）；schema 同样拒绝。
pub const RESERVED_IDS: [&str; 2] = ["next", "save_current"];

/// 是否保留字。
pub fn is_reserved_id(id: &str) -> bool {
    RESERVED_IDS.contains(&id)
}

/// 生成场景 id（`^[a-z0-9_-]{1,32}$`，不以 `builtin.` 开头、不是保留字；与已有 id 不重复）。
pub fn gen_id(existing: &[Scene], now_ms: u64) -> String {
    let base = format!("s{now_ms:x}");
    let mut id = base.clone();
    let mut n = 2u32;
    while existing.iter().any(|s| s.id == id) || is_reserved_id(&id) {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

/// 写回场景列表与 `last_scene`/`scene_on_start`（校验由 `Config::from_value` 做）。
fn with_scenes(
    cfg: &Config,
    scenes: &[Scene],
    last_scene: Option<Value>,
    on_start: Option<Value>,
) -> Result<Config, SceneError> {
    let mut v = cfg.as_value().clone();
    set_path(
        &mut v,
        "scenes",
        Value::Array(scenes.iter().map(Scene::to_config_value).collect()),
    );
    if let Some(ls) = last_scene {
        set_path(&mut v, "last_scene", ls);
    }
    if let Some(os) = on_start {
        set_path(&mut v, "scene_on_start", os);
    }
    Config::from_value(v).map_err(|is| SceneError::Invalid(issues_to_vec(is)))
}

/// `scene_save` 的参数。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SaveReq {
    pub name: Option<String>,
    pub groups: Option<Vec<Group>>,
    pub overwrite_id: Option<String>,
}

/// 从**当前配置**截取白名单子集另存（`overwrite_id` = 更新已有用户场景）；写 `last_scene`。
pub fn save(cfg: &Config, req: &SaveReq, now_ms: i64) -> Result<(Config, Scene), SceneError> {
    let mut scenes = user_scenes(cfg);
    let groups: Vec<Group> = req.groups.clone().unwrap_or_else(|| Group::ALL.to_vec());
    if groups.is_empty() {
        return Err(SceneError::NoGroups);
    }
    let values = extract(cfg, &groups);
    // 不得捕获“live + 不确认直接发”（除非已做过二次确认）。
    if get_path(&values, "speak.confirm") == Some(&json!(false))
        && get_path(&values, "speak.trigger") == Some(&json!("live"))
        && !cfg.get_bool("speak.live_auto_ack").unwrap_or(false)
    {
        return Err(SceneError::LiveUnconfirmed);
    }
    let scene = match &req.overwrite_id {
        Some(id) => {
            if id.starts_with(BUILTIN_PREFIX) {
                return Err(SceneError::BuiltinReadonly);
            }
            let pos = scenes
                .iter()
                .position(|s| &s.id == id)
                .ok_or(SceneError::NotFound)?;
            let others: Vec<Scene> = scenes.iter().filter(|s| &s.id != id).cloned().collect();
            let name = match &req.name {
                Some(n) => check_name(n, &others)?,
                None => scenes[pos].name.clone(),
            };
            let mut s = scenes[pos].clone();
            s.name = name;
            s.values = values;
            scenes[pos] = s.clone();
            s
        }
        None => {
            if scenes.len() >= MAX_SCENES {
                return Err(SceneError::Limit);
            }
            let name = match &req.name {
                Some(n) => check_name(n, &scenes)?,
                None => auto_name(&scenes),
            };
            let s = Scene {
                id: gen_id(&scenes, u64::try_from(now_ms).unwrap_or(0)),
                name,
                builtin: false,
                pinned: false,
                hotkey: None,
                created_at: Some(now_ms.max(0)),
                values,
            };
            scenes.push(s.clone());
            s
        }
    };
    let config = with_scenes(cfg, &scenes, Some(json!(scene.id)), None)?;
    Ok((config, scene))
}

/// `scene_update` 的参数（`hotkey`：`Some("")` = 清除绑定）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpdateReq {
    pub name: Option<String>,
    pub pinned: Option<bool>,
    pub hotkey: Option<String>,
}

/// 重命名/置顶/绑定热键（内置场景拒绝）。热键的合法性与冲突由调用方先检查。
pub fn update(cfg: &Config, id: &str, req: &UpdateReq) -> Result<(Config, Scene), SceneError> {
    if id.starts_with(BUILTIN_PREFIX) {
        return Err(SceneError::BuiltinReadonly);
    }
    let mut scenes = user_scenes(cfg);
    let pos = scenes
        .iter()
        .position(|s| s.id == id)
        .ok_or(SceneError::NotFound)?;
    let others: Vec<Scene> = scenes.iter().filter(|s| s.id != id).cloned().collect();
    let mut s = scenes[pos].clone();
    if let Some(n) = &req.name {
        s.name = check_name(n, &others)?;
    }
    if let Some(p) = req.pinned {
        s.pinned = p;
    }
    if let Some(h) = &req.hotkey {
        s.hotkey = (!h.is_empty()).then(|| h.clone());
    }
    scenes[pos] = s.clone();
    let config = with_scenes(cfg, &scenes, None, None)?;
    Ok((config, s))
}

/// 被删场景的快照（10 秒内可恢复，含位置与关联键）。
#[derive(Debug, Clone, PartialEq)]
pub struct Deleted {
    pub scene: Scene,
    pub index: usize,
    pub was_last: bool,
    pub was_on_start: bool,
}

/// 删除用户场景：`last_scene` 指向它则置 null；`scene_on_start` 指向它则置 `""`。
pub fn delete(cfg: &Config, id: &str) -> Result<(Config, Deleted), SceneError> {
    if id.starts_with(BUILTIN_PREFIX) {
        return Err(SceneError::BuiltinReadonly);
    }
    let mut scenes = user_scenes(cfg);
    let index = scenes
        .iter()
        .position(|s| s.id == id)
        .ok_or(SceneError::NotFound)?;
    let scene = scenes.remove(index);
    let was_last = cfg.get_str("last_scene") == Some(id);
    let was_on_start = cfg.get_str("scene_on_start") == Some(id);
    let config = with_scenes(
        cfg,
        &scenes,
        was_last.then_some(Value::Null),
        was_on_start.then(|| json!("")),
    )?;
    Ok((
        config,
        Deleted {
            scene,
            index,
            was_last,
            was_on_start,
        },
    ))
}

/// 恢复被删场景（撤销）：id 或名字已被占用、已满 12 个时放弃并返回 `None`（算冲突）。
pub fn restore_deleted(cfg: &Config, d: &Deleted) -> Option<Config> {
    let mut scenes = user_scenes(cfg);
    if scenes.len() >= MAX_SCENES
        || scenes.iter().any(|s| s.id == d.scene.id)
        || check_name(&d.scene.name, &scenes).is_err()
    {
        return None;
    }
    let at = d.index.min(scenes.len());
    scenes.insert(at, d.scene.clone());
    let last =
        (d.was_last && cfg.get("last_scene").is_none_or(Value::is_null)).then(|| json!(d.scene.id));
    let on_start =
        (d.was_on_start && cfg.get_str("scene_on_start") == Some("")).then(|| json!(d.scene.id));
    with_scenes(cfg, &scenes, last, on_start).ok()
}

// ───────────── 撤销 ─────────────

/// 回执种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpKind {
    SceneApply,
    SceneDelete,
    /// 一键“把当前设置存为场景”（撤销 = 删掉刚存的场景）。
    SceneSave,
    LangSwap,
    Toggle,
}

impl OpKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            OpKind::SceneApply => "scene_apply",
            OpKind::SceneDelete => "scene_delete",
            OpKind::SceneSave => "scene_save",
            OpKind::LangSwap => "lang_swap",
            OpKind::Toggle => "toggle",
        }
    }
}

/// 撤销回执（`QuickReceipt`）。`expires_ms` 恒为 [`UNDO_TTL_MS`]。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    pub op_id: u64,
    pub kind: OpKind,
    pub label: String,
    pub expires_ms: u32,
}

#[derive(Debug, Clone)]
struct Op {
    receipt: Receipt,
    at_ms: u64,
    edits: Vec<KeyEdit>,
    restore: Option<Deleted>,
    /// `SceneSave`：撤销时要删掉的场景 id。
    created: Option<String>,
}

/// 撤销失败。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UndoError {
    /// 过期，或不是最近一次（`detail=undo_expired`）。
    Expired,
    /// 恢复后的配置没过校验。
    Invalid(Vec<String>),
}

/// 撤销结果。
#[derive(Debug, Clone, PartialEq)]
pub struct UndoDone {
    pub config: Config,
    pub restored: Vec<String>,
    pub conflicts: Vec<String>,
}

/// 只记最近一次可撤销操作。
#[derive(Debug, Default)]
pub struct UndoLog {
    next_op: u64,
    last: Option<Op>,
}

impl UndoLog {
    pub fn new() -> Self {
        Self::default()
    }

    /// 记一次操作，返回回执（取代之前的回执）。
    pub fn record(
        &mut self,
        kind: OpKind,
        label: String,
        now_ms: u64,
        edits: Vec<KeyEdit>,
        restore: Option<Deleted>,
    ) -> Receipt {
        self.record_inner(kind, label, now_ms, edits, restore, None)
    }

    /// 记“存为场景”：撤销时删掉 `scene_id` 并还原 `last_scene`（`edits` 里应含 `last_scene` 的改动）。
    pub fn record_save(
        &mut self,
        label: String,
        now_ms: u64,
        edits: Vec<KeyEdit>,
        scene_id: String,
    ) -> Receipt {
        self.record_inner(
            OpKind::SceneSave,
            label,
            now_ms,
            edits,
            None,
            Some(scene_id),
        )
    }

    fn record_inner(
        &mut self,
        kind: OpKind,
        label: String,
        now_ms: u64,
        edits: Vec<KeyEdit>,
        restore: Option<Deleted>,
        created: Option<String>,
    ) -> Receipt {
        self.next_op += 1;
        let receipt = Receipt {
            op_id: self.next_op,
            kind,
            label,
            expires_ms: u32::try_from(UNDO_TTL_MS).unwrap_or(10_000),
        };
        self.last = Some(Op {
            receipt: receipt.clone(),
            at_ms: now_ms,
            edits,
            restore,
            created,
        });
        receipt
    }

    /// 仍有效的最近回执与剩余毫秒（`TrayState.undo` 用）。
    pub fn live(&self, now_ms: u64) -> Option<(Receipt, u32)> {
        let op = self.last.as_ref()?;
        let age = now_ms.saturating_sub(op.at_ms);
        if age >= UNDO_TTL_MS {
            return None;
        }
        let left = u32::try_from(UNDO_TTL_MS - age).unwrap_or(0);
        Some((op.receipt.clone(), left))
    }

    /// 撤销最近一次：被之后的改动改掉的键不覆盖、列入 `conflicts`。成功（含部分）后清空日志。
    pub fn undo(&mut self, cfg: &Config, op_id: u64, now_ms: u64) -> Result<UndoDone, UndoError> {
        let Some(op) = self.last.as_ref() else {
            return Err(UndoError::Expired);
        };
        if op.receipt.op_id != op_id || now_ms.saturating_sub(op.at_ms) >= UNDO_TTL_MS {
            return Err(UndoError::Expired);
        }
        let mut v = cfg.as_value().clone();
        let mut restored = Vec::new();
        let mut conflicts = Vec::new();
        for e in op.edits.iter().rev() {
            if get_path(&v, &e.key).unwrap_or(&Value::Null) == &e.after {
                set_path(&mut v, &e.key, e.before.clone());
                restored.push(e.key.clone());
            } else {
                conflicts.push(e.key.clone());
            }
        }
        let mut config =
            Config::from_value(v).map_err(|is| UndoError::Invalid(issues_to_vec(is)))?;
        if let Some(d) = &op.restore {
            match restore_deleted(&config, d) {
                Some(c) => {
                    config = c;
                    restored.push("scenes".into());
                }
                None => conflicts.push("scenes".into()),
            }
        }
        if let Some(id) = &op.created {
            match delete(&config, id) {
                Ok((c, _)) => {
                    // 删除会把仍指向它的 last_scene 置 null；`edits` 已先把 last_scene 还原成存之前的值。
                    config = c;
                    restored.push("scenes".into());
                }
                Err(_) => conflicts.push("scenes".into()),
            }
        }
        let config = preset::with_detected_preset(&config)
            .map_err(|is| UndoError::Invalid(issues_to_vec(is)))?;
        self.last = None;
        Ok(UndoDone {
            config,
            restored,
            conflicts,
        })
    }
}

// ───────────── quick_mru（state.json） ─────────────

/// 一条最近使用记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MruEntry {
    pub id: String,
    pub last_used_ms: u64,
    pub count: u32,
}

/// 最近使用（≤30 条，最近在前）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Mru {
    entries: Vec<MruEntry>,
}

impl Mru {
    pub fn new() -> Self {
        Self::default()
    }

    /// 从 `state.json` 的根对象读 `quick_mru`（容错：缺失/类型不对/坏项都忽略）。
    pub fn from_state(state: &Value) -> Mru {
        let mut entries: Vec<MruEntry> = state
            .get("quick_mru")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|e| serde_json::from_value::<MruEntry>(e.clone()).ok())
                    .filter(|e| !e.id.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        entries.sort_by_key(|e| std::cmp::Reverse(e.last_used_ms));
        // 先排序再按 id 去重（保留最近的一条；重复项不一定相邻，不能用 dedup_by）。
        let mut seen = std::collections::HashSet::new();
        entries.retain(|e| seen.insert(e.id.clone()));
        entries.truncate(MRU_MAX);
        Mru { entries }
    }

    /// 写回 `state.json` 的根对象（只动 `quick_mru`，其余键原样保留）。
    pub fn write_into(&self, state: &mut Value) {
        if !state.is_object() {
            *state = json!({});
        }
        if let Some(o) = state.as_object_mut() {
            o.insert(
                "quick_mru".into(),
                serde_json::to_value(&self.entries).unwrap_or_else(|_| json!([])),
            );
        }
    }

    /// 记一次使用。
    pub fn touch(&mut self, id: &str, now_ms: u64) {
        let count = self
            .entries
            .iter()
            .position(|e| e.id == id)
            .map_or(0, |p| self.entries.remove(p).count);
        self.entries.insert(
            0,
            MruEntry {
                id: id.to_string(),
                last_used_ms: now_ms,
                count: count.saturating_add(1),
            },
        );
        self.entries.truncate(MRU_MAX);
    }

    pub fn last_used(&self, id: &str) -> Option<u64> {
        self.entries
            .iter()
            .find(|e| e.id == id)
            .map(|e| e.last_used_ms)
    }

    pub fn entries(&self) -> &[MruEntry] {
        &self.entries
    }
}

/// 哪些 `quick_run` id 记入 `quick_mru`（最近场景/常用语排序用；命令类不记，免得挤掉场景）。
pub fn mru_tracked(id: &str) -> bool {
    (id.starts_with("scene.") && id != "scene.save_current") || id.starts_with("phrase.")
}

#[cfg(test)]
mod tests;
