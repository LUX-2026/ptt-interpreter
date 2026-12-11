//! 配置：以 spec/config.schema.json 为唯一真源（编译期内嵌）。
//!
//! 默认值 = schema 的 `default` 递归展开；加载 = 迁移 → 补齐缺省键 → schema 校验。
//! `Config` 持有已校验的 JSON 值，状态机所需的字段经 [`Config::step_cfg`] 取出为强类型。

use crate::error::{AppError, ErrorCode};
use crate::migrate;
use crate::state::{BudgetOnCap, ListenSource, OnInterrupt, OutputMode, StepCfg, Trigger};
use jsonschema::error::ValidationErrorKind;
use serde_json::{json, Map, Value};
use std::sync::OnceLock;

/// 当前配置 schema 版本（migrations.md）。
pub const SCHEMA_VERSION: u32 = 7;

/// 翻译上下文轮数的 schema 默认值（`llm.tasks.translate.ctx_turns`）。
/// 迁移（`migrate`）、档位探测（app）与提示词共用同一份，避免多处各抄一个数字。
pub const CONTEXT_TURNS_DEFAULT: usize = 8;
/// C 档的翻译上下文轮数（档位默认，不是 schema 默认）。
pub const CONTEXT_TURNS_TIER_C: usize = 5;
/// 翻译上下文轮数上限（schema `maximum`）。
pub const CONTEXT_TURNS_MAX: usize = 20;

/// 上下文总字符闸的 schema 默认值与范围（`llm.tasks.translate.ctx_max_chars`）。
pub const CONTEXT_MAX_CHARS_DEFAULT: usize = 1200;
pub const CONTEXT_MAX_CHARS_MIN: usize = 100;
pub const CONTEXT_MAX_CHARS_MAX: usize = 4000;

/// 档位对应的上下文轮数：C 档 [`CONTEXT_TURNS_TIER_C`]，其余 [`CONTEXT_TURNS_DEFAULT`]。
pub fn context_turns_for_tier(tier_c: bool) -> usize {
    if tier_c {
        CONTEXT_TURNS_TIER_C
    } else {
        CONTEXT_TURNS_DEFAULT
    }
}

/// 自动字符预算：每轮约 150 字，钳到 schema 的 100–4000。
///
/// 配置里存储的值等于本函数结果时视为「自动」（用户没手设过），改动轮数时跟随更新；
/// 存储值不同则是用户显式设置，不再跟随。规则只在这里写一次。
pub fn derive_context_chars(turns: usize) -> usize {
    turns
        .saturating_mul(150)
        .clamp(CONTEXT_MAX_CHARS_MIN, CONTEXT_MAX_CHARS_MAX)
}

const SCHEMA_SRC: &str = include_str!("../../../spec/config.schema.json");

pub(crate) fn schema_value() -> &'static Value {
    schema()
}

fn schema() -> &'static Value {
    static S: OnceLock<Value> = OnceLock::new();
    S.get_or_init(|| serde_json::from_str(SCHEMA_SRC).unwrap_or(Value::Null))
}

fn validator() -> Option<&'static jsonschema::Validator> {
    static V: OnceLock<Option<jsonschema::Validator>> = OnceLock::new();
    V.get_or_init(|| jsonschema::validator_for(schema()).ok())
        .as_ref()
}

/// 校验问题。只含路径，不含取值（取值可能是热词等用户文本，不入日志）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigIssue {
    /// JSON 指针，如 `/speak/max_record_s`。
    pub path: String,
}

/// 校验问题类别（只含限值/可选项，不含用户填写的取值）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum IssueKind {
    /// 未知设置项（`path` 已含键名）。
    Unknown,
    TooSmall(String),
    TooLarge(String),
    BadChoice(Vec<String>),
    WrongType,
    Missing,
    Other,
}

/// 带类别的校验问题（crate 内部，导入逐条白话错误用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DetailedIssue {
    pub path: String,
    pub kind: IssueKind,
}

/// 加载结果（store 据此决定是否备份/写盘/只读，core 本身不做 IO）。
#[derive(Debug, Clone, PartialEq)]
pub enum LoadOutcome {
    /// 成功；`migrated_from` 为发生迁移时的旧版本（调用方需先备份并写 state.json.last_migrated_from）。
    Ok {
        config: Config,
        migrated_from: Option<u32>,
    },
    /// 文件版本高于当前（用户装了旧版）：只读模式，使用默认配置，不得写盘。
    ReadOnlyNewer { found: u32, config: Config },
    /// **迁移失败**（版本低于当前、但 `migrate_config` 报错）：不落盘、保留原文件、只读运行。
    ///
    /// 与 [`Self::Corrupt`]（文件损坏：解析/校验失败）严格区分——损坏走“备份原文件后写推荐配置”；
    /// 迁移失败绝不覆盖原文件。`config` 是原值的尽力只读视图（旧配置仍能被当前 schema 接受时即用户实际设置，
    /// 否则回落推荐配置）。
    MigrationFailed { config: Config, found: u32 },
    /// 解析/校验失败：调用方备份原文件并写入 `config`（推荐配置），并发 `error`（E_CONFIG_CORRUPT）。
    Corrupt {
        error: AppError,
        issues: Vec<ConfigIssue>,
        config: Config,
    },
}

