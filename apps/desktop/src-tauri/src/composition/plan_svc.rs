//! 组合计划服务：配置里的 `models.plan` / `models.slots` / `models.preferences` 与清单求解之间的唯一桥梁。
//!
//! 变异点在这里，不在各命令：
//! - 启动时 [`repair_and_persist`] 丢弃悬空槽、回落悬空偏好、回落到包默认计划并写回；绝不自动补槽。
//! - [`set_plan`] 是 `models_set_plan` 的实现；推荐包返回 [`PlanError::NotApplicable`]，不静默成功。
//! - [`prepare_delete`] 先算出删除后的计划补丁；[`PreparedDelete::commit`] 写新计划，删除失败时
//!   [`PreparedDelete::rollback`] 回写旧计划（显式补偿，没有跨存储事务）。
//!
//! 配置只读时所有写入口在动任何文件前返回 [`PlanError::ReadOnly`]（`detail=config_read_only`）。
//! 日志只记槽名与模型 id，不写路径或用户文本。

use std::collections::{BTreeMap, BTreeSet};

use ptt_core::{AppError, Config};
use ptt_models::manifest::{Manifest, Slot};
use ptt_models::plan::{build_plan, PlanName, PlanSelection};
use ptt_models::roots::Pack;
use serde_json::{json, Map, Value};

use super::config_svc::ConfigService;

/// 持久化的组合类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanKind {
    Recommended,
    Minimal,
    Custom,
}

impl PlanKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Recommended => "recommended",
            Self::Minimal => "minimal",
            Self::Custom => "custom",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "recommended" => Some(Self::Recommended),
            "minimal" => Some(Self::Minimal),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }

    const fn profile(self) -> Option<PlanName> {
        match self {
            Self::Recommended => Some(PlanName::Recommended),
            Self::Minimal => Some(PlanName::Minimal),
            Self::Custom => None,
        }
    }
}

/// 修复后的有效计划。`kind/slots/preferences` 就是应当落盘的值。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectivePlan {
    pub kind: PlanKind,
    pub slots: BTreeMap<Slot, String>,
    pub preferences: BTreeMap<Slot, String>,
    /// 丢弃了悬空槽、未知计划，或自定义缺核心而回落。
    pub plan_repaired: bool,
    /// 悬空偏好被回落或丢弃的槽（按槽顺序）。
    pub preferences_repaired: Vec<Slot>,
}

impl EffectivePlan {
    pub fn selection(&self) -> PlanSelection {
        match self.kind.profile() {
            Some(name) => PlanSelection::Profile(name),
            None => PlanSelection::Custom(self.slots.clone()),
        }
    }

    /// 删除模型后的计划：组合本身已被验证，删除不记计划修复。
    fn after_delete(
        kind: PlanKind,
        slots: BTreeMap<Slot, String>,
        preferences: BTreeMap<Slot, String>,
        repaired: Vec<Slot>,
    ) -> Self {
        Self {
            kind,
            slots,
            preferences,
            plan_repaired: false,
            preferences_repaired: repaired,
        }
    }
}

/// 计划服务的 typed 错误；命令层映射为 `detail`（见 `ipc_models::From<PlanError>`）。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlanError {
    /// 配置只读（版本更高 / 迁移失败）：任何文件操作前拒绝。
    #[error("config read-only")]
    ReadOnly,
    /// 推荐包不允许更改组合。
    #[error("plan not applicable")]
    NotApplicable,
    /// 未知槽、模型不存在、purpose 不匹配，或 custom 缺 vad/asr。
    #[error("invalid plan")]
    Invalid,
    /// 删除会让计划缺核心。
    #[error("core model required")]
    CoreRequired,
    /// 写配置失败。
    #[error(transparent)]
    Config(#[from] AppError),
}

/// 只读守卫：命令在暂停会话、写文件之前先调这里。
pub fn ensure_writable(config: &ConfigService) -> Result<(), PlanError> {
    if config.notes().read_only.is_some() {
        Err(PlanError::ReadOnly)
    } else {
        Ok(())
    }
}

/// 读取并修复有效计划。不写配置；启动修复用 [`repair_and_persist`]。
///
/// 修复规则（spec §6.5 / §6.6）：
/// - 推荐包组合固定 `recommended`；最小包里 `custom` 缺 vad/asr 时回落到包默认（最小包 `minimal`）。
/// - 槽值必须对得上清单里的模型、purpose 与槽家族；对不上就丢弃，**绝不自动补槽**。
/// - 偏好只能落在计划内的槽；悬空或 purpose 不匹配就丢弃。
pub fn effective(config: &Config, manifest: &Manifest, pack: Pack) -> EffectivePlan {
    let mut plan_repaired = false;
    let stored_kind = config
        .get("models.plan")
        .and_then(Value::as_str)
        .and_then(PlanKind::from_key)
        .unwrap_or_else(|| {
            plan_repaired = true;
            PlanKind::Recommended
        });

    // 推荐包：组合固定 recommended（spec §6.5 最小→推荐归为推荐）。
    let mut kind = if pack == Pack::Recommended {
        if stored_kind != PlanKind::Recommended {
            plan_repaired = true;
        }
        PlanKind::Recommended
    } else {
        stored_kind
    };

    let mut slots = match kind.profile() {
        Some(name) => profile_slots(manifest, name),
        None => {
            let stored = slot_map(config.get("models.slots"));
            let before = stored.len();
            let (kept, _) = filter_slots(manifest, stored);
            plan_repaired |= kept.len() < before;
            kept
        }
    };

    // 自定义缺核心：回落到该包默认计划，不留下非法 custom（spec §6.5）。
    if kind == PlanKind::Custom && !has_core(&slots) {
        kind = default_kind(pack);
        slots = profile_slots(manifest, kind.profile().unwrap_or(PlanName::Minimal));
        plan_repaired = true;
    }

    let preferences_stored = slot_map(config.get("models.preferences"));
    let (preferences, preferences_repaired) =
        filter_preferences(manifest, &slots, preferences_stored);

    EffectivePlan {
        kind,
        slots,
        preferences,
        plan_repaired,
        preferences_repaired,
    }
}

