//! Gemini Live 协议：双模式 setup、上行音频帧、下行事件解析与错误映射。
//!
//! 真源见 git 历史（包含能力、参数与已知坑）。
//! 官方/实测事实逐条对应常量见各 `const` 注释；不自创协议形状。
//!
//! 日志红线：本模块的结构体 `Debug` 不输出识别/翻译文本（只输出字符数），不输出任何凭据。

use base64::Engine;
use serde_json::{json, Value};

use crate::glossary::{render_terms, Glossary, GlossaryCaps};
use crate::session::{Wire, WireFrame};

/// 翻译专用模式默认模型（研究记录 §1，实测）。
pub const DEFAULT_TRANSLATE_MODEL: &str = "gemini-3.5-live-translate-preview";
/// 通用 Live 模式推荐模型（研究记录 §1/§7：本项目实测可用；`-preview` 后缀与
/// `gemini-2.0-flash-live-001` 均报 model not found）。`live` 模式仍要求显式配置模型
/// （契约不写死模型名），此常量只作界面推荐与 e2e 的唯一真源。
pub const DEFAULT_LIVE_MODEL: &str = "gemini-live-2.5-flash";
/// 该模型仅 `global`（研究记录 §1/§7）。通用 live 模式官方区域支持另核（卡 03/04），B1 不放开。
pub const SUPPORTED_LOCATION: &str = "global";
/// 输入音频：16kHz / 单声道 / 16bit PCM（研究记录 §2）。
pub const AUDIO_IN_RATE: u32 = 16_000;
/// 输出音频：24kHz / 单声道 / 16bit PCM（研究记录 §2）。
pub const AUDIO_OUT_RATE: u32 = 24_000;
/// 推荐分片 100ms = 1600 样本（研究记录 §2）。
pub const CHUNK_MS: u32 = 100;
pub const CHUNK_SAMPLES: usize = (AUDIO_IN_RATE as usize * CHUNK_MS as usize) / 1000;
/// 尾部丢译：`audio_stream_end` 后保留 15–20s 接收窗（研究记录 §7）。
pub const TAIL_RECEIVE_MS: u64 = 18_000;
/// 单段上限 10 分钟；约 8 分钟预建下一会话（研究记录 §7）。
pub const SEGMENT_LIMIT_MS: u64 = 600_000;
pub const SEGMENT_PREBUILD_MS: u64 = 480_000;
/// 译音抖动缓冲 200–300ms（研究记录 §8），取中值。
pub const JITTER_BUFFER_MS: u32 = 250;
/// 建连后等 `setupComplete` 的超时。**无外部出处**（研究记录 §7 只要求「等 setupComplete」，
/// 未给数字）：15s 是工程取值——正常握手 RTT 数百 ms，留两个数量级余量；超时即判死重连，
/// 避免 UI 长时间停在 connecting。
pub const HANDSHAKE_TIMEOUT_MS: u64 = 15_000;

/// 解析 `goAway.timeLeft`（如 `"10s"`、`"1500ms"`）为毫秒；不认识就返回 `None`（不猜）。
pub fn parse_time_left_ms(raw: &str) -> Option<u64> {
    let raw = raw.trim();
    if let Some(ms) = raw.strip_suffix("ms") {
        return ms.trim().parse::<u64>().ok();
    }
    let secs = raw.strip_suffix('s')?;
    if let Ok(whole) = secs.trim().parse::<u64>() {
        return Some(whole.saturating_mul(1_000));
    }
    let frac: f64 = secs.trim().parse().ok()?;
    if frac.is_finite() && frac >= 0.0 {
        Some((frac * 1_000.0) as u64)
    } else {
        None
    }
}

/// 供应商内模式（`link.cloud.gemini.mode`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GeminiMode {
    /// 翻译专用模型：只认 `translation_config`，不能注入术语。
    Translate,
    /// 通用 Live：用 system instruction 翻译，可注入术语/会议背景。
    Live,
}

impl GeminiMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Translate => "translate",
            Self::Live => "live",
        }
    }

    pub const fn caps(self) -> GlossaryCaps {
        match self {
            Self::Translate => GlossaryCaps::GEMINI_TRANSLATE,
            Self::Live => GlossaryCaps::GEMINI_LIVE,
        }
    }
}

/// 客户端配置（由 `link.cloud.gemini.*` 映射；`model` 为空时按模式取默认）。
#[derive(Clone, PartialEq)]
pub struct LiveConfig {
    pub mode: GeminiMode,
    pub model: String,
    pub project: String,
    pub location: String,
    pub target_language: String,
    pub echo_target_language: bool,
    pub session_resumption: bool,
    pub glossary: Glossary,
}

