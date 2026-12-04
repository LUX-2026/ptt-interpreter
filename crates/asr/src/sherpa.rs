//! sherpa-onnx 真实后端（feature `sherpa`）：Silero VAD、SenseVoice 定稿、流式 zipformer 草稿、标点。
//! 对照 sherpa-onnx Rust crate 2.0.0 API。日志/错误不含识别文本。
//!
//! 全模块是 FFI（`unsafe`）薄封装：安全边界只在本 crate 的这几个包装类型里，语义与上游 C/C++ 示例一致。
#![allow(unsafe_code)]

use sherpa_onnx::{
    OfflinePunctuation, OfflinePunctuationConfig, OfflinePunctuationModelConfig, OnlineRecognizer,
    OnlineRecognizerConfig, OnlineStream, SileroVadModelConfig, VadModelConfig,
    VoiceActivityDetector,
};

use crate::models::SherpaModelPaths;
use crate::{cap_threads, AsrEngine, AsrError, Punctuator, StreamingAsr, Transcription};

const SAMPLE_RATE: i32 = 16_000;

fn path_str(p: &std::path::Path) -> Option<String> {
    Some(p.to_string_lossy().into_owned())
}

fn unavailable(what: &str) -> AsrError {
    AsrError::ModelUnavailable(format!(
        "{what} 创建失败（模型文件损坏或与 sherpa-onnx 版本不匹配）"
    ))
}

/// Silero VAD。sherpa 不暴露逐帧概率，只给 `detected()`：概率取 1.0/0.0，
/// 平滑与滞回交给 `SmoothedVad`；阈值与最短时长放在 sherpa 一侧取宽松值。
///
/// 双层判决是有意分工（P3-v1-01-7）：本层（sherpa 内部 Silero）只负责“这一帧像不像人声”，故意放宽（`min_silence_duration` 0.1s、
/// `min_speech_duration` 0）；真正的句子切分（`listen.vad.min_silence_s` / `max_speech_s` / `speech_pad_s`、滞回、最短语音）
/// 在 app 层 `ptt_audio::Segmenter` 里按配置做。调这两层的参数时：用户可调项只在 app 层，这里的常量不要随意改。
pub struct SherpaVad {
    vad: VoiceActivityDetector,
}

impl SherpaVad {
    pub const FRAME_LEN: usize = 512;

    pub fn new(paths: &SherpaModelPaths, threshold: f32) -> Result<Self, AsrError> {
        let cfg = VadModelConfig {
            silero_vad: SileroVadModelConfig {
                model: path_str(&paths.vad_model),
                threshold,
                min_silence_duration: 0.1,
                min_speech_duration: 0.0,
                window_size: Self::FRAME_LEN as i32,
                max_speech_duration: 30.0,
            },
            sample_rate: SAMPLE_RATE,
            num_threads: 1,
            ..Default::default()
        };
        let vad =
            VoiceActivityDetector::create(&cfg, 30.0).ok_or_else(|| unavailable("Silero VAD"))?;
        Ok(Self { vad })
    }
}

/// 与 `ptt_audio::VadEngine` 同形的固有方法；实现 crate 间不得互相依赖，
/// 由 core 编排层用 3 行包装类型实现 `VadEngine`（孤儿规则要求包装）。
impl SherpaVad {
    pub fn frame_len(&self) -> usize {
        Self::FRAME_LEN
    }
    pub fn probability(&mut self, frame: &[f32]) -> Result<f32, AsrError> {
        self.vad.accept_waveform(frame);
        let p = if self.vad.detected() { 1.0 } else { 0.0 };
        // 只用 detected 状态；及时弹出已完成片段避免内部队列增长
        while !self.vad.is_empty() {
            self.vad.pop();
        }
        Ok(p)
    }
    pub fn reset(&mut self) {
        self.vad.reset();
    }
}

