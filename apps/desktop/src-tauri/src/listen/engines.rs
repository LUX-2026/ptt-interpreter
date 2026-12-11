//! 真实后端工厂（sherpa-onnx：Silero VAD + SenseVoice 定稿 + CAM++ 嵌入）。
//!
//! 模型根由组合根构造并注入（[`ptt_models::roots::ModelRoots`]）：四个成员各自按
//! `roots.resolve_member(manifest, id)` + 清单 `artifact.name` 取精确路径；推荐包成员来自 `Resources/models`，
//! 其余（含 `dev_override`）来自用户/覆盖根。不在本模块重新解析数据目录或扫描目录猜版本。

use std::path::PathBuf;

use ptt_asr::AsrError;
use ptt_audio::{VadEngine, VadError};
use ptt_models::manifest::Manifest;
use ptt_models::roots::ModelRoots;

#[cfg(feature = "sherpa")]
use super::ports::AsrRole;
use super::ports::{AsrFactory, ListenAsr, VadFactory};

/// 四个成员按各自读取根 + 清单 `artifact.name` 取精确路径并校验：vad/asr 缺失即错误，
/// asr_stream/punct 缺失只记在 `optional_missing`。不做目录前缀扫描。
pub fn sherpa_paths(roots: &ModelRoots) -> Result<ptt_asr::SherpaModelPaths, AsrError> {
    let m = Manifest::parse(crate::ipc_models::MANIFEST_JSON)
        .map_err(|e| AsrError::ModelUnavailable(format!("清单解析失败: {e}")))?;
    let member = |id: &str| crate::composition::model_roots::member_path_in(roots, &m, id);
    let vad = member("vad").ok_or_else(|| AsrError::ModelUnavailable("清单缺少 vad".into()))?;
    let asr = member("asr").ok_or_else(|| AsrError::ModelUnavailable("清单缺少 asr".into()))?;
    let asr_stream = member("asr_stream");
    let punct = member("punct");
    ptt_asr::SherpaModelPaths::from_dirs(ptt_asr::SherpaModelDirs {
        vad: &vad,
        asr: &asr,
        asr_stream: asr_stream.as_deref(),
        punct: punct.as_deref(),
    })
}