// 红线 2：`glossary` 是用户内容，其 Debug 已只打条数/长度（见 `glossary` 模块）；
// 此处的其余字段是配置标识，可打印。
impl std::fmt::Debug for LiveConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveConfig")
            .field("mode", &self.mode)
            .field("model", &self.model)
            .field("project", &self.project)
            .field("location", &self.location)
            .field("target_language", &self.target_language)
            .field("echo_target_language", &self.echo_target_language)
            .field("session_resumption", &self.session_resumption)
            .field("glossary", &self.glossary)
            .finish()
    }
}

impl LiveConfig {
    /// `translate` 模式的合法最小配置。
    pub fn translate(project: impl Into<String>, target_language: impl Into<String>) -> Self {
        Self {
            mode: GeminiMode::Translate,
            model: String::new(),
            project: project.into(),
            location: SUPPORTED_LOCATION.into(),
            target_language: target_language.into(),
            echo_target_language: false,
            session_resumption: true,
            glossary: Glossary::default(),
        }
    }

    pub fn resolved_model(&self) -> &str {
        if self.model.trim().is_empty() {
            DEFAULT_TRANSLATE_MODEL
        } else {
            self.model.trim()
        }
    }

    /// 模型资源名：`projects/{project}/locations/{location}/publishers/google/models/{model}`。
    pub fn model_resource(&self) -> String {
        format!(
            "projects/{}/locations/{}/publishers/google/models/{}",
            self.project.trim(),
            self.location.trim(),
            self.resolved_model()
        )
    }
}

/// 配置非法（映射 `E_LINK_AUTH`，提示去设置对应项；**不重试**）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigError {
    MissingProject,
    MissingTargetLanguage,
    BadTargetLanguage,
    UnsupportedLocation,
    /// `live` 模式必须显式给模型（契约不写死模型名）。
    LiveModelRequired,
    /// `translate` 模式不支持术语/系统指令（研究记录 §4.4）。
    GlossaryUnsupportedInTranslate,
    /// 超过 provider 上限（应由词表投影先确定性截断）。
    GlossaryTooLarge,
    /// `echo_target_language` 只属于翻译专用模式的 `translation_config`。
    EchoUnsupportedInLive,
}

impl ConfigError {
    pub const fn message(self) -> &'static str {
        match self {
            Self::MissingProject => "未填写 Gemini 项目 ID（auth=adc 时必填）",
            Self::MissingTargetLanguage => "未设置目标语言",
            Self::BadTargetLanguage => "目标语言不是合法的 BCP-47 代码",
            Self::UnsupportedLocation => "该模型仅支持 global 区域",
            Self::LiveModelRequired => "live 模式必须显式填写模型名",
            Self::GlossaryUnsupportedInTranslate => "翻译专用模式不支持术语表，请改用 live 模式",
            Self::GlossaryTooLarge => "术语条数超过当前服务商上限",
            Self::EchoUnsupportedInLive => "live 模式没有 echo_target_language 选项",
        }
    }
}

impl LiveConfig {
    /// 按当前模式（provider 能力）投影词表：确定性截断，返回投影后的配置与被忽略条数。
    /// `translate` 投影为空（翻译专用模型不支持术语），`live` 保留前 `LIVE_GLOSSARY_MAX` 条。
    pub fn projected(&self) -> (Self, usize) {
        let projection = crate::glossary::project(&self.glossary, self.mode.caps());
        let mut cfg = self.clone();
        cfg.glossary = projection.glossary;
        (cfg, projection.ignored)
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.project.trim().is_empty() {
            return Err(ConfigError::MissingProject);
        }
        if self.location.trim() != SUPPORTED_LOCATION {
            return Err(ConfigError::UnsupportedLocation);
        }
        match self.mode {
            GeminiMode::Translate => {
                // 翻译专用模式的 `translation_config` 必填（研究记录 §4.3）。
                if self.target_language.trim().is_empty() {
                    return Err(ConfigError::MissingTargetLanguage);
                }
                if !is_bcp47(self.target_language.trim()) {
                    return Err(ConfigError::BadTargetLanguage);
                }
                // 词表由调用方先 `projected()` 投影为空；这里不再因用户填了词表而拒绝。
            }
            GeminiMode::Live => {
                if self.model.trim().is_empty() {
                    return Err(ConfigError::LiveModelRequired);
                }
                if self.target_language.trim().is_empty() {
                    return Err(ConfigError::MissingTargetLanguage);
                }
                if !is_bcp47(self.target_language.trim()) {
                    return Err(ConfigError::BadTargetLanguage);
                }
                if self.echo_target_language {
                    return Err(ConfigError::EchoUnsupportedInLive);
                }
            }
        }
        Ok(())
    }
}