/// SenseVoice-Small 定稿识别（离线）。
///
/// **为什么直接用 `sherpa-onnx-sys`（09c）**：`sherpa-onnx 2.0.0` 安全封装的结果结构没有 `lang` 字段，
/// 而 C API 的 JSON 结果（`SherpaOnnxGetOfflineStreamResultAsJson`）已带 SenseVoice 的语种标签。
/// 用同版本 sys crate 的 `OfflineRecognizerConfig`/`OfflineRecognizer`/`OfflineStream` 做薄封装，
/// 一次解码同时拿到文本与 `lang`；**不升级依赖、不改模型、不重复解码**。
/// 这里全部是 FFI 调用（指针 + `unsafe`），安全边界在本模块：调用序列与 C++ 示例一致（c-api-examples/sense-voice-c-api.c）。
pub struct SherpaSenseVoice {
    rec: *const sherpa_onnx_sys::OfflineRecognizer,
    /// 创建时固定的语种；`None` = `language=auto`（模型的 LID 才是检测结果）。
    fixed_lang: Option<&'static str>,
    /// 这个模型权重有没有**可用**的内置 LID（`spec/models-manifest.json` 的 `capabilities.lid`）。
    /// `false` = 结果 JSON 里的 `lang` 不可当检测结果（如已停用的 2025-09-09 粤语微调恒报 `<|yue|>`），
    /// 读取时直接不报，下游回退文字系/`ptt-langid`。证据见 git 历史。
    lid: bool,
}

// SAFETY: sherpa-onnx 的离线识别器按“同一实例串行使用”设计（调用方都套互斥锁）；
// 与安全封装的 `unsafe impl Send for OfflineRecognizer` 同一依据。
unsafe impl Send for SherpaSenseVoice {}

impl Drop for SherpaSenseVoice {
    fn drop(&mut self) {
        if !self.rec.is_null() {
            // SAFETY: rec 由 SherpaOnnxCreateOfflineRecognizer 创建、只在这里销毁一次。
            unsafe { sherpa_onnx_sys::SherpaOnnxDestroyOfflineRecognizer(self.rec) };
        }
    }
}

/// C API JSON 结果里我们需要的字段（其余字段 serde 忽略）。
#[derive(serde::Deserialize)]
struct ResultJson {
    #[serde(default)]
    text: String,
    #[serde(default)]
    lang: String,
}

/// 识别结果 JSON 的读取守卫：任何错误路径都释放 C 字符串。
struct JsonGuard(*const std::ffi::c_char);

impl Drop for JsonGuard {
    fn drop(&mut self) {
        // SAFETY: 指针由 SherpaOnnxGetOfflineStreamResultAsJson 创建、只在这里释放一次。
        unsafe { sherpa_onnx_sys::SherpaOnnxDestroyOfflineStreamResultJson(self.0) };
    }
}

/// 识别流的释放守卫（提前 return 也不漏）。
struct StreamGuard(*const sherpa_onnx_sys::OfflineStream);

impl Drop for StreamGuard {
    fn drop(&mut self) {
        // SAFETY: 指针由 SherpaOnnxCreateOfflineStream 创建、只在这里销毁一次。
        unsafe { sherpa_onnx_sys::SherpaOnnxDestroyOfflineStream(self.0) };
    }
}

fn cstring(s: &str) -> Result<std::ffi::CString, AsrError> {
    std::ffi::CString::new(s).map_err(|_| AsrError::Engine("模型路径含 NUL 字符".into()))
}

impl SherpaSenseVoice {
    pub fn new(paths: &SherpaModelPaths, num_threads: i32) -> Result<Self, AsrError> {
        Self::new_with_lang(paths, num_threads, None)
    }

    /// `lang`：`Some("zh"|"en"|"ja"|"ko"|"yue")` 固定语种（见 [`crate::sense_voice_lang`]），`None` = `auto`。
    /// 语种是引擎创建时的配置，不能逐句切换（sherpa-onnx 没有离线识别器的 SetConfig）。
    pub fn new_with_lang(
        paths: &SherpaModelPaths,
        num_threads: i32,
        lang: Option<&'static str>,
    ) -> Result<Self, AsrError> {
        Self::new_with_opts(paths, num_threads, lang, true, true)
    }

