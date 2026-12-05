//! 计划解析（spec §5.1）：纯函数、无 I/O。
//!
//! 输入清单、选择、档位、架构、来源映射、就绪映射，输出规范槽行、去重成员 id、
//! 可运行 id、合计字节与 `core_ready` / `plan_complete` / `degraded`。
//! 成员（包内容，与档位/架构无关）与可运行（本机可跑）分开；同一模型填两个槽时
//! 槽行重复、成员 id 去重。

use crate::manifest::{Manifest, ModelEntry, Purpose, Slot, DRIVER_ID};
use std::collections::{BTreeMap, BTreeSet};

/// 预置计划名，对应清单 `profiles` 的两套槽映射。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanName {
    Recommended,
    Minimal,
}

impl PlanName {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Recommended => "recommended",
            Self::Minimal => "minimal",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "recommended" => Some(Self::Recommended),
            "minimal" => Some(Self::Minimal),
            _ => None,
        }
    }
}

/// 计划选择：预置计划，或自定义槽映射（自定义计划由计划服务持久化后传入）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanSelection {
    Profile(PlanName),
    Custom(BTreeMap<Slot, String>),
}

/// 模型来源（spec §3.2）；解析器只接收映射，不探测文件。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Origin {
    Bundled,
    #[default]
    User,
}

/// 计划解析错误。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlanError {
    #[error("未知计划: {0}")]
    UnknownProfile(String),
    #[error("未知槽: {0}")]
    UnknownSlot(String),
    #[error("未知模型: {0}")]
    UnknownModel(String),
    #[error("自定义计划缺少核心槽 vad/asr")]
    CustomMissingCore,
    #[error("槽 {slot} 的模型 {model} 与 purpose 不匹配")]
    InvalidSlotValue { slot: String, model: String },
}

/// 一行槽解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanRow {
    pub slot: Slot,
    pub model_id: String,
    pub purpose: Purpose,
    pub core: bool,
    /// 本机档位与架构是否支持（成员身份不受影响）。
    pub supported: bool,
    pub origin: Origin,
    pub ready: bool,
    pub download_bytes: u64,
    pub installed_bytes: u64,
}

/// 一个计划的解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// 规范槽顺序（[`Slot`] 的声明顺序）。
    pub rows: Vec<PlanRow>,
    /// 包内容：槽值去重后的成员 id，按槽顺序首次出现。
    pub member_ids: Vec<String>,
    /// 本机可运行成员 id（`supported` 的成员，去重、保持成员顺序）。
    pub runnable_ids: Vec<String>,
    /// 唯一成员的下载字节合计。
    pub download_bytes: u64,
    /// 唯一成员的安装字节合计（缺 `installed_bytes` 时回落 `size_bytes`）。
    pub installed_bytes: u64,
    /// vad/asr 两个核心槽都可运行且就绪。
    pub core_ready: bool,
    /// 所有可运行成员都就绪。
    pub plan_complete: bool,
    /// 核心可用但计划不完整。
    pub degraded: bool,
}

/// 槽候选与偏好的解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotResolution {
    pub model_id: String,
    /// 偏好给出的 id 不在候选内、已回落到第一个候选。
    pub preference_repaired: bool,
}