/// BCP-47 的宽松校验：字母/数字/连字符，1..=35 字符（协议只要求标签形态）。
fn is_bcp47(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 35
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// 构造 `BidiGenerateContentSetup` 消息（一行 JSON 文本）。
///
/// 形状与官方/实测一致：`translate` 把 `translationConfig` 放在 `generationConfig` 内；
/// `live` 用 `systemInstruction`，**不注入** `translationConfig`。
pub fn setup_message(cfg: &LiveConfig) -> Result<String, ConfigError> {
    // 词表是能力投影，不是配置错误：超限/不支持时确定性截断，绝不拒绝连接。
    let projected = cfg.projected().0;
    let cfg = &projected;
    cfg.validate()?;
    let mut generation = json!({
        // 必须含 AUDIO 才出译音（研究记录 §4.3）。实测：通用 Live 模型只接受**单一**
        // 模态（`["AUDIO","TEXT"]` 被 1007 拒绝）；translate 专用模型接受 AUDIO+TEXT。
        "responseModalities": if cfg.mode == GeminiMode::Translate {
            json!(["AUDIO", "TEXT"])
        } else {
            json!(["AUDIO"])
        },
    });
    if cfg.mode == GeminiMode::Translate {
        generation["translationConfig"] = json!({
            "targetLanguageCode": cfg.target_language.trim(),
            "echoTargetLanguage": cfg.echo_target_language,
        });
    }
    let mut setup = json!({
        "model": cfg.model_resource(),
        "generationConfig": generation,
        // 双路转写（研究记录 §4.3）。
        "inputAudioTranscription": {},
        "outputAudioTranscription": {},
    });
    if cfg.mode == GeminiMode::Live {
        setup["systemInstruction"] = json!({
            "parts": [{ "text": live_instruction(cfg) }]
        });
    }
    if cfg.session_resumption {
        // 官方支持：断线重连不从头（研究记录 §8）。
        setup["sessionResumption"] = json!({});
    }
    Ok(json!({ "setup": setup }).to_string())
}

/// `live` 模式的系统指令：角色 + 目标语言 + 术语/背景（来自词表投影）。
pub fn live_instruction(cfg: &LiveConfig) -> String {
    let mut s = String::new();
    s.push_str("You are a simultaneous interpreter in a live meeting. ");
    s.push_str("Translate every utterance you hear into ");
    s.push_str(cfg.target_language.trim());
    s.push_str(". Output only the translation, keep names, numbers and terminology accurate.\n");
    let terms = render_terms(&cfg.glossary);
    s.push_str(&terms);
    s
}

/// 上行音频：`realtimeInput.audio`，PCM 16bit little-endian，base64。
pub fn audio_message(pcm: &[i16]) -> String {
    let mut bytes = Vec::with_capacity(pcm.len() * 2);
    for s in pcm {
        bytes.extend_from_slice(&s.to_le_bytes());
    }
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    json!({
        "realtimeInput": {
            "audio": {
                "mimeType": format!("audio/pcm;rate={AUDIO_IN_RATE}"),
                "data": data,
            }
        }
    })
    .to_string()
}

/// 推流结束标记（尾部 15–20s 接收窗的起点）。
pub fn audio_stream_end_message() -> String {
    json!({ "realtimeInput": { "audioStreamEnd": true } }).to_string()
}

/// Gemini 的线协议（[`Wire`] 实现）：上行 JSON 文本帧；下行 Text/Binary 均可承载 UTF-8 JSON。
///
/// setup 在构造时算好（含词表投影与校验），每条会话连接复用它。
pub struct GeminiWire {
    setup: String,
}

impl GeminiWire {
    pub fn from_setup(setup: String) -> Self {
        Self { setup }
    }

    pub fn new(cfg: &LiveConfig) -> Result<Self, ConfigError> {
        Ok(Self::from_setup(setup_message(cfg)?))
    }
}

impl std::fmt::Debug for GeminiWire {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GeminiWire")
    }
}

impl Wire for GeminiWire {
    fn setup_frame(&self) -> WireFrame {
        WireFrame::Text(self.setup.clone())
    }

    fn audio_frame(&self, pcm: &[i16]) -> WireFrame {
        WireFrame::Text(audio_message(pcm))
    }

    fn end_frame(&self) -> WireFrame {
        WireFrame::Text(audio_stream_end_message())
    }

    fn decode(&self, frame: WireFrame) -> Result<Vec<ServerEvent>, ProtocolError> {
        match frame {
            WireFrame::Text(text) => parse_server_message(&text),
            // 2026-12-01 实测：Vertex Gemini Live 把 JSON 载荷放在二进制 WebSocket 帧里下发
            // （`setupComplete` 为 85 字节 UTF-8 JSON；translate 与 live 模型均如此）。
            // 客户端必须同时接受 Text/Binary：二进制按 UTF-8 解码后走同一解析路径，
            // 只有非 UTF-8 才视为非法载荷。
            WireFrame::Binary(bytes) => {
                let text = std::str::from_utf8(&bytes).map_err(|_| ProtocolError)?;
                parse_server_message(text)
            }
        }
    }

    fn is_ready(&self, event: &ServerEvent) -> bool {
        matches!(event, ServerEvent::SetupComplete)
    }
}