/// CAM++ 说话人嵌入文件：按 `spk_embed` 的 artifact 名取，不扫目录找 `campplus`。
pub fn speaker_model(roots: &ModelRoots) -> Option<PathBuf> {
    let p = crate::composition::model_roots::member_path(roots, "spk_embed")?;
    p.is_file().then_some(p)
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

    /// SenseVoice 定稿识别工厂。`tune` 有值时每次创建按当时的调参取推理线程数（A 档 4，其余 2），否则用 `threads`。
    pub struct SherpaAsrFactory {
        pub roots: ModelRoots,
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
            let paths = sherpa_paths(&self.roots)?;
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
        pub roots: ModelRoots,
        pub tune: std::sync::Arc<crate::listen::draft::RuntimeTune>,
    }

    impl crate::listen::ports::DraftFactory for SherpaDraftFactory {
        fn enabled(&self) -> bool {
            self.tune.get().draft_enabled
        }
        fn create(&self) -> Result<Box<dyn ptt_asr::StreamingAsr + Send>, AsrError> {
            let paths = sherpa_paths(&self.roots)?;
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
        pub roots: ModelRoots,
        /// sherpa 一侧的触发阈值取宽松值，平滑与滞回交给 `SmoothedVad`（见 SherpaVad 文档）。
        pub threshold: f32,
    }

    impl VadFactory for SherpaVadFactory {
        fn create(&self) -> Result<Box<dyn VadEngine + Send>, VadError> {
            let paths =
                sherpa_paths(&self.roots).map_err(|_| VadError::Engine("模型缺失".into()))?;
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
            roots: roots.clone(),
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
        (
            std::sync::Arc::new(SherpaAsrFactory {
                roots: roots.clone(),
                threads: 2,
                tune,
            }),
            std::sync::Arc::new(SherpaVadFactory {
                roots: roots.clone(),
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
        let model = speaker_model(roots)?;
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

    fn recommended_roots(user: &std::path::Path, res: &std::path::Path) -> ModelRoots {
        use ptt_models::roots::{BUNDLE_SUBDIR, PACK_MARKER};
        std::fs::create_dir_all(res.join(BUNDLE_SUBDIR)).expect("bundle dir");
        std::fs::write(
            res.join(PACK_MARKER),
            r#"{ "pack": "recommended", "schema_version": 2 }"#,
        )
        .expect("marker");
        ModelRoots::with_resource_dir(user, Some(res))
    }

    const ASR_DIR: &str = "sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17";
    const STREAM_DIR: &str =
        "sherpa-onnx-x-asr-480ms-streaming-zipformer-transducer-zh-en-punct-int8-2026-06-05";
    const PUNCT_DIR: &str = "sherpa-onnx-punct-ct-transformer-zh-en-vocab272727-2024-04-12-int8";

    fn write_members(root: &std::path::Path) {
        for f in [
            "silero_vad.onnx".to_string(),
            format!("{ASR_DIR}/model.int8.onnx"),
            format!("{ASR_DIR}/tokens.txt"),
            format!("{STREAM_DIR}/encoder.int8.onnx"),
            format!("{STREAM_DIR}/decoder.onnx"),
            format!("{STREAM_DIR}/joiner.int8.onnx"),
            format!("{STREAM_DIR}/tokens.txt"),
            format!("{STREAM_DIR}/bpe.model"),
            format!("{PUNCT_DIR}/model.int8.onnx"),
            format!("{PUNCT_DIR}/tokens.json"),
        ] {
            let p = root.join(f);
            std::fs::create_dir_all(p.parent().expect("parent")).expect("dir");
            std::fs::write(p, b"x").expect("file");
        }
    }

    /// 05：四个成员各自按 `resolve_member(id)` + `artifact.name` 取路径；推荐包读 Resources。
    #[test]
    fn sherpa_paths_read_each_recommended_member_from_resources() {
        let user = tempfile::tempdir().expect("user");
        let res = tempfile::tempdir().expect("res");
        let roots = recommended_roots(user.path(), res.path());
        let bundled = res.path().join("models");
        write_members(&bundled);
        let paths = sherpa_paths(&roots).expect("members complete");
        assert_eq!(paths.vad_model, bundled.join("silero_vad.onnx"));
        assert_eq!(
            paths.sense_voice_model,
            bundled.join(ASR_DIR).join("model.int8.onnx")
        );
        let stream = paths.stream.expect("stream complete");
        let punct = paths.punct_model.expect("punct complete");
        for p in [
            &paths.vad_model,
            &paths.sense_voice_model,
            &stream.encoder,
            &punct,
        ] {
            assert!(p.starts_with(&bundled), "{} 应来自 Resources", p.display());
            assert!(!p.starts_with(user.path()));
        }

        // 可选成员缺 marker（model.int8.onnx 或 tokens.json）：只记 optional_missing，不影响必需集。
        std::fs::remove_file(bundled.join(PUNCT_DIR).join("tokens.json")).expect("remove");
        let paths = sherpa_paths(&roots).expect("punct 是可选成员");
        assert!(paths.punct_model.is_none());
        assert!(paths.optional_missing.contains(&"punct"));
        std::fs::write(bundled.join(PUNCT_DIR).join("tokens.json"), b"x").expect("restore");
        std::fs::remove_file(bundled.join(PUNCT_DIR).join("model.int8.onnx")).expect("remove");
        let paths = sherpa_paths(&roots).expect("punct 是可选成员");
        assert!(paths.punct_model.is_none());
        // 必需成员缺 marker：报错，不回退、不扫描。
        std::fs::remove_file(bundled.join("silero_vad.onnx")).expect("remove");
        assert!(sherpa_paths(&roots).is_err());
    }

    /// 最小包：同样的成员解析仍落在 user 根，不读 Resources。
    #[test]
    fn sherpa_paths_stay_in_user_root_for_minimal_pack() {
        let user = tempfile::tempdir().expect("user");
        write_members(user.path());
        let paths = sherpa_paths(&ModelRoots::new(user.path())).expect("members complete");
        assert!(paths.vad_model.starts_with(user.path()));
        assert!(paths.sense_voice_model.starts_with(user.path()));
        assert!(paths
            .stream
            .is_some_and(|s| s.encoder.starts_with(user.path())));
        assert!(paths
            .punct_model
            .is_some_and(|p| p.starts_with(user.path())));
    }

    /// 05：说话人按 `spk_embed` 的 artifact 名取文件，不再扫目录找 `campplus`。
    #[test]
    fn speaker_model_reads_the_manifest_artifact_in_resources() {
        let user = tempfile::tempdir().expect("user");
        let res = tempfile::tempdir().expect("res");
        let roots = recommended_roots(user.path(), res.path());
        let bundled = res.path().join("models");
        let expected = bundled.join("3dspeaker_speech_campplus_sv_zh_en_16k-common_advanced.onnx");
        std::fs::write(&expected, b"x").expect("bundled speaker");
        // 诱饵：用户根里也有一个 campplus 文件，不得被选中。
        std::fs::write(user.path().join("decoy-campplus.onnx"), b"x").expect("decoy");
        assert_eq!(speaker_model(&roots), Some(expected));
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

    /// V2-01 回归（真实工厂用的 `from_dirs`）：轻量包只装了必需集（VAD+SenseVoice，没有 asr_stream/punct）时，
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
        // 两个工厂 `create` 的第一步都是这个精确成员校验（占位文件交给 sherpa 创建引擎可能直接崩，所以只测闸门）。
        let vad = root.join("silero_vad.onnx");
        let asr = root.join("sherpa-onnx-sense-voice-x-2025");
        let located = ptt_asr::SherpaModelPaths::from_dirs(ptt_asr::SherpaModelDirs {
            vad: &vad,
            asr: &asr,
            asr_stream: None,
            punct: None,
        });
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
