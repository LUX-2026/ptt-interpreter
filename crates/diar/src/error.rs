//! 错误类型（库 crate 用 `thiserror`）。错误信息不含音频、识别文本或嵌入数值。

use thiserror::Error;

/// 嵌入提取失败（由 `EmbeddingExtractor` 实现返回）。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ExtractError {
    /// 片段太短，模型无法给出嵌入（sherpa `is_ready` 为假）。
    #[error("音频片段太短，无法提取说话人嵌入")]
    TooShort,
    /// 模型文件缺失/损坏/与运行库不匹配。
    #[error("说话人嵌入模型不可用")]
    ModelUnavailable,
    /// 推理失败（静态原因，不带音频内容）。
    #[error("说话人嵌入提取失败：{0}")]
    Failed(&'static str),
}

/// diar 的统一错误。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DiarError {
    /// 配置取值非法（NaN、越界、上限为 0 等）；内容是字段名。
    #[error("说话人区分配置非法：{0}")]
    InvalidConfig(&'static str),
    /// 嵌入或片段为空。
    #[error("输入为空")]
    EmptyInput,
    /// 嵌入维度与聚类器已确定的维度不符。
    #[error("嵌入维度不符：期望 {expected}，收到 {got}")]
    DimMismatch { expected: usize, got: usize },
    /// 嵌入含 NaN/Inf。
    #[error("嵌入含 NaN/Inf")]
    NonFinite,
    /// 嵌入为零向量（或范数过小，无法归一化）。
    #[error("嵌入为零向量")]
    ZeroNorm,
    /// 片段时长为 NaN/Inf/负数。
    #[error("片段时长非法")]
    InvalidDuration,
    /// 引用了不存在（或已被合并掉）的说话人簇。
    #[error("说话人不存在")]
    UnknownSpeaker,
    /// 离线聚类点数超过上限。
    #[error("离线聚类点数 {got} 超过上限 {max}")]
    TooManyPoints { max: usize, got: usize },
    /// 嵌入提取失败。
    #[error("{0}")]
    Extract(#[from] ExtractError),
}