/// 服务端事件（已解码）。
#[derive(Clone, PartialEq)]
pub enum ServerEvent {
    SetupComplete,
    InputTranscription(String),
    OutputTranscription(String),
    Audio {
        samples: Vec<i16>,
        sample_rate: u32,
    },
    TurnComplete,
    Interrupted,
    GenerationComplete,
    GoAway {
        time_left: Option<String>,
    },
    SessionResumption {
        handle: String,
        resumable: bool,
    },

    // ---- 豆包 AST 2.0（票 15）----
    /// 原文句开始（650）：`start_ms` 为服务端时间轴上的句首。
    SourceStart {
        start_ms: u32,
        speaker_id: Option<String>,
        speaker_changed: bool,
    },
    /// 原文句结束（652）：`text` 是这一句的完整原文（客户端仍按快照/增量兼容处理）。
    SourceEnd {
        text: String,
        start_ms: u32,
        end_ms: u32,
        detected_language: Option<String>,
    },
    /// 译文句开始（653）。
    TranslationStart {
        start_ms: u32,
        speaker_id: Option<String>,
        speaker_changed: bool,
    },
    /// 译文句结束（655）。
    TranslationEnd {
        text: String,
        start_ms: u32,
        end_ms: u32,
    },
    /// 会话失败（153）/ 建连失败（51）：只带服务端状态码，不带服务端文本（避免任何回显）。
    SessionFailed {
        status_code: i32,
    },
    /// 会话正常结束（152）：`FinishSession` 后的收尾边界。
    SessionFinished,
    /// 服务端告知本句不出音（250）。
    AudioMuted,
    /// 用量回包（票 07）：字段按供应商口径，缺的字段为 `None`（不估算、不伪造）。
    Usage {
        /// 豆包 `UsageResponse.billing.duration_msec`（计费音频时长）。
        audio_ms: Option<u64>,
        /// Gemini `usageMetadata.promptTokenCount`。
        in_tokens: Option<u64>,
        /// Gemini `usageMetadata.responseTokenCount` / `candidatesTokenCount`。
        out_tokens: Option<u64>,
    },
}

impl std::fmt::Debug for ServerEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SetupComplete => f.write_str("SetupComplete"),
            Self::InputTranscription(t) => {
                write!(f, "InputTranscription(<{} chars>)", t.chars().count())
            }
            Self::OutputTranscription(t) => {
                write!(f, "OutputTranscription(<{} chars>)", t.chars().count())
            }
            Self::Audio {
                samples,
                sample_rate,
            } => write!(f, "Audio(<{} samples, {sample_rate} Hz>)", samples.len()),
            Self::TurnComplete => f.write_str("TurnComplete"),
            Self::Interrupted => f.write_str("Interrupted"),
            Self::GenerationComplete => f.write_str("GenerationComplete"),
            Self::GoAway { time_left } => f
                .debug_struct("GoAway")
                .field("time_left", time_left)
                .finish(),
            Self::SessionResumption { resumable, .. } => f
                .debug_struct("SessionResumption")
                .field("handle", &"<redacted>")
                .field("resumable", resumable)
                .finish(),
            Self::SourceStart {
                start_ms,
                speaker_id,
                speaker_changed,
            } => f
                .debug_struct("SourceStart")
                .field("start_ms", start_ms)
                .field("has_speaker", &speaker_id.is_some())
                .field("speaker_changed", speaker_changed)
                .finish(),
            Self::SourceEnd {
                text,
                start_ms,
                end_ms,
                detected_language,
            } => f
                .debug_struct("SourceEnd")
                .field("text_chars", &text.chars().count())
                .field("start_ms", start_ms)
                .field("end_ms", end_ms)
                .field("detected_language", detected_language)
                .finish(),
            Self::TranslationStart {
                start_ms,
                speaker_id,
                speaker_changed,
            } => f
                .debug_struct("TranslationStart")
                .field("start_ms", start_ms)
                .field("has_speaker", &speaker_id.is_some())
                .field("speaker_changed", speaker_changed)
                .finish(),
            Self::TranslationEnd {
                text,
                start_ms,
                end_ms,
            } => f
                .debug_struct("TranslationEnd")
                .field("text_chars", &text.chars().count())
                .field("start_ms", start_ms)
                .field("end_ms", end_ms)
                .finish(),
            Self::SessionFailed { status_code } => f
                .debug_struct("SessionFailed")
                .field("status_code", status_code)
                .finish(),
            Self::SessionFinished => f.write_str("SessionFinished"),
            Self::AudioMuted => f.write_str("AudioMuted"),
            Self::Usage {
                audio_ms,
                in_tokens,
                out_tokens,
            } => f
                .debug_struct("Usage")
                .field("audio_ms", audio_ms)
                .field("in_tokens", in_tokens)
                .field("out_tokens", out_tokens)
                .finish(),
        }
    }
}

