//! 嵌入提取抽象。真实实现依赖 sherpa-onnx（`cfg(feature = "sherpa")`，默认关，见 `sherpa.rs`），
//! 聚类逻辑只依赖本 trait，测试用 `MockExtractor`。

use std::collections::VecDeque;

use crate::error::ExtractError;

/// 说话人嵌入提取器。输入 16kHz 单声道 f32 PCM（[-1,1]），输出固定维度嵌入。
/// 用 `extract_into` 写入调用方缓冲，避免每段一次堆分配。
pub trait EmbeddingExtractor: Send {
    /// 嵌入维度（CAM++ 3D-Speaker 为 192，真机核实；mock 自定）。
    fn dim(&self) -> usize;
    /// 提取一段语音的嵌入到 `out`（`out.len() == self.dim()`）。
    fn extract_into(&mut self, pcm_16k: &[f32], out: &mut [f32]) -> Result<(), ExtractError>;
}

/// 测试用可编程提取器：先消费脚本队列，队列空后用 `fallback`；都没有则报 `Failed`。
/// 还支持“按 PCM 首样本取整当标签”的查表模式，方便让合成音频直接指定说话人。
#[derive(Debug, Clone)]
pub struct MockExtractor {
    dim: usize,
    script: VecDeque<Result<Vec<f32>, ExtractError>>,
    fallback: Option<Vec<f32>>,
    by_tag: Vec<(i64, Vec<f32>)>,
    calls: usize,
}

impl MockExtractor {
    pub fn new(dim: usize) -> Self {
        Self {
            dim,
            script: VecDeque::new(),
            fallback: None,
            by_tag: Vec::new(),
            calls: 0,
        }
    }

    /// 脚本队列追加一条成功结果。
    pub fn push(&mut self, embedding: Vec<f32>) -> &mut Self {
        self.script.push_back(Ok(embedding));
        self
    }

    /// 脚本队列追加一条失败结果。
    pub fn push_err(&mut self, err: ExtractError) -> &mut Self {
        self.script.push_back(Err(err));
        self
    }

    /// 队列耗尽后的固定返回。
    pub fn with_fallback(mut self, embedding: Vec<f32>) -> Self {
        self.fallback = Some(embedding);
        self
    }

    /// 注册标签表：PCM 首样本（`round`）等于 `tag` 时返回该嵌入（优先级低于脚本队列）。
    pub fn with_tag(mut self, tag: i64, embedding: Vec<f32>) -> Self {
        self.by_tag.push((tag, embedding));
        self
    }

    /// 已被调用的次数（含失败）。
    pub fn calls(&self) -> usize {
        self.calls
    }

    fn copy_out(&self, src: &[f32], out: &mut [f32]) -> Result<(), ExtractError> {
        if src.len() != out.len() {
            return Err(ExtractError::Failed("mock 嵌入维度与缓冲不符"));
        }
        out.copy_from_slice(src);
        Ok(())
    }
}

impl EmbeddingExtractor for MockExtractor {
    fn dim(&self) -> usize {
        self.dim
    }

    fn extract_into(&mut self, pcm_16k: &[f32], out: &mut [f32]) -> Result<(), ExtractError> {
        self.calls += 1;
        if let Some(next) = self.script.pop_front() {
            return match next {
                Ok(v) => self.copy_out(&v, out),
                Err(e) => Err(e),
            };
        }
        if let Some(first) = pcm_16k.first() {
            let tag = first.round() as i64;
            if let Some((_, v)) = self.by_tag.iter().find(|(t, _)| *t == tag) {
                return self.copy_out(v, out);
            }
        }
        match &self.fallback {
            Some(v) => self.copy_out(v, out),
            None => Err(ExtractError::Failed("mock 脚本已耗尽")),
        }
    }
}