/// 解析完整计划。`origins` 缺省按 [`Origin::User`]，`ready` 里没有的成员视为未就绪。
pub fn build_plan(
    manifest: &Manifest,
    selection: &PlanSelection,
    tier: Option<&str>,
    arch: &str,
    origins: &BTreeMap<String, Origin>,
    ready: &BTreeSet<String>,
) -> Result<Plan, PlanError> {
    let slots = selection_slots(manifest, selection)?;
    let mut rows = Vec::with_capacity(slots.len());
    let mut member_ids: Vec<String> = Vec::new();
    let mut runnable_ids: Vec<String> = Vec::new();
    let mut seen = BTreeSet::new();
    let mut download_bytes = 0u64;
    let mut installed_bytes_total = 0u64;

    for (slot, id) in slots {
        let entry = manifest
            .get(&id)
            .map_err(|_| PlanError::UnknownModel(id.clone()))?;
        let purpose = entry.purpose.ok_or_else(|| PlanError::InvalidSlotValue {
            slot: slot.as_str().to_string(),
            model: id.clone(),
        })?;
        if id == DRIVER_ID || !slot.accepts(purpose) {
            return Err(PlanError::InvalidSlotValue {
                slot: slot.as_str().to_string(),
                model: id.clone(),
            });
        }
        let supported = supported(entry, tier, arch);
        let download = entry.size_bytes.unwrap_or(0);
        let installed = entry.installed_bytes.or(entry.size_bytes).unwrap_or(0);
        let first = seen.insert(id.clone());
        if first {
            member_ids.push(id.clone());
            download_bytes += download;
            installed_bytes_total += installed;
            if supported {
                runnable_ids.push(id.clone());
            }
        }
        rows.push(PlanRow {
            slot,
            model_id: id.clone(),
            purpose,
            core: entry.core,
            supported,
            origin: origins.get(&id).copied().unwrap_or_default(),
            ready: ready.contains(&id),
            download_bytes: download,
            installed_bytes: installed,
        });
    }

    let core_rows: Vec<&PlanRow> = rows
        .iter()
        .filter(|r| matches!(r.purpose, Purpose::Vad | Purpose::Asr))
        .collect();
    let core_ready = core_rows.len() >= 2 && core_rows.iter().all(|r| r.supported && r.ready);
    let plan_complete = rows.iter().filter(|r| r.supported).all(|r| r.ready);
    let degraded = core_ready && !plan_complete;

    Ok(Plan {
        rows,
        member_ids,
        runnable_ids,
        download_bytes,
        installed_bytes: installed_bytes_total,
        core_ready,
        plan_complete,
        degraded,
    })
}

/// 只取成员 id（包内容），不解析来源/就绪。
pub fn member_ids(
    manifest: &Manifest,
    selection: &PlanSelection,
) -> Result<Vec<String>, PlanError> {
    let plan = build_plan(
        manifest,
        selection,
        None,
        "",
        &BTreeMap::new(),
        &BTreeSet::new(),
    )?;
    Ok(plan.member_ids)
}

/// 只取本机可运行成员 id。
pub fn runnable_ids(
    manifest: &Manifest,
    selection: &PlanSelection,
    tier: Option<&str>,
    arch: &str,
) -> Result<Vec<String>, PlanError> {
    let plan = build_plan(
        manifest,
        selection,
        tier,
        arch,
        &BTreeMap::new(),
        &BTreeSet::new(),
    )?;
    Ok(plan.runnable_ids)
}

/// 槽的候选模型，按清单顺序；家族由 [`Slot::accepts`] 判定。
///
/// 只做清单级过滤：不含组合成员、档位/架构支持与运行期可用性筛选；spec §6.7 的
/// “组合内或随包可用”候选由选择 UI 用成员与 `supported` 集再过滤。
pub fn slot_candidates(manifest: &Manifest, slot: Slot) -> Vec<&ModelEntry> {
    manifest
        .models
        .iter()
        .filter(|m| m.purpose.is_some_and(|p| slot.accepts(p)))
        .collect()
}

/// 多候选取偏好；偏好悬空时回落第一个候选并置 `preference_repaired`。
///
/// 无候选时返回 [`PlanError::UnknownSlot`]；spec §6.7 的“系统声音 + 去下载”由调用方
/// 把无候选映射为该回退态（不在这里合成非模型音源）。
pub fn resolve_slot_preference(
    manifest: &Manifest,
    slot: Slot,
    preferred: Option<&str>,
) -> Result<SlotResolution, PlanError> {
    let candidates = slot_candidates(manifest, slot);
    if let Some(preferred) = preferred {
        if let Some(entry) = candidates.iter().find(|e| e.id == preferred) {
            return Ok(SlotResolution {
                model_id: entry.id.clone(),
                preference_repaired: false,
            });
        }
    }
    let first = candidates
        .first()
        .ok_or_else(|| PlanError::UnknownSlot(slot.as_str().to_string()))?;
    Ok(SlotResolution {
        model_id: first.id.clone(),
        preference_repaired: preferred.is_some(),
    })
}

