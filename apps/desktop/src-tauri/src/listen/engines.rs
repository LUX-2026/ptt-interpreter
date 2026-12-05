//! 真实后端工厂（sherpa-onnx：Silero VAD + SenseVoice 定稿 + CAM++ 嵌入）。
//!
//! 模型根由组合根构造并注入（[`ptt_models::roots::ModelRoots`]）：vad/asr 工厂只读 `roots.bundled_read_root()`，
//! 草稿/说话人仍走 `roots.resolve()`；不在本模块重新解析数据目录或开发缓存。
//!
//! feature `sherpa` 才链接 sherpa-onnx 静态库；关闭时工厂返回“模型不可用”。
//! 启用步骤见 docs/pitfalls.md「W2 旁听 actor」。**真机/真模型未验证**。

use std::path::PathBuf;

use ptt_asr::AsrError;
use ptt_audio::{VadEngine, VadError};
use ptt_models::roots::ModelRoots;

#[cfg(feature = "sherpa")]
use super::ports::AsrRole;
use super::ports::{AsrFactory, ListenAsr, VadFactory};

/// 清单里现装 `asr` 的目录名：多版本解压目录共存时，模型定位以它为准（字典序不可靠，换到名字更早的
/// 权重后会选错，见 `spec/models-manifest.json` 的 `asr`）。评测/示例也用它，避免退回纯字典序 `locate`。
pub fn asr_dir_name() -> Option<String> {
    ptt_models::manifest::Manifest::parse(crate::ipc_models::MANIFEST_JSON)
        .ok()
        .and_then(|m| {
            m.models
                .iter()
                .find(|e| e.id == "asr")
                .map(|e| e.name.clone())
        })
}

/// 未启用 sherpa 特性时的占位：恒“模型不可用”。
pub struct UnavailableEngines;

impl AsrFactory for UnavailableEngines {
    fn create(&self) -> Result<Box<dyn ListenAsr>, AsrError> {
        Err(AsrError::ModelUnavailable(
            "未启用 sherpa 特性（--features sherpa）".into(),
        ))
    }
}

impl VadFactory for UnavailableEngines {
    fn create(&self) -> Result<Box<dyn VadEngine + Send>, VadError> {
        Err(VadError::Engine(
            "未启用 sherpa 特性（--features sherpa）".into(),
        ))
    }
}

#[cfg(feature = "sherpa")]
mod real {
    use super::*;
    use crate::listen::ports::AsrAdapter;
    use ptt_asr::{SherpaModelPaths, SherpaSenseVoice, SherpaVad};
    use ptt_models::manifest::Manifest;

    /// SenseVoice 定稿识别工厂。`tune` 有值时每次创建按当时的调参取推理线程数（A 档 4，其余 2），否则用 `threads`。
    pub struct SherpaAsrFactory {
        pub root: PathBuf,
        pub threads: i32,
        pub tune: Option<std::sync::Arc<crate::listen::draft::RuntimeTune>>,
    }

    impl SherpaAsrFactory {
        /// 角色 → （线程数, 固定语种）（spec/audio-pipeline/01 §2b/§2c）。没绑调参：用 `threads`、auto。
        fn plan(&self, role: AsrRole) -> (i32, Option<&'static str>) {
            let Some(t) = self.tune.as_ref().map(|t| t.get()) else {
                return (self.threads, None);
            };
            match role {
                AsrRole::Listen => (t.asr_threads, t.listen_lang),
                AsrRole::Speak => (t.speak_asr_threads, t.speak_lang),
                AsrRole::Shared => (t.asr_threads, None),
            }
        }

        /// 创建期配置（`listen.use_itn` / `listen.punctuation`）；未绑调参取契约默认（都开）。
        fn opts(&self) -> (bool, bool) {
            self.tune
                .as_ref()
                .map(|t| {
                    let t = t.get();
                    (t.use_itn, t.punctuation)
                })
                .unwrap_or((true, true))
        }
    }

