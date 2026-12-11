//! 非 macOS 的 AEC 占位（AC-02）：接口与 macOS 的 `aec.rs` 同形，采集一律 `AecUnavailable`。
//!
//! VPIO 只有 macOS 有；本 crate 的纯逻辑（`mic.rs`、`capture.rs`）要在任何平台编译与单测，
//! 所以非 macOS 用一个绝不启动的占位，行为和「AEC 起不来」一致：返回 `AecUnavailable`，不静默退回普通采集。

use std::sync::Arc;

use ptt_platform::{AudioFrame, PResult, PlatformError};

/// 播放端抽头的参考环占位：不保存任何样本。
pub(crate) struct AecShared;

impl AecShared {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self)
    }

    pub(crate) fn push(&self, _samples: &[f32]) {}
}

/// AEC 采集占位：永远不会 active，`start` 恒失败。
pub(crate) struct AecCapture;

impl AecCapture {
    pub(crate) fn new(_shared: Arc<AecShared>) -> Self {
        Self
    }

    pub(crate) fn start(
        &mut self,
        _device: Option<u32>,
        _frames: tokio::sync::broadcast::Sender<AudioFrame>,
    ) -> PResult<()> {
        Err(PlatformError::AecUnavailable)
    }

    pub(crate) fn is_active(&self) -> bool {
        false
    }

    pub(crate) fn stop(&mut self) {}
}