    /// 同 [`Self::new_with_lang`]，`use_itn` 取自 `listen.use_itn`（引擎创建时配置，不能逐句切）；
    /// `lid` 取自模型的 `capabilities.lid`——`false` 时**不读**结果 JSON 的 `lang`（见字段文档）。
    pub fn new_with_opts(
        paths: &SherpaModelPaths,
        num_threads: i32,
        lang: Option<&'static str>,
        use_itn: bool,
        lid: bool,
    ) -> Result<Self, AsrError> {
        use sherpa_onnx_sys as sys;
        let model = cstring(&paths.sense_voice_model.to_string_lossy())?;
        let tokens = cstring(&paths.sense_voice_tokens.to_string_lossy())?;
        let language = cstring(lang.unwrap_or("auto"))?;
        let provider = cstring("cpu")?;
        let decoding = cstring("greedy_search")?;
        // SAFETY: 配置里全是裸指针/整数/浮点；全零是合法初值，C API 用 `SHERPA_ONNX_OR` 把空指针/0 换成默认值
        // （feat 16000/80、provider cpu、decoding greedy_search、max_active_paths 4），与安全封装的默认一致。
        let mut cfg: sys::OfflineRecognizerConfig = unsafe { std::mem::zeroed() };
        cfg.feat_config.sample_rate = SAMPLE_RATE;
        cfg.feat_config.feature_dim = 80;
        cfg.decoding_method = decoding.as_ptr();
        cfg.model_config.tokens = tokens.as_ptr();
        cfg.model_config.num_threads = cap_threads(num_threads);
        cfg.model_config.provider = provider.as_ptr();
        cfg.model_config.sense_voice.model = model.as_ptr();
        cfg.model_config.sense_voice.language = language.as_ptr();
        cfg.model_config.sense_voice.use_itn = i32::from(use_itn);
        // SAFETY: cfg 与其中指针指向的 CString 在调用期间都存活；C API 在创建时把它们拷成 std::string。
        let rec = unsafe { sys::SherpaOnnxCreateOfflineRecognizer(&cfg) };
        if rec.is_null() {
            return Err(unavailable("SenseVoice"));
        }
        Ok(Self {
            rec,
            fixed_lang: lang,
            lid,
        })
    }
}

impl AsrEngine for SherpaSenseVoice {
    fn transcribe(&mut self, samples: &[f32], sample_rate: u32) -> Result<String, AsrError> {
        Ok(self.transcribe_labeled(samples, sample_rate)?.text)
    }

    fn transcribe_labeled(
        &mut self,
        samples: &[f32],
        sample_rate: u32,
    ) -> Result<Transcription, AsrError> {
        use sherpa_onnx_sys as sys;
        let sr = i32::try_from(sample_rate).map_err(|_| AsrError::Engine("采样率越界".into()))?;
        let n = i32::try_from(samples.len()).map_err(|_| AsrError::Engine("音频过长".into()))?;
        // SAFETY: rec 非空（构造时校验），调用期间不变；流与结果 JSON 都由守卫释放。
        let stream = unsafe { sys::SherpaOnnxCreateOfflineStream(self.rec) };
        if stream.is_null() {
            return Err(AsrError::Engine("创建识别流失败".into()));
        }
        let _stream = StreamGuard(stream);
        // SAFETY: samples 的指针/长度在调用期间有效。
        unsafe {
            sys::SherpaOnnxAcceptWaveformOffline(stream, sr, samples.as_ptr(), n);
            sys::SherpaOnnxDecodeOfflineStream(self.rec, stream);
        }
        let json = unsafe { sys::SherpaOnnxGetOfflineStreamResultAsJson(stream) };
        if json.is_null() {
            return Err(AsrError::Engine("无识别结果".into()));
        }
        let _json = JsonGuard(json);
        // SAFETY: 非空 C 字符串，生命周期由 JsonGuard 管到函数结束。
        let raw = unsafe { std::ffi::CStr::from_ptr(json) }.to_string_lossy();
        let r: ResultJson = serde_json::from_str(&raw)
            .map_err(|_| AsrError::Engine("识别结果 JSON 解析失败".into()))?;
        let text = r.text.trim().to_string();
        // 固定语种时 `lang` 只是模型输入的配置回显（甚至不随配置变化），不得当检测结果；
        // 模型 LID 不可用（`lid=false`）时同理不读，避免把常数标签当逐句语种。
        let lang = (self.fixed_lang.is_none() && self.lid)
            .then(|| r.lang.trim().to_string())
            .filter(|s| !s.is_empty());
        Ok(Transcription { text, lang })
    }
}

/// 流式 zipformer 草稿识别（x-asr 480ms transducer，自带标点）。
pub struct SherpaStreaming {
    rec: OnlineRecognizer,
    stream: OnlineStream,
}

impl SherpaStreaming {
    pub fn new(paths: &SherpaModelPaths, num_threads: i32) -> Result<Self, AsrError> {
        let s = paths
            .stream
            .as_ref()
            .ok_or_else(|| AsrError::ModelUnavailable("流式草稿模型（asr_stream）未安装".into()))?;
        let mut cfg = OnlineRecognizerConfig::default();
        let m = &mut cfg.model_config;
        m.transducer.encoder = path_str(&s.encoder);
        m.transducer.decoder = path_str(&s.decoder);
        m.transducer.joiner = path_str(&s.joiner);
        m.tokens = path_str(&s.tokens);
        m.bpe_vocab = path_str(&s.bpe);
        m.modeling_unit = Some("cjkchar+bpe".into());
        m.num_threads = cap_threads(num_threads);
        cfg.decoding_method = Some("greedy_search".into());
        cfg.enable_endpoint = false; // 分句由 VAD/DraftSession 负责
        let rec = OnlineRecognizer::create(&cfg).ok_or_else(|| unavailable("流式 zipformer"))?;
        let stream = rec.create_stream();
        Ok(Self { rec, stream })
    }
}