    /// 现装 SenseVoice 权重的内置 LID 是否可用（`spec/models-manifest.json` 的 `capabilities.lid`，09c）。
    /// 按安装目录名对清单条目；对不上（旧目录/自定义模型/清单解析失败）→ `false`：宁可回退文字判定，
    /// 也不把不可信的常数标签（如已停用的 2025-09-09 粤语微调恒报 `<|yue|>`）当逐句语种。证据见
    /// 见 git 历史。
    fn lid_available(paths: &SherpaModelPaths) -> bool {
        paths
            .sense_voice_model
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .is_some_and(|dir| lid_of_dir(crate::ipc_models::MANIFEST_JSON, dir))
    }

    /// 清单里现装 `asr` 的目录名：多版本解压目录共存时，模型定位以它为准（字典序不可靠，换到名字更早的
    /// 权重后会选错，见 `spec/models-manifest.json` 的 `asr`）。
    fn asr_dir_name() -> Option<String> {
        super::asr_dir_name()
    }

    /// 清单里这个目录名的模型是否声明了可用 LID（纯函数，便于测试）。
    pub(super) fn lid_of_dir(json: &str, dir: &str) -> bool {
        Manifest::parse(json)
            .ok()
            .and_then(|m| {
                m.models
                    .iter()
                    .find(|e| e.name == dir)
                    .map(|e| e.capabilities.lid)
            })
            .unwrap_or(false)
    }

    impl AsrFactory for SherpaAsrFactory {
        fn create(&self) -> Result<Box<dyn ListenAsr>, AsrError> {
            self.create_for(AsrRole::Listen)
        }

        fn create_for(&self, role: AsrRole) -> Result<Box<dyn ListenAsr>, AsrError> {
            let paths = SherpaModelPaths::locate_preferring(&self.root, asr_dir_name().as_deref())?;
            if !paths.optional_missing.is_empty() {
                // 可选模型（流式草稿/标点）没装不影响旁听（V2-01）：只记 info。
                tracing::info!(target: "ptt::app", count = paths.optional_missing.len(), "optional asr models not installed");
            }
            let (threads, lang) = self.plan(role);
            let (use_itn, punctuation) = self.opts();
            let lid = lid_available(&paths);
            let eng = SherpaSenseVoice::new_with_opts(&paths, threads, lang, use_itn, lid)?;
            // 定稿标点：模型没装/加载失败 → 静默降级原文（不影响旁听与定稿）。
            let punct: Option<Box<dyn ptt_asr::Punctuator + Send>> = if punctuation {
                match ptt_asr::SherpaPunctuator::new(&paths, 1) {
                    Ok(p) => Some(Box::new(p)),
                    Err(e) => {
                        tracing::info!(target: "ptt::app", err = %e, "punctuation model unavailable; using raw asr text");
                        None
                    }
                }
            } else {
                None
            };
            Ok(Box::new(crate::listen::ports::PunctuatedAsr::new(
                Box::new(AsrAdapter(eng)),
                punct,
            )))
        }

        fn wanted_lang(&self, role: AsrRole) -> Option<&'static str> {
            self.plan(role).1
        }