/// 启动修复：计算有效计划，与磁盘值不同才写回；只读配置跳过写并保留只读视图。
pub fn repair_and_persist(
    config: &ConfigService,
    manifest: &Manifest,
    pack: Pack,
) -> Result<EffectivePlan, PlanError> {
    let e = effective(&config.get(), manifest, pack);
    if e.plan_repaired {
        tracing::warn!(target: "ptt::app", "plan_repaired");
    }
    if !e.preferences_repaired.is_empty() {
        tracing::warn!(
            target: "ptt::app",
            slots = ?e.preferences_repaired,
            "preference_repaired"
        );
    }
    let voice = voice_repairs_for(manifest, &e.slots, &e.preferences_repaired);
    if config.notes().read_only.is_none() {
        let models_changed = stored_models(config) != models_value(&e);
        if models_changed || voice_needs_write(config, &voice) {
            write_plan(config, models_changed.then(|| models_value(&e)), &voice)?;
        }
    }
    Ok(e)
}

/// 应用组合（最小包）：校验后写 `models.plan/slots/preferences`。
///
/// `slots` 只在 `kind=custom` 时使用，必须含 vad/asr；推荐包直接 `NotApplicable`。
pub fn set_plan(
    config: &ConfigService,
    manifest: &Manifest,
    pack: Pack,
    kind: PlanKind,
    slots: Option<Vec<(String, String)>>,
) -> Result<EffectivePlan, PlanError> {
    ensure_writable(config)?;
    if pack == Pack::Recommended {
        return Err(PlanError::NotApplicable);
    }

    let slots = match kind {
        PlanKind::Custom => {
            let Some(list) = slots else {
                return Err(PlanError::Invalid);
            };
            let mut map = BTreeMap::new();
            for (key, model) in list {
                let slot = Slot::from_key(&key).ok_or(PlanError::Invalid)?;
                map.insert(slot, model);
            }
            if !has_core(&map) {
                return Err(PlanError::Invalid);
            }
            map
        }
        _ => profile_slots(manifest, kind.profile().ok_or(PlanError::Invalid)?),
    };

    let selection = match kind.profile() {
        Some(name) => PlanSelection::Profile(name),
        None => PlanSelection::Custom(slots.clone()),
    };
    build_plan(
        manifest,
        &selection,
        None,
        "",
        &BTreeMap::new(),
        &BTreeSet::new(),
    )
    .map_err(|_| PlanError::Invalid)?;

    let cfg = config.get();
    let preferences_stored = slot_map(cfg.get("models.preferences"));
    let (preferences, preferences_repaired) =
        filter_preferences(manifest, &slots, preferences_stored);
    if !preferences_repaired.is_empty() {
        tracing::warn!(
            target: "ptt::app",
            slots = ?preferences_repaired,
            "preference_repaired"
        );
    }
    let e = EffectivePlan {
        kind,
        slots,
        preferences,
        plan_repaired: false,
        preferences_repaired: preferences_repaired.clone(),
    };
    let voice = voice_repairs_for(manifest, &e.slots, &e.preferences_repaired);
    write_plan(config, Some(models_value(&e)), &voice)?;
    Ok(e)
}

/// 该模型是否占着核心槽 vad/asr（核心模型没有删除入口）。
pub fn is_core_member(config: &Config, manifest: &Manifest, pack: Pack, model: &str) -> bool {
    let e = effective(config, manifest, pack);
    occupies_core(&e.slots, model)
}

fn occupies_core(slots: &BTreeMap<Slot, String>, model: &str) -> bool {
    [Slot::Vad, Slot::Asr]
        .iter()
        .any(|s| slots.get(s).is_some_and(|id| id == model))
}

/// 删除前的计划补丁。命令顺序：`prepare_delete` → `commit` → 删文件 → 失败 `rollback`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedDelete {
    /// 删除前要先写的新 `models` 值；`None` = 计划不变（追加模型 / duplicate）。
    pub new_models: Option<Value>,
    /// 删除前的 `models` 值，删文件失败时回写。
    old_models: Value,
    /// 同批要写的 `voice.<lang>_engine`（偏好回落）。
    new_voice: VoicePatch,
    /// 写之前的 `voice.<lang>_engine` 旧值，删文件失败时回滚。
    old_voice: VoicePatch,
}