fn selection_slots(
    manifest: &Manifest,
    selection: &PlanSelection,
) -> Result<Vec<(Slot, String)>, PlanError> {
    match selection {
        PlanSelection::Profile(name) => {
            let profiles = manifest
                .profiles
                .as_ref()
                .ok_or_else(|| PlanError::UnknownProfile(name.as_str().to_string()))?;
            let profile = match name {
                PlanName::Recommended => &profiles.recommended,
                PlanName::Minimal => &profiles.minimal,
            };
            Ok(profile
                .slots
                .iter()
                .map(|(slot, id)| (slot, id.to_string()))
                .collect())
        }
        PlanSelection::Custom(slots) => {
            if !slots.contains_key(&Slot::Vad) || !slots.contains_key(&Slot::Asr) {
                return Err(PlanError::CustomMissingCore);
            }
            Ok(slots.iter().map(|(slot, id)| (*slot, id.clone())).collect())
        }
    }
}

/// 本机档位 + 架构是否支持；`tier=None` 沿用“成员必须有非空 tiers”的旧口径。
pub fn model_supported(entry: &ModelEntry, tier: Option<&str>, arch: &str) -> bool {
    supported(entry, tier, arch)
}

/// 本机档位 + 架构是否支持；`tier=None` 沿用“成员必须有非空 tiers”的旧口径。
fn supported(entry: &ModelEntry, tier: Option<&str>, arch: &str) -> bool {
    if !entry.arch_ok(arch) {
        return false;
    }
    match tier {
        Some(tier) => entry.tiers.iter().any(|t| t == tier),
        None => !entry.tiers.is_empty(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{Capabilities, Delivery, Profile, Profiles, Slots};

    fn entry(
        id: &str,
        purpose: Purpose,
        core: bool,
        tiers: &[&str],
        size: u64,
        installed: u64,
    ) -> ModelEntry {
        ModelEntry {
            id: id.to_string(),
            name: format!("{id}.bin"),
            delivery: Delivery::Optional,
            purpose: Some(purpose),
            core,
            languages: if purpose == Purpose::Tts {
                vec!["zh".to_string(), "en".to_string()]
            } else {
                Vec::new()
            },
            tts_engine: (purpose == Purpose::Tts).then(|| "melo".to_string()),
            license: None,
            marker_files: Vec::new(),
            capabilities: Capabilities::default(),
            tiers: tiers.iter().map(|t| (*t).to_string()).collect(),
            size_bytes: Some(size),
            installed_bytes: Some(installed),
            sha256: Some("00".to_string()),
            urls: BTreeMap::new(),
            requires_arch: None,
            status: None,
        }
    }

    fn base_models() -> Vec<ModelEntry> {
        vec![
            entry("vad", Purpose::Vad, true, &["A", "B", "C"], 10, 12),
            entry("asr", Purpose::Asr, true, &["A", "B", "C"], 100, 120),
            entry("asr_stream", Purpose::AsrStream, false, &["A", "B"], 50, 55),
            entry("punct", Purpose::Punct, false, &["A", "B", "C"], 20, 22),
            entry(
                "spk_embed",
                Purpose::Speaker,
                false,
                &["A", "B", "C"],
                30,
                33,
            ),
            entry("tts_fixed", Purpose::Tts, false, &["A", "B", "C"], 70, 77),
            entry("tts_melo", Purpose::Tts, false, &["A", "B", "C"], 40, 44),
            entry("tts_vctk", Purpose::Tts, false, &["A", "B", "C"], 60, 66),
            entry("driver", Purpose::Driver, false, &["A", "B", "C"], 1, 1),
        ]
    }

    fn manifest(
        models: Vec<ModelEntry>,
        recommended: &[(Slot, &str)],
        minimal: &[(Slot, &str)],
    ) -> Manifest {
        let slots = |pairs: &[(Slot, &str)]| {
            Slots(
                pairs
                    .iter()
                    .map(|(slot, id)| (*slot, (*id).to_string()))
                    .collect(),
            )
        };
        Manifest {
            schema_version: 2,
            install_dir: "x".to_string(),
            download: None,
            profiles: Some(Profiles {
                recommended: Profile {
                    slots: slots(recommended),
                },
                minimal: Profile {
                    slots: slots(minimal),
                },
            }),
            models,
        }
    }

    fn recommended_pairs() -> Vec<(Slot, &'static str)> {
        vec![
            (Slot::Vad, "vad"),
            (Slot::Asr, "asr"),
            (Slot::AsrStream, "asr_stream"),
            (Slot::Punct, "punct"),
            (Slot::Speaker, "spk_embed"),
            (Slot::TtsZh, "tts_melo"),
            (Slot::TtsEn, "tts_vctk"),
        ]
    }

    fn minimal_pairs() -> Vec<(Slot, &'static str)> {
        vec![
            (Slot::Vad, "vad"),
            (Slot::Asr, "asr"),
            (Slot::Punct, "punct"),
            (Slot::Speaker, "spk_embed"),
        ]
    }

    fn recommended_manifest() -> Manifest {
        manifest(base_models(), &recommended_pairs(), &minimal_pairs())
    }

    fn full_ready() -> BTreeSet<String> {
        recommended_pairs()
            .iter()
            .map(|(_, id)| (*id).to_string())
            .collect()
    }

    fn origins() -> BTreeMap<String, Origin> {
        BTreeMap::from([("vad".to_string(), Origin::Bundled)])
    }

    // 验收 1/3/24：推荐计划 = 规范槽顺序的 7 行；包内容与可运行分开。
    #[test]
    fn recommended_plan_lists_slots_in_canonical_order() {
        let m = recommended_manifest();
        let plan = build_plan(
            &m,
            &PlanSelection::Profile(PlanName::Recommended),
            Some("A"),
            "aarch64",
            &origins(),
            &full_ready(),
        )
        .expect("推荐计划应解析");

        let slots: Vec<Slot> = plan.rows.iter().map(|r| r.slot).collect();
        assert_eq!(
            slots,
            vec![
                Slot::Vad,
                Slot::Asr,
                Slot::AsrStream,
                Slot::Punct,
                Slot::Speaker,
                Slot::TtsZh,
                Slot::TtsEn,
            ]
        );
        assert_eq!(plan.rows.len(), 7);
        assert_eq!(
            plan.member_ids,
            vec![
                "vad",
                "asr",
                "asr_stream",
                "punct",
                "spk_embed",
                "tts_melo",
                "tts_vctk"
            ]
        );
        assert_eq!(plan.runnable_ids, plan.member_ids);
        assert_eq!(plan.download_bytes, 310);
        assert_eq!(plan.installed_bytes, 352);
        assert!(plan.core_ready);
        assert!(plan.plan_complete);
        assert!(!plan.degraded);
        assert_eq!(plan.rows[0].origin, Origin::Bundled);
        assert_eq!(plan.rows[1].origin, Origin::User);
        assert!(plan.rows[0].core);
        assert!(!plan.rows[2].core);
    }

    // spec §5.1：同一模型填两个槽 → 槽行重复、成员 id 去重、字节只算一次。
    #[test]
    fn same_model_in_two_slots_duplicates_rows_but_dedupes_members() {
        let m = recommended_manifest();
        let custom = BTreeMap::from([
            (Slot::Vad, "vad".to_string()),
            (Slot::Asr, "asr".to_string()),
            (Slot::TtsZh, "tts_melo".to_string()),
            (Slot::TtsEn, "tts_melo".to_string()),
        ]);
        let plan = build_plan(
            &m,
            &PlanSelection::Custom(custom),
            Some("A"),
            "aarch64",
            &BTreeMap::new(),
            &BTreeSet::from(["vad".to_string(), "asr".to_string(), "tts_melo".to_string()]),
        )
        .expect("自定义计划应解析");

        assert_eq!(plan.rows.len(), 4);
        assert_eq!(plan.rows[2].slot, Slot::TtsZh);
        assert_eq!(plan.rows[3].slot, Slot::TtsEn);
        assert_eq!(plan.rows[2].model_id, "tts_melo");
        assert_eq!(plan.rows[3].model_id, "tts_melo");
        assert_eq!(plan.member_ids, vec!["vad", "asr", "tts_melo"]);
        assert_eq!(plan.download_bytes, 150);
        assert_eq!(plan.installed_bytes, 176);
    }

    // 验收 7/10：核心与计划完整性必须分开表达；不可运行的成员不阻塞完整性。
    #[test]
    fn core_ready_and_plan_complete_are_separate() {
        let m = recommended_manifest();
        let mut ready = full_ready();
        ready.remove("asr_stream");
        let plan = build_plan(
            &m,
            &PlanSelection::Profile(PlanName::Recommended),
            Some("A"),
            "aarch64",
            &BTreeMap::new(),
            &ready,
        )
        .expect("推荐计划应解析");
        assert!(plan.core_ready);
        assert!(!plan.plan_complete);
        assert!(plan.degraded);

        let mut ready = full_ready();
        ready.remove("vad");
        let plan = build_plan(
            &m,
            &PlanSelection::Profile(PlanName::Recommended),
            Some("A"),
            "aarch64",
            &BTreeMap::new(),
            &ready,
        )
        .expect("推荐计划应解析");
        assert!(!plan.core_ready);
        assert!(!plan.degraded);

        // 档位 C 不支持 asr_stream：成员仍是 7，可运行只剩 6，且不阻塞完整性。
        let plan = build_plan(
            &m,
            &PlanSelection::Profile(PlanName::Recommended),
            Some("C"),
            "aarch64",
            &BTreeMap::new(),
            &full_ready(),
        )
        .expect("推荐计划应解析");
        assert_eq!(plan.member_ids.len(), 7);
        assert_eq!(plan.runnable_ids.len(), 6);
        assert!(!plan.runnable_ids.iter().any(|id| id == "asr_stream"));
        let row = plan
            .rows
            .iter()
            .find(|r| r.model_id == "asr_stream")
            .expect("asr_stream 应在槽行里");
        assert!(!row.supported);
        assert!(plan.plan_complete);

        // 架构不符同样只影响可运行。
        let mut models = base_models();
        models
            .iter_mut()
            .find(|e| e.id == "asr_stream")
            .expect("夹具应有 asr_stream")
            .requires_arch = Some("x86_64".to_string());
        let m2 = manifest(models, &recommended_pairs(), &minimal_pairs());
        let plan = build_plan(
            &m2,
            &PlanSelection::Profile(PlanName::Recommended),
            Some("A"),
            "aarch64",
            &BTreeMap::new(),
            &full_ready(),
        )
        .expect("推荐计划应解析");
        assert_eq!(plan.runnable_ids.len(), 6);
        assert!(plan.plan_complete);
    }

    // spec §5.1 错误：未知计划/槽/模型、自定义缺核心、槽值不匹配。
    #[test]
    fn plan_errors_are_explicit() {
        let m = recommended_manifest();
        let err = build_plan(
            &manifest(base_models(), &[], &[]).with_profiles(None),
            &PlanSelection::Profile(PlanName::Recommended),
            None,
            "aarch64",
            &BTreeMap::new(),
            &BTreeSet::new(),
        )
        .unwrap_err();
        assert_eq!(err, PlanError::UnknownProfile("recommended".to_string()));

        let custom = |pairs: &[(Slot, &str)]| {
            pairs
                .iter()
                .map(|(slot, id)| (*slot, (*id).to_string()))
                .collect::<BTreeMap<_, _>>()
        };
        let err = build_plan(
            &m,
            &PlanSelection::Custom(custom(&[(Slot::Vad, "vad")])),
            None,
            "aarch64",
            &BTreeMap::new(),
            &BTreeSet::new(),
        )
        .unwrap_err();
        assert_eq!(err, PlanError::CustomMissingCore);

        let err = build_plan(
            &m,
            &PlanSelection::Custom(custom(&[(Slot::Vad, "nope"), (Slot::Asr, "asr")])),
            None,
            "aarch64",
            &BTreeMap::new(),
            &BTreeSet::new(),
        )
        .unwrap_err();
        assert_eq!(err, PlanError::UnknownModel("nope".to_string()));

        let err = build_plan(
            &m,
            &PlanSelection::Custom(custom(&[(Slot::Vad, "punct"), (Slot::Asr, "asr")])),
            None,
            "aarch64",
            &BTreeMap::new(),
            &BTreeSet::new(),
        )
        .unwrap_err();
        assert!(matches!(err, PlanError::InvalidSlotValue { .. }), "{err}");

        let err = build_plan(
            &m,
            &PlanSelection::Custom(custom(&[(Slot::Vad, "driver"), (Slot::Asr, "asr")])),
            None,
            "aarch64",
            &BTreeMap::new(),
            &BTreeSet::new(),
        )
        .unwrap_err();
        assert!(matches!(err, PlanError::InvalidSlotValue { .. }), "{err}");

        // 没有任何 punct 候选 → UnknownSlot。
        let mut no_punct = base_models();
        no_punct.retain(|e| e.purpose != Some(Purpose::Punct));
        let m2 = manifest(no_punct, &recommended_pairs(), &minimal_pairs());
        let err = resolve_slot_preference(&m2, Slot::Punct, None).unwrap_err();
        assert_eq!(err, PlanError::UnknownSlot("punct".to_string()));
    }

    // spec §5.1：槽候选按清单顺序；多候选取偏好，悬空偏好回落并标记 preference_repaired。
    #[test]
    fn slot_candidates_and_preference_repair() {
        let mut models = base_models();
        models.push(entry(
            "asr_stream_alt",
            Purpose::AsrStream,
            false,
            &["A", "B"],
            51,
            56,
        ));
        let m = manifest(models, &recommended_pairs(), &minimal_pairs());

        let candidates: Vec<&str> = slot_candidates(&m, Slot::AsrStream)
            .iter()
            .map(|e| e.id.as_str())
            .collect();
        assert_eq!(candidates, vec!["asr_stream", "asr_stream_alt"]);

        let picked = resolve_slot_preference(&m, Slot::AsrStream, Some("asr_stream_alt"))
            .expect("候选内偏好应命中");
        assert_eq!(picked.model_id, "asr_stream_alt");
        assert!(!picked.preference_repaired);

        let fallback =
            resolve_slot_preference(&m, Slot::AsrStream, Some("gone")).expect("悬空偏好应回落");
        assert_eq!(fallback.model_id, "asr_stream");
        assert!(fallback.preference_repaired);

        let default = resolve_slot_preference(&m, Slot::AsrStream, None).expect("无偏好取第一个");
        assert_eq!(default.model_id, "asr_stream");
        assert!(!default.preference_repaired);
    }

    // 验收 1/2/3：真实清单的推荐 = 7 槽、最小 = 4 槽，下载字节与 spec §1 一致。
    #[test]
    fn real_manifest_recommended_and_minimal_match_spec() {
        let s = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../spec/models-manifest.json"
        ))
        .expect("真实清单应可读");
        let m = Manifest::parse(&s).expect("真实清单应可解析");

        let recommended = build_plan(
            &m,
            &PlanSelection::Profile(PlanName::Recommended),
            Some("A"),
            "aarch64",
            &BTreeMap::new(),
            &BTreeSet::new(),
        )
        .expect("推荐计划应解析");
        assert_eq!(recommended.member_ids.len(), 7);
        assert!(recommended.member_ids.iter().any(|id| id == "asr_stream"));
        assert_eq!(recommended.download_bytes, 709_306_441);
        assert_eq!(recommended.installed_bytes, 709_306_441);
        assert_eq!(recommended.runnable_ids.len(), 7);

        let tier_c = build_plan(
            &m,
            &PlanSelection::Profile(PlanName::Recommended),
            Some("C"),
            "aarch64",
            &BTreeMap::new(),
            &BTreeSet::new(),
        )
        .expect("推荐计划应解析");
        assert_eq!(tier_c.member_ids.len(), 7);
        assert_eq!(tier_c.runnable_ids.len(), 6);
        assert!(!tier_c.runnable_ids.iter().any(|id| id == "asr_stream"));

        let minimal = build_plan(
            &m,
            &PlanSelection::Profile(PlanName::Minimal),
            Some("A"),
            "aarch64",
            &BTreeMap::new(),
            &BTreeSet::new(),
        )
        .expect("最小计划应解析");
        assert_eq!(minimal.member_ids, vec!["vad", "asr", "punct", "spk_embed"]);
        assert_eq!(minimal.download_bytes, 256_645_658);
        assert_eq!(minimal.installed_bytes, 256_645_658);
    }

    impl Manifest {
        fn with_profiles(mut self, profiles: Option<Profiles>) -> Self {
            self.profiles = profiles;
            self
        }
    }
}