/// 已校验的配置。
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    value: Value,
}

impl Default for Config {
    /// 推荐配置：schema 默认值。
    fn default() -> Self {
        let mut v = default_for(schema()).unwrap_or_else(|| json!({}));
        if let Some(o) = v.as_object_mut() {
            o.insert("schema_version".into(), json!(SCHEMA_VERSION));
        }
        Config { value: v }
    }
}

fn default_for(s: &Value) -> Option<Value> {
    if let Some(d) = s.get("default") {
        return Some(d.clone());
    }
    if let Some(c) = s.get("const") {
        return Some(c.clone());
    }
    let props = s.get("properties")?.as_object()?;
    let mut m = Map::new();
    for (k, ps) in props {
        if let Some(d) = default_for(ps) {
            m.insert(k.clone(), d);
        }
    }
    Some(Value::Object(m))
}

/// 用 schema 默认值补齐缺失键（用户值优先；数组/未知键原样保留，交给校验）。
fn fill_defaults(v: &mut Value, s: &Value) {
    let Some(obj) = v.as_object_mut() else { return };
    if let Some(props) = s.get("properties").and_then(Value::as_object) {
        for (k, ps) in props {
            match obj.get_mut(k) {
                Some(child) => fill_defaults(child, ps),
                None => {
                    if let Some(d) = default_for(ps) {
                        obj.insert(k.clone(), d);
                    }
                }
            }
        }
    } else if let Some(ap) = s.get("additionalProperties").filter(|a| a.is_object()) {
        for child in obj.values_mut() {
            fill_defaults(child, ap);
        }
    }
}

impl Config {
    /// 校验一个**当前版本**的配置值（先补齐缺省键）。
    pub fn from_value(value: Value) -> Result<Config, Vec<ConfigIssue>> {
        Config::from_value_detailed(value).map_err(|d| {
            d.into_iter()
                .map(|i| ConfigIssue { path: i.path })
                .collect()
        })
    }