/// 服务端消息解析失败（调用方按 `E_LINK_DROP.closed` 处理并走重连）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProtocolError;

/// 解析一条服务端 JSON 文本，返回零到多条事件。未知字段/未知事件忽略（向前兼容）。
pub fn parse_server_message(text: &str) -> Result<Vec<ServerEvent>, ProtocolError> {
    let v: Value = serde_json::from_str(text).map_err(|_| ProtocolError)?;
    let obj = v.as_object().ok_or(ProtocolError)?;
    let mut out = Vec::new();

    if obj.contains_key("setupComplete") {
        out.push(ServerEvent::SetupComplete);
    }
    if let Some(go) = obj.get("goAway") {
        let time_left = go
            .get("timeLeft")
            .and_then(Value::as_str)
            .map(str::to_owned);
        out.push(ServerEvent::GoAway { time_left });
    }
    // 票 07：Gemini 的 `usageMetadata` 可能出现在消息顶层（裸回包），也可能夹在 `serverContent` 里。
    if let Some(u) = obj.get("usageMetadata") {
        if let Some(event) = usage_event(u) {
            out.push(event);
        }
    }
    if let Some(sr) = obj.get("sessionResumptionUpdate") {
        // newHandle 是可续接句柄，含会话状态，按凭据处理：只保留在内存，不打印。
        if let Some(handle) = sr.get("newHandle").and_then(Value::as_str) {
            if !handle.is_empty() {
                out.push(ServerEvent::SessionResumption {
                    handle: handle.to_owned(),
                    resumable: sr
                        .get("resumable")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                });
            }
        }
    }
    if let Some(content) = obj.get("serverContent") {
        if let Some(t) = transcription(content.get("inputTranscription")) {
            out.push(ServerEvent::InputTranscription(t));
        }
        if let Some(t) = transcription(content.get("outputTranscription")) {
            out.push(ServerEvent::OutputTranscription(t));
        }
        if let Some(turn) = content.get("modelTurn") {
            if let Some(parts) = turn.get("parts").and_then(Value::as_array) {
                for part in parts {
                    if let Some(inline) = part.get("inlineData") {
                        if let Some(event) = audio_from_inline(inline) {
                            out.push(event);
                        }
                    }
                }
            }
        }
        if content.get("interrupted").and_then(Value::as_bool) == Some(true) {
            out.push(ServerEvent::Interrupted);
        }
        if content.get("generationComplete").and_then(Value::as_bool) == Some(true) {
            out.push(ServerEvent::GenerationComplete);
        }
        if content.get("turnComplete").and_then(Value::as_bool) == Some(true) {
            out.push(ServerEvent::TurnComplete);
        }
        if let Some(u) = content.get("usageMetadata") {
            if let Some(event) = usage_event(u) {
                out.push(event);
            }
        }
    }
    Ok(out)
}

/// `usageMetadata` → [`ServerEvent::Usage`]（票 07）：只取供应商真实回报的字段。
/// 只有 `totalTokenCount` 或字段缺失时返回 `None`（无法拆分 in/out，不估算、不编造）。
fn usage_event(metadata: &Value) -> Option<ServerEvent> {
    let in_tokens = metadata.get("promptTokenCount").and_then(Value::as_u64);
    let out_tokens = metadata
        .get("responseTokenCount")
        .and_then(Value::as_u64)
        .or_else(|| metadata.get("candidatesTokenCount").and_then(Value::as_u64));
    if in_tokens.is_none() && out_tokens.is_none() {
        return None;
    }
    Some(ServerEvent::Usage {
        audio_ms: None,
        in_tokens,
        out_tokens,
    })
}

fn transcription(v: Option<&Value>) -> Option<String> {
    let text = v?.get("text")?.as_str()?;
    if text.is_empty() {
        None
    } else {
        Some(text.to_owned())
    }
}

fn audio_from_inline(inline: &Value) -> Option<ServerEvent> {
    let data = inline.get("data")?.as_str()?;
    let mime = inline
        .get("mimeType")
        .and_then(Value::as_str)
        .unwrap_or("audio/pcm;rate=24000");
    let sample_rate = parse_mime_rate(mime).unwrap_or(AUDIO_OUT_RATE);
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .ok()?;
    let (pairs, _) = bytes.as_chunks::<2>();
    let mut samples = Vec::with_capacity(pairs.len());
    for pair in pairs {
        samples.push(i16::from_le_bytes(*pair));
    }
    if samples.is_empty() {
        None
    } else {
        Some(ServerEvent::Audio {
            samples,
            sample_rate,
        })
    }
}

