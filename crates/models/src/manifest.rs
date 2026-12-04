//! 解析 spec/models-manifest.json 并给出候选下载源顺序。

use crate::error::ModelError;
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelStatus {
    Verified,
    NeedsFetch,
    NeedsReview,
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
            models: Vec::new(),
        }
    }

    pub fn parse(json: &str) -> Result<Self, ModelError> {
        let m: Manifest =
            serde_json::from_str(json).map_err(|e| ModelError::Manifest(e.to_string()))?;
        if m.schema_version != 1 {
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
        Ok(m)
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
                    && m.id != "driver"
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
        assert!(Manifest::parse(r#"{"schema_version":2,"install_dir":"x","models":[]}"#).is_err());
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
}