    /// 同 [`Config::from_value`]，但问题带类别（导入时据此给白话原因，T-0046）。
    pub(crate) fn from_value_detailed(mut value: Value) -> Result<Config, Vec<DetailedIssue>> {
        // 已删除功能留下的键（如 translate.auto_terms）先剔除，否则 current-version 场景/预设会被 schema 判 unknown。
        migrate::strip_legacy_key_refs(&mut value);
        // 旧 `listen.output` 三态在校验入口同样映射（导入/场景/直接 from_value 的当前版本配置）。
        migrate::apply_listen_consumer_migration(&mut value);
        // 2026-11-25：点击穿透档位已移除，读到即删（否则 schema 会判 unknown）。
        migrate::apply_click_through_removal(&mut value);
        // 2026-12-08：`hotkeys.discard` 已从 schema 删除（全仓无读取），旧配置读到即删。
        migrate::apply_hotkeys_discard_removal(&mut value);
        // 别名键 → llm.* 权威键（llm 已有则不覆盖），须先于补齐默认值。
        migrate::apply_key_aliases(&mut value);
        fill_defaults(&mut value, schema());
        let Some(val) = validator() else {
            return Err(vec![DetailedIssue {
                path: "/".into(),
                kind: IssueKind::Other,
            }]);
        };
        let mut issues: Vec<DetailedIssue> = Vec::new();
        for e in val.iter_errors(&value) {
            let base = e.instance_path().to_string();
            match e.kind() {
                ValidationErrorKind::AdditionalProperties { unexpected } => {
                    for name in unexpected {
                        issues.push(DetailedIssue {
                            path: format!("{base}/{name}"),
                            kind: IssueKind::Unknown,
                        });
                    }
                }
                ValidationErrorKind::Minimum { limit }
                | ValidationErrorKind::ExclusiveMinimum { limit } => issues.push(DetailedIssue {
                    path: base,
                    kind: IssueKind::TooSmall(limit.to_string()),
                }),
                ValidationErrorKind::Maximum { limit }
                | ValidationErrorKind::ExclusiveMaximum { limit } => issues.push(DetailedIssue {
                    path: base,
                    kind: IssueKind::TooLarge(limit.to_string()),
                }),
                ValidationErrorKind::Enum { options } => {
                    let list = options
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string))
                                .collect()
                        })
                        .unwrap_or_default();
                    issues.push(DetailedIssue {
                        path: base,
                        kind: IssueKind::BadChoice(list),
                    });
                }
                ValidationErrorKind::Type { .. } => issues.push(DetailedIssue {
                    path: base,
                    kind: IssueKind::WrongType,
                }),
                ValidationErrorKind::Required { .. } => issues.push(DetailedIssue {
                    path: base,
                    kind: IssueKind::Missing,
                }),
                _ => issues.push(DetailedIssue {
                    path: base,
                    kind: IssueKind::Other,
                }),
            }
        }
        if issues.is_empty() {
            Ok(Config { value })
        } else {
            Err(issues)
        }
    }

    /// 从 config.json 文本加载：解析 → 版本判断 → 迁移 → 补齐 → 校验（migrations.md §2）。
    pub fn load_str(text: &str) -> LoadOutcome {
        Self::load_str_with(text, migrate::migrate_config)
    }

    /// 同 [`Self::load_str`]，迁移函数可注入：生产恒为 [`migrate::migrate_config`]；
    /// 测试用它触发“迁移步骤失败”（现实中各版本迁移函数都是纯函数、不易在真实配置上失败）。
    pub fn load_str_with(
        text: &str,
        migrate_fn: impl FnOnce(Value, u32) -> Result<Value, migrate::MigrateError>,
    ) -> LoadOutcome {
        let corrupt = |detail: &str, issues: Vec<ConfigIssue>| LoadOutcome::Corrupt {
            error: AppError::with_detail(ErrorCode::ConfigCorrupt, detail),
            issues,
            config: Config::default(),
        };
        let mut value: Value = match serde_json::from_str(text) {
            Ok(v) => v,
            Err(_) => return corrupt("parse", vec![]),
        };
        // 钥匙串方案取消：遗留 api_key_ref 读到即丢弃（只读不用，不崩）。
        migrate::strip_legacy_key_refs(&mut value);
        // 「说话并入字幕」（2026-11-25）：旧 `listen.output` 三态读时映射为 `listen.voice`，不升 schema_version。
        migrate::apply_listen_consumer_migration(&mut value);
        // 字幕窗不再做点击穿透（2026-11-25）：旧 `subtitle.click_through` 读到即删，一律整窗可点。
        migrate::apply_click_through_removal(&mut value);
        // `hotkeys.discard` 已从 schema 删除（2026-12-08）：旧配置读到即删，不算损坏。
        migrate::apply_hotkeys_discard_removal(&mut value);
        // `subtitle.enabled` 缺键按 schema 默认（2026-11-25「说话并入字幕」起为 true：字幕窗默认显示；
        // 它只表示窗口可见性，不再参与采集判定），由下面的补齐逻辑统一写入。
        let Some(ver) = value.get("schema_version").and_then(Value::as_u64) else {
            return corrupt("schema_version", vec![]);
        };
        let Ok(ver) = u32::try_from(ver) else {
            return corrupt("schema_version", vec![]);
        };
        if ver > SCHEMA_VERSION {
            return LoadOutcome::ReadOnlyNewer {
                found: ver,
                config: Config::default(),
            };
        }
        let (mut value, migrated_from) = if ver < SCHEMA_VERSION {
            match migrate_fn(value.clone(), ver) {
                Ok(v) => (v, Some(ver)),
                // 迁移失败 ≠ 文件损坏：不写默认配置、不覆盖原文件；尽量用原值给出只读视图。
                Err(_) => {
                    // 只读视图按“当前版本”校验（版本号只用于展示，不落盘）；旧配置仍能被当前
                    // schema 接受时即为用户实际设置，否则回落推荐配置。
                    let mut view = value;
                    if let Some(o) = view.as_object_mut() {
                        o.insert("schema_version".into(), json!(SCHEMA_VERSION));
                    }
                    let config = Config::from_value(view).unwrap_or_else(|_| Config::default());
                    return LoadOutcome::MigrationFailed { config, found: ver };
                }
            }
        } else {
            (value, None)
        };
        // N-1126：没有 `voice.engine` 的旧配置按 `speak.voice` 固化出声来源与 Kokoro 音色
        // （与 schema 版本无关，幂等；详见 spec/audio-pipeline/02-synthesis-tts.md §7.8）。
        migrate::apply_voice_engine_migration(&mut value);
        match Config::from_value(value) {
            Ok(config) => LoadOutcome::Ok {
                config,
                migrated_from,
            },
            Err(issues) => corrupt("validate", issues),
        }
    }

    pub fn as_value(&self) -> &Value {
        &self.value
    }

    pub fn to_json_string(&self) -> String {
        serde_json::to_string_pretty(&self.value).unwrap_or_default()
    }

    /// 点分路径取值，如 `speak.max_record_s`。
    pub fn get(&self, path: &str) -> Option<&Value> {
        path.split('.').try_fold(&self.value, |v, k| v.get(k))
    }

    pub fn get_bool(&self, path: &str) -> Option<bool> {
        self.get(path)?.as_bool()
    }
    pub fn get_i64(&self, path: &str) -> Option<i64> {
        self.get(path)?.as_i64()
    }
    pub fn get_f64(&self, path: &str) -> Option<f64> {
        self.get(path)?.as_f64()
    }
    pub fn get_str(&self, path: &str) -> Option<&str> {
        self.get(path)?.as_str()
    }

    /// 取出状态机所需的强类型子集（已校验配置下各键必存在；防御性回落默认值）。
    pub fn step_cfg(&self) -> StepCfg {
        let d = StepCfg::default();
        let u32_of = |p: &str, dv: u32| {
            self.get_i64(p)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(dv)
        };
        StepCfg {
            // 模式 B（有效模式 auto，含旧值 trigger=live）恒为 live；否则取 `speak.trigger`（U7b，audio-pipeline §15）。
            // 有效模式 off（`speak.mode=off` 或旧值 trigger=off）→ `Trigger::Off`：无视 `speak.trigger`，一律不翻译（D37）。
            trigger: match self.speak_mode() {
                crate::speak_mode::SpeakMode::Auto => Trigger::Live,
                crate::speak_mode::SpeakMode::Off => Trigger::Off,
                crate::speak_mode::SpeakMode::Hold => match self.get_str("speak.trigger") {
                    Some("toggle") => Trigger::Toggle,
                    _ => Trigger::Hold,
                },
            },
            // 听源（ADR-0023）：默认 system；房间麦只认 UID，空串按未选处理（不回落默认输入）。
            listen_source: ListenSource::parse(self.get_str("link.listen.source")),
            listen_room_mic: self
                .get_str("link.listen.room_mic")
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned),
            confirm: self.get_bool("speak.confirm").unwrap_or(d.confirm),
            speak_output: parse_output(self.get_str("speak.output"), d.speak_output),
            // 「说话并入字幕」（2026-11-25）：听译文独立成 `listen.voice`。状态机只用 `has_voice()`
            // （输出锁/自环），这里按两个布尔还原成旧枚举：仅字幕 / 仅朗读 / 字幕+朗读。
            listen_output: match (
                self.get_bool("listen.voice").unwrap_or(false),
                self.get_bool("listen.enabled").unwrap_or(false),
            ) {
                (false, _) => OutputMode::Subtitle,
                (true, true) => OutputMode::Both,
                (true, false) => OutputMode::Voice,
            },
            // LA-2（2026-11-11 裁定）：录音无时长上限；`speak.max_record_s` 仅保留键位作历史/迁移兼容，
            // 不进 `StepCfg`、无运行时读者。
            tap_to_lock: self.get_bool("speak.tap_to_lock").unwrap_or(d.tap_to_lock),
            undo_window_ms: u32_of("speak.undo_window_ms", d.undo_window_ms),
            auto_send_guard: self
                .get_bool("speak.auto_send_guard")
                .unwrap_or(d.auto_send_guard),
            guard_number: self
                .get_bool("speak.guard.number")
                .unwrap_or(d.guard_number),
            guard_length_ratio: self
                .get_bool("speak.guard.length_ratio")
                .unwrap_or(d.guard_length_ratio),
            guard_low_confidence: self
                .get_bool("speak.guard.low_confidence")
                .unwrap_or(d.guard_low_confidence),
            guard_cross_talk: self
                .get_bool("speak.guard.cross_talk")
                .unwrap_or(d.guard_cross_talk),
            guard_lang_mismatch: self
                .get_bool("speak.guard.lang_mismatch")
                .unwrap_or(d.guard_lang_mismatch),
            correction_prefix: self
                .get_bool("speak.correction_prefix")
                .unwrap_or(d.correction_prefix),
            yield_after_ms: u32_of("duplex.yield_after_ms", d.yield_after_ms),
            on_interrupt: match self.get_str("duplex.on_interrupt") {
                Some("finish_sentence") => OnInterrupt::FinishSentence,
                Some("ignore") => OnInterrupt::Ignore,
                _ => OnInterrupt::StopAtChunk,
            },
            adaptive: self.get_bool("perf.adaptive").unwrap_or(d.adaptive),
            budget_on_cap: match self.get_str("llm.budget.on_cap") {
                Some("source_only") => BudgetOnCap::SourceOnly,
                Some("stop") => BudgetOnCap::Stop,
                _ => BudgetOnCap::Continue,
            },
            tts_queue_max: self
                .get_i64("pipeline.tts_queue_max")
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| *n >= 1)
                .unwrap_or(d.tts_queue_max),
        }
    }
}

