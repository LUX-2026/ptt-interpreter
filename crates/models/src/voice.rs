//! 声音槽候选与在用判定（spec §6.7 的声音部分）。
//!
//! 从命令层搬来的唯一判断：`purpose=tts` + 语言匹配 + 本机可运行 +（计划成员或已就绪）才算候选；
//! 偏好/计划槽选中、运行期引擎一致且文件就绪才算「在用」。
//!
//! 纯函数：不读配置、不碰文件系统；槽、偏好、运行期引擎与每行就绪状态由调用方给出。

use std::collections::{BTreeMap, BTreeSet};

use crate::manifest::{Manifest, Purpose, Slot};
use crate::plan::model_supported;

/// 一个模型在声音设置里的决策结果（命令层只做字段投影）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VoiceModelInfo {
    /// 是否在本次计划的成员里。
    pub in_plan: bool,
    /// 清单档位/架构是否允许在本机运行。
    pub runnable: bool,
    /// 清单给的 TTS 引擎；非 TTS 为 `None`。
    pub engine: Option<String>,
    /// 清单声明的语言（`zh`/`en`）。
    pub languages: Vec<String>,
    /// 这个模型能填的声音槽（前端只按它过滤候选）。
    pub voice_slots: Vec<String>,
    /// 运行期真正在这些槽发声（引擎一致且文件就绪）。
    pub in_use_slots: Vec<String>,
}

