//! 发言链路的可注入端口。真实实现：`synth::EngineSynth`（ptt-tts 按语言槽引擎路由：melo/vctk/kokoro → 系统朗读）、
//! `vmic::PcmSink`（经 `ptt_platform::VirtualMicOpener`）、`outputs::GatedOutput`（演练门控）；测试用 `fakes`。

use ptt_core::{ErrorCode, Lang, VoiceKind};
use ptt_platform::{BoxFuture, OutFormat, TtsChunk};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

/// 虚拟麦写入失败的类别（只有枚举，不含文本；映射到用户可见错误码）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SinkKind {
    /// 虚拟声卡未安装。
    DriverAbsent,
    /// 已安装但未生效（默认归类）。
    DriverNotLoaded,
    /// 设备中途断开。
    DeviceLost,
    /// 自己耳机口的目标（系统默认输出）是虚拟/聚合设备：为防朗读被会议听到而拒绝（T-0056，白话提示“换成耳机”）。
    OutputIsVirtual,
}

impl SinkKind {
    pub const fn error_code(self) -> ErrorCode {
        match self {
            Self::OutputIsVirtual => ErrorCode::DeviceSame,
            Self::DriverAbsent => ErrorCode::DriverAbsent,
            Self::DriverNotLoaded => ErrorCode::DriverNotLoaded,
            Self::DeviceLost => ErrorCode::DeviceLost,
        }
    }
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum SpeakError {
    #[error("tts failed: {0}")]
    Tts(String),
    #[error("virtual mic sink failed ({0:?}): {1}")]
    Sink(SinkKind, String),
}

impl SpeakError {
    /// 映射到发往 UI 的错误码（只看类别，不看文本）。
    pub const fn error_code(&self) -> ErrorCode {
        match self {
            Self::Tts(_) => ErrorCode::TtsFail,
            Self::Sink(k, _) => k.error_code(),
        }
    }
}

/// 合成请求。`Debug` 不输出文本（日志不写译文）。
#[derive(Clone)]
pub struct SynthReq {
    pub text: String,
    pub voice: VoiceKind,
    pub lang: Lang,
    /// 本句语速覆盖（确认窗“语速”下拉）：`None` = `voice.speed`。
    pub speed: Option<f32>,
}

impl std::fmt::Debug for SynthReq {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SynthReq")
            .field("text_chars", &self.text.chars().count())
            .field("voice", &self.voice)
            .field("speed", &self.speed)
            .finish()
    }
}

/// TTS 端口：一次返回整句的块序列（流式首块即送出由 T-0024 的真实实现负责）。
pub trait SpeechSynth: Send + Sync {
    fn synth(
        &self,
        req: SynthReq,
        cancel: CancellationToken,
    ) -> BoxFuture<Result<Vec<TtsChunk>, SpeakError>>;

    /// 流水线合成（audio-pipeline §7.9）：每块就绪就推进 `tx`（块序即播放序），全部推完返回 `Ok`。
    /// 取消/失败：已推的块保留，返回 `Err`；`tx` 被丢弃（接收端不要了）应尽快停。
    /// 默认实现 = 先整句合成再依次推送（不具备“首块即出”，只为兼容旧实现/测试替身）。
    fn synth_stream(
        &self,
        req: SynthReq,
        cancel: CancellationToken,
        tx: tokio::sync::mpsc::UnboundedSender<TtsChunk>,
    ) -> BoxFuture<Result<(), SpeakError>> {
        let fut = self.synth(req, cancel);
        Box::pin(async move {
            for c in fut.await? {
                if tx.send(c).is_err() {
                    break;
                }
            }
            Ok(())
        })
    }

    /// 预热某语言方向会用到的本地来源（T1，audio-pipeline §7.9.8）：不阻塞调用方，失败只记日志。
    /// 默认空实现（测试替身不加载模型）。
    fn warm_lang(&self, lang: &Lang) {
        let _ = lang;
    }

    /// 声音试听（`voice_preview`）的同步可用性探测：指定来源在该语种下现在能不能出声。
    /// 默认 `true`（测试替身不区分来源）；真实实现按引擎健康度与语种支持回答。
    fn preview_available(&self, source: &str, lang: &str) -> bool {
        let _ = (source, lang);
        true
    }

    /// 流水线开播门槛用的引擎预判（`speak/jitter::needs_second_chunk`）：本句按语言槽会先走哪个引擎。
    /// `None` = 测试替身/无法确定 → 调用方按保守口径（仍等第二块）。不得据此实际合成。
    fn pipeline_engine(&self, req: &SynthReq) -> Option<ptt_tts::engine::EngineId> {
        let _ = req;
        None
    }

    /// 按**显式来源**合成一句（声音列表里点了哪一项就试哪一项）：不读槽配置、不换兜底来源。
    /// 默认退回普通 `synth`（测试替身）；
    fn synth_explicit(
        &self,
        req: SynthReq,
        source: String,
        voice: Option<String>,
        cancel: CancellationToken,
    ) -> BoxFuture<Result<Vec<TtsChunk>, SpeakError>> {
        let _ = (source, voice);
        self.synth(req, cancel)
    }
}

/// 虚拟麦写入端口。真实实现 `vmic::PcmSink` 经 `ptt_platform::VirtualMicOpener` 打开写入端（24kHz 单声道），
/// 一切出声路径必须再包一层 `outputs::GatedOutput`（演练模式不出声，`Rehearsal::gate`）。
pub trait VirtualMicSink: Send + Sync {
    /// 输出格式（设备标称采样率优先，见 audio-pipeline §7.2）。
    fn format(&self) -> OutFormat;
    /// 写入交错 f32 样本。
    fn write(&self, interleaved: &[f32]) -> Result<(), SpeakError>;
    /// 立即清空输出缓冲（打断/取消）。
    fn clear(&self);
    /// 一句话写完（正常结束，非打断）：冲刷重采样器尾巴。缺省空实现（fake/不需要冲刷的实现）。
    fn end_utterance(&self) {}
}
