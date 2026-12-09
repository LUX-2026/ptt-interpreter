//! AEC 参考信号抽头（AC-02）：把真正会从扬声器放出来的 PCM 交给房间麦采集。
//!
//! 参考信号是**播放端实际格式**（24kHz 单声道 f32，见 `speak::vmic::VMIC_IN_RATE`），平台侧不再重采样；
//! 只有 `link.listen.aec` 打开且实际输出不是耳机类时，房间麦才会消费这些样本（`MicCapture::push_reference`）。
//! 抽头本身不判断开关：耳机自听也会被送进来，但那时 AEC 模式为关，平台直接忽略。
//!
//! 覆盖范围（票 AC-02）：虚拟麦写入（含原声直通）、自听、试听与提示音。`AudioOutput` 不是 PCM 写入端，
//! 不在这里，也不应被描述成参考源。

use std::sync::Arc;

use ptt_platform::{MicCapture, OutFormat};

use super::ports::{SpeakError, VirtualMicSink};

/// 包在任意 [`VirtualMicSink`] 外：先交参考，再原样写入内层。
pub struct AecReferenceTap {
    inner: Arc<dyn VirtualMicSink>,
    mic: Arc<dyn MicCapture>,
}

impl AecReferenceTap {
    pub fn new(inner: Arc<dyn VirtualMicSink>, mic: Arc<dyn MicCapture>) -> Self {
        Self { inner, mic }
    }
}

impl VirtualMicSink for AecReferenceTap {
    fn format(&self) -> OutFormat {
        self.inner.format()
    }

    fn write(&self, interleaved: &[f32]) -> Result<(), SpeakError> {
        // 内层失败也先记参考：播放端可能已经放出了一部分。
        self.mic.push_reference(interleaved);
        self.inner.write(interleaved)
    }

    fn clear(&self) {
        self.inner.clear();
    }

    fn end_utterance(&self) {
        self.inner.end_utterance();
    }
}

/// 便利构造：返回 `Arc<dyn VirtualMicSink>`，装配处不需要写双重转换。
pub fn tap(inner: Arc<dyn VirtualMicSink>, mic: &Arc<dyn MicCapture>) -> Arc<dyn VirtualMicSink> {
    Arc::new(AecReferenceTap::new(inner, Arc::clone(mic)))
}