/// 计算清单里每个模型的声音槽决策。
///
/// `rows` 是 `(模型 id, 是否已就绪)`；就绪只影响候选资格与「在用」判定。
/// `engines` 是运行期实际生效的引擎（`auto` 已由调用方解析）；偏好指向的模型引擎与它
/// 不一致（例如用户切到系统声音）时，该槽不算「在用」。
pub fn voice_model_info(
    rows: &[(&str, bool)],
    m: &Manifest,
    slots: &BTreeMap<Slot, String>,
    preferences: &BTreeMap<Slot, String>,
    engines: &BTreeMap<Slot, String>,
    tier: Option<&str>,
    arch: &str,
) -> BTreeMap<String, VoiceModelInfo> {
    let members: BTreeSet<&str> = slots.values().map(String::as_str).collect();
    // 只有真正就绪的行才算“可用”；随包但文件缺失/损坏不参与候选与在用判定。
    let ready: BTreeSet<&str> = rows
        .iter()
        .filter(|(_, ready)| *ready)
        .map(|(id, _)| *id)
        .collect();
    let mut candidates: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for e in &m.models {
        if e.purpose != Some(Purpose::Tts) || !model_supported(e, tier, arch) {
            continue;
        }
        if !members.contains(e.id.as_str()) && !ready.contains(e.id.as_str()) {
            continue;
        }
        let mut voice_slots = Vec::new();
        if e.languages.iter().any(|l| l == "zh") {
            voice_slots.push(Slot::TtsZh.as_str().to_string());
        }
        if e.languages.iter().any(|l| l == "en") {
            voice_slots.push(Slot::TtsEn.as_str().to_string());
        }
        if !voice_slots.is_empty() {
            candidates.insert(e.id.as_str(), voice_slots);
        }
    }
    let mut in_use: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for slot in [Slot::TtsZh, Slot::TtsEn] {
        let chosen = preferences
            .get(&slot)
            .or_else(|| slots.get(&slot))
            .filter(|id| candidates.contains_key(id.as_str()));
        let Some(id) = chosen else { continue };
        // 运行期引擎与偏好模型不一致（含 system）→ 这个模型并没有在该槽发声。
        let engine_matches = engines.get(&slot).is_some_and(|engine| {
            m.get(id)
                .ok()
                .and_then(|e| e.tts_engine.as_deref())
                .is_some_and(|model_engine| model_engine == engine)
        });
        if !engine_matches || !ready.contains(id.as_str()) {
            continue;
        }
        in_use
            .entry(id.as_str())
            .or_default()
            .push(slot.as_str().to_string());
    }
    let mut out = BTreeMap::new();
    for e in &m.models {
        out.insert(
            e.id.clone(),
            VoiceModelInfo {
                in_plan: members.contains(e.id.as_str()),
                runnable: model_supported(e, tier, arch),
                engine: e.tts_engine.clone(),
                languages: e.languages.clone(),
                voice_slots: candidates.get(e.id.as_str()).cloned().unwrap_or_default(),
                in_use_slots: in_use.get(e.id.as_str()).cloned().unwrap_or_default(),
            },
        );
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    /// 覆盖「计划成员 / 已就绪 / 引擎匹配 / 未知档位」四种输入的最小清单。
    fn manifest() -> Manifest {
        Manifest::parse(
            r#"{
              "schema_version": 1, "install_dir": "x",
              "models": [
                {"id":"tts_melo","name":"vits","purpose":"tts","languages":["zh","en"],"tts_engine":"melo","tiers":["A"],"urls":{}},
                {"id":"tts_vctk","name":"vits","purpose":"tts","languages":["en"],"tts_engine":"vctk","tiers":["A"],"urls":{}},
                {"id":"tts_fixed","name":"kokoro","purpose":"tts","languages":["zh","en"],"tts_engine":"kokoro","tiers":["A"],"urls":{}},
                {"id":"vad","name":"vad","purpose":"vad","tiers":["A"],"urls":{}}
              ]}"#,
        )
        .unwrap()
    }

    fn slots(pairs: &[(Slot, &str)]) -> BTreeMap<Slot, String> {
        pairs
            .iter()
            .map(|(s, id)| (*s, (*id).to_string()))
            .collect()
    }

    fn engines(pairs: &[(Slot, &str)]) -> BTreeMap<Slot, String> {
        pairs
            .iter()
            .map(|(s, id)| (*s, (*id).to_string()))
            .collect()
    }

    fn base_slots() -> BTreeMap<Slot, String> {
        slots(&[(Slot::TtsZh, "tts_melo"), (Slot::TtsEn, "tts_vctk")])
    }

    fn base_engines() -> BTreeMap<Slot, String> {
        engines(&[(Slot::TtsZh, "melo"), (Slot::TtsEn, "vctk")])
    }

    #[test]
    fn plan_members_are_candidates_and_non_tts_rows_carry_no_voice_fields() {
        let m = manifest();
        let info = voice_model_info(
            &[("vad", true)],
            &m,
            &base_slots(),
            &BTreeMap::new(),
            &base_engines(),
            Some("A"),
            "aarch64",
        );
        assert!(info["tts_melo"].in_plan);
        assert_eq!(info["tts_melo"].voice_slots, ["tts_zh", "tts_en"]);
        assert!(info["tts_melo"].in_use_slots.is_empty(), "没就绪不算在用");
        assert_eq!(info["tts_melo"].engine.as_deref(), Some("melo"));
        assert_eq!(info["tts_vctk"].voice_slots, ["tts_en"]);
        // 不在计划、没就绪：不是候选。
        assert!(!info["tts_fixed"].in_plan);
        assert!(info["tts_fixed"].voice_slots.is_empty());
        // 非 TTS 没有引擎/语言/槽。
        assert!(info["vad"].engine.is_none());
        assert!(info["vad"].voice_slots.is_empty());
    }

    #[test]
    fn downloaded_model_becomes_a_candidate_and_preference_selects_in_use() {
        let m = manifest();
        let preferences = slots(&[(Slot::TtsZh, "tts_fixed")]);
        let engines = engines(&[(Slot::TtsZh, "kokoro"), (Slot::TtsEn, "vctk")]);
        let info = voice_model_info(
            &[("tts_fixed", true), ("tts_vctk", true)],
            &m,
            &base_slots(),
            &preferences,
            &engines,
            Some("A"),
            "aarch64",
        );
        assert_eq!(info["tts_fixed"].voice_slots, ["tts_zh", "tts_en"]);
        assert_eq!(info["tts_fixed"].in_use_slots, ["tts_zh"]);
        assert!(info["tts_melo"].in_use_slots.is_empty());
        assert_eq!(info["tts_vctk"].in_use_slots, ["tts_en"]);
    }

    #[test]
    fn missing_plan_tts_slot_has_no_candidate_and_no_in_use() {
        let m = manifest();
        let info = voice_model_info(
            &[("tts_vctk", true)],
            &m,
            &slots(&[(Slot::TtsEn, "tts_vctk")]),
            &BTreeMap::new(),
            &base_engines(),
            Some("A"),
            "aarch64",
        );
        assert!(!info["tts_melo"].in_plan);
        assert!(info["tts_melo"].voice_slots.is_empty());
        assert!(info["tts_melo"].in_use_slots.is_empty());
        assert_eq!(info["tts_vctk"].in_use_slots, ["tts_en"]);
    }

    #[test]
    fn unknown_tier_marks_every_model_unrunnable_without_candidates() {
        let m = manifest();
        let info = voice_model_info(
            &[("vad", true)],
            &m,
            &base_slots(),
            &BTreeMap::new(),
            &base_engines(),
            Some("Z"),
            "aarch64",
        );
        assert!(info.values().all(|v| !v.runnable));
        assert!(info.values().all(|v| v.voice_slots.is_empty()));
        assert!(info.values().all(|v| v.in_use_slots.is_empty()));
    }

    #[test]
    fn system_engine_has_no_in_use_model_but_candidates_remain() {
        let m = manifest();
        let engines = engines(&[(Slot::TtsZh, "system"), (Slot::TtsEn, "vctk")]);
        let info = voice_model_info(
            &[("tts_vctk", true)],
            &m,
            &base_slots(),
            &BTreeMap::new(),
            &engines,
            Some("A"),
            "aarch64",
        );
        // 候选仍在（用户还能换回来），但实际在用是系统声音。
        assert_eq!(info["tts_melo"].voice_slots, ["tts_zh", "tts_en"]);
        assert!(info["tts_melo"].in_use_slots.is_empty());
        assert_eq!(info["tts_vctk"].in_use_slots, ["tts_en"]);
    }

    #[test]
    fn bundled_but_missing_voice_model_is_not_in_use() {
        let m = manifest();
        let info = voice_model_info(
            &[("tts_melo", false)],
            &m,
            &base_slots(),
            &BTreeMap::new(),
            &base_engines(),
            Some("A"),
            "aarch64",
        );
        assert!(info["tts_melo"].in_plan);
        assert!(info["tts_melo"].in_use_slots.is_empty());
    }
}
