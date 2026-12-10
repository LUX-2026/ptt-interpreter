//! 错误类型；`code()` 对应 spec/errors.md 的错误码。

use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum ModelError {
    #[error("清单解析失败: {0}")]
    Manifest(String),
    #[error("模型未知: {0}")]
    UnknownModel(String),
    #[error("模型缺失: {0}")]
    Missing(String),
    #[error("校验失败: {model_id}（期望 {expected}，实际 {actual}）")]
    HashMismatch {
        model_id: String,
        expected: String,
        actual: String,
    },
    /// 长度与清单不符：属校验失败，不是网络失败（下载没走完导致的长度差走 `Download`）。
    #[error("内容长度不符: 期望 {expected} 字节，实际 {actual} 字节")]
    SizeMismatch { expected: u64, actual: u64 },
    #[error("下载失败: {0}")]
    Download(String),
    #[error("所有镜像均失败: {0}")]
    AllSourcesFailed(String),
    #[error("磁盘空间不足: 需要 {needed} 字节，可用 {available} 字节（{path:?}）")]
    DiskFull {
        needed: u64,
        available: u64,
        path: PathBuf,
    },
    #[error("该模型只能随包提供（清单无可用镜像）: {0}")]
    BundledOnly(String),
    #[error("暂不支持的下载源（非单文件直链）: {0}")]
    UnsupportedSource(String),
    #[error("下载已取消")]
    Cancelled,
    #[error("解压失败: {0}")]
    Extract(String),
    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),
}

impl ModelError {
    /// spec/errors.md 中的错误码。
    pub fn code(&self) -> &'static str {
        match self {
            Self::Missing(_) | Self::UnknownModel(_) => "E_MODEL_MISSING",
            Self::HashMismatch { .. } => "E_MODEL_HASH",
            _ => "E_DL_FAIL",
        }
    }
}