/// 从 `audio/pcm;rate=24000` 取采样率。
pub fn parse_mime_rate(mime: &str) -> Option<u32> {
    mime.split(';')
        .find_map(|part| part.trim().strip_prefix("rate="))
        .and_then(|r| r.trim().parse().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live_cfg() -> LiveConfig {
        LiveConfig {
            mode: GeminiMode::Live,
            model: "gemini-live-test".into(),
            project: "p1".into(),
            location: "global".into(),
            target_language: "en".into(),
            echo_target_language: false,
            session_resumption: true,
            glossary: Glossary::default(),
        }
    }

    #[test]
    fn live_config_debug_never_prints_glossary_content() {
        // 红线 2：LiveConfig 常被整条打日志，其中 glossary 是用户内容。
        let mut cfg = live_cfg();
        cfg.glossary.entries.push(crate::glossary::GlossaryEntry {
            written: "机密术语".into(),
            translation: "secret term".into(),
            misheard: vec![],
        });
        cfg.glossary.background = Some("并购会议".into());
        let s = format!("{cfg:?}");
        assert!(!s.contains("机密术语") && !s.contains("secret term"), "{s}");
        assert!(!s.contains("并购会议"), "{s}");
        assert!(s.contains("glossary"), "配置结构仍应可见：{s}");
    }

    #[test]
    fn constants_match_research_report() {
        assert_eq!(DEFAULT_TRANSLATE_MODEL, "gemini-3.5-live-translate-preview");
        assert_eq!(AUDIO_IN_RATE, 16_000);
        assert_eq!(AUDIO_OUT_RATE, 24_000);
        assert_eq!(CHUNK_MS, 100);
        assert_eq!(CHUNK_SAMPLES, 1_600);
        assert!((15_000..=20_000).contains(&TAIL_RECEIVE_MS));
        assert_eq!(SEGMENT_LIMIT_MS, 600_000);
        assert_eq!(SEGMENT_PREBUILD_MS, 480_000);
        assert!((200..=300).contains(&JITTER_BUFFER_MS));
        assert_eq!(SUPPORTED_LOCATION, "global");
    }

    #[test]
    fn translate_setup_has_translation_config_and_no_system_instruction() {
        let cfg = LiveConfig::translate("p1", "en");
        let v: Value = serde_json::from_str(&setup_message(&cfg).unwrap()).unwrap();
        let setup = &v["setup"];
        assert_eq!(
            setup["model"],
            format!(
                "projects/p1/locations/global/publishers/google/models/{DEFAULT_TRANSLATE_MODEL}"
            )
        );
        assert_eq!(setup["generationConfig"]["responseModalities"][0], "AUDIO");
        assert_eq!(setup["generationConfig"]["responseModalities"][1], "TEXT");
        assert_eq!(
            setup["generationConfig"]["translationConfig"]["targetLanguageCode"],
            "en"
        );
        assert_eq!(
            setup["generationConfig"]["translationConfig"]["echoTargetLanguage"],
            false
        );
        assert!(setup.get("systemInstruction").is_none());
        assert!(setup.get("inputAudioTranscription").is_some());
        assert!(setup.get("outputAudioTranscription").is_some());
        assert!(setup.get("sessionResumption").is_some());
    }

    #[test]
    fn live_setup_has_system_instruction_and_no_translation_config() {
        let mut cfg = live_cfg();
        cfg.glossary.entries.push(crate::glossary::GlossaryEntry {
            written: "理赔".into(),
            translation: "claim".into(),
            misheard: vec![],
        });
        let v: Value = serde_json::from_str(&setup_message(&cfg).unwrap()).unwrap();
        let setup = &v["setup"];
        assert_eq!(
            setup["model"],
            "projects/p1/locations/global/publishers/google/models/gemini-live-test"
        );
        let instruction = setup["systemInstruction"]["parts"][0]["text"]
            .as_str()
            .unwrap();
        assert!(instruction.contains("理赔 => claim"));
        assert!(setup["generationConfig"].get("translationConfig").is_none());
        // 实测：通用 Live 模型只接受单一模态，多模态 setup 会被 1007 拒绝。
        assert_eq!(
            setup["generationConfig"]["responseModalities"],
            serde_json::json!(["AUDIO"])
        );
    }

    #[test]
    fn translate_glossary_is_projected_away_not_an_error() {
        // 卡 12：词表按能力投影，translate 无术语能力 → 投影为空并上报忽略条数。
        let mut cfg = LiveConfig::translate("p1", "en");
        cfg.glossary.entries.push(crate::glossary::GlossaryEntry {
            written: "理赔".into(),
            translation: "claim".into(),
            misheard: vec![],
        });
        cfg.glossary.background = Some("并购会议".into());
        let (projected, ignored) = cfg.projected();
        assert_eq!(ignored, 1);
        assert!(projected.glossary.entries.is_empty());
        assert!(projected.glossary.background.is_none());
        let setup = setup_message(&cfg).expect("投影后不得拒绝");
        assert!(!setup.contains("理赔") && !setup.contains("claim"));
    }

    #[test]
    fn live_glossary_is_truncated_deterministically_and_reports_ignored() {
        let mut cfg = live_cfg();
        for i in 0..(crate::glossary::LIVE_GLOSSARY_MAX + 3) {
            cfg.glossary.entries.push(crate::glossary::GlossaryEntry {
                written: format!("w{i}"),
                translation: format!("t{i}"),
                misheard: vec![],
            });
        }
        let (projected, ignored) = cfg.projected();
        assert_eq!(
            projected.glossary.entries.len(),
            crate::glossary::LIVE_GLOSSARY_MAX
        );
        assert_eq!(projected.glossary.entries[0].written, "w0");
        assert_eq!(ignored, 3);
        let setup = setup_message(&cfg).unwrap();
        assert!(setup.contains("w199 => t199"));
        assert!(!setup.contains("w200"));
    }

    #[test]
    fn invalid_combinations_are_rejected() {
        let mut live = live_cfg();
        live.model = "  ".into();
        assert_eq!(setup_message(&live), Err(ConfigError::LiveModelRequired));

        let mut no_lang = LiveConfig::translate("p1", "");
        assert_eq!(
            setup_message(&no_lang),
            Err(ConfigError::MissingTargetLanguage)
        );

        no_lang.target_language = "not a language!".into();
        assert_eq!(setup_message(&no_lang), Err(ConfigError::BadTargetLanguage));

        let no_project = LiveConfig::translate("", "en");
        assert_eq!(setup_message(&no_project), Err(ConfigError::MissingProject));

        let mut non_global = LiveConfig::translate("p1", "en");
        non_global.location = "us-central1".into();
        assert_eq!(
            setup_message(&non_global),
            Err(ConfigError::UnsupportedLocation)
        );

        let mut echo_live = live_cfg();
        echo_live.echo_target_language = true;
        assert_eq!(
            setup_message(&echo_live),
            Err(ConfigError::EchoUnsupportedInLive)
        );
    }

    #[test]
    fn audio_message_round_trips_pcm() {
        let msg = audio_message(&[1, -2, 300]);
        let v: Value = serde_json::from_str(&msg).unwrap();
        assert_eq!(
            v["realtimeInput"]["audio"]["mimeType"],
            "audio/pcm;rate=16000"
        );
        let data = v["realtimeInput"]["audio"]["data"].as_str().unwrap();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .unwrap();
        assert_eq!(&bytes, &[1, 0, 0xfe, 0xff, 0x2c, 0x01]);
        assert!(audio_stream_end_message().contains("audioStreamEnd"));
    }

    #[test]
    fn parses_setup_and_transcriptions_in_arrival_order() {
        let events = parse_server_message(r#"{"setupComplete":{}}"#).unwrap();
        assert_eq!(events, vec![ServerEvent::SetupComplete]);

        let events = parse_server_message(
            r#"{"serverContent":{"inputTranscription":{"text":"這是我們"},"outputTranscription":{"text":"This is us"}}}"#,
        )
        .unwrap();
        assert_eq!(
            events,
            vec![
                ServerEvent::InputTranscription("這是我們".into()),
                ServerEvent::OutputTranscription("This is us".into()),
            ]
        );
    }

    #[test]
    fn binary_frames_carry_utf8_json_and_decode_like_text_frames() {
        // 2026-12-01 实测：Vertex 服务端把 JSON 载荷放在二进制帧里下发（`setupComplete`
        // 为 85 字节 UTF-8 JSON），Text/Binary 必须等价解析。
        let wire = GeminiWire::from_setup("{}".into());
        let text = wire
            .decode(WireFrame::Text(r#"{"setupComplete":{}}"#.into()))
            .unwrap();
        let binary = wire
            .decode(WireFrame::Binary(br#"{"setupComplete":{}}"#.to_vec()))
            .unwrap();
        assert_eq!(binary, vec![ServerEvent::SetupComplete]);
        assert_eq!(binary, text);
    }

    #[test]
    fn binary_frames_parse_server_content_events() {
        let wire = GeminiWire::from_setup("{}".into());
        let events = wire
            .decode(WireFrame::Binary(
                r#"{"serverContent":{"inputTranscription":{"text":"這是我們"},"outputTranscription":{"text":"This is us"}}}"#
                    .as_bytes()
                    .to_vec(),
            ))
            .unwrap();
        assert_eq!(
            events,
            vec![
                ServerEvent::InputTranscription("這是我們".into()),
                ServerEvent::OutputTranscription("This is us".into()),
            ]
        );
    }

    #[test]
    fn binary_frames_must_be_utf8_json() {
        let wire = GeminiWire::from_setup("{}".into());
        assert_eq!(
            wire.decode(WireFrame::Binary(vec![0xff, 0xfe])),
            Err(ProtocolError)
        );
        // UTF-8 但不是 JSON：与文本路径一致，按协议错误处理。
        assert_eq!(
            wire.decode(WireFrame::Binary(b"not json".to_vec())),
            Err(ProtocolError)
        );
    }

    #[test]
    fn parses_audio_turn_interrupt_and_goaway() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&100i16.to_le_bytes());
        bytes.extend_from_slice(&(-200i16).to_le_bytes());
        let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
        let msg = format!(
            r#"{{"serverContent":{{"modelTurn":{{"parts":[{{"inlineData":{{"mimeType":"audio/pcm;rate=24000","data":"{b64}"}}}}]}},"turnComplete":true}}}}"#
        );
        let events = parse_server_message(&msg).unwrap();
        assert_eq!(
            events,
            vec![
                ServerEvent::Audio {
                    samples: vec![100, -200],
                    sample_rate: 24_000
                },
                ServerEvent::TurnComplete
            ]
        );

        let interrupted =
            parse_server_message(r#"{"serverContent":{"interrupted":true}}"#).unwrap();
        assert_eq!(interrupted, vec![ServerEvent::Interrupted]);

        let go = parse_server_message(r#"{"goAway":{"timeLeft":"10s"}}"#).unwrap();
        assert_eq!(
            go,
            vec![ServerEvent::GoAway {
                time_left: Some("10s".into())
            }]
        );

        let res = parse_server_message(
            r#"{"sessionResumptionUpdate":{"newHandle":"h1","resumable":true}}"#,
        )
        .unwrap();
        assert_eq!(
            res,
            vec![ServerEvent::SessionResumption {
                handle: "h1".into(),
                resumable: true
            }]
        );
    }

    #[test]
    fn goaway_time_left_parses_seconds_and_milliseconds_and_refuses_garbage() {
        assert_eq!(parse_time_left_ms("10s"), Some(10_000));
        assert_eq!(parse_time_left_ms(" 1500ms "), Some(1_500));
        assert_eq!(parse_time_left_ms("1.5s"), Some(1_500));
        assert_eq!(parse_time_left_ms("soon"), None);
        assert_eq!(parse_time_left_ms(""), None);
    }

    #[test]
    fn unknown_events_and_fields_are_ignored() {
        assert!(parse_server_message(r#"{"futureEvent":{"x":1}}"#)
            .unwrap()
            .is_empty());
        assert!(parse_server_message(r#"{"serverContent":{"future":1}}"#)
            .unwrap()
            .is_empty());
        assert_eq!(parse_server_message("not json"), Err(ProtocolError));
        assert_eq!(parse_server_message("[1]"), Err(ProtocolError));
    }

    #[test]
    fn debug_does_not_leak_transcript_or_handle() {
        let e = ServerEvent::InputTranscription("机密识别文本".into());
        assert_eq!(format!("{e:?}"), "InputTranscription(<6 chars>)");
        let e = ServerEvent::SessionResumption {
            handle: "secret-handle".into(),
            resumable: true,
        };
        assert!(!format!("{e:?}").contains("secret-handle"));
        let e = ServerEvent::Audio {
            samples: vec![7; 480],
            sample_rate: 24_000,
        };
        assert_eq!(format!("{e:?}"), "Audio(<480 samples, 24000 Hz>)");
    }

    #[test]
    fn usage_metadata_parses_top_level_and_nested_without_fabricating() {
        // 顶层裸回包。
        let ev = parse_server_message(
            r#"{"usageMetadata":{"promptTokenCount":120,"responseTokenCount":40}}"#,
        )
        .unwrap();
        assert_eq!(
            ev,
            vec![ServerEvent::Usage {
                audio_ms: None,
                in_tokens: Some(120),
                out_tokens: Some(40),
            }]
        );

        // 夹在 serverContent 里；out 用 candidatesTokenCount 别名。
        let ev = parse_server_message(
            r#"{"serverContent":{"usageMetadata":{"promptTokenCount":7,"candidatesTokenCount":3}}}"#,
        )
        .unwrap();
        assert_eq!(
            ev,
            vec![ServerEvent::Usage {
                audio_ms: None,
                in_tokens: Some(7),
                out_tokens: Some(3),
            }]
        );

        // 只有 totalTokenCount / 空对象：无法拆分 in/out，不产出事件（不编造）。
        assert!(
            parse_server_message(r#"{"usageMetadata":{"totalTokenCount":160}}"#)
                .unwrap()
                .is_empty()
        );
        assert!(parse_server_message(r#"{"usageMetadata":{}}"#)
            .unwrap()
            .is_empty());

        // 只有单向字段：另一向留 None（拿不到就空）。
        let ev = parse_server_message(r#"{"usageMetadata":{"promptTokenCount":5}}"#).unwrap();
        assert_eq!(
            ev,
            vec![ServerEvent::Usage {
                audio_ms: None,
                in_tokens: Some(5),
                out_tokens: None,
            }]
        );
    }

    #[test]
    fn mime_rate_parsing() {
        assert_eq!(parse_mime_rate("audio/pcm;rate=24000"), Some(24_000));
        assert_eq!(parse_mime_rate("audio/pcm"), None);
    }
}