        fn wanted_sig(&self, _role: AsrRole) -> u64 {
            let (use_itn, punctuation) = self.opts();
            u64::from(u8::from(use_itn)) | (u64::from(u8::from(punctuation)) << 1)
        }
    }

    /// 草稿（流式 zipformer）工厂：1 个推理线程（不与定稿抢核），模型没装 → `ModelUnavailable`（调用方静默无草稿）。
    pub struct SherpaDraftFactory {
        pub root: PathBuf,
        pub tune: std::sync::Arc<crate::listen::draft::RuntimeTune>,
    }

    impl crate::listen::ports::DraftFactory for SherpaDraftFactory {
        fn enabled(&self) -> bool {
            self.tune.get().draft_enabled
        }
        fn create(&self) -> Result<Box<dyn ptt_asr::StreamingAsr + Send>, AsrError> {
            let paths = SherpaModelPaths::locate_preferring(&self.root, asr_dir_name().as_deref())?;
            Ok(Box::new(ptt_asr::SherpaStreaming::new(&paths, 1)?))
        }
    }

    /// `SherpaVad`（固有方法）→ `VadEngine`（孤儿规则要求本地包装类型）。
    struct SileroVad(SherpaVad);

    impl VadEngine for SileroVad {
        fn frame_len(&self) -> usize {
            self.0.frame_len()
        }
        fn probability(&mut self, frame: &[f32]) -> Result<f32, VadError> {
            self.0
                .probability(frame)
                .map_err(|_| VadError::Engine("silero".into()))
        }
        fn reset(&mut self) {
            self.0.reset();
        }
    }

    pub struct SherpaVadFactory {
        pub root: PathBuf,
        /// sherpa 一侧的触发阈值取宽松值，平滑与滞回交给 `SmoothedVad`（见 SherpaVad 文档）。
        pub threshold: f32,
    }

    impl VadFactory for SherpaVadFactory {
        fn create(&self) -> Result<Box<dyn VadEngine + Send>, VadError> {
            let paths = SherpaModelPaths::locate_preferring(&self.root, asr_dir_name().as_deref())
                .map_err(|_| VadError::Engine("模型缺失".into()))?;
            let v = SherpaVad::new(&paths, self.threshold)
                .map_err(|_| VadError::Engine("silero 创建失败".into()))?;
            Ok(Box::new(SileroVad(v)))
        }
    }
}

#[cfg(feature = "sherpa")]
pub use real::{SherpaAsrFactory, SherpaDraftFactory, SherpaVadFactory};

/// 默认引擎工厂：启用 sherpa 特性用真实后端，否则占位。
pub fn default_factories(
    roots: &ModelRoots,
) -> (
    std::sync::Arc<dyn AsrFactory>,
    std::sync::Arc<dyn VadFactory>,
) {
    default_factories_tuned(roots, None)
}

/// 草稿（流式）工厂：未启用 sherpa 特性时 `None`。
pub fn draft_factory(
    roots: &ModelRoots,
    tune: &std::sync::Arc<super::draft::RuntimeTune>,
) -> Option<std::sync::Arc<dyn super::ports::DraftFactory>> {
    #[cfg(feature = "sherpa")]
    {
        Some(std::sync::Arc::new(SherpaDraftFactory {
            root: roots.resolve().to_path_buf(),
            tune: std::sync::Arc::clone(tune),
        }))
    }
    #[cfg(not(feature = "sherpa"))]
    {
        let _ = (roots, tune);
        None
    }
}

/// 同 [`default_factories`]，识别线程数随运行时调参（A 档 4，其余 2；spec/audio-pipeline/01 §2b）。
pub fn default_factories_tuned(
    roots: &ModelRoots,
    tune: Option<std::sync::Arc<super::draft::RuntimeTune>>,
) -> (
    std::sync::Arc<dyn AsrFactory>,
    std::sync::Arc<dyn VadFactory>,
) {
    #[cfg(feature = "sherpa")]
    {
        let root = roots.bundled_read_root().to_path_buf();
        (
            std::sync::Arc::new(SherpaAsrFactory {
                root: root.clone(),
                threads: 2,
                tune,
            }),
            std::sync::Arc::new(SherpaVadFactory {
                root,
                threshold: 0.5,
            }),
        )
    }
    #[cfg(not(feature = "sherpa"))]
    {
        let _ = (roots, tune);
        (
            std::sync::Arc::new(UnavailableEngines),
            std::sync::Arc::new(UnavailableEngines),
        )
    }
}

