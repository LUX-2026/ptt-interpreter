//! 解析 spec/models-manifest.json 并给出候选下载源顺序。

use crate::error::ModelError;
use serde::de::{self, MapAccess, Visitor};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fmt;

/// 虚拟麦克风驱动条目 id：不是模型文件，计划与下载路径都排除它。
pub(crate) const DRIVER_ID: &str = "driver";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelStatus {
    Verified,
    NeedsFetch,
    NeedsReview,
}

/// 模型用途（清单 v2）：决定槽家族、核心归属与解析收口。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    Vad,
    Asr,
    AsrStream,
    Punct,
    Speaker,
    Tts,
    Driver,
}

impl Purpose {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Vad => "vad",
            Self::Asr => "asr",
            Self::AsrStream => "asr_stream",
            Self::Punct => "punct",
            Self::Speaker => "speaker",
            Self::Tts => "tts",
            Self::Driver => "driver",
        }
    }
}

/// 计划槽。槽是用户能力面；`purpose` 是模型归属，两者按家族对应。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Slot {
    Vad,
    Asr,
    AsrStream,
    Punct,
    Speaker,
    TtsZh,
    TtsEn,
}

impl Slot {
    /// JSON 键 → 槽；未知槽名返回 `None`（校验把它当解析失败）。
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "vad" => Some(Self::Vad),
            "asr" => Some(Self::Asr),
            "asr_stream" => Some(Self::AsrStream),
            "punct" => Some(Self::Punct),
            "speaker" => Some(Self::Speaker),
            "tts_zh" => Some(Self::TtsZh),
            "tts_en" => Some(Self::TtsEn),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Vad => "vad",
            Self::Asr => "asr",
            Self::AsrStream => "asr_stream",
            Self::Punct => "punct",
            Self::Speaker => "speaker",
            Self::TtsZh => "tts_zh",
            Self::TtsEn => "tts_en",
        }
    }

    /// 槽与模型 `purpose` 是否同家族：`tts_zh`/`tts_en` ↔ `tts`，其余一一对应。
    pub fn accepts(self, purpose: Purpose) -> bool {
        matches!(
            (self, purpose),
            (Self::Vad, Purpose::Vad)
                | (Self::Asr, Purpose::Asr)
                | (Self::AsrStream, Purpose::AsrStream)
                | (Self::Punct, Purpose::Punct)
                | (Self::Speaker, Purpose::Speaker)
                | (Self::TtsZh | Self::TtsEn, Purpose::Tts)
        )
    }
}

impl fmt::Display for Slot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 一个计划的槽→模型 id 映射。手写反序列化：未知槽、非字符串值、同名槽重复都算解析失败。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Slots(pub BTreeMap<Slot, String>);

impl Slots {
    pub fn get(&self, slot: Slot) -> Option<&str> {
        self.0.get(&slot).map(String::as_str)
    }

    pub fn iter(&self) -> impl Iterator<Item = (Slot, &str)> {
        self.0.iter().map(|(slot, id)| (*slot, id.as_str()))
    }
}

impl<'de> Deserialize<'de> for Slots {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct SlotsVisitor;

        impl<'de> Visitor<'de> for SlotsVisitor {
            type Value = Slots;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("槽名到模型 id 的对象")
            }

            fn visit_map<A>(self, mut map: A) -> Result<Slots, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut out = BTreeMap::new();
                while let Some((key, id)) = map.next_entry::<String, String>()? {
                    let slot = Slot::from_key(&key)
                        .ok_or_else(|| de::Error::custom(format!("未知槽名: {key}")))?;
                    if out.insert(slot, id).is_some() {
                        return Err(de::Error::custom(format!("槽重复: {key}")));
                    }
                }
                Ok(Slots(out))
            }
        }

        deserializer.deserialize_map(SlotsVisitor)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Profile {
    pub slots: Slots,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Profiles {
    pub recommended: Profile,
    pub minimal: Profile,
}

/// 结构化许可（清单 v2）：署名与门禁的机器真源。
#[derive(Debug, Clone, Deserialize)]
pub struct License {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub copyright: String,
    pub notice: String,
}

/// `license` 字段兼容两种写法：v2 结构化对象，v1 旧自由字符串（旧清单仍可读）。
#[derive(Debug, Clone)]
pub enum LicenseField {
    Structured(License),
    Legacy(String),
}

impl LicenseField {
    pub fn structured(&self) -> Option<&License> {
        match self {
            Self::Structured(license) => Some(license),
            Self::Legacy(_) => None,
        }
    }
}

impl<'de> Deserialize<'de> for LicenseField {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = serde_json::Value::deserialize(deserializer)?;
        match value {
            serde_json::Value::String(text) => Ok(Self::Legacy(text)),
            serde_json::Value::Object(_) => serde_json::from_value(value)
                .map(Self::Structured)
                .map_err(de::Error::custom),
            other => Err(de::Error::custom(format!(
                "license 必须是对象或字符串，实际为 {other}"
            ))),
        }
    }
}

/// 交付方式（C6）：必需模型首启自动备齐；可选模型按需拉取。清单缺省按可选处理（更保守：不替用户多下）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    Required,
    #[default]
    Optional,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DownloadSection {
    #[serde(default)]
    pub mirror_order: Vec<String>,
    #[serde(default)]
    pub timeout_s: Option<u64>,
}

/// 模型能力位（Sokuji `modelManifest.ts` 的 `capabilities` 语义，卡 14）。
///
/// 选型按能力过滤，不看 id 猜：`streaming` 只做草稿位、`offline` 做定稿与记录、
/// `punctuation` 可补标点、`word_times` 结果带词级时间。清单里每个模型都显式登记
/// （不适用的位写 `false`），缺省按全 `false`——比“缺省按能”保守。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
pub struct Capabilities {
    #[serde(default)]
    pub streaming: bool,
    #[serde(default)]
    pub offline: bool,
    #[serde(default)]
    pub punctuation: bool,
    #[serde(default)]
    pub word_times: bool,
    /// 结果里的内置 LID（语种标签）可当逐句语种信号（SenseVoice `language=auto` 的 `lang`，09c）。
    /// 缺省 `false`：**没验证过 LID 的权重不参与方向判定**，宁可回退文字系/`ptt-langid`。
    #[serde(default)]
    pub lid: bool,
}

/// 单项能力（过滤用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capability {
    Streaming,
    Offline,
    Punctuation,
    WordTimes,
}

