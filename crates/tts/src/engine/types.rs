//! 引擎公共类型与 `TtsEngine` trait（T-0024）。
//!
//! 全部同步（blocking）：sherpa 与系统 TTS 本就是阻塞调用，app 层用 `spawn_blocking` + `tokio::time::timeout`
//! 包裹；取消粒度是“一块”，所以引擎不需要取消令牌。日志/错误不含合成文本。

use std::fmt;

/// 引擎标识（降级链按此排序与报告）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum EngineId {
    /// 中文槽默认来源 Melo（`vits-melo-tts-zh_en`，中英混读）。
    Melo,
    /// 英文槽默认来源 VCTK（`vits-vctk`，仅英文）。
    Vctk,
    /// 可选 Kokoro（sherpa-onnx）。
    Kokoro,
    /// 系统自带语音（经 `ptt_platform::SystemSpeech`）。
    System,
}

impl EngineId {
    /// 配置/报告里的引擎 token（与 `voice.*_engine` 的取值同名：melo/vctk/kokoro/system）。
    ///
    /// 只用于日志与测试断言，**不是**用户可见文案；用户可见名称见 [`Self::label`]。
    pub const fn token(self) -> &'static str {
        match self {
            Self::Melo => "melo",
            Self::Vctk => "vctk",
            Self::Kokoro => "kokoro",
            Self::System => "system",
        }
    }

    /// 白话名称（用于降级说明）。
    pub const fn label(self) -> &'static str {
        match self {
            Self::Melo => "中文声音",
            Self::Vctk => "英文声音",
            Self::Kokoro => "固定音色",
            Self::System => "系统朗读",
        }
    }

    /// 实测 RTF 上界（合成耗时 / 音频时长），供流式开播门槛判断“下一块能否赶在当前块播完前合成好”。
    ///
    /// 取值是 `spec/audio-pipeline/02-synthesis-tts.md` §7.8 引擎表实测区间的**上界**（2026-11-20）：
    /// Melo 0.11–0.16、VCTK 0.086–0.097、Kokoro 0.59–0.73。`None` = 本项目没有该引擎的实测值
    /// （系统朗读），调用方按“没有依据就不提前放行”的保守口径处理，不在这里编一个常数。
    pub const fn rtf_upper_bound(self) -> Option<f32> {
        match self {
            Self::Melo => Some(0.16),
            Self::Vctk => Some(0.097),
            Self::Kokoro => Some(0.73),
            Self::System => None,
        }
    }
}

/// 引擎不可用的原因（白话解释见 [`UnavailReason::explain`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnavailReason {
    /// 模型文件缺失或不完整。
    ModelMissing,
    /// 模型存在但加载失败（损坏/版本不匹配）。
    LoadFailed,
    /// 合成超时（连续超时后被降级）。
    Timeout,
    /// 连续合成失败后被降级。
    Failing,
    /// 不支持当前语言。
    LangUnsupported,
}

impl UnavailReason {
    pub const fn explain(self) -> &'static str {
        match self {
            Self::ModelMissing => "语音模型没有装好",
            Self::LoadFailed => "语音模型加载失败",
            Self::Timeout => "合成太慢，超时了",
            Self::Failing => "合成连续出错",
            Self::LangUnsupported => "不支持当前语言",
        }
    }
}

/// 引擎健康度。
///
/// `NotLoaded`（N-1157）与 `Ready` 都表示“可用”：模型文件在、尚未加载（惰性引擎）。
/// 区分它是为了让试听探测/启动提示不把“还没加载”误当成“已失败”，同时又能把**加载失败**
/// 如实报成 `Unavailable`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    Ready,
    /// 惰性引擎尚未加载（首次合成/预热时加载）。
    NotLoaded,
    Unavailable(UnavailReason),
}