/// CAM++ 嵌入提取器（说话人区分）；模型缺失/未启用 sherpa 返回 `None`（Diarizer 自动降级为“仅对方”）。
pub fn embedding_extractor(roots: &ModelRoots) -> Option<Box<dyn ptt_diar::EmbeddingExtractor>> {
    #[cfg(feature = "sherpa")]
    {
        let root = roots.resolve();
        let model = std::fs::read_dir(root)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .find(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.contains("campplus") && n.ends_with(".onnx"))
            })?;
        ptt_diar::SherpaCamPlus::new(&model, 1)
            .ok()
            .map(|e| Box::new(e) as Box<dyn ptt_diar::EmbeddingExtractor>)
    }
    #[cfg(not(feature = "sherpa"))]
    {
        let _ = roots;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_roots() -> ModelRoots {
        ModelRoots::new(std::env::temp_dir().join("ptt-engines-test-models"))
    }

    #[cfg(not(feature = "sherpa"))]
    #[test]
    fn without_sherpa_factories_report_model_unavailable() {
        let roots = test_roots();
        let (asr, vad) = default_factories(&roots);
        assert!(matches!(asr.create(), Err(AsrError::ModelUnavailable(_))));
        assert!(vad.create().is_err());
        assert!(embedding_extractor(&roots).is_none());
    }

    /// V2-01 回归（真实工厂用的 `SherpaModelPaths::locate`）：轻量包只装了必需集（VAD+SenseVoice，没有 asr_stream/punct）时，
    /// 必须越过“缺模型文件”闸门。真模型下旁听 ready 见 README.md「已知限制」（未验证）。
    #[cfg(feature = "sherpa")]
    #[test]
    fn light_package_without_stream_model_passes_the_missing_files_gate() {
        let root = std::env::temp_dir().join(format!("ptt-listen-light-{}", std::process::id()));
        // 允许丢弃：临时文件/目录清理，失败不影响断言
        let _ = std::fs::remove_dir_all(&root);
        for f in [
            "silero_vad.onnx",
            "sherpa-onnx-sense-voice-x-2025/model.int8.onnx",
            "sherpa-onnx-sense-voice-x-2025/tokens.txt",
        ] {
            let p = root.join(f);
            // 允许丢弃：测试夹具准备，失败会在后续断言中暴露
            let _ = std::fs::create_dir_all(p.parent().unwrap());
            // 允许丢弃：测试夹具准备，失败会在后续断言中暴露
            let _ = std::fs::write(p, b"x");
        }
        // 两个工厂 `create` 的第一步都是这个 `locate`（占位文件交给 sherpa 创建引擎可能直接崩，所以只测闸门）。
        let located = ptt_asr::SherpaModelPaths::locate(&root);
        // 允许丢弃：临时文件/目录清理，失败不影响断言
        let _ = std::fs::remove_dir_all(&root);
        let p = located.expect("必需集齐全，不应被挡");
        assert!(p.stream.is_none() && p.optional_missing.contains(&"asr_stream"));
    }

    /// 09c：模型的内置 LID 是否可当语种信号，只看清单里该目录名的 `capabilities.lid`（缺省/对不上 = 不可用）。
    #[cfg(feature = "sherpa")]
    #[test]
    fn lid_capability_comes_from_the_manifest_entry_of_the_installed_dir() {
        let json = r#"{"schema_version":1,"install_dir":"m","models":[
            {"id":"asr","name":"sv-good","capabilities":{"offline":true,"lid":true}},
            {"id":"asr_old","name":"sv-broken","capabilities":{"offline":true}},
            {"id":"vad","name":"silero","capabilities":{}}
        ]}"#;
        assert!(super::real::lid_of_dir(json, "sv-good"));
        assert!(
            !super::real::lid_of_dir(json, "sv-broken"),
            "没声明 = 不可用"
        );
        assert!(!super::real::lid_of_dir(json, "not-listed"));
        assert!(!super::real::lid_of_dir("not json", "sv-good"));
        // 现装清单：2024-07-17 标准多语种权重 LID 可用；旧 2025-09-09 粤语微调（恒报 yue）不在清单里 → 不可用。
        assert!(super::real::lid_of_dir(
            crate::ipc_models::MANIFEST_JSON,
            "sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17"
        ));
        assert!(!super::real::lid_of_dir(
            crate::ipc_models::MANIFEST_JSON,
            "sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2025-09-09"
        ));
    }

    /// 工厂只从注入根取目录；`dev_override` 置位时不再看用户根（解析唯一性在 `ptt_models::roots` 单测）。
    #[test]
    fn factories_read_the_injected_root() {
        let roots = test_roots();
        let (_, vad) = default_factories(&roots);
        // 没有模型文件时必须报“不可用”，不能悄悄换到别的目录。
        assert!(vad.create().is_err());
        assert!(embedding_extractor(&roots).is_none());
    }
}
