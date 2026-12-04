//! sherpa-onnx CAM++ 嵌入提取适配（feature `sherpa`，默认关闭）。
//!
//! T-0027 已在 sherpa-onnx 2.0.0 上编译并真实运行（`tests/sherpa_real.rs`）：嵌入维度 192；`is_ready` 只在零样本时为假（5ms 即真），
//! 因此“最短时长”不能靠它判断，由上层 `DiarConfig::min_embed_secs`（0.8s，已核实）把关。
//! API 对照 sherpa-onnx Rust crate 2.0.0 的 `rust-api-examples/examples/speaker_embedding_extractor.rs`。日志/错误不含音频内容。

use std::path::Path;

use sherpa_onnx::{SpeakerEmbeddingExtractor, SpeakerEmbeddingExtractorConfig};

use crate::config::SAMPLE_RATE;
use crate::error::ExtractError;
use crate::extractor::EmbeddingExtractor;

/// CAM++（3D-Speaker `3dspeaker_speech_campplus_sv_zh-cn_16k-common.onnx`）嵌入提取。
pub struct SherpaCamPlus {
    inner: SpeakerEmbeddingExtractor,
    dim: usize,
}

impl SherpaCamPlus {
    /// `model` 为 onnx 文件路径（由 models 模块定位，本 crate 不依赖 models）。
    pub fn new(model: &Path, num_threads: i32) -> Result<Self, ExtractError> {
        let config = SpeakerEmbeddingExtractorConfig {
            model: Some(model.to_string_lossy().into_owned()),
            num_threads,
            debug: false,
            provider: Some("cpu".into()),
        };
        let inner =
            SpeakerEmbeddingExtractor::create(&config).ok_or(ExtractError::ModelUnavailable)?;
        let dim = usize::try_from(inner.dim()).map_err(|_| ExtractError::ModelUnavailable)?;
        Ok(Self { inner, dim })
    }
}

impl EmbeddingExtractor for SherpaCamPlus {
    fn dim(&self) -> usize {
        self.dim
    }

    fn extract_into(&mut self, pcm_16k: &[f32], out: &mut [f32]) -> Result<(), ExtractError> {
        let stream = self
            .inner
            .create_stream()
            .ok_or(ExtractError::Failed("创建流失败"))?;
        stream.accept_waveform(SAMPLE_RATE as i32, pcm_16k);
        stream.input_finished();
        if !self.inner.is_ready(&stream) {
            return Err(ExtractError::TooShort);
        }
        let v = self
            .inner
            .compute(&stream)
            .ok_or(ExtractError::Failed("compute 失败"))?;
        if v.len() != out.len() {
            return Err(ExtractError::Failed("嵌入维度与缓冲不符"));
        }
        out.copy_from_slice(&v);
        Ok(())
    }
}