impl Capabilities {
    pub fn has(self, cap: Capability) -> bool {
        match cap {
            Capability::Streaming => self.streaming,
            Capability::Offline => self.offline,
            Capability::Punctuation => self.punctuation,
            Capability::WordTimes => self.word_times,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct ModelEntry {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub delivery: Delivery,
    /// 模型用途（v2 必填；v1 旧清单缺省）。决定槽家族与核心归属。
    #[serde(default)]
    pub purpose: Option<Purpose>,
    /// 是否为旁听核心（仅 `purpose=vad/asr` 可为 true）。
    #[serde(default)]
    pub core: bool,
    /// TTS 模型能说的语言（`zh`/`en`）；`purpose=tts` 时必填且非空。
    #[serde(default)]
    pub languages: Vec<String>,
    /// TTS 装配引擎（`melo`/`vctk`/`kokoro`）；`purpose=tts` 时必填。
    #[serde(default)]
    pub tts_engine: Option<String>,
    /// 结构化为 v2 对象；v1 旧清单为自由字符串，继续可读。
    #[serde(default)]
    pub license: Option<LicenseField>,
    /// 目录型（压缩包/仓库）模型装好后目录里必须有的标志性文件（相对路径）；缺任何一个都不算装好。
    #[serde(default)]
    pub marker_files: Vec<String>,
    /// 能力位；缺省全 `false`（见 [`Capabilities`]）。
    #[serde(default)]
    pub capabilities: Capabilities,
    #[serde(default)]
    pub tiers: Vec<String>,
    #[serde(default)]
    pub size_bytes: Option<u64>,
    /// 安装后体积（解压/落盘后）；v2 可省略，计划解析回落 `size_bytes`。
    #[serde(default)]
    pub installed_bytes: Option<u64>,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub urls: BTreeMap<String, Option<String>>,
    #[serde(default)]
    pub requires_arch: Option<String>,
    #[serde(default)]
    pub status: Option<ModelStatus>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Manifest {
    pub schema_version: u32,
    pub install_dir: String,
    #[serde(default)]
    pub download: Option<DownloadSection>,
    /// 计划槽映射（v2 必填；v1 旧清单没有）。
    #[serde(default)]
    pub profiles: Option<Profiles>,
    pub models: Vec<ModelEntry>,
}

/// 一个候选下载源。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub mirror: String,
    pub url: String,
}

impl Manifest {
    /// 没有任何模型的清单（清单解析失败时的降级值）。
    pub fn empty() -> Self {
        Self {
            schema_version: 1,
            install_dir: String::new(),
            download: None,
            profiles: None,
            models: Vec::new(),
        }
    }

    pub fn parse(json: &str) -> Result<Self, ModelError> {
        let m: Manifest =
            serde_json::from_str(json).map_err(|e| ModelError::Manifest(e.to_string()))?;
        if !matches!(m.schema_version, 1 | 2) {
            return Err(ModelError::Manifest(format!(
                "不支持的 schema_version {}",
                m.schema_version
            )));
        }
        let mut seen = std::collections::BTreeSet::new();
        for e in &m.models {
            if !seen.insert(e.id.clone()) {
                return Err(ModelError::Manifest(format!("重复的模型 id: {}", e.id)));
            }
        }
        if m.schema_version == 2 {
            m.validate_v2()?;
        }
        Ok(m)
    }

    /// 清单 v2 不变量；任一不满足即解析失败，应用进入“组件读不出来”。
    fn validate_v2(&self) -> Result<(), ModelError> {
        let profiles = self
            .profiles
            .as_ref()
            .ok_or_else(|| manifest_error("schema 2 缺 profiles（需要 recommended 与 minimal）"))?;

        let mut cores: BTreeMap<&'static str, usize> = BTreeMap::new();
        for entry in &self.models {
            if !model_id_ok(&entry.id) {
                return Err(manifest_error(format!(
                    "模型 id 非法（应为 ^[a-z0-9_]+$）: {}",
                    entry.id
                )));
            }
            let purpose = entry
                .purpose
                .ok_or_else(|| manifest_error(format!("模型 {} 缺 purpose", entry.id)))?;
            match purpose {
                Purpose::Vad | Purpose::Asr => {
                    if !entry.core {
                        return Err(manifest_error(format!(
                            "模型 {} purpose={} 必须 core=true",
                            entry.id,
                            purpose.as_str()
                        )));
                    }
                    *cores.entry(purpose.as_str()).or_default() += 1;
                }
                Purpose::Tts => {
                    if entry.core {
                        return Err(manifest_error(format!(
                            "模型 {} core=true 但 purpose=tts 不是 vad/asr",
                            entry.id
                        )));
                    }
                    if entry.languages.is_empty() {
                        return Err(manifest_error(format!(
                            "模型 {} 缺 languages（purpose=tts 需要 zh/en）",
                            entry.id
                        )));
                    }
                    if entry.languages.iter().any(|l| l != "zh" && l != "en") {
                        return Err(manifest_error(format!(
                            "模型 {} 的 languages 只能是 zh/en: {:?}",
                            entry.id, entry.languages
                        )));
                    }
                    match entry.tts_engine.as_deref() {
                        Some("melo" | "vctk" | "kokoro") => {}
                        Some(other) => {
                            return Err(manifest_error(format!(
                                "模型 {} 的 tts_engine 未知: {other}",
                                entry.id
                            )));
                        }
                        None => {
                            return Err(manifest_error(format!(
                                "模型 {} 缺 tts_engine（melo/vctk/kokoro）",
                                entry.id
                            )));
                        }
                    }
                }
                _ => {
                    if entry.core {
                        return Err(manifest_error(format!(
                            "模型 {} core=true 但 purpose={} 不是 vad/asr",
                            entry.id,
                            purpose.as_str()
                        )));
                    }
                }
            }
            validate_license(entry)?;
        }
        for (purpose, count) in cores {
            if count > 1 {
                return Err(manifest_error(format!(
                    "purpose={purpose} 的 core 多于一个（{count}）"
                )));
            }
        }

        validate_profile(self, "recommended", &profiles.recommended)?;
        validate_profile(self, "minimal", &profiles.minimal)?;
        if profiles.recommended.slots.get(Slot::AsrStream).is_none() {
            return Err(manifest_error("recommended 必须包含 asr_stream 槽"));
        }
        validate_transitional(self, profiles)?;
        Ok(())
    }

    pub fn get(&self, id: &str) -> Result<&ModelEntry, ModelError> {
        self.models
            .iter()
            .find(|m| m.id == id)
            .ok_or_else(|| ModelError::UnknownModel(id.to_string()))
    }

    /// 适用于某档位（A/B/C）的模型 id。
    pub fn ids_for_tier(&self, tier: &str) -> Vec<&str> {
        self.models
            .iter()
            .filter(|m| m.tiers.iter().any(|t| t == tier))
            .map(|m| m.id.as_str())
            .collect()
    }

    /// 某档位 + 架构下、指定交付方式的模型 id（清单顺序；`tiers` 为空的对照项不在任何档位里）。
    pub fn ids_for(&self, tier: &str, arch: &str, delivery: Delivery) -> Vec<&str> {
        self.models
            .iter()
            .filter(|m| {
                m.delivery == delivery
                    && m.tiers.iter().any(|t| t == tier)
                    && m.arch_ok(arch)
                    && m.id != DRIVER_ID
            })
            .map(|m| m.id.as_str())
            .collect()
    }

    /// 某档位 + 架构下具备指定能力的模型 id（卡 14：能力矩阵查询；`tiers` 为空的对照项不参与）。
    ///
    /// **未接线（卡 14）**：生产选型仍按固定 id（`asr_stream` / `punct`）与档位装配，未调用本方法；
    /// 能力矩阵目前只用于清单自检与降档断言。接入真实选型点后再删掉本条注记。
    pub fn ids_with(&self, cap: Capability, tier: &str, arch: &str) -> Vec<&str> {
        self.models
            .iter()
            .filter(|m| {
                m.capabilities.has(cap) && m.tiers.iter().any(|t| t == tier) && m.arch_ok(arch)
            })
            .map(|m| m.id.as_str())
            .collect()
    }

    /// 候选源：先按 `download.mirror_order`，再按键名补其余非空源；跳过 null。
    pub fn sources(&self, entry: &ModelEntry) -> Vec<Source> {
        let order = self
            .download
            .as_ref()
            .map(|d| d.mirror_order.clone())
            .unwrap_or_default();
        let mut out: Vec<Source> = Vec::new();
        let mut push = |mirror: &str, url: &Option<String>| {
            if let Some(u) = url {
                if !out.iter().any(|s| s.url == *u) {
                    out.push(Source {
                        mirror: mirror.to_string(),
                        url: u.clone(),
                    });
                }
            }
        };
        for name in &order {
            if let Some(u) = entry.urls.get(name) {
                push(name, u);
            }
        }
        for (name, u) in &entry.urls {
            push(name, u);
        }
        out
    }
}

const SPDX_IDS: &[&str] = &[
    "0BSD",
    "AGPL-3.0-only",
    "AGPL-3.0-or-later",
    "Apache-1.0",
    "Apache-1.1",
    "Apache-2.0",
    "Artistic-1.0",
    "Artistic-2.0",
    "BlueOak-1.0.0",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "BSD-4-Clause",
    "BSD-4-Clause-UC",
    "bzip2-1.0.6",
    "CC-BY-2.5",
    "CC-BY-3.0",
    "CC-BY-4.0",
    "CC-BY-SA-3.0",
    "CC-BY-SA-4.0",
    "CC0-1.0",
    "CDDL-1.0",
    "CDDL-1.1",
    "CDLA-Permissive-2.0",
    "EPL-1.0",
    "EPL-2.0",
    "EUPL-1.1",
    "EUPL-1.2",
    "GFDL-1.3-only",
    "GFDL-1.3-or-later",
    "GPL-2.0-only",
    "GPL-2.0-or-later",
    "GPL-3.0-only",
    "GPL-3.0-or-later",
    "ISC",
    "LGPL-2.0-only",
    "LGPL-2.0-or-later",
    "LGPL-2.1-only",
    "LGPL-2.1-or-later",
    "LGPL-3.0-only",
    "LGPL-3.0-or-later",
    "MIT",
    "MIT-0",
    "MPL-1.1",
    "MPL-2.0",
    "MPL-2.0-no-copyleft-exception",
    "MS-PL",
    "MS-RL",
    "NCSA",
    "OFL-1.1",
    "OpenSSL",
    "PostgreSQL",
    "Python-2.0",
    "Ruby",
    "Unicode-3.0",
    "Unlicense",
    "UPL-1.0",
    "WTFPL",
    "Zlib",
];

fn manifest_error(msg: impl Into<String>) -> ModelError {
    ModelError::Manifest(msg.into())
}

/// 模型 id：`^[a-z0-9_]+$`（清单 v2 规则 6）。
fn model_id_ok(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// `license.id`：常用 SPDX 标识白名单，或 `LicenseRef-*` 自定义许可（规则 14）。
///
/// 白名单覆盖 `deny.toml` / `about.toml` 与当前清单涉及的许可；新增模型许可时在这里补一项。
fn license_id_ok(id: &str) -> bool {
    if let Some(rest) = id.strip_prefix("LicenseRef-") {
        return !rest.is_empty() && !rest.chars().any(char::is_whitespace);
    }
    SPDX_IDS.contains(&id)
}

fn validate_license(entry: &ModelEntry) -> Result<(), ModelError> {
    let Some(field) = &entry.license else {
        return Err(manifest_error(format!(
            "schema 2 的模型 {} 缺 license 对象（id/name/url/copyright/notice）",
            entry.id
        )));
    };
    let Some(license) = field.structured() else {
        return Err(manifest_error(format!(
            "schema 2 的模型 {} 的 license 必须是对象，不能是自由字符串",
            entry.id
        )));
    };
    if license.id.trim().is_empty() {
        return Err(manifest_error(format!(
            "模型 {} 的 license.id 为空",
            entry.id
        )));
    }
    if !license_id_ok(&license.id) {
        return Err(manifest_error(format!(
            "模型 {} 的 license.id 不是 SPDX 标识也不是 LicenseRef-*: {}",
            entry.id, license.id
        )));
    }
    if license.notice.trim().is_empty() {
        return Err(manifest_error(format!(
            "模型 {} 的 license.notice 为空",
            entry.id
        )));
    }
    Ok(())
}

fn validate_profile(manifest: &Manifest, name: &str, profile: &Profile) -> Result<(), ModelError> {
    let mut has_vad = false;
    let mut has_asr = false;
    for (slot, id) in profile.slots.iter() {
        if id == DRIVER_ID {
            return Err(manifest_error(format!(
                "计划 {name} 的槽 {slot} 不得引用 driver"
            )));
        }
        let model =
            manifest.models.iter().find(|m| m.id == id).ok_or_else(|| {
                manifest_error(format!("计划 {name} 的槽 {slot} 引用未知模型 {id}"))
            })?;
        let purpose = model
            .purpose
            .ok_or_else(|| manifest_error(format!("模型 {id} 缺 purpose")))?;
        if !slot.accepts(purpose) {
            return Err(manifest_error(format!(
                "计划 {name} 的槽 {slot} 引用的模型 {id} purpose={} 与槽家族不匹配",
                purpose.as_str()
            )));
        }
        if model.tiers.is_empty() {
            return Err(manifest_error(format!("计划 {name} 的成员 {id} 缺 tiers")));
        }
        if manifest.sources(model).is_empty() {
            return Err(manifest_error(format!(
                "计划 {name} 的成员 {id} 无可下载 URL"
            )));
        }
        match purpose {
            Purpose::Vad => has_vad = true,
            Purpose::Asr => has_asr = true,
            _ => {}
        }
    }
    if !has_vad {
        return Err(manifest_error(format!(
            "计划 {name} 缺 purpose=vad 的核心模型"
        )));
    }
    if !has_asr {
        return Err(manifest_error(format!(
            "计划 {name} 缺 purpose=asr 的核心模型"
        )));
    }
    Ok(())
}

/// 过渡期（删除 `delivery` 前）：`delivery=required`（`driver` 除外）必须全部在 `recommended` 内；
/// `recommended` 只允许额外列出 `purpose=asr_stream` 的成员（当前为 `asr_stream`）。
/// 推荐成员因此在删除 `delivery` 前就已是最终 7 槽，删除该字段时不改计划成员。
fn validate_transitional(manifest: &Manifest, profiles: &Profiles) -> Result<(), ModelError> {
    let required: std::collections::BTreeSet<&str> = manifest
        .models
        .iter()
        .filter(|m| m.id != DRIVER_ID && m.delivery == Delivery::Required)
        .map(|m| m.id.as_str())
        .collect();
    let recommended: std::collections::BTreeSet<&str> = profiles
        .recommended
        .slots
        .iter()
        .map(|(_, id)| id)
        .collect();
    let missing: Vec<_> = required.difference(&recommended).copied().collect();
    if !missing.is_empty() {
        return Err(manifest_error(format!(
            "过渡期不变量失败：delivery=required 成员 {missing:?} 必须在 recommended 内"
        )));
    }
    let purposes: BTreeMap<&str, Purpose> = manifest
        .models
        .iter()
        .filter_map(|m| m.purpose.map(|p| (m.id.as_str(), p)))
        .collect();
    for id in recommended.difference(&required).copied() {
        if purposes.get(id) != Some(&Purpose::AsrStream) {
            return Err(manifest_error(format!(
                "过渡期不变量失败：recommended 额外成员 {id} 必须是 purpose=asr_stream；\
                 其余成员都必须是 delivery=required"
            )));
        }
    }
    Ok(())
}

impl ModelEntry {
    /// 压缩包/仓库目录型模型在安装目录里的目录名：清单名的第一个词（“Qwen3-… (mlx-community)”→“Qwen3-…”）。
    pub fn dir_name(&self) -> &str {
        self.name.split_whitespace().next().unwrap_or(&self.name)
    }

    /// 目录里是否齐全：非空，且 `marker_files` 全部存在（清单没写则只要求非空）。
    pub fn dir_complete(&self, dir: &std::path::Path) -> bool {
        let non_empty = std::fs::read_dir(dir).is_ok_and(|mut d| d.next().is_some());
        non_empty
            && self.marker_files.iter().all(|f| {
                !f.starts_with('/') && !f.split('/').any(|s| s == "..") && dir.join(f).is_file()
            })
    }

    /// 当前机器架构是否满足（`requires_arch`，如 arm64）。
    pub fn arch_ok(&self, arch: &str) -> bool {
        match (&self.requires_arch, arch) {
            (None, _) => true,
            (Some(r), a) => matches!(
                (r.as_str(), a),
                ("arm64", "aarch64" | "arm64") | ("x86_64", "x86_64")
            ),
        }
    }
}

/// HuggingFace 目录型源（仓库根/`tree` 页，而非 `/resolve/` 单文件直链）。
pub fn is_hf_directory(url: &str) -> bool {
    let no_q = url.split(['?', '#']).next().unwrap_or(url);
    let Some(rest) = no_q
        .strip_prefix("https://")
        .or_else(|| no_q.strip_prefix("http://"))
    else {
        return false;
    };
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    (host == "huggingface.co" || host == "hf-mirror.com") && !path.contains("/resolve/")
}

/// URL 路径最后一段（去掉查询串）。
pub fn url_filename(url: &str) -> String {
    let no_q = url.split(['?', '#']).next().unwrap_or(url);
    no_q.rsplit('/').next().unwrap_or("").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    const SAMPLE: &str = r#"{
      "schema_version": 1, "install_dir": "x",
      "download": {"mirror_order": ["modelscope","internal","huggingface","github"], "timeout_s": 5},
      "models": [
        {"id":"a","name":"a.onnx","tiers":["A","B"],"size_bytes":10,"sha256":"ab",
         "urls":{"modelscope":null,"github":"https://g/a.onnx","huggingface":"https://h/a.onnx","hf_mirror":"https://m/a.onnx"},
         "status":"verified"},
        {"id":"b","name":"b","tiers":["C"],"urls":{"github":null},"requires_arch":"arm64","status":"needs_fetch"}
      ]}"#;

    #[test]
    fn parse_and_lookup() {
        let m = Manifest::parse(SAMPLE).unwrap();
        assert_eq!(m.models.len(), 2);
        assert_eq!(m.get("a").unwrap().status, Some(ModelStatus::Verified));
        assert!(matches!(m.get("zzz"), Err(ModelError::UnknownModel(_))));
        assert_eq!(m.ids_for_tier("A"), vec!["a"]);
        assert_eq!(m.ids_for_tier("C"), vec!["b"]);
    }

    #[test]
    fn source_order_follows_mirror_order_then_rest_and_skips_null() {
        let m = Manifest::parse(SAMPLE).unwrap();
        let s = m.sources(m.get("a").unwrap());
        let urls: Vec<_> = s.iter().map(|x| x.url.as_str()).collect();
        assert_eq!(
            urls,
            vec!["https://h/a.onnx", "https://g/a.onnx", "https://m/a.onnx"]
        );
        assert!(m.sources(m.get("b").unwrap()).is_empty());
    }

    #[test]
    fn rejects_bad_schema_version_and_duplicates() {
        // v2 起接受 schema 2（见 v2_accepts_*）；未知版本仍拒绝。
        assert!(Manifest::parse(r#"{"schema_version":3,"install_dir":"x","models":[]}"#).is_err());
        let dup = r#"{"schema_version":1,"install_dir":"x","models":[{"id":"a","name":"a"},{"id":"a","name":"b"}]}"#;
        assert!(matches!(Manifest::parse(dup), Err(ModelError::Manifest(_))));
        assert!(Manifest::parse("not json").is_err());
    }

    #[test]
    fn arch_gate() {
        let m = Manifest::parse(SAMPLE).unwrap();
        let b = m.get("b").unwrap();
        assert!(b.arch_ok("aarch64"));
        assert!(!b.arch_ok("x86_64"));
        assert!(m.get("a").unwrap().arch_ok("x86_64"));
    }

    #[test]
    fn filename_from_url() {
        assert_eq!(url_filename("https://x/y/z.tar.bz2?dl=1"), "z.tar.bz2");
        assert_eq!(url_filename("https://x/y/"), "");
    }

    #[test]
    fn real_manifest_parses() {
        let p = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../spec/models-manifest.json"
        );
        let s = std::fs::read_to_string(p).unwrap();
        let m = Manifest::parse(&s).unwrap();
        assert!(m.get("vad").is_ok());
        assert!(!m.sources(m.get("vad").unwrap()).is_empty());
    }

    #[test]
    fn real_manifest_delivery_classification_matches_c6() {
        let s = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../spec/models-manifest.json"
        ))
        .unwrap();
        let m = Manifest::parse(&s).unwrap();
        // 必需 = vad/asr/punct/spk_embed/tts_melo/tts_vctk（C6 新口径：Kokoro tts_fixed 为可选），三档一致。
        for tier in ["A", "B", "C"] {
            for arch in ["aarch64", "x86_64"] {
                assert_eq!(
                    m.ids_for(tier, arch, Delivery::Required),
                    vec!["vad", "asr", "punct", "spk_embed", "tts_melo", "tts_vctk"],
                    "{tier}/{arch}"
                );
            }
        }
        // 可选按档位/架构过滤：asr_stream 仅 A/B 档；tts_fixed（Kokoro）三档都可选下载。
        for (tier, arch) in [
            ("A", "aarch64"),
            ("A", "x86_64"),
            ("B", "aarch64"),
            ("B", "x86_64"),
        ] {
            assert_eq!(
                m.ids_for(tier, arch, Delivery::Optional),
                vec!["asr_stream", "tts_fixed"],
                "{tier}/{arch}"
            );
        }
        for arch in ["aarch64", "x86_64"] {
            assert_eq!(
                m.ids_for("C", arch, Delivery::Optional),
                vec!["tts_fixed"],
                "C/{arch}"
            );
        }
        // 每个模型都显式写了 delivery（清单缺省会被当成可选，这里防止漏写）。
        let raw: serde_json::Value = serde_json::from_str(&s).unwrap();
        for e in raw["models"].as_array().unwrap() {
            assert!(e.get("delivery").is_some(), "{} 缺 delivery", e["id"]);
        }
    }

    #[test]
    fn capabilities_default_to_false_and_filter_by_capability() {
        let m = Manifest::parse(SAMPLE).unwrap();
        assert_eq!(m.get("a").unwrap().capabilities, Capabilities::default());
        let j = r#"{"schema_version":1,"install_dir":"x","models":[
          {"id":"fast","name":"f","tiers":["A"],"capabilities":{"streaming":true,"punctuation":true}},
          {"id":"slow","name":"s","tiers":["A","C"],"capabilities":{"offline":true,"word_times":true}}
        ]}"#;
        let m = Manifest::parse(j).unwrap();
        assert_eq!(
            m.ids_with(Capability::Streaming, "A", "aarch64"),
            vec!["fast"]
        );
        assert_eq!(
            m.ids_with(Capability::Offline, "A", "aarch64"),
            vec!["slow"]
        );
        assert!(m.ids_with(Capability::Streaming, "C", "aarch64").is_empty());
        assert!(m
            .get("fast")
            .unwrap()
            .capabilities
            .has(Capability::Punctuation));
    }