impl PreparedDelete {
    fn new(
        new_models: Option<Value>,
        old_models: Value,
        new_voice: VoicePatch,
        old_voice: VoicePatch,
    ) -> Self {
        Self {
            new_models,
            old_models,
            new_voice,
            old_voice,
        }
    }

    fn touches_config(&self) -> bool {
        self.new_models.is_some() || !self.new_voice.is_empty()
    }

    /// 先写新计划与回落后的语音引擎（spec §6.6 的顺序）。
    pub fn commit(&self, config: &ConfigService) -> Result<(), PlanError> {
        if self.touches_config() {
            write_plan(config, self.new_models.clone(), &self.new_voice)?;
        }
        Ok(())
    }

    /// 删文件失败时回写旧计划与旧语音引擎；返回错误由调用方记日志，不覆盖原始删除错误。
    pub fn rollback(&self, config: &ConfigService) -> Result<(), PlanError> {
        if self.touches_config() && self.old_models.is_object() {
            write_plan(config, Some(self.old_models.clone()), &self.old_voice)?;
        }
        Ok(())
    }
}

/// 计算删除 `model` 后应写回的计划。
///
/// - 核心模型：`CoreRequired`；
/// - duplicate（`bundled_available`）：计划不变，只删用户副本；
/// - 组合外追加模型：计划不变；
/// - 组合内成员：任何计划转 `custom`、去掉对应槽，并丢弃指向该 id 的偏好。
pub fn prepare_delete(
    config: &ConfigService,
    manifest: &Manifest,
    pack: Pack,
    model: &str,
    bundled_available: bool,
) -> Result<PreparedDelete, PlanError> {
    ensure_writable(config)?;
    let e = effective(&config.get(), manifest, pack);
    // 核心槽成员只有在随包副本仍可用时，用户根那份才算可回收的旧副本。
    if occupies_core(&e.slots, model) && !bundled_available {
        return Err(PlanError::CoreRequired);
    }

    let old_models = config.get().get("models").cloned().unwrap_or(Value::Null);
    let in_plan: Vec<Slot> = e
        .slots
        .iter()
        .filter(|(_, id)| id.as_str() == model)
        .map(|(slot, _)| *slot)
        .collect();

    // 推荐包组合固定 recommended：删除只动 user 副本，不改组合（缺成员由包完整性检查处理）。
    if pack == Pack::Recommended {
        // 计划外追加的模型被删且没有随包副本：偏好同样回落到该槽计划内模型。
        let (preferences, repaired) = if in_plan.is_empty() && !bundled_available {
            preferences_after_delete(&e.slots, e.preferences, model)
        } else {
            (e.preferences, Vec::new())
        };
        log_preference_repair(&repaired);
        let after = EffectivePlan::after_delete(e.kind, e.slots, preferences, repaired);
        return Ok(prepared_delete(config, manifest, &after, old_models));
    }

    // duplicate 的用户副本：随包副本仍满足这些槽；组合外追加模型只删文件。
    if bundled_available || in_plan.is_empty() {
        // 随包副本还在：模型 id 仍然可用，偏好不动。否则删掉的追加模型可能正是偏好目标，
        // 回落到该槽计划内的模型，并记 preference_repaired。
        let (preferences, repaired) = if bundled_available {
            (e.preferences.clone(), Vec::new())
        } else {
            preferences_after_delete(&e.slots, e.preferences, model)
        };
        log_preference_repair(&repaired);
        let after = EffectivePlan::after_delete(e.kind, e.slots, preferences, repaired);
        return Ok(prepared_delete(config, manifest, &after, old_models));
    }

    let mut slots = e.slots.clone();
    for slot in in_plan {
        slots.remove(&slot);
    }
    if !has_core(&slots) {
        return Err(PlanError::CoreRequired);
    }
    let (preferences, repaired) = preferences_after_delete(&slots, e.preferences, model);
    log_preference_repair(&repaired);
    let after = EffectivePlan::after_delete(PlanKind::Custom, slots, preferences, repaired);
    Ok(prepared_delete(config, manifest, &after, old_models))
}

fn prepared_delete(
    config: &ConfigService,
    manifest: &Manifest,
    after: &EffectivePlan,
    old_models: Value,
) -> PreparedDelete {
    let new_models = models_value(after);
    let new_voice = voice_repairs_for(manifest, &after.slots, &after.preferences_repaired);
    let old_voice = old_voice_values(config, new_voice.keys().copied());
    PreparedDelete::new(
        (new_models != old_models).then_some(new_models),
        old_models,
        new_voice,
        old_voice,
    )
}

fn default_kind(pack: Pack) -> PlanKind {
    match pack {
        Pack::Recommended => PlanKind::Recommended,
        Pack::Minimal | Pack::Broken => PlanKind::Minimal,
    }
}

fn has_core(slots: &BTreeMap<Slot, String>) -> bool {
    slots.contains_key(&Slot::Vad) && slots.contains_key(&Slot::Asr)
}

fn profile_slots(manifest: &Manifest, name: PlanName) -> BTreeMap<Slot, String> {
    let Some(profiles) = manifest.profiles.as_ref() else {
        return BTreeMap::new();
    };
    let profile = match name {
        PlanName::Recommended => &profiles.recommended,
        PlanName::Minimal => &profiles.minimal,
    };
    profile
        .slots
        .iter()
        .map(|(slot, id)| (slot, id.to_string()))
        .collect()
}