impl StreamingAsr for SherpaStreaming {
    fn accept(&mut self, samples: &[f32], sample_rate: u32) -> Result<(), AsrError> {
        let sr = i32::try_from(sample_rate).map_err(|_| AsrError::Engine("采样率越界".into()))?;
        self.stream.accept_waveform(sr, samples);
        while self.rec.is_ready(&self.stream) {
            self.rec.decode(&self.stream);
        }
        Ok(())
    }
    fn partial(&mut self) -> Result<String, AsrError> {
        let r = self
            .rec
            .get_result(&self.stream)
            .ok_or_else(|| AsrError::Engine("无识别结果".into()))?;
        Ok(r.text.trim().to_string())
    }
    fn reset(&mut self) {
        self.rec.reset(&self.stream);
    }
    fn last_terminator_time_s(&mut self) -> Result<Option<f32>, AsrError> {
        let r = self
            .rec
            .get_result(&self.stream)
            .ok_or_else(|| AsrError::Engine("无识别结果".into()))?;
        Ok(terminator_time(&r.tokens, r.timestamps.as_deref()))
    }
}

/// 最后一个含句末终止符的 token 的时间（纯函数，便于测试）。终止符后必须还有 token 才返回（句子已经结束、后面接着在说）。
pub(crate) fn terminator_time(tokens: &[String], times: Option<&[f32]>) -> Option<f32> {
    const ENDERS: [char; 6] = ['。', '！', '？', '.', '!', '?'];
    let times = times?;
    let n = tokens.len().min(times.len());
    (0..n.saturating_sub(1))
        .rev()
        .find(|&i| {
            tokens[i].chars().any(|c| ENDERS.contains(&c))
                && tokens[i + 1..n]
                    .iter()
                    .any(|t| t.chars().any(char::is_alphanumeric))
        })
        .map(|i| times[i])
}

/// ct-transformer 中英标点。
pub struct SherpaPunctuator {
    punct: OfflinePunctuation,
}

impl SherpaPunctuator {
    pub fn new(paths: &SherpaModelPaths, num_threads: i32) -> Result<Self, AsrError> {
        let punct = paths
            .punct_model
            .as_ref()
            .ok_or_else(|| AsrError::ModelUnavailable("标点模型未安装".into()))?;
        let cfg = OfflinePunctuationConfig {
            model: OfflinePunctuationModelConfig {
                ct_transformer: path_str(punct),
                num_threads: cap_threads(num_threads),
                ..Default::default()
            },
        };
        let punct = OfflinePunctuation::create(&cfg).ok_or_else(|| unavailable("标点模型"))?;
        Ok(Self { punct })
    }
}

impl Punctuator for SherpaPunctuator {
    fn punctuate(&self, text: &str) -> Result<String, AsrError> {
        self.punct
            .add_punctuation(text)
            .ok_or_else(|| AsrError::Engine("标点失败".into()))
    }
}

#[cfg(test)]
mod terminator_tests {
    use super::terminator_time;

    fn t(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn finds_last_terminator_followed_by_more_content() {
        let toks = t(&["你", "好", "。", "今", "天"]);
        assert_eq!(
            terminator_time(&toks, Some(&[0.1, 0.3, 0.5, 0.9, 1.2])),
            Some(0.5)
        );
        let en = t(&["▁hello", "▁world", ".", "▁how", "▁are", "?", "▁you"]);
        assert_eq!(
            terminator_time(&en, Some(&[0.1, 0.3, 0.6, 0.8, 1.0, 1.2, 1.4])),
            Some(1.2)
        );
    }

    #[test]
    fn terminator_at_the_end_or_without_timestamps_is_none() {
        let toks = t(&["你", "好", "。"]);
        assert_eq!(terminator_time(&toks, Some(&[0.1, 0.3, 0.5])), None);
        assert_eq!(terminator_time(&t(&["a", ".", "b"]), None), None);
        assert_eq!(terminator_time(&[], Some(&[])), None);
    }
}