fn parse_output(s: Option<&str>, dv: OutputMode) -> OutputMode {
    match s {
        Some("subtitle") => OutputMode::Subtitle,
        Some("voice") => OutputMode::Voice,
        Some("both") => OutputMode::Both,
        _ => dv,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tts_queue_max_read_from_config() {
        assert_eq!(Config::default().step_cfg().tts_queue_max, 3);
        let c = Config::from_value(json!({"pipeline": {"tts_queue_max": 1}})).unwrap();
        assert_eq!(c.step_cfg().tts_queue_max, 1);
    }

    #[test]
    fn alias_keys_fold_into_llm_and_llm_wins() {
        // 只有别名：折入 llm.*
        let c = Config::from_value(
            json!({"translate": {"timeout_s": 12}, "listen": {"context_turns": 6}}),
        )
        .unwrap();
        assert_eq!(c.get_i64("llm.tasks.translate.timeout_s"), Some(12));
        assert_eq!(c.get_i64("llm.tasks.translate.ctx_turns"), Some(6));
        // 冲突：llm 优先
        let c = Config::from_value(json!({
            "translate": {"timeout_s": 12},
            "speak": {"context_turns": 9},
            "llm": {"tasks": {"translate": {"timeout_s": 5, "ctx_turns": 2}}}
        }))
        .unwrap();
        assert_eq!(c.get_i64("llm.tasks.translate.timeout_s"), Some(5));
        assert_eq!(c.get_i64("llm.tasks.translate.ctx_turns"), Some(2));
    }

    #[test]
    fn schema_parses_and_compiles() {
        assert!(schema().is_object());
        assert!(validator().is_some());
    }

    #[test]
    fn default_is_valid_and_versioned() {
        let c = Config::default();
        assert_eq!(c.get_i64("schema_version"), Some(7));
        let again = Config::from_value(c.as_value().clone());
        assert!(again.is_ok(), "{:?}", again.err());
        assert_eq!(again.ok().as_ref(), Some(&c));
    }

    /// 默认上下文：8 轮 / 1200 字；显式值（CTX-4 的 20 轮 + 400 字）原样加载、不被互相推断覆盖。
    #[test]
    fn context_defaults_and_explicit_values_load_unchanged() {
        let d = Config::default();
        assert_eq!(d.get_i64("llm.tasks.translate.ctx_turns"), Some(8));
        assert_eq!(d.get_i64("llm.tasks.translate.ctx_max_chars"), Some(1200));
        let c = Config::from_value(json!({
            "llm": {"tasks": {"translate": {"ctx_turns": 20, "ctx_max_chars": 400}}}
        }))
        .expect("20 轮 + 400 字是合法配置");
        assert_eq!(c.get_i64("llm.tasks.translate.ctx_turns"), Some(20));
        assert_eq!(c.get_i64("llm.tasks.translate.ctx_max_chars"), Some(400));
    }

    #[test]
    fn default_spot_values_match_schema() {
        let c = Config::default();
        assert_eq!(c.get_str("preset"), Some("careful"));
        assert_eq!(c.get_str("speak.trigger"), Some("hold"));
        assert_eq!(c.get_bool("speak.confirm"), Some(true));
        assert_eq!(c.get_i64("speak.max_record_s"), Some(90));
        assert_eq!(c.get_i64("speak.undo_window_ms"), Some(1200));
        assert_eq!(c.get_i64("duplex.yield_after_ms"), Some(1200));
        assert_eq!(c.get_i64("translate.timeout_s"), Some(8));
        assert_eq!(c.get_i64("translate.max_retries"), Some(2));
        assert_eq!(c.get_i64("llm.tasks.translate.timeout_s"), Some(8));
        assert_eq!(c.get_str("llm.tasks.translate.primary"), Some("deepseek"));
        assert_eq!(c.get("speak.confirm_timeout_s"), Some(&Value::Null));
        assert_eq!(c.get_i64("voice.catchup.tts_expire_s"), Some(12));
        assert_eq!(c.get_i64("voice.catchup.pause_after_s"), Some(30));
        assert_eq!(c.get_f64("translate.backlog.lag_hint_s"), Some(6.0));
        assert_eq!(c.get_i64("subtitle.auto_jump_s"), Some(15));
        assert_eq!(c.get_i64("privacy.audio_cache_mb"), Some(500));
    }

    /// SPEC-MT-02：`hotkeys.discard` 已从 schema 删除（全仓无读取）。旧配置带该键
    /// 必须能正常加载（`hotkeys.additionalProperties:false` 会把它判成损坏），
    /// 并在序列化时被移除，不再回写。
    #[test]
    fn hotkeys_discard_in_old_config_loads_and_is_dropped_on_write_back() {
        let out = Config::load_str(
            r#"{"schema_version":7,"hotkeys":{"discard":"Escape","send":"Return"}}"#,
        );
        let LoadOutcome::Ok { config, .. } = out else {
            panic!("带 hotkeys.discard 的旧配置应正常加载，实际: {out:?}");
        };
        assert_eq!(config.get("hotkeys.discard"), None);
        assert_eq!(config.get_str("hotkeys.send"), Some("Return"));
        assert_eq!(
            config.as_value().pointer("/hotkeys/discard"),
            None,
            "写回配置不得再含 hotkeys.discard"
        );
    }

    /// 票 51：用户配置缺 `speak.tap_to_lock` 时，加载后行为必须等于契约默认
    /// （`spec/config.schema.json` 该键 `default: false`），且不报错。
    #[test]
    fn tap_to_lock_missing_key_loads_contract_default_false() {
        let out = Config::load_str(r#"{"schema_version":7,"speak":{}}"#);
        let LoadOutcome::Ok { config, .. } = out else {
            panic!("缺键配置应正常加载，实际: {out:?}");
        };
        assert_eq!(config.get_bool("speak.tap_to_lock"), Some(false));
        assert!(!config.step_cfg().tap_to_lock);
    }

    /// 票 51 对照：显式 `true` 不得被默认值覆盖。
    #[test]
    fn tap_to_lock_explicit_true_is_kept() {
        let c = Config::from_value(json!({"schema_version": 7, "speak": {"tap_to_lock": true}}))
            .expect("显式 true 应可加载");
        assert!(c.step_cfg().tap_to_lock);
    }

    /// 票 51 兜底：即便绕开 `fill_defaults` 直接构造缺键配置，`step_cfg` 的
    /// `unwrap_or(d.tap_to_lock)` 也必须与契约默认一致（false）。
    #[test]
    fn tap_to_lock_defensive_fallback_matches_contract_default_false() {
        let c = Config {
            value: json!({"schema_version": 7, "speak": {}}),
        };
        assert!(!c.step_cfg().tap_to_lock);
    }

    /// V2-1A（G01–G04、G06）新键与新默认值。
    #[test]
    fn v2_new_keys_and_defaults() {
        let c = Config::default();
        assert_eq!(c.get_str("speak.mode"), Some("off"));
        // 字幕窗默认显示（2026-11-25「说话并入字幕」：窗口可见性与翻译字幕消费者拆开；旧 UX-8 默认关已废止）
        assert_eq!(c.get_bool("subtitle.enabled"), Some(true));
        assert_eq!(c.get_bool("ui.subtitle_hint_shown"), Some(false));
        assert_eq!(c.get_str("hotkeys.mute"), Some(""));
        assert_eq!(c.get_bool("lang.per_sentence"), Some(false));
        assert_eq!(c.get_str("lang.uncertain"), Some("ask"));
        assert_eq!(c.get("lang.peer_common"), Some(&json!([])));
        // v5（R7）：克隆相关键已从 schema 删除，默认配置由 schema 默认值递归展开生成。
        assert_eq!(c.get("downloads.custom_mirrors"), Some(&json!([])));
        assert_eq!(c.get("ui.window_frame.settings"), Some(&Value::Null));
        // 向导枚举只增不改：旧值与新值都合法
        let ok = |steps: Value| {
            Config::from_value(json!({"schema_version": 7, "onboarding": {"done_steps": steps, "later_steps": steps}})).is_ok()
        };
        assert!(ok(json!(["models", "vmic", "voice", "guide", "rehearsal"])));
        assert!(ok(json!(["perms", "ai", "mode"])));
        // v5（R7）：`selftest` 已从枚举移除
        assert!(!ok(json!(["perms", "selftest"])));
        assert!(!ok(json!(["nope"])));
        // speak.mode 三值合法，其它值拒绝；hotkeys.mute 空串合法
        for m in ["off", "hold", "auto"] {
            assert!(Config::from_value(json!({"schema_version": 7, "speak": {"mode": m}})).is_ok());
        }
        assert!(Config::from_value(json!({"schema_version": 7, "speak": {"mode": "x"}})).is_err());
        assert!(Config::from_value(json!({"schema_version": 7, "hotkeys": {"mute": ""}})).is_ok());
        // custom_mirrors 仅 https；peer_common ≤4
        let mirror = |u: &str| json!({"schema_version": 7, "downloads": {"custom_mirrors": [{"name": "m", "url": u}]}});
        assert!(Config::from_value(mirror("https://mirror.example/x")).is_ok());
        assert!(Config::from_value(mirror("http://mirror.example/x")).is_err());
        assert!(Config::from_value(
            json!({"schema_version": 7, "lang": {"peer_common": ["a", "b", "c", "d", "e"]}})
        )
        .is_err());
    }

    #[test]
    fn default_step_cfg_equals_struct_default() {
        // 全新安装默认 speak.mode=off（V2 G01）→ Trigger::Off；其余字段与 `StepCfg::default()` 一致。
        let d = StepCfg {
            trigger: Trigger::Off,
            ..StepCfg::default()
        };
        assert_eq!(Config::default().step_cfg(), d);
    }

    #[test]
    fn missing_keys_are_filled() {
        let c = Config::from_value(
            json!({"schema_version": 7, "speak": {"mode": "hold", "trigger": "toggle"}}),
        )
        .unwrap();
        assert_eq!(c.get_str("speak.trigger"), Some("toggle"));
        assert_eq!(c.get_i64("speak.max_record_s"), Some(90));
        assert_eq!(c.step_cfg().trigger, Trigger::Toggle);
    }

    #[test]
    fn boundaries_accepted() {
        for (k, sub, v) in [
            ("speak", "max_record_s", 10),
            ("speak", "max_record_s", 120),
            ("speak", "context_turns", 20),
        ] {
            let c = Config::from_value(json!({"schema_version": 7, k: {sub: v}}));
            assert!(c.is_ok(), "{k}.{sub}={v}");
        }
        let c = Config::from_value(json!({"schema_version": 7, "speak": {"confirm_timeout_s": 3}}));
        assert!(c.is_ok());
        let c =
            Config::from_value(json!({"schema_version": 7, "speak": {"confirm_timeout_s": 60}}));
        assert!(c.is_ok());
    }

    #[test]
    fn invalid_values_rejected_with_path() {
        let cases = [
            (
                json!({"schema_version": 7, "speak": {"max_record_s": 9}}),
                "/speak/max_record_s",
            ),
            (
                json!({"schema_version": 7, "speak": {"max_record_s": 121}}),
                "/speak/max_record_s",
            ),
            (
                json!({"schema_version": 7, "speak": {"trigger": "bogus"}}),
                "/speak/trigger",
            ),
            (
                json!({"schema_version": 7, "speak": {"undo_window_ms": 999}}),
                "/speak/undo_window_ms",
            ),
            (
                json!({"schema_version": 7, "speak": {"confirm_timeout_s": 2}}),
                "/speak/confirm_timeout_s",
            ),
            (
                json!({"schema_version": 7, "speak": {"confirm": "yes"}}),
                "/speak/confirm",
            ),
            (
                json!({"schema_version": 7, "duplex": {"yield_after_ms": 299}}),
                "/duplex/yield_after_ms",
            ),
            (
                json!({"schema_version": 7, "subtitle": {"max_lines": 5}}),
                "/subtitle/max_lines",
            ),
        ];
        for (v, path) in cases {
            let issues = Config::from_value(v).err().unwrap_or_default();
            assert!(
                issues.iter().any(|i| i.path == path),
                "expected {path}, got {issues:?}"
            );
        }
    }

    /// B284：快捷短语/热词的长度上限由 schema 校验（字符数，不是字节数）。
    #[test]
    fn phrase_and_hotword_length_limits_are_enforced_by_schema() {
        let long = |n: usize| "字".repeat(n);
        let phrase = |label: String, text: String| json!({"schema_version": 7, "speak": {"phrases": [{"id": "p1", "label": label, "text": text, "lang": "auto"}]}});
        assert!(
            Config::from_value(phrase(long(20), long(200))).is_ok(),
            "刚好到上限"
        );
        let issues = Config::from_value(phrase(long(21), "x".into()))
            .err()
            .unwrap_or_default();
        assert!(
            issues.iter().any(|i| i.path == "/speak/phrases/0/label"),
            "{issues:?}"
        );
        let issues = Config::from_value(phrase("x".into(), long(201)))
            .err()
            .unwrap_or_default();
        assert!(
            issues.iter().any(|i| i.path == "/speak/phrases/0/text"),
            "{issues:?}"
        );

        let hw = |terms: Vec<String>| {
            let list: Vec<Value> = terms.into_iter().map(|t| json!({"term": t})).collect();
            json!({"schema_version": 7, "hotwords": {"peer": list}})
        };
        assert!(Config::from_value(hw(vec![long(40)])).is_ok());
        let issues = Config::from_value(hw(vec![long(41)]))
            .err()
            .unwrap_or_default();
        assert!(
            issues.iter().any(|i| i.path == "/hotwords/peer/0/term"),
            "{issues:?}"
        );
        assert!(Config::from_value(hw(vec!["a".into(); 200])).is_ok());
        // 票 59：`hotwords.peer/mine` 是启用表镜像，不设方向合计上限（多表各 200）；
        // 旧兼容别名 `hotwords_set` 的 200 条由 glossary 写入路径（默认表）拒绝，不写进 schema maxItems。
        assert!(
            Config::from_value(hw(vec!["a".into(); 201])).is_ok(),
            "方向合计 >200 不是 schema 错误"
        );
    }

    #[test]
    fn unknown_key_and_wrong_version_rejected() {
        assert!(Config::from_value(json!({"schema_version": 7, "nope": 1})).is_err());
        assert!(Config::from_value(json!({"schema_version": 4})).is_err());
    }

    #[test]
    fn load_current_version_ok() {
        let text = Config::default().to_json_string();
        match Config::load_str(&text) {
            LoadOutcome::Ok {
                config,
                migrated_from,
            } => {
                assert_eq!(config, Config::default());
                assert_eq!(migrated_from, None);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn load_corrupt_variants() {
        for text in [
            "{not json",
            "[]",
            "{}",
            r#"{"schema_version":"3"}"#,
            r#"{"schema_version":3,"speak":{"max_record_s":1}}"#,
        ] {
            match Config::load_str(text) {
                LoadOutcome::Corrupt { error, config, .. } => {
                    assert_eq!(error.code, ErrorCode::ConfigCorrupt);
                    assert_eq!(config, Config::default());
                }
                other => panic!("{text}: {other:?}"),
            }
        }
    }

    #[test]
    fn load_corrupt_issue_has_path() {
        match Config::load_str(r#"{"schema_version":3,"speak":{"max_record_s":1}}"#) {
            LoadOutcome::Corrupt { issues, .. } => {
                assert!(issues.iter().any(|i| i.path == "/speak/max_record_s"))
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn load_newer_is_read_only() {
        match Config::load_str(r#"{"schema_version":8,"whatever":1}"#) {
            LoadOutcome::ReadOnlyNewer { found, .. } => assert_eq!(found, 8),
            other => panic!("{other:?}"),
        }
    }

    /// 迁移失败是独立结果（不是 `Corrupt`）：保留原值作为只读视图，交给上层只读运行。
    #[test]
    fn migration_failure_is_distinct_from_corruption_and_keeps_user_values() {
        let text = r#"{"schema_version":1,"privacy":{"retention_days":30}}"#;
        let out = Config::load_str_with(text, |_, _| Err(migrate::MigrateError::NotObject));
        match out {
            LoadOutcome::MigrationFailed { config, found } => {
                assert_eq!(found, 1);
                assert_eq!(
                    config.get_i64("privacy.retention_days"),
                    Some(30),
                    "旧配置能被当前 schema 接受时，只读视图应保留用户设置"
                );
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn load_v1_migrates() {
        let text = r#"{"schema_version":1,"translate":{"provider":"deepseek","base_url":"https://api.deepseek.com","model":"deepseek-chat","api_key_ref":"keychain:k"}}"#;
        match Config::load_str(text) {
            LoadOutcome::Ok {
                config,
                migrated_from,
            } => {
                assert_eq!(migrated_from, Some(1));
                assert_eq!(config.get_i64("schema_version"), Some(7));
                assert_eq!(
                    config.get_str("llm.backends.default.model"),
                    Some("deepseek-chat")
                );
                assert_eq!(
                    config.get_str("llm.tasks.translate.primary"),
                    Some("default")
                );
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn load_v2_with_legacy_api_key_ref_does_not_crash() {
        let text = r#"{"schema_version":3,"llm":{"backends":{"d":{"kind":"deepseek","base_url":"u","model":"m","api_key_ref":"keychain:llm_deepseek"}}}}"#;
        match Config::load_str(text) {
            LoadOutcome::Ok { config, .. } => {
                assert!(config.get("llm.backends.d.api_key_ref").is_none());
                assert_eq!(config.get_str("llm.backends.d.model"), Some("m"));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn listen_source_defaults_and_parses_room_and_both() {
        // 缺省 = 系统声音（ADR-0023；不写迁移）。
        let d = Config::default().step_cfg();
        assert_eq!(d.listen_source, ListenSource::System);
        assert!(d.listen_room_mic.is_none());
        assert_eq!(d.room_mic_block(), None);

        let room = Config::from_value(json!({"schema_version": 7,
            "link": {"listen": {"source": "room", "room_mic": "UID-1"}}}))
        .unwrap()
        .step_cfg();
        assert_eq!(room.listen_source, ListenSource::Room);
        assert_eq!(room.listen_room_mic.as_deref(), Some("UID-1"));
        assert_eq!(
            room.room_mic_block(),
            Some(crate::state::BusyReason::RoomMic)
        );

        // 空串/空白 = 未选（不回落默认输入），给“未选”原因。
        let both = Config::from_value(json!({"schema_version": 7,
            "link": {"listen": {"source": "both", "room_mic": "  "}}}))
        .unwrap()
        .step_cfg();
        assert_eq!(both.listen_source, ListenSource::Both);
        assert!(both.listen_room_mic.is_none());
        assert_eq!(
            both.room_mic_block(),
            Some(crate::state::BusyReason::RoomMicUnset)
        );
    }

    #[test]
    fn step_cfg_reads_overrides() {
        let c = Config::from_value(json!({"schema_version": 7,
            "speak": {"confirm": false, "output": "both", "undo_window_ms": 0},
            "listen": {"voice": true},
            "duplex": {"on_interrupt": "ignore"},
            "llm": {"budget": {"on_cap": "stop"}}}))
        .unwrap();
        let s = c.step_cfg();
        assert!(!s.confirm);
        assert_eq!(s.speak_output, OutputMode::Both);
        assert_eq!(s.listen_output, OutputMode::Voice);
        assert_eq!(s.undo_window_ms, 0);
        assert_eq!(s.on_interrupt, OnInterrupt::Ignore);
        assert_eq!(s.budget_on_cap, BudgetOnCap::Stop);
    }
}