    #[test]
    fn real_manifest_declares_the_asr_capability_matrix() {
        let s = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../spec/models-manifest.json"
        ))
        .unwrap();
        let m = Manifest::parse(&s).unwrap();
        // 草稿位 = 流式；定稿/记录位 = 离线；标点模型只补标点。
        assert!(m
            .get("asr_stream")
            .unwrap()
            .capabilities
            .has(Capability::Streaming));
        assert!(m.get("asr").unwrap().capabilities.has(Capability::Offline));
        assert!(m
            .get("punct")
            .unwrap()
            .capabilities
            .has(Capability::Punctuation));
        assert!(!m.get("vad").unwrap().capabilities.has(Capability::Offline));
        // 低配降档：C 档没有可用的流式草稿模型，只有定稿/记录。
        assert!(m.ids_with(Capability::Streaming, "C", "aarch64").is_empty());
        assert_eq!(m.ids_with(Capability::Offline, "C", "aarch64"), vec!["asr"]);
        // 每个模型都显式写了 capabilities（缺省会被当成全 false，这里防止漏写）。
        let raw: serde_json::Value = serde_json::from_str(&s).unwrap();
        for e in raw["models"].as_array().unwrap() {
            assert!(
                e.get("capabilities").is_some(),
                "{} 缺 capabilities",
                e["id"]
            );
        }
    }

    #[test]
    fn real_manifest_directory_models_declare_marker_files() {
        let s = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../spec/models-manifest.json"
        ))
        .unwrap();
        let m = Manifest::parse(&s).unwrap();
        for id in ["asr", "asr_stream", "punct", "tts_fixed"] {
            assert!(!m.get(id).unwrap().marker_files.is_empty(), "{id}");
        }
    }

    #[test]
    fn dir_complete_requires_every_marker_file() {
        let j = r#"{"schema_version":1,"install_dir":"x","models":[{"id":"q","name":"Q","marker_files":["a.bin","sub/b.bin"]}]}"#;
        let m = Manifest::parse(j).unwrap();
        let e = m.get("q").unwrap();
        let d = tempfile::tempdir().unwrap();
        assert!(!e.dir_complete(d.path()), "空目录");
        std::fs::write(d.path().join("a.bin"), b"1").unwrap();
        assert!(!e.dir_complete(d.path()), "缺 sub/b.bin");
        std::fs::create_dir(d.path().join("sub")).unwrap();
        std::fs::write(d.path().join("sub/b.bin"), b"1").unwrap();
        assert!(e.dir_complete(d.path()));
    }

    #[test]
    fn delivery_defaults_to_optional_and_dir_name_is_first_word() {
        let m = Manifest::parse(SAMPLE).unwrap();
        assert_eq!(m.get("a").unwrap().delivery, Delivery::Optional);
        let j = r#"{"schema_version":1,"install_dir":"x","models":[{"id":"q","name":"Qwen3-TTS (mlx-community)","delivery":"required"}]}"#;
        let m = Manifest::parse(j).unwrap();
        assert_eq!(m.get("q").unwrap().delivery, Delivery::Required);
        assert_eq!(m.get("q").unwrap().dir_name(), "Qwen3-TTS");
        let bad = r#"{"schema_version":1,"install_dir":"x","models":[{"id":"q","name":"q","delivery":"maybe"}]}"#;
        assert!(Manifest::parse(bad).is_err());
    }

    #[test]
    fn hf_directory_detection() {
        assert!(is_hf_directory("https://huggingface.co/org/model"));
        assert!(is_hf_directory("https://hf-mirror.com/org/model/tree/main"));
        assert!(!is_hf_directory(
            "https://huggingface.co/org/model/resolve/main/a.onnx"
        ));
        assert!(!is_hf_directory("https://github.com/x/y/a.onnx"));
    }

    #[test]
    fn extra_mirrors_are_lexicographic_after_ordered_ones() {
        let j = r#"{"schema_version":1,"install_dir":"x","download":{"mirror_order":["b"]},
          "models":[{"id":"a","name":"a","urls":{"z":"https://z/f","b":"https://b/f","y":"https://y/f","c":"https://c/f"}}]}"#;
        let m = Manifest::parse(j).unwrap();
        let names: Vec<_> = m
            .sources(m.get("a").unwrap())
            .into_iter()
            .map(|s| s.mirror)
            .collect();
        assert_eq!(names, vec!["b", "c", "y", "z"]);
    }

    // ---- 清单 v2：profiles / 结构化 license / 一致性校验 ----
    // 覆盖清单 v2 结构与校验，为推荐包/最小包的解析与打包打底。

    fn test_license(notice: &str) -> Value {
        json!({
            "id": "MIT",
            "name": "MIT License",
            "url": "https://example.test/LICENSE",
            "copyright": "Copyright (c) Test",
            "notice": notice,
        })
    }

    fn test_model(id: &str, purpose: &str, core: bool, delivery: &str) -> Value {
        let mut v = json!({
            "id": id,
            "name": format!("{id}.bin"),
            "purpose": purpose,
            "core": core,
            "delivery": delivery,
            "tiers": ["A"],
            "size_bytes": 1,
            "sha256": "00",
            "urls": {"github": format!("https://example.test/{id}")},
            "license": test_license(&format!("{id} notice")),
        });
        if purpose == "tts" {
            v["languages"] = json!(["zh", "en"]);
            v["tts_engine"] = json!("melo");
        }
        v
    }

    /// 与仓库清单同形的 9 项：6 个 required、asr_stream/tts_fixed/driver 可选。
    fn base_models() -> Vec<Value> {
        let mut models = vec![
            test_model("vad", "vad", true, "required"),
            test_model("asr", "asr", true, "required"),
            test_model("punct", "punct", false, "required"),
            test_model("spk_embed", "speaker", false, "required"),
            test_model("tts_melo", "tts", false, "required"),
            test_model("tts_vctk", "tts", false, "required"),
            test_model("asr_stream", "asr_stream", false, "optional"),
            test_model("tts_fixed", "tts", false, "optional"),
            test_model("driver", "driver", false, "optional"),
        ];
        model_mut(&mut models, "tts_vctk")["languages"] = json!(["en"]);
        model_mut(&mut models, "tts_vctk")["tts_engine"] = json!("vctk");
        model_mut(&mut models, "tts_fixed")["tts_engine"] = json!("kokoro");
        models
    }

    fn test_profiles() -> Value {
        json!({
            "recommended": {"slots": {
                "vad": "vad", "asr": "asr", "asr_stream": "asr_stream",
                "punct": "punct", "speaker": "spk_embed",
                "tts_zh": "tts_melo", "tts_en": "tts_vctk"
            }},
            "minimal": {"slots": {
                "vad": "vad", "asr": "asr", "punct": "punct", "speaker": "spk_embed"
            }},
        })
    }

    fn v2_value(models: Vec<Value>, profiles: Value) -> Value {
        json!({"schema_version": 2, "install_dir": "x", "models": models, "profiles": profiles})
    }

    fn valid_v2() -> Value {
        v2_value(base_models(), test_profiles())
    }

    fn parse_value(v: &Value) -> Result<Manifest, ModelError> {
        Manifest::parse(&v.to_string())
    }

    fn model_mut<'a>(models: &'a mut [Value], id: &str) -> &'a mut Value {
        let index = models
            .iter()
            .position(|m| m["id"] == id)
            .expect("测试夹具应包含目标模型");
        &mut models[index]
    }

    fn slots_mut<'a>(
        profiles: &'a mut Value,
        plan: &str,
    ) -> &'a mut serde_json::Map<String, Value> {
        profiles[plan]["slots"].as_object_mut().unwrap()
    }

    #[test]
    fn v2_accepts_profiles_and_structured_licenses() {
        // schema 2 + profiles + 结构化 license。
        let m = parse_value(&valid_v2()).expect("schema 2 应被接受");
        assert_eq!(m.schema_version, 2);
        let p = m.profiles.as_ref().expect("v2 必须解析出 profiles");
        assert_eq!(p.recommended.slots.get(Slot::Vad), Some("vad"));
        assert_eq!(p.minimal.slots.get(Slot::Speaker), Some("spk_embed"));
        let lic = m
            .get("vad")
            .unwrap()
            .license
            .as_ref()
            .and_then(LicenseField::structured)
            .expect("v2 license 应为结构化对象");
        assert_eq!(lic.id, "MIT");
        assert_eq!(lic.notice, "vad notice");
    }

    #[test]
    fn v2_tts_entries_carry_languages_and_engine() {
        let m = parse_value(&valid_v2()).expect("带 languages/tts_engine 的 v2 应被接受");
        let melo = m.get("tts_melo").unwrap();
        assert_eq!(melo.languages, ["zh", "en"]);
        assert_eq!(melo.tts_engine.as_deref(), Some("melo"));
        let vctk = m.get("tts_vctk").unwrap();
        assert_eq!(vctk.languages, ["en"]);
        assert_eq!(vctk.tts_engine.as_deref(), Some("vctk"));
    }

    #[test]
    fn v2_rejects_tts_without_languages_or_engine() {
        let mut models = base_models();
        let entry = model_mut(&mut models, "tts_melo");
        entry.as_object_mut().unwrap().remove("languages");
        let err = parse_value(&v2_value(models, test_profiles())).unwrap_err();
        assert!(err.to_string().contains("languages"), "{err}");

        let mut models = base_models();
        let entry = model_mut(&mut models, "tts_melo");
        entry.as_object_mut().unwrap().remove("tts_engine");
        let err = parse_value(&v2_value(models, test_profiles())).unwrap_err();
        assert!(err.to_string().contains("tts_engine"), "{err}");
    }

    #[test]
    fn v2_rejects_unknown_tts_language_and_engine() {
        let mut models = base_models();
        model_mut(&mut models, "tts_melo")["languages"] = json!(["fr"]);
        let err = parse_value(&v2_value(models, test_profiles())).unwrap_err();
        assert!(err.to_string().contains("languages"), "{err}");

        let mut models = base_models();
        model_mut(&mut models, "tts_melo")["tts_engine"] = json!("qwen");
        let err = parse_value(&v2_value(models, test_profiles())).unwrap_err();
        assert!(err.to_string().contains("tts_engine"), "{err}");
    }

    #[test]
    fn v2_requires_profiles_and_both_plans() {
        // profiles 必填且两套计划齐全。
        let no_profiles = json!({"schema_version": 2, "install_dir": "x", "models": base_models()});
        assert!(parse_value(&no_profiles)
            .unwrap_err()
            .to_string()
            .contains("profiles"));

        let mut profiles = test_profiles();
        profiles.as_object_mut().unwrap().remove("minimal");
        assert!(parse_value(&v2_value(base_models(), profiles))
            .unwrap_err()
            .to_string()
            .contains("minimal"));
    }

    #[test]
    fn v2_rejects_unknown_duplicate_and_non_string_slots() {
        // 未知槽、非字符串槽值与同名槽重复。
        let mut profiles = test_profiles();
        slots_mut(&mut profiles, "recommended").insert("bogus".into(), json!("vad"));
        let err = parse_value(&v2_value(base_models(), profiles)).unwrap_err();
        assert!(err.to_string().contains("bogus"), "{err}");

        let mut profiles = test_profiles();
        *slots_mut(&mut profiles, "recommended")
            .get_mut("vad")
            .unwrap() = json!(["vad"]);
        assert!(parse_value(&v2_value(base_models(), profiles)).is_err());

        // 重复槽只能是 JSON 里出现两次同名键；serde_json::Value 会折叠，所以直接改序列化文本。
        let dup = valid_v2()
            .to_string()
            .replace(r#""vad":"vad""#, r#""vad":"vad","vad":"vad""#);
        assert!(
            dup.contains(r#""vad":"vad","vad":"vad""#),
            "夹具应注入重复槽"
        );
        let err = Manifest::parse(&dup).unwrap_err();
        assert!(err.to_string().contains("重复"), "{err}");
    }

    #[test]
    fn v2_rejects_dangling_and_driver_slot_refs() {
        // 悬空 id 与引用 driver。
        let mut profiles = test_profiles();
        slots_mut(&mut profiles, "recommended").insert("speaker".into(), json!("nope"));
        let err = parse_value(&v2_value(base_models(), profiles)).unwrap_err();
        assert!(err.to_string().contains("未知模型"), "{err}");

        let mut profiles = test_profiles();
        slots_mut(&mut profiles, "recommended").insert("speaker".into(), json!("driver"));
        let err = parse_value(&v2_value(base_models(), profiles)).unwrap_err();
        assert!(err.to_string().contains("driver"), "{err}");
    }

    #[test]
    fn v2_rejects_plans_without_vad_or_asr_core() {
        // 计划必须各含 vad/asr 核心。
        let mut models = base_models();
        models.retain(|m| m["id"] != "vad");
        let mut profiles = test_profiles();
        slots_mut(&mut profiles, "recommended").remove("vad");
        slots_mut(&mut profiles, "minimal").remove("vad");
        let err = parse_value(&v2_value(models, profiles)).unwrap_err();
        assert!(err.to_string().contains("purpose=vad"), "{err}");

        let mut models = base_models();
        models.retain(|m| m["id"] != "asr");
        let mut profiles = test_profiles();
        slots_mut(&mut profiles, "recommended").remove("asr");
        slots_mut(&mut profiles, "minimal").remove("asr");
        let err = parse_value(&v2_value(models, profiles)).unwrap_err();
        assert!(err.to_string().contains("purpose=asr"), "{err}");
    }

    #[test]
    fn v2_rejects_slot_family_mismatch() {
        // 槽家族不匹配。
        let mut profiles = test_profiles();
        slots_mut(&mut profiles, "recommended").insert("tts_zh".into(), json!("asr"));
        let err = parse_value(&v2_value(base_models(), profiles)).unwrap_err();
        assert!(err.to_string().contains("不匹配"), "{err}");
    }

    #[test]
    fn v2_rejects_core_misuse() {
        // core 归属。
        let mut models = base_models();
        model_mut(&mut models, "tts_melo")["core"] = json!(true);
        let err = parse_value(&v2_value(models, test_profiles())).unwrap_err();
        assert!(err.to_string().contains("core"), "{err}");

        let mut models = base_models();
        model_mut(&mut models, "vad")["core"] = json!(false);
        let err = parse_value(&v2_value(models, test_profiles())).unwrap_err();
        assert!(err.to_string().contains("core"), "{err}");
    }

    #[test]
    fn v2_rejects_bad_and_duplicate_model_ids() {
        // 模型 id 格式与重复。
        let mut models = base_models();
        model_mut(&mut models, "vad")["id"] = json!("Vad-1");
        let err = parse_value(&v2_value(models, test_profiles())).unwrap_err();
        assert!(err.to_string().contains("id"), "{err}");

        let mut models = base_models();
        models.push(test_model("vad", "vad", true, "required"));
        let err = parse_value(&v2_value(models, test_profiles())).unwrap_err();
        assert!(err.to_string().contains("重复"), "{err}");
    }

    #[test]
    fn v2_requires_tiers_and_urls_for_plan_members() {
        // 最小包也要下载推荐成员，成员必须能列 download。
        let mut models = base_models();
        model_mut(&mut models, "punct")["tiers"] = json!([]);
        let err = parse_value(&v2_value(models, test_profiles())).unwrap_err();
        assert!(err.to_string().contains("tiers"), "{err}");

        let mut models = base_models();
        model_mut(&mut models, "punct")["urls"] = json!({"github": null});
        let err = parse_value(&v2_value(models, test_profiles())).unwrap_err();
        assert!(err.to_string().contains("URL"), "{err}");
    }

    #[test]
    fn v2_rejects_missing_or_invalid_structured_license() {
        // license 结构与 notice。
        let mut models = base_models();
        model_mut(&mut models, "punct")["license"]
            .as_object_mut()
            .unwrap()
            .remove("notice");
        let err = parse_value(&v2_value(models, test_profiles())).unwrap_err();
        assert!(err.to_string().contains("notice"), "{err}");

        let mut models = base_models();
        model_mut(&mut models, "punct")["license"]
            .as_object_mut()
            .unwrap()
            .remove("id");
        let err = parse_value(&v2_value(models, test_profiles())).unwrap_err();
        assert!(err.to_string().contains("id"), "{err}");

        let mut models = base_models();
        model_mut(&mut models, "punct")["license"]["id"] = json!("Not-A-License");
        let err = parse_value(&v2_value(models, test_profiles())).unwrap_err();
        assert!(err.to_string().contains("SPDX"), "{err}");

        let mut models = base_models();
        model_mut(&mut models, "punct")["license"]["notice"] = json!("   ");
        let err = parse_value(&v2_value(models, test_profiles())).unwrap_err();
        assert!(err.to_string().contains("notice"), "{err}");

        let mut models = base_models();
        model_mut(&mut models, "punct")["license"] = json!("Apache-2.0");
        let err = parse_value(&v2_value(models, test_profiles())).unwrap_err();
        assert!(err.to_string().contains("对象"), "{err}");

        // 不用 profiles 的 driver 与可下载候选也必须带结构化 license。
        let mut models = base_models();
        models.retain(|m| m["id"] != "driver");
        let mut ok = models.clone();
        ok.push(
            json!({"id": "driver", "name": "BlackHole.pkg", "purpose": "driver",
            "tiers": ["A"], "urls": {"official": "https://example.test/driver.pkg"},
            "license": test_license("driver notice")}),
        );
        assert!(parse_value(&v2_value(ok, test_profiles())).is_ok());

        let mut missing = models.clone();
        missing.push(
            json!({"id": "driver", "name": "BlackHole.pkg", "purpose": "driver",
            "tiers": ["A"], "urls": {"official": "https://example.test/driver.pkg"}}),
        );
        let err = parse_value(&v2_value(missing, test_profiles())).unwrap_err();
        assert!(err.to_string().contains("license"), "{err}");

        let mut legacy = models;
        legacy.push(
            json!({"id": "driver", "name": "BlackHole.pkg", "purpose": "driver",
            "tiers": ["A"], "urls": {"official": "https://example.test/driver.pkg"},
            "license": "GPL-3.0"}),
        );
        let err = parse_value(&v2_value(legacy, test_profiles())).unwrap_err();
        assert!(err.to_string().contains("license"), "{err}");
    }

    #[test]
    fn v2_transitional_recommended_must_cover_required() {
        // 过渡期不变量：required 必须全部在 recommended，且 recommended 不得把 required 降级为可选。
        let mut profiles = test_profiles();
        slots_mut(&mut profiles, "recommended").remove("tts_en");
        let err = parse_value(&v2_value(base_models(), profiles)).unwrap_err();
        assert!(err.to_string().contains("recommended"), "{err}");

        let mut models = base_models();
        model_mut(&mut models, "vad")["delivery"] = json!("optional");
        let err = parse_value(&v2_value(models, test_profiles())).unwrap_err();
        assert!(err.to_string().contains("recommended"), "{err}");
    }

    #[test]
    fn legacy_v1_manifests_still_parse_with_string_licenses() {
        // 02：旧清单必须继续可读。
        let j = r#"{"schema_version":1,"install_dir":"x","models":[
          {"id":"vad","name":"vad.onnx","license":"MIT","delivery":"required","tiers":["A"]}
        ]}"#;
        let m = Manifest::parse(j).expect("schema 1 应继续接受");
        assert!(matches!(
            m.get("vad").unwrap().license,
            Some(LicenseField::Legacy(ref s)) if s == "MIT"
        ));
        // schema 1 不跑 v2 的 profiles/license 校验。
        assert!(Manifest::parse(
            r#"{"schema_version":1,"install_dir":"x","models":[{"id":"a","name":"a","license":"whatever"}]}"#
        )
        .is_ok());
    }

    #[test]
    fn real_manifest_v2_has_profiles_and_complete_licenses() {
        // 真实清单：profiles 与许可完整。
        let s = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../spec/models-manifest.json"
        ))
        .unwrap();
        let m = Manifest::parse(&s).unwrap();
        assert_eq!(m.schema_version, 2);
        let p = m.profiles.as_ref().expect("真实清单应有 profiles");

        let recommended: std::collections::BTreeSet<&str> =
            p.recommended.slots.iter().map(|(_, id)| id).collect();
        assert_eq!(
            recommended,
            std::collections::BTreeSet::from([
                "vad",
                "asr",
                "asr_stream",
                "punct",
                "spk_embed",
                "tts_melo",
                "tts_vctk"
            ])
        );
        let minimal: std::collections::BTreeSet<&str> =
            p.minimal.slots.iter().map(|(_, id)| id).collect();
        assert_eq!(
            minimal,
            std::collections::BTreeSet::from(["vad", "asr", "punct", "spk_embed"])
        );

        // 过渡期：required 全部在 recommended；asr_stream 仍为可选下载，是唯一额外成员。
        let required: std::collections::BTreeSet<&str> = m
            .models
            .iter()
            .filter(|e| e.id != "driver" && e.delivery == Delivery::Required)
            .map(|e| e.id.as_str())
            .collect();
        assert!(required.is_subset(&recommended));
        let extra: std::collections::BTreeSet<&str> =
            recommended.difference(&required).copied().collect();
        assert_eq!(extra, std::collections::BTreeSet::from(["asr_stream"]));
        assert_eq!(m.get("asr_stream").unwrap().delivery, Delivery::Optional);

        for entry in &m.models {
            let license = entry
                .license
                .as_ref()
                .and_then(LicenseField::structured)
                .expect("真实清单每个模型都应有结构化 license");
            for (field, value) in [
                ("id", &license.id),
                ("name", &license.name),
                ("url", &license.url),
                ("copyright", &license.copyright),
                ("notice", &license.notice),
            ] {
                assert!(
                    !value.trim().is_empty(),
                    "{} 的 license.{field} 为空",
                    entry.id
                );
            }
            assert!(
                license_id_ok(&license.id),
                "{} 的 license.id 非法: {}",
                entry.id,
                license.id
            );
            assert!(entry.purpose.is_some(), "{} 缺 purpose", entry.id);
        }
        let driver = m
            .get("driver")
            .unwrap()
            .license
            .as_ref()
            .and_then(LicenseField::structured)
            .unwrap();
        assert!(
            driver.notice.contains("All rights reserved"),
            "{}",
            driver.notice
        );
        assert!(driver.notice.contains("GPL-3.0"), "{}", driver.notice);
    }
}