/// 引擎错误类别（不带文本，便于映射到用户可见错误码与日志）。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EngineError {
    #[error("tts model missing")]
    ModelMissing,
    #[error("tts model load failed")]
    LoadFailed,
    #[error("tts synth timeout")]
    Timeout,
    #[error("tts language unsupported")]
    LangUnsupported,
    /// 其它合成失败；字符串只放原因类别，不得含合成文本。
    #[error("tts synth failed: {0}")]
    Failed(String),
    /// 用户取消了这一句（不是引擎故障：路由器不计失败、不换下一个引擎，P3-v2-13-1）。
    #[error("tts synth cancelled")]
    Cancelled,
}

impl EngineError {
    /// 该错误是否说明“引擎整体不可用”（立即降级，不等连续失败）。
    pub const fn is_fatal(&self) -> bool {
        matches!(
            self,
            Self::ModelMissing | Self::LoadFailed | Self::LangUnsupported
        )
    }

    pub fn reason(&self) -> UnavailReason {
        match self {
            Self::ModelMissing => UnavailReason::ModelMissing,
            Self::LoadFailed => UnavailReason::LoadFailed,
            Self::Timeout => UnavailReason::Timeout,
            Self::LangUnsupported => UnavailReason::LangUnsupported,
            Self::Failed(_) | Self::Cancelled => UnavailReason::Failing,
        }
    }
}

/// 合成请求（一块文本）。`Debug` 不输出文本。
#[derive(Clone, PartialEq)]
pub struct SynthRequest {
    pub text: String,
    /// 语言标签（`zh`/`en`/`zh-CN`…）。
    pub lang: String,
    /// 音色；`None` 用引擎默认（对应配置 `voice.fixed_voice`）。
    pub voice: Option<String>,
    /// 语速倍率，1.0 为原速；引擎 `supports_speed()==false` 时忽略，由播放端拉伸。
    pub speed: f32,
}

impl fmt::Debug for SynthRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SynthRequest")
            .field("text_chars", &self.text.chars().count())
            .field("lang", &self.lang)
            .field("voice", &self.voice)
            .field("speed", &self.speed)
            .finish()
    }
}

/// 一块合成结果：单声道 f32 PCM。
#[derive(Debug, Clone, PartialEq)]
pub struct SynthAudio {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
}

impl SynthAudio {
    /// 时长（毫秒）；采样率为 0 时按 0。
    pub fn duration_ms(&self) -> u64 {
        if self.sample_rate == 0 {
            return 0;
        }
        (self.samples.len() as u64).saturating_mul(1000) / u64::from(self.sample_rate)
    }

    /// 转 `ptt_platform::TtsChunk`（供 app 层适配 `SpeechSynth` 端口）。
    pub fn into_tts_chunk(self, is_last: bool) -> ptt_platform::TtsChunk {
        ptt_platform::TtsChunk {
            samples: self.samples,
            sample_rate: self.sample_rate,
            is_last,
        }
    }
}

/// 固定音色/系统 TTS 引擎。实现须线程安全；`synth` 可能阻塞数百毫秒到数秒。
pub trait TtsEngine: Send + Sync {
    fn id(&self) -> EngineId;
    /// 廉价的可用性检查（不做合成）。
    fn health(&self) -> Health;
    fn supports_lang(&self, lang: &str) -> bool;
    /// 是否原生支持 `speed`（Kokoro 支持；系统 TTS 经 rate 近似）。不支持则播放端拉伸。
    fn supports_speed(&self) -> bool;
    /// blocking：合成一块。
    fn synth(&self, req: &SynthRequest) -> Result<SynthAudio, EngineError>;
}

/// 语言标签取主子标签并小写：`zh-CN`→`zh`。
pub fn main_lang(tag: &str) -> String {
    tag.split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::EngineId;

    #[test]
    fn engine_tokens_match_config_values() {
        // N-1156：e2e 报告的 `tts.engine.*` 必须与 `voice.*_engine` 的取值同名。
        assert_eq!(EngineId::Melo.token(), "melo");
        assert_eq!(EngineId::Vctk.token(), "vctk");
        assert_eq!(EngineId::Kokoro.token(), "kokoro");
        assert_eq!(EngineId::System.token(), "system");
    }
}