fn slot_map(v: Option<&Value>) -> BTreeMap<Slot, String> {
    v.and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| Some((Slot::from_key(k)?, v.as_str()?.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

fn filter_slots(
    manifest: &Manifest,
    slots: BTreeMap<Slot, String>,
) -> (BTreeMap<Slot, String>, usize) {
    let before = slots.len();
    let kept = slots
        .into_iter()
        .filter(|(slot, id)| valid_slot_value(manifest, *slot, id))
        .collect();
    (kept, before)
}

fn valid_slot_value(manifest: &Manifest, slot: Slot, id: &str) -> bool {
    manifest
        .get(id)
        .ok()
        .and_then(|e| e.purpose)
        .is_some_and(|p| slot.accepts(p))
}

/// TTS 模型是否服务该声音槽的语言（`zh`/`en`）。非 TTS 槽不限制。
fn language_matches(manifest: &Manifest, slot: Slot, id: &str) -> bool {
    let lang = match slot {
        Slot::TtsZh => "zh",
        Slot::TtsEn => "en",
        _ => return true,
    };
    manifest
        .get(id)
        .is_ok_and(|e| e.languages.iter().any(|l| l == lang))
}

/// 偏好候选规则（spec 04:22）：purpose=tts、语言匹配、可运行、计划内或已下载。
/// 这里只保证清单层（purpose/语言）；可运行与可用由命令层 `annotate_voice_plan` 判定。
fn valid_preference_value(manifest: &Manifest, slot: Slot, id: &str) -> bool {
    valid_slot_value(manifest, slot, id) && language_matches(manifest, slot, id)
}

/// 声音槽对应的 `voice.<lang>_engine` 叶子键。
fn voice_key(slot: Slot) -> Option<&'static str> {
    match slot {
        Slot::TtsZh => Some("zh_engine"),
        Slot::TtsEn => Some("en_engine"),
        _ => None,
    }
}

/// 一次写在配置里的语音引擎补丁；`None` = 删掉该键（回滚旧值缺失时用）。
type VoicePatch = BTreeMap<&'static str, Option<String>>;

/// 偏好回落后，同批写回的 `voice.<lang>_engine`：取该槽计划内模型的引擎；无回落模型 = `system`。
fn voice_repairs_for(
    manifest: &Manifest,
    slots: &BTreeMap<Slot, String>,
    repaired: &[Slot],
) -> VoicePatch {
    let mut out = BTreeMap::new();
    for slot in repaired {
        let Some(key) = voice_key(*slot) else {
            continue;
        };
        let engine = slots
            .get(slot)
            .and_then(|id| manifest.get(id).ok())
            .and_then(|e| e.tts_engine.clone())
            .unwrap_or_else(|| "system".to_string());
        out.insert(key, Some(engine));
    }
    out
}

/// 记下这些引擎键在配置里的旧值，供删除失败时回滚。
fn old_voice_values(
    config: &ConfigService,
    keys: impl Iterator<Item = &'static str>,
) -> VoicePatch {
    let cfg = config.get();
    keys.map(|k| (k, cfg.get_str(&format!("voice.{k}")).map(str::to_owned)))
        .collect()
}

fn filter_preferences(
    manifest: &Manifest,
    slots: &BTreeMap<Slot, String>,
    preferences: BTreeMap<Slot, String>,
) -> (BTreeMap<Slot, String>, Vec<Slot>) {
    let mut repaired = Vec::new();
    let mut kept = BTreeMap::new();
    for (slot, id) in preferences {
        if valid_preference_value(manifest, slot, &id) {
            // 计划内或已下载都可作候选；槽不在计划内也保留（spec 04:22）。
            kept.insert(slot, id);
        } else if let Some(plan_id) = slots.get(&slot) {
            repaired.push(slot);
            kept.insert(slot, plan_id.clone());
        } else {
            repaired.push(slot);
        }
    }
    (kept, repaired)
}

/// 删除某模型后处理偏好：指向被删 id 的偏好回落到该槽仍在计划里的模型；
/// 槽本身也被删除时只能丢弃。返回回落的槽，供日志记 `preference_repaired`。
fn preferences_after_delete(
    slots: &BTreeMap<Slot, String>,
    preferences: BTreeMap<Slot, String>,
    removed: &str,
) -> (BTreeMap<Slot, String>, Vec<Slot>) {
    let mut repaired = Vec::new();
    let mut kept = BTreeMap::new();
    for (slot, id) in preferences {
        if id != removed {
            kept.insert(slot, id);
        } else if let Some(plan_id) = slots.get(&slot) {
            kept.insert(slot, plan_id.clone());
            repaired.push(slot);
        } else {
            repaired.push(slot);
        }
    }
    (kept, repaired)
}

fn log_preference_repair(slots: &[Slot]) {
    if !slots.is_empty() {
        tracing::warn!(
            target: "ptt::app",
            slots = ?slots,
            "preference_repaired"
        );
    }
}

fn slot_object(slots: &BTreeMap<Slot, String>) -> Value {
    let mut out = Map::new();
    for (slot, id) in slots {
        out.insert(slot.as_str().to_string(), Value::String(id.clone()));
    }
    Value::Object(out)
}

/// 应落盘的 `models` 值。profile 计划不保留 `slots`（避免第二份真值）。
pub fn models_value(e: &EffectivePlan) -> Value {
    json!({
        "plan": e.kind.as_str(),
        "slots": if e.kind == PlanKind::Custom { slot_object(&e.slots) } else { json!({}) },
        "preferences": slot_object(&e.preferences),
    })
}

fn stored_models(config: &ConfigService) -> Value {
    config.get().get("models").cloned().unwrap_or(Value::Null)
}

/// 精确替换 `models` 段，并在同一次配置写入里合并 `voice.<lang>_engine` 补丁。
/// `set_patch` 的深合并清不掉旧槽，profile 计划必须能写成 `slots:{}`。
fn write_plan(
    config: &ConfigService,
    models: Option<Value>,
    voice: &VoicePatch,
) -> Result<(), PlanError> {
    config
        .modify(|cur| {
            let mut v = cur.as_value().clone();
            let obj = v
                .as_object_mut()
                .ok_or_else(|| AppError::internal("config_invalid:/"))?;
            if let Some(models) = &models {
                obj.insert("models".to_string(), models.clone());
            }
            if !voice.is_empty() {
                let voice_obj = obj
                    .entry("voice".to_string())
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
                    .ok_or_else(|| AppError::internal("config_invalid:voice"))?;
                for (key, value) in voice {
                    match value {
                        Some(value) => {
                            voice_obj.insert((*key).to_string(), Value::String(value.clone()));
                        }
                        None => {
                            voice_obj.shift_remove(*key);
                        }
                    }
                }
            }
            let next = Config::from_value(v).map_err(|issues| {
                let paths: Vec<String> = issues.into_iter().map(|i| i.path).collect();
                AppError::internal(format!("config_invalid:{}", paths.join(",")))
            })?;
            Ok((Some(next), ()))
        })
        .map_err(PlanError::Config)
}

fn voice_needs_write(config: &ConfigService, voice: &VoicePatch) -> bool {
    let cfg = config.get();
    voice.iter().any(|(key, value)| {
        let current = cfg.get_str(&format!("voice.{key}"));
        match value {
            Some(value) => current != Some(value.as_str()),
            None => current.is_some(),
        }
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use ptt_models::plan::member_ids;

    fn manifest() -> Manifest {
        Manifest::parse(crate::ipc_models::MANIFEST_JSON).expect("embedded manifest")
    }

    fn custom(config: &ConfigService, slots: Value) {
        config
            .set_patch(&json!({"models": {"plan": "custom", "slots": slots}}))
            .unwrap();
    }

    fn stored(config: &ConfigService) -> Value {
        config.get().get("models").cloned().unwrap()
    }

    #[test]
    fn effective_drops_dangling_slots_and_never_fills_them() {
        let m = manifest();
        let c = ConfigService::memory();
        custom(
            &c,
            json!({"vad": "vad", "asr": "asr", "tts_zh": "gone", "punct": "tts_melo"}),
        );
        let e = effective(&c.get(), &m, Pack::Minimal);
        assert_eq!(e.kind, PlanKind::Custom);
        assert!(e.plan_repaired);
        assert_eq!(e.slots.get(&Slot::Vad).map(String::as_str), Some("vad"));
        assert_eq!(e.slots.get(&Slot::Asr).map(String::as_str), Some("asr"));
        assert!(
            !e.slots.contains_key(&Slot::TtsZh),
            "悬空槽丢弃后不得自动补齐"
        );
        assert!(
            !e.slots.contains_key(&Slot::Punct),
            "purpose 不匹配的槽也必须丢弃"
        );
    }

    #[test]
    fn effective_repairs_dangling_preferences() {
        let m = manifest();
        let c = ConfigService::memory();
        c.set_patch(&json!({"models": {
            "plan": "recommended",
            "preferences": {"tts_zh": "gone", "vad": "vad"}
        }}))
        .unwrap();
        let e = effective(&c.get(), &m, Pack::Minimal);
        assert_eq!(e.preferences_repaired, vec![Slot::TtsZh]);
        assert_eq!(
            e.preferences.get(&Slot::Vad).map(String::as_str),
            Some("vad")
        );
        assert_eq!(
            e.preferences.get(&Slot::TtsZh),
            e.slots.get(&Slot::TtsZh),
            "悬空偏好回落到该槽计划内的模型"
        );
        assert!(e.preferences.contains_key(&Slot::TtsZh));
    }

    #[test]
    fn custom_missing_core_falls_back_to_the_pack_default() {
        let m = manifest();
        let c = ConfigService::memory();
        custom(&c, json!({"vad": "vad"}));
        let e = effective(&c.get(), &m, Pack::Minimal);
        assert_eq!(e.kind, PlanKind::Minimal, "最小包回落到 minimal");
        assert!(e.plan_repaired);
        assert!(has_core(&e.slots));
        assert_eq!(e.slots.len(), 4, "最小包默认是 4 槽");
        assert!(!e.slots.contains_key(&Slot::TtsZh));

        let e2 = effective(&c.get(), &m, Pack::Recommended);
        assert_eq!(e2.kind, PlanKind::Recommended, "推荐包固定 recommended");
        assert!(e2.plan_repaired);
        assert_eq!(e2.slots.len(), 7);
    }

    #[test]
    fn set_plan_is_rejected_on_the_recommended_pack() {
        let m = manifest();
        let c = ConfigService::memory();
        let err = set_plan(&c, &m, Pack::Recommended, PlanKind::Minimal, None).unwrap_err();
        assert_eq!(err, PlanError::NotApplicable);
        assert_eq!(stored(&c)["plan"], "recommended", "拒绝不得静默写入");
    }

    #[test]
    fn set_plan_custom_persists_across_reopen() {
        let m = manifest();
        let d = tempfile::tempdir().unwrap();
        let c = ConfigService::open(d.path()).unwrap();
        let slots = vec![
            ("vad".to_string(), "vad".to_string()),
            ("asr".to_string(), "asr".to_string()),
            ("punct".to_string(), "punct".to_string()),
            ("speaker".to_string(), "spk_embed".to_string()),
        ];
        let e = set_plan(&c, &m, Pack::Minimal, PlanKind::Custom, Some(slots)).unwrap();
        assert_eq!(e.kind, PlanKind::Custom);
        drop(c);

        let again = ConfigService::open(d.path()).unwrap();
        let got = effective(&again.get(), &m, Pack::Minimal);
        assert_eq!(got.kind, PlanKind::Custom);
        assert_eq!(got.slots, e.slots);
        assert!(!got.plan_repaired);
    }

    #[test]
    fn set_plan_custom_requires_core_and_valid_models() {
        let m = manifest();
        let c = ConfigService::memory();
        let err = set_plan(
            &c,
            &m,
            Pack::Minimal,
            PlanKind::Custom,
            Some(vec![("vad".into(), "vad".into())]),
        )
        .unwrap_err();
        assert_eq!(err, PlanError::Invalid);
        let err = set_plan(
            &c,
            &m,
            Pack::Minimal,
            PlanKind::Custom,
            Some(vec![
                ("vad".into(), "vad".into()),
                ("asr".into(), "gone".into()),
            ]),
        )
        .unwrap_err();
        assert_eq!(err, PlanError::Invalid);
        let err = set_plan(
            &c,
            &m,
            Pack::Minimal,
            PlanKind::Custom,
            Some(vec![
                ("nope".into(), "vad".into()),
                ("asr".into(), "asr".into()),
            ]),
        )
        .unwrap_err();
        assert_eq!(err, PlanError::Invalid);
    }

    #[test]
    fn deleting_a_sound_model_turns_the_plan_custom_and_repair_keeps_it_out() {
        let m = manifest();
        let d = tempfile::tempdir().unwrap();
        let c = ConfigService::open(d.path()).unwrap();
        c.set_patch(&json!({"models": {"plan": "recommended"}}))
            .unwrap();
        assert!(effective(&c.get(), &m, Pack::Minimal)
            .slots
            .values()
            .any(|id| id == "tts_melo"));

        let p = prepare_delete(&c, &m, Pack::Minimal, "tts_melo", false).unwrap();
        assert!(p.new_models.is_some(), "组合内成员必须先写新计划");
        p.commit(&c).unwrap();
        let e = effective(&c.get(), &m, Pack::Minimal);
        assert_eq!(e.kind, PlanKind::Custom);
        assert!(
            !e.slots.values().any(|id| id == "tts_melo"),
            "删除后不得再出现在计划里"
        );
        assert!(has_core(&e.slots));

        // 重启修复不得把删掉的声音拉回来。
        let repaired = repair_and_persist(&c, &m, Pack::Minimal).unwrap();
        assert_eq!(repaired.kind, PlanKind::Custom);
        let members = member_ids(&m, &repaired.selection()).unwrap();
        assert!(!members.contains(&"tts_melo".to_string()));
        assert!(!repaired.slots.values().any(|id| id == "tts_melo"));
    }

    #[test]
    fn recommended_delete_of_preferred_kokoro_falls_back_preference_and_voice() {
        let m = manifest();
        let c = ConfigService::memory();
        c.set_patch(&json!({
            "models": {
                "plan": "recommended",
                "preferences": {"tts_zh": "tts_fixed"}
            },
            "voice": {"zh_engine": "kokoro"}
        }))
        .unwrap();

        let p = prepare_delete(&c, &m, Pack::Recommended, "tts_fixed", false).unwrap();
        p.commit(&c).unwrap();

        assert_eq!(
            stored(&c)["preferences"]["tts_zh"],
            "tts_melo",
            "首选被删后偏好回落到计划内模型"
        );
        assert_eq!(
            c.get().get_str("voice.zh_engine"),
            Some("melo"),
            "同一次写入必须把 voice.zh_engine 一起落到回落模型"
        );
    }

    #[test]
    fn recommended_delete_rollback_restores_the_voice_engine() {
        let m = manifest();
        let c = ConfigService::memory();
        c.set_patch(&json!({
            "models": {
                "plan": "recommended",
                "preferences": {"tts_zh": "tts_fixed"}
            },
            "voice": {"zh_engine": "kokoro"}
        }))
        .unwrap();

        let p = prepare_delete(&c, &m, Pack::Recommended, "tts_fixed", false).unwrap();
        p.commit(&c).unwrap();
        assert_eq!(c.get().get_str("voice.zh_engine"), Some("melo"));

        p.rollback(&c).unwrap();
        assert_eq!(
            c.get().get_str("voice.zh_engine"),
            Some("kokoro"),
            "删文件失败回滚必须恢复旧 voice.zh_engine"
        );
        assert_eq!(stored(&c)["preferences"]["tts_zh"], "tts_fixed");
    }

    #[test]
    fn minimal_delete_of_downloaded_tts_preference_falls_to_system_voice() {
        let m = manifest();
        let c = ConfigService::memory();
        c.set_patch(&json!({
            "models": {
                "plan": "minimal",
                "preferences": {"tts_zh": "tts_melo"}
            },
            "voice": {"zh_engine": "melo"}
        }))
        .unwrap();

        let p = prepare_delete(&c, &m, Pack::Minimal, "tts_melo", false).unwrap();
        p.commit(&c).unwrap();

        assert_eq!(
            stored(&c)["preferences"],
            json!({}),
            "槽不在计划内且模型被删：偏好只能丢弃"
        );
        assert_eq!(
            c.get().get_str("voice.zh_engine"),
            Some("system"),
            "无计划内回落模型时 voice.zh_engine 落到 system"
        );
    }

    #[test]
    fn minimal_pack_keeps_a_downloaded_tts_preference_across_reopen() {
        let m = manifest();
        let d = tempfile::tempdir().unwrap();
        let c = ConfigService::open(d.path()).unwrap();
        c.set_patch(&json!({
            "models": {
                "plan": "minimal",
                "preferences": {"tts_zh": "tts_melo"}
            },
            "voice": {"zh_engine": "melo"}
        }))
        .unwrap();

        let e = repair_and_persist(&c, &m, Pack::Minimal).unwrap();
        assert!(
            e.preferences_repaired.is_empty(),
            "计划外但有效、已下载的 TTS 偏好不得被丢弃"
        );
        assert_eq!(
            e.preferences.get(&Slot::TtsZh).map(String::as_str),
            Some("tts_melo")
        );
        drop(c);

        let again = ConfigService::open(d.path()).unwrap();
        let e2 = effective(&again.get(), &m, Pack::Minimal);
        assert_eq!(
            e2.preferences.get(&Slot::TtsZh).map(String::as_str),
            Some("tts_melo"),
            "重开后偏好仍在"
        );
        assert_eq!(
            again.get().get_str("voice.zh_engine"),
            Some("melo"),
            "偏好与 voice 保持一致"
        );
    }

    #[test]
    fn minimal_to_recommended_repairs_the_plan_to_recommended() {
        let m = manifest();
        let c = ConfigService::memory();
        c.set_patch(&json!({
            "models": {"plan": "minimal"},
            "onboarding": {"guided": false, "done": true}
        }))
        .unwrap();
        let e = repair_and_persist(&c, &m, Pack::Recommended).unwrap();
        assert_eq!(e.kind, PlanKind::Recommended, "最小→推荐归为推荐");
        assert!(e.plan_repaired, "包默认不一致要记 plan_repaired");
        assert!(
            !c.onboarding_guided(),
            "升级不重开向导：onboarding.guided 保持 false"
        );
        assert!(c.onboarding_done(), "已有完成态不被组合修复改写");
        let stored = c.get().get("models").cloned().unwrap();
        assert_eq!(stored["plan"], "recommended");
        assert_eq!(stored["slots"], json!({}), "预置计划不写全量槽");
    }

    #[test]
    fn recommended_to_minimal_keeps_the_recommended_plan() {
        let m = manifest();
        let c = ConfigService::memory();
        c.set_patch(&json!({
            "models": {"plan": "recommended"},
            "onboarding": {"guided": false, "done": true}
        }))
        .unwrap();
        let e = repair_and_persist(&c, &m, Pack::Minimal).unwrap();
        assert_eq!(e.kind, PlanKind::Recommended, "推荐→最小不改组合");
        assert!(!e.plan_repaired, "不是悬空槽，不算修复");
        assert!(
            !c.onboarding_guided(),
            "换包不重开向导：onboarding.guided 保持 false"
        );
        let stored = c.get().get("models").cloned().unwrap();
        assert_eq!(stored["plan"], "recommended", "计划仍引用推荐成员");
    }

    #[test]
    fn deleting_a_core_duplicate_user_copy_keeps_the_plan() {
        let m = manifest();
        let c = ConfigService::memory();
        c.set_patch(&json!({"models": {"plan": "recommended"}}))
            .unwrap();
        let p = prepare_delete(&c, &m, Pack::Recommended, "vad", true).unwrap();
        assert!(
            p.new_models.is_none(),
            "核心成员有随包副本时，删用户旧副本不改组合"
        );
    }

    #[test]
    fn deleting_a_core_user_copy_without_bundled_is_rejected() {
        let m = manifest();
        let c = ConfigService::memory();
        c.set_patch(&json!({"models": {"plan": "recommended"}}))
            .unwrap();
        assert_eq!(
            prepare_delete(&c, &m, Pack::Recommended, "vad", false),
            Err(PlanError::CoreRequired),
            "没有随包副本时核心用户副本不能删"
        );
    }

    #[test]
    fn deleting_a_duplicate_user_copy_keeps_the_plan() {
        let m = manifest();
        let c = ConfigService::memory();
        c.set_patch(&json!({"models": {"plan": "recommended"}}))
            .unwrap();
        let p = prepare_delete(&c, &m, Pack::Recommended, "tts_melo", true).unwrap();
        assert!(p.new_models.is_none(), "有随包副本时组合不变");
    }

    #[test]
    fn deleting_from_recommended_pack_never_downgrades() {
        let m = manifest();
        let c = ConfigService::memory();
        c.set_patch(&json!({"models": {"plan": "recommended"}}))
            .unwrap();
        // 即使随包副本暂时不可用，推荐包的组合也固定 recommended，不降 custom。
        let p = prepare_delete(&c, &m, Pack::Recommended, "tts_melo", false).unwrap();
        assert!(p.new_models.is_none(), "推荐包组合不变");
        p.commit(&c).unwrap();
        let e = effective(&c.get(), &m, Pack::Recommended);
        assert_eq!(e.kind, PlanKind::Recommended);
        assert!(e.slots.values().any(|id| id == "tts_melo"));

        // 推荐包里删除追加的偏好目标：组合仍 recommended，偏好回落。
        let c2 = ConfigService::memory();
        c2.set_patch(&json!({"models": {
            "plan": "recommended",
            "preferences": {"tts_zh": "tts_fixed"}
        }}))
        .unwrap();
        let p = prepare_delete(&c2, &m, Pack::Recommended, "tts_fixed", false).unwrap();
        assert!(p.new_models.is_some());
        p.commit(&c2).unwrap();
        let e2 = effective(&c2.get(), &m, Pack::Recommended);
        assert_eq!(e2.kind, PlanKind::Recommended);
        assert_ne!(
            e2.preferences.get(&Slot::TtsZh).map(String::as_str),
            Some("tts_fixed")
        );
    }

    #[test]
    fn deleting_an_appended_model_keeps_the_plan() {
        let m = manifest();
        let c = ConfigService::memory();
        c.set_patch(&json!({"models": {
            "plan": "recommended",
            "preferences": {"tts_zh": "tts_fixed"}
        }}))
        .unwrap();
        let p = prepare_delete(&c, &m, Pack::Minimal, "tts_fixed", false).unwrap();
        assert!(p.new_models.is_some(), "删除追加的偏好目标要回落偏好");
        p.commit(&c).unwrap();
        let e = effective(&c.get(), &m, Pack::Minimal);
        assert_eq!(e.kind, PlanKind::Recommended, "组合外追加模型不改组合");
        assert_eq!(
            e.preferences.get(&Slot::TtsZh),
            e.slots.get(&Slot::TtsZh),
            "偏好回落到该槽计划内模型"
        );
        assert_ne!(
            e.preferences.get(&Slot::TtsZh).map(String::as_str),
            Some("tts_fixed")
        );
    }

    #[test]
    fn core_models_cannot_be_deleted() {
        let m = manifest();
        let c = ConfigService::memory();
        let err = prepare_delete(&c, &m, Pack::Minimal, "asr", false).unwrap_err();
        assert_eq!(err, PlanError::CoreRequired);
        assert!(is_core_member(&c.get(), &m, Pack::Minimal, "asr"));
        assert!(!is_core_member(&c.get(), &m, Pack::Minimal, "tts_melo"));
    }

    #[test]
    fn read_only_config_rejects_plan_and_delete_before_any_write() {
        let m = manifest();
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("config.json");
        let original = br#"{"schema_version": 99}"#;
        std::fs::write(&path, original).unwrap();
        let c = ConfigService::open(d.path()).unwrap();
        assert!(c.notes().read_only.is_some());

        assert_eq!(
            set_plan(&c, &m, Pack::Minimal, PlanKind::Minimal, None).unwrap_err(),
            PlanError::ReadOnly
        );
        assert_eq!(
            prepare_delete(&c, &m, Pack::Minimal, "tts_melo", false).unwrap_err(),
            PlanError::ReadOnly
        );
        assert_eq!(
            std::fs::read(&path).unwrap(),
            original,
            "只读配置不得被改写"
        );
    }

    #[test]
    fn delete_failure_can_roll_back_the_old_plan() {
        let m = manifest();
        let d = tempfile::tempdir().unwrap();
        let c = ConfigService::open(d.path()).unwrap();
        c.set_patch(&json!({"models": {"plan": "recommended"}}))
            .unwrap();
        let before = stored(&c);

        let p = prepare_delete(&c, &m, Pack::Minimal, "tts_melo", false).unwrap();
        p.commit(&c).unwrap();
        assert_eq!(stored(&c)["plan"], "custom");
        assert_eq!(stored(&c)["slots"].get("tts_zh"), None);

        p.rollback(&c).unwrap();
        assert_eq!(stored(&c), before, "删文件失败必须回写旧计划");
        assert_eq!(stored(&c)["plan"], "recommended");
    }
}
