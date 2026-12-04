//! 豆包 AST 2.0（流式语音翻译）客户端协议。
//!
//! 真源（**全部来自字节跳动官方文档与官方 `protos.tar.gz` / Python demo**，未读任何第三方实现）：
//! - 接口地址与鉴权：火山方舟「同声传译 1.0」文档
//!   `https://www.volcengine.com/docs/doubao-voice/simultaneous-interpretation2-0-api-access-documentation`
//!   §非业务直接相关协议 / §鉴权 / §请求流程。
//! - 二进制载荷：官方 `products/understanding/ast/ast_service.proto`、`common/events.proto`、
//!   `common/rpcmeta.proto`、`products/understanding/base/au_base.proto`
//!   （`protos.tar.gz`；每条 WebSocket 二进制消息就是一个序列化的 `TranslateRequest` /
//!   `TranslateResponse`，**没有**额外帧头）。
//! - 事件号：`common/events.proto`（StartSession=100、TaskRequest=200、FinishSession=102、
//!   SessionStarted=150、SourceSubtitle*=650/651/652、TranslationSubtitle*=653/654/655、
//!   TTSResponse=352、UsageResponse=154、SessionFinished=152、SessionFailed=153、AudioMuted=250）。
//! - 音频：源 16kHz/16bit/mono `wav`+`raw`，建议 80ms 一包；目标 `pcm` 在 16000Hz 下是
//!   16bit 整型（24000Hz 是 32float，故本项目固定请求 16000）。
//! - 音色：目标为 zh/en 时可传两个公版音色；不传=复刻输入音频音色（隐私事实）。
//!
//! 与旧研究笔记 §9 的差异（以官方为准）：凭据**不在 URL query**，而在建连 HTTP 请求头
//! （`X-Api-Key` / `X-Api-App-Id`+`X-Api-Access-Key` / `X-Api-Resource-Id`）。这样 URL
//! 不含密钥，日志/错误串天然更安全；本模块仍额外做凭据脱敏，防止服务端回显。
//!
//! 日志红线：本模块的结构体 `Debug` 不输出凭据、转写文本或会议背景；`WireFrame::Binary`
//! 的 `Debug` 只输出字节数。

use std::collections::{BTreeMap, BTreeSet};

use prost::Message;

use crate::error::{LinkErrorKind, LinkFailure};
use crate::glossary::Glossary;
use crate::protocol::{ProtocolError, ServerEvent};
use crate::session::{Wire, WireFrame};

/// 官方接口地址（文档 §简介）。
pub const ENDPOINT: &str = "wss://openspeech.bytedance.com/api/v4/ast/v2/translate";
/// 固定资源 ID（文档 §鉴权）。
pub const RESOURCE_ID: &str = "volc.service_type.10053";
/// 源音频采样率（文档 §请求流程 → source_audio.rate：必须是 16000）。
pub const AUDIO_IN_RATE: u32 = 16_000;
/// 建议分片 80ms（文档 §发送音频数据-TaskRequest）。
pub const CHUNK_MS: u32 = 80;
pub const CHUNK_SAMPLES: usize = (AUDIO_IN_RATE as usize * CHUNK_MS as usize) / 1000;
/// 目标音频采样率：官方说明 pcm 在 16000Hz 下是 16bit 整型，24000Hz 下是 32float；
/// 本项目 `VoiceFrame` 契约是 `pcm_s16le`，因此固定 16000。
pub const AUDIO_OUT_RATE: u32 = 16_000;
/// 词典（`glossary_list` + `hot_words_list`）合计上限：票 15 要求 ≤200。
pub const MAX_DICT_ITEMS: usize = 200;
/// 成功状态码（`responseMeta.StatusCode`，语义同 HTTP 200）：0/缺省同样视为成功。
pub const OK_STATUS: i32 = 20_000_000;
/// 公版音色对应的 TTS 资源 ID（`req_params.tts_resource_id`，tag 8）。
/// 事实来源：对拍笔记第 7 行（竞品按音色目录的 `r` 字段映射 1→v1、2→v2）；缺这个字段时
/// 服务端可能静默回落到「复刻说话人音色」。
pub const TTS_RESOURCE_V1: &str = "seed-tts-1.0";
pub const TTS_RESOURCE_V2: &str = "seed-tts-2.0";

/// 两个公版音色（文档 §简介 / §请求流程 → speaker_id）。
pub const VOICE_FEMALE: &str = "zh_female_vv_uranus_bigtts";
pub const VOICE_MALE: &str = "zh_male_jingqiangkanye_emo_mars_bigtts";

/// 状态码是否为成功：0/缺省（proto3 默认值）或 [`OK_STATUS`]。
pub const fn is_ok(status: i32) -> bool {
    status == 0 || status == OK_STATUS
}

/// 音色 → 它运行的 TTS 资源 ID；未知音色返回 `None`（不猜）。
pub fn tts_resource_for(voice: &str) -> Option<&'static str> {
    match voice {
        VOICE_FEMALE => Some(TTS_RESOURCE_V2),
        VOICE_MALE => Some(TTS_RESOURCE_V1),
        _ => None,
    }
}

// 事件号（`common/events.proto`）。
const EV_START_SESSION: i32 = 100;
const EV_TASK_REQUEST: i32 = 200;
const EV_FINISH_SESSION: i32 = 102;
const EV_CONNECTION_FAILED: i32 = 51;
const EV_SESSION_STARTED: i32 = 150;
const EV_SESSION_FINISHED: i32 = 152;
const EV_SESSION_FAILED: i32 = 153;
const EV_USAGE: i32 = 154;
const EV_AUDIO_MUTED: i32 = 250;
const EV_TTS_RESPONSE: i32 = 352;
const EV_SOURCE_START: i32 = 650;
const EV_SOURCE_RESPONSE: i32 = 651;
const EV_SOURCE_END: i32 = 652;
const EV_TRANSLATION_START: i32 = 653;
const EV_TRANSLATION_RESPONSE: i32 = 654;
const EV_TRANSLATION_END: i32 = 655;

/// 豆包供应商内模式（`link.cloud.doubao.mode`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoubaoMode {
    /// 语音到语音：出译音。
    S2s,
    /// 语音到文本：只出字幕。
    S2t,
}

impl DoubaoMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::S2s => "s2s",
            Self::S2t => "s2t",
        }
    }
}

/// 客户端配置（由 `link.cloud.doubao.*` 映射）。
#[derive(Clone, PartialEq, Eq)]
pub struct DoubaoConfig {
    pub api_key: String,
    pub app_key: String,
    pub access_key: String,
    /// 固定音色；空 = 服务端默认复刻输入说话人音色（隐私事实，首次使用须告知）。
    pub voice: String,
    pub mode: DoubaoMode,
    pub source_language: String,
    pub target_language: String,
    pub glossary: Glossary,
}

// 红线 2：凭据与词表都是敏感内容，Debug 只给「是否设置」/条数。
impl std::fmt::Debug for DoubaoConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DoubaoConfig")
            .field(
                "api_key",
                &if self.api_key.is_empty() {
                    "<unset>"
                } else {
                    "<set>"
                },
            )
            .field(
                "app_key",
                &if self.app_key.is_empty() {
                    "<unset>"
                } else {
                    "<set>"
                },
            )
            .field(
                "access_key",
                &if self.access_key.is_empty() {
                    "<unset>"
                } else {
                    "<set>"
                },
            )
            .field("voice", &self.voice)
            .field("mode", &self.mode)
            .field("source_language", &self.source_language)
            .field("target_language", &self.target_language)
            .field("glossary", &self.glossary)
            .finish()
    }
}

/// 鉴权方式（新版控制台优先）。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Credential<'a> {
    /// 新版控制台：`X-Api-Key`。
    ApiKey(&'a str),
    /// 旧版控制台：`X-Api-App-Id` + `X-Api-Access-Key`。
    Legacy {
        app_key: &'a str,
        access_key: &'a str,
    },
}

impl std::fmt::Debug for Credential<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ApiKey(_) => f.write_str("Credential::ApiKey(<redacted>)"),
            Self::Legacy { .. } => f.write_str("Credential::Legacy(<redacted>)"),
        }
    }
}

/// 配置非法（映射 `E_LINK_AUTH`，提示去设置对应项；**不重试**）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoubaoConfigError {
    /// 三种凭据都没填。
    MissingCredential,
    MissingSourceLanguage,
    MissingTargetLanguage,
    BadLanguage,
    /// 非 zh/en 目标不支持公版音色；传了固定音色反而会静默变成复刻，必须拒绝。
    VoiceUnsupportedForTarget,
    /// 目标为 zh/en 但音色 id 不在官方两个公版音色里。
    UnknownVoice,
    /// s2s 模型要求中文在任一侧；否则到服务端才报 `group model ... not found`。
    S2sRequiresChinese,
}

impl DoubaoConfigError {
    pub const fn message(self) -> &'static str {
        match self {
            Self::MissingCredential => "未填写豆包凭据（API Key 或 App Key + Access Key）",
            Self::MissingSourceLanguage => "未设置源语言",
            Self::MissingTargetLanguage => "未设置目标语言",
            Self::BadLanguage => "语言代码不合法",
            Self::VoiceUnsupportedForTarget => "该目标语言不支持公版音色，请留空以复刻说话人音色",
            Self::UnknownVoice => "音色 ID 不是官方公版音色（zh_female_vv_uranus_bigtts / zh_male_jingqiangkanye_emo_mars_bigtts）",
            Self::S2sRequiresChinese => "语音到语音模式要求中文在任一侧；请改用语音到文本，或调整语言",
        }
    }
}

impl DoubaoConfig {
    pub fn new(
        api_key: impl Into<String>,
        source_language: impl Into<String>,
        target_language: impl Into<String>,
    ) -> Self {
        Self {
            api_key: api_key.into(),
            app_key: String::new(),
            access_key: String::new(),
            voice: String::new(),
            mode: DoubaoMode::S2s,
            source_language: source_language.into(),
            target_language: target_language.into(),
            glossary: Glossary::default(),
        }
    }

    /// 凭据三选一：新版 API Key 优先；否则旧版 App Key + Access Key。
    pub fn credential(&self) -> Option<Credential<'_>> {
        let api = self.api_key.trim();
        if !api.is_empty() {
            return Some(Credential::ApiKey(api));
        }
        let app = self.app_key.trim();
        let access = self.access_key.trim();
        if !app.is_empty() && !access.is_empty() {
            return Some(Credential::Legacy {
                app_key: app,
                access_key: access,
            });
        }
        None
    }

    /// 建连 HTTP 请求头。**不含任何凭据的日志输出**；调用方只把它交给 WebSocket 握手。
    pub fn headers(&self) -> Result<Vec<(&'static str, String)>, DoubaoConfigError> {
        let credential = self
            .credential()
            .ok_or(DoubaoConfigError::MissingCredential)?;
        let mut headers = vec![("X-Api-Resource-Id", RESOURCE_ID.to_owned())];
        match credential {
            Credential::ApiKey(key) => headers.push(("X-Api-Key", key.to_owned())),
            Credential::Legacy {
                app_key,
                access_key,
            } => {
                headers.push(("X-Api-App-Id", app_key.to_owned()));
                headers.push(("X-Api-Access-Key", access_key.to_owned()));
            }
        }
        Ok(headers)
    }

    /// 固定音色；空 = 复刻输入说话人音色。
    pub fn resolved_voice(&self) -> Option<&str> {
        let voice = self.voice.trim();
        if voice.is_empty() {
            None
        } else {
            Some(voice)
        }
    }

    /// 是否走「服务端默认复刻说话人音色」。首次使用必须在界面上明确告知并确认。
    /// 仅 s2s 有译音；s2t 不涉音色。
    pub fn voice_clones_input(&self) -> bool {
        self.mode == DoubaoMode::S2s && self.resolved_voice().is_none()
    }

    pub fn validate(&self) -> Result<(), DoubaoConfigError> {
        if self.credential().is_none() {
            return Err(DoubaoConfigError::MissingCredential);
        }
        if self.source_language.trim().is_empty() {
            return Err(DoubaoConfigError::MissingSourceLanguage);
        }
        if self.target_language.trim().is_empty() {
            return Err(DoubaoConfigError::MissingTargetLanguage);
        }
        if !is_language_tag(self.source_language.trim())
            || !is_language_tag(self.target_language.trim())
        {
            return Err(DoubaoConfigError::BadLanguage);
        }
        // 票 25 / 对拍第 7 行：s2s 模型只在「中文在任一侧」的组合里存在（zh↔en 等）；
        // 中文不在任一侧时服务端报 `group model ... not found`，用户看到的是网络错误。
        if self.mode == DoubaoMode::S2s
            && !is_chinese_language(self.source_language.trim())
            && !is_chinese_language(self.target_language.trim())
        {
            return Err(DoubaoConfigError::S2sRequiresChinese);
        }
        if let Some(voice) = self.resolved_voice() {
            // 文档：speaker_id 只在 s2s 生效；s2t 传了也会被忽略，不必因此拒绝连接。
            if self.mode == DoubaoMode::S2t {
                return Ok(());
            }
            // 文档：仅目标为 zh/en 时可传两个公版音色；其他目标传了会被当成「不支持」而静默复刻。
            if !is_public_voice_language(self.target_language.trim()) {
                return Err(DoubaoConfigError::VoiceUnsupportedForTarget);
            }
            if voice != VOICE_FEMALE && voice != VOICE_MALE {
                return Err(DoubaoConfigError::UnknownVoice);
            }
        }
        Ok(())
    }

    /// 把任意错误串里的凭据替换成 `***`。服务端理论上有回显可能，统一兜底。
    pub fn redact(&self, text: &str) -> String {
        redact(text, &[&self.api_key, &self.app_key, &self.access_key])
    }

    /// 本次会话词典投影：`glossary_list`（原文→译文）+ `hot_words_list`（原文热词），
    /// 合计 ≤ [`MAX_DICT_ITEMS`]，确定性截断；`ignored` 为未投递项数。
    pub fn project_corpus(&self) -> CorpusProjection {
        project_corpus(&self.glossary)
    }

    /// StartSession 载荷。`sequence` 由 `DoubaoWire` 逐帧递增（首帧=0）。
    pub fn encode_start(&self, session_id: &str, connection_id: &str, sequence: i32) -> Vec<u8> {
        let projection = self.project_corpus();
        let corpus = if projection.glossary_list.is_empty() && projection.hot_words.is_empty() {
            None
        } else {
            Some(pb::Corpus {
                hot_words_list: projection.hot_words,
                glossary_list: projection.glossary_list.into_iter().collect(),
                ..pb::Corpus::default()
            })
        };
        let target_audio = match self.mode {
            // 官方：s2s 时必填；pcm@16000 = 16bit 整型，正好是 VoiceFrame 的 pcm_s16le。
            DoubaoMode::S2s => Some(pb::Audio {
                format: "pcm".to_owned(),
                rate: AUDIO_OUT_RATE as i32,
                ..pb::Audio::default()
            }),
            DoubaoMode::S2t => None,
        };
        pb::TranslateRequest {
            request_meta: Some(request_meta(session_id, connection_id, sequence)),
            event: EV_START_SESSION,
            user: Some(pb::User {
                uid: "ptt-interpreter".to_owned(),
                did: "ptt-interpreter".to_owned(),
                ..pb::User::default()
            }),
            source_audio: Some(pb::Audio {
                format: "wav".to_owned(),
                codec: "raw".to_owned(),
                rate: AUDIO_IN_RATE as i32,
                bits: 16,
                channel: 1,
                ..pb::Audio::default()
            }),
            target_audio,
            request: Some(pb::ReqParams {
                mode: self.mode.as_str().to_owned(),
                source_language: self.source_language.trim().to_owned(),
                target_language: self.target_language.trim().to_owned(),
                speaker_id: match self.mode {
                    DoubaoMode::S2s => self.resolved_voice().unwrap_or("").to_owned(),
                    // s2t 不出译音，speaker_id 无意义：不发送，避免任何「隐式复刻」歧义。
                    DoubaoMode::S2t => String::new(),
                },
                // 票 25：固定音色必须带它的 TTS 资源 ID，否则服务端可能静默回落成复刻。
                tts_resource_id: match self.mode {
                    DoubaoMode::S2s => self
                        .resolved_voice()
                        .and_then(tts_resource_for)
                        .unwrap_or("")
                        .to_owned(),
                    DoubaoMode::S2t => String::new(),
                },
                corpus,
                ..pb::ReqParams::default()
            }),
            denoise: None,
        }
        .encode_to_vec()
    }

    /// TaskRequest 载荷：`binary_data` 是 16kHz/16bit/mono 原始 PCM。
    pub fn encode_audio(
        &self,
        session_id: &str,
        connection_id: &str,
        sequence: i32,
        pcm: &[i16],
    ) -> Vec<u8> {
        pb::TranslateRequest {
            request_meta: Some(request_meta(session_id, connection_id, sequence)),
            event: EV_TASK_REQUEST,
            source_audio: Some(pb::Audio {
                binary_data: pcm_to_bytes(pcm),
                ..pb::Audio::default()
            }),
            ..pb::TranslateRequest::default()
        }
        .encode_to_vec()
    }

    /// FinishSession 载荷（不带音频）。
    pub fn encode_finish(&self, session_id: &str, connection_id: &str, sequence: i32) -> Vec<u8> {
        pb::TranslateRequest {
            request_meta: Some(request_meta(session_id, connection_id, sequence)),
            event: EV_FINISH_SESSION,
            ..pb::TranslateRequest::default()
        }
        .encode_to_vec()
    }
}

/// 每一帧的 `requestMeta`。`rpcmeta.proto`：Endpoint / ResourceID 标 Required，
/// ConnectionID 在 WebSocket 上 Required，Sequence 逐帧递增（票 25）。
fn request_meta(session_id: &str, connection_id: &str, sequence: i32) -> pb::RequestMeta {
    pb::RequestMeta {
        endpoint: RESOURCE_ID.to_owned(),
        resource_id: RESOURCE_ID.to_owned(),
        connection_id: connection_id.to_owned(),
        session_id: session_id.to_owned(),
        sequence,
    }
}

/// 词典投影结果（与 `crate::glossary::Projection` 分开：豆包是 map + 热词列表两种形态）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CorpusProjection {
    pub glossary_list: BTreeMap<String, String>,
    pub hot_words: Vec<String>,
    pub ignored: usize,
}

impl CorpusProjection {
    pub fn is_empty(&self) -> bool {
        self.glossary_list.is_empty() && self.hot_words.is_empty()
    }
}

/// 只抄「思路」不抄代码：从我们自己的 [`Glossary`] 数据源确定性投影。
/// 每条术语的译文进 `glossary_list`；原文与「常被听成」进 `hot_words_list`。
fn project_corpus(glossary: &Glossary) -> CorpusProjection {
    let mut glossary_list = BTreeMap::new();
    let mut hot_words = Vec::new();
    let mut seen_hot = BTreeSet::new();
    let mut total = 0usize;
    let mut ignored = 0usize;

    for entry in &glossary.entries {
        let written = entry.written.trim();
        if written.is_empty() {
            ignored += 1;
            continue;
        }
        let translation = entry.translation.trim();
        if !translation.is_empty() {
            if total < MAX_DICT_ITEMS {
                glossary_list.insert(written.to_owned(), translation.to_owned());
                total += 1;
            } else {
                ignored += 1;
            }
        } else {
            ignored += 1;
        }
        for word in std::iter::once(written).chain(entry.misheard.iter().map(String::as_str)) {
            let word = word.trim();
            if word.is_empty() {
                continue;
            }
            if total >= MAX_DICT_ITEMS {
                ignored += 1;
                continue;
            }
            if seen_hot.insert(word.to_owned()) {
                hot_words.push(word.to_owned());
                total += 1;
            }
        }
    }

    // 会议背景没有官方字段可投递（`Corpus.context` 的 JSON 形态未在官方文档给出），如实忽略。
    if glossary.background.is_some() {
        ignored += 1;
    }
    CorpusProjection {
        glossary_list,
        hot_words,
        ignored,
    }
}

/// 脱敏：把 `secrets` 里所有非空值替换成 `***`。破坏性自检点：去掉循环，测试必红。
pub fn redact(text: &str, secrets: &[&str]) -> String {
    let mut out = text.to_owned();
    for secret in secrets {
        let secret = secret.trim();
        if !secret.is_empty() {
            out = out.replace(secret, "***");
        }
    }
    out
}

/// 解出的一帧：会话 ID（用于异会话丢弃）与统一事件。
pub struct DecodedFrame {
    /// `responseMeta.SessionID`；缺省/空串 = 服务端没给，不做异会话判定。
    pub session_id: Option<String>,
    pub events: Vec<ServerEvent>,
}

/// 把 `TranslateResponse` 字节解析成统一事件。未知事件返回空（向前兼容）。
///
/// 状态码语义（票 25 / 对拍第 4 行）：任何帧上的 `StatusCode` 非 OK 都是失败帧，
/// 不再只看事件号；`51` 是事件号（ConnectionFailed），绝不是状态码。
pub fn decode_response(bytes: &[u8]) -> Result<Vec<ServerEvent>, ProtocolError> {
    Ok(decode_frame(bytes)?.events)
}

/// 同 [`decode_response`]，额外带回 `responseMeta.SessionID` 供 `Wire` 做异会话丢弃。
pub fn decode_frame(bytes: &[u8]) -> Result<DecodedFrame, ProtocolError> {
    let response = pb::TranslateResponse::decode(bytes).map_err(|_| ProtocolError)?;
    let meta = response.response_meta.as_ref();
    let status_code = meta.map_or(0, |meta| meta.status_code);
    let session_id = meta
        .map(|meta| meta.session_id.clone())
        .filter(|sid| !sid.is_empty());
    if !is_ok(status_code) {
        // 失败帧的文本/音频不是正常内容：只上报状态码（不把服务端 message 带给上层）。
        return Ok(DecodedFrame {
            session_id,
            events: vec![ServerEvent::SessionFailed { status_code }],
        });
    }
    let start_ms = u32::try_from(response.start_time.max(0)).unwrap_or(0);
    let end_ms = u32::try_from(response.end_time.max(0)).unwrap_or(0);
    let speaker_id = non_empty(response.speaker_id);

    let events = match response.event {
        EV_SESSION_STARTED => vec![ServerEvent::SetupComplete],
        EV_SOURCE_START => vec![ServerEvent::SourceStart {
            start_ms,
            speaker_id,
            speaker_changed: response.spk_chg,
        }],
        EV_SOURCE_RESPONSE => text_event(&response.text)
            .map(ServerEvent::InputTranscription)
            .into_iter()
            .collect(),
        EV_SOURCE_END => vec![ServerEvent::SourceEnd {
            text: response.text,
            start_ms,
            end_ms,
            detected_language: response.detected_language.filter(|s| !s.is_empty()),
        }],
        EV_TRANSLATION_START => vec![ServerEvent::TranslationStart {
            start_ms,
            speaker_id,
            speaker_changed: response.spk_chg,
        }],
        EV_TRANSLATION_RESPONSE => text_event(&response.text)
            .map(ServerEvent::OutputTranscription)
            .into_iter()
            .collect(),
        EV_TRANSLATION_END => vec![ServerEvent::TranslationEnd {
            text: response.text,
            start_ms,
            end_ms,
        }],
        EV_TTS_RESPONSE => {
            let samples = bytes_to_pcm(&response.data);
            if samples.is_empty() {
                Vec::new()
            } else {
                vec![ServerEvent::Audio {
                    samples,
                    sample_rate: AUDIO_OUT_RATE,
                }]
            }
        }
        EV_USAGE => {
            let audio_ms = response
                .response_meta
                .as_ref()
                .and_then(|meta| meta.billing.as_ref())
                .map_or(0, |billing| billing.duration_msec.max(0));
            vec![ServerEvent::Usage {
                audio_ms: Some(u64::try_from(audio_ms).unwrap_or(0)),
                // 豆包按音频时长计费，不回报 token：留空（不估算）。
                in_tokens: None,
                out_tokens: None,
            }]
        }
        EV_AUDIO_MUTED => vec![ServerEvent::AudioMuted],
        EV_SESSION_FINISHED => vec![ServerEvent::SessionFinished],
        EV_SESSION_FAILED | EV_CONNECTION_FAILED => {
            vec![ServerEvent::SessionFailed { status_code }]
        }
        _ => Vec::new(),
    };
    Ok(DecodedFrame { session_id, events })
}

/// `SessionFailed.status_code` 的本地分类（不把服务端文本带给上层，避免任何回显风险）。
///
/// 语义（票 25 / 对拍第 4 行）：状态码 0/缺省或 20_000_000 是成功；8 位码里
/// `4xxxxxxx` 是客户端错（参数/配置，映射 `E_LINK_AUTH`、不重试），`5xxxxxxx` 是服务端错
/// （映射 `E_LINK_DROP`）。**不再**把事件号 `51` 当状态码匹配。
pub fn classify_session_failure(status_code: i32) -> LinkFailure {
    match status_code {
        // 官方错误码：请求参数无效 / 空音频 / 等包超时 / 音频格式不正确 → 配置错误，不重试。
        45_000_001 | 45_000_002 | 45_000_081 | 45_000_151 => LinkFailure::Config,
        // 服务过载。
        55_000_031 => LinkFailure::Rate,
        // 其余 8 位客户端错：配置/参数问题，不重试。
        code if (40_000_000..50_000_000).contains(&code) => LinkFailure::Config,
        // 服务端错与其他未知码：可重试分类；豆包无重连，运行时会直接降级。
        _ => LinkFailure::Drop(crate::error::DropReason::Closed),
    }
}

/// `classify_session_failure` 的错误码大类，供测试与日志使用。
pub fn failure_kind(status_code: i32) -> LinkErrorKind {
    classify_session_failure(status_code).kind()
}

fn text_event(text: &str) -> Option<String> {
    non_empty(text.to_owned())
}

fn non_empty(value: String) -> Option<String> {
    if value.is_empty() {
        None
    } else {
        Some(value)
    }
}

fn is_public_voice_language(language: &str) -> bool {
    matches!(language, "zh" | "en" | "zh-CN" | "en-US")
}

/// 语言标签是否中文（`zh`、`zh-CN`、`zh_TW` 等；大小写不敏感）。
fn is_chinese_language(language: &str) -> bool {
    let lower = language.to_ascii_lowercase();
    lower == "zh" || lower.starts_with("zh-") || lower.starts_with("zh_")
}

/// 宽松语言标签校验：字母/数字/连字符/下划线，1..=35。
fn is_language_tag(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 35
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn pcm_to_bytes(pcm: &[i16]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(pcm.len() * 2);
    for sample in pcm {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    bytes
}

fn bytes_to_pcm(bytes: &[u8]) -> Vec<i16> {
    let (pairs, _) = bytes.as_chunks::<2>();
    pairs.iter().map(|pair| i16::from_le_bytes(*pair)).collect()
}

/// 每条连接一个会话 ID（官方建议 UUID；这里用时间+进程内序号，避免新增 uuid 依赖）。
fn new_session_id() -> String {
    new_id("ptt")
}

/// 每条 WebSocket 连接一个连接 ID（`requestMeta.ConnectionID`，WebSocket 必填）。
fn new_connection_id() -> String {
    new_id("ptt-c")
}

fn new_id(prefix: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{nanos:x}-{seq:x}")
}

/// 豆包传输协议（`Wire` 实现）。
pub struct DoubaoWire {
    config: DoubaoConfig,
    session_id: String,
    connection_id: String,
    /// `requestMeta.Sequence`：Start=0，之后每帧 +1（含音频帧与 Finish）。
    sequence: std::cell::Cell<i32>,
}

impl DoubaoWire {
    pub fn new(config: DoubaoConfig) -> Self {
        Self {
            config,
            session_id: new_session_id(),
            connection_id: new_connection_id(),
            sequence: std::cell::Cell::new(0),
        }
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn connection_id(&self) -> &str {
        &self.connection_id
    }

    /// 取本帧的序号并推进。`Wire` 的编码方法只有 `&self`，用 `Cell` 记账。
    fn take_sequence(&self) -> i32 {
        let sequence = self.sequence.get();
        self.sequence.set(sequence.saturating_add(1));
        sequence
    }
}

impl std::fmt::Debug for DoubaoWire {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DoubaoWire")
            .field("config", &self.config)
            .field("session_id", &self.session_id)
            .field("connection_id", &self.connection_id)
            .finish()
    }
}

impl Wire for DoubaoWire {
    fn setup_frame(&self) -> WireFrame {
        WireFrame::Binary(self.config.encode_start(
            &self.session_id,
            &self.connection_id,
            self.take_sequence(),
        ))
    }

    fn audio_frame(&self, pcm: &[i16]) -> WireFrame {
        WireFrame::Binary(self.config.encode_audio(
            &self.session_id,
            &self.connection_id,
            self.take_sequence(),
            pcm,
        ))
    }

    fn end_frame(&self) -> WireFrame {
        WireFrame::Binary(self.config.encode_finish(
            &self.session_id,
            &self.connection_id,
            self.take_sequence(),
        ))
    }

    fn decode(&self, frame: WireFrame) -> Result<Vec<ServerEvent>, ProtocolError> {
        match frame {
            WireFrame::Binary(bytes) => {
                let decoded = decode_frame(&bytes)?;
                // 票 25 / 对拍「附 异会话帧」：SessionID 不是本会话 → 丢弃整帧。
                if decoded
                    .session_id
                    .as_deref()
                    .is_some_and(|sid| sid != self.session_id)
                {
                    return Ok(Vec::new());
                }
                Ok(decoded.events)
            }
            // 官方协议只发二进制 protobuf；文本帧不是合法载荷。
            WireFrame::Text(_) => Err(ProtocolError),
        }
    }

    fn failure(&self, event: &ServerEvent) -> Option<crate::error::LinkFailure> {
        match event {
            // 状态码已在 `decode_frame` 里过 `is_ok`；这里只做本地分类（4/5 前缀）。
            ServerEvent::SessionFailed { status_code } => {
                Some(classify_session_failure(*status_code))
            }
            _ => None,
        }
    }

    fn is_ready(&self, event: &ServerEvent) -> bool {
        matches!(event, ServerEvent::SetupComplete)
    }
}

/// 官方 protobuf 消息（按 `protos.tar.gz` 手写 tag；不引入 protoc）。
pub mod pb {
    use prost::Message;

    #[derive(Clone, PartialEq, Message)]
    pub struct RequestMeta {
        #[prost(string, tag = "1")]
        pub endpoint: String,
        #[prost(string, tag = "4")]
        pub resource_id: String,
        #[prost(string, tag = "5")]
        pub connection_id: String,
        #[prost(string, tag = "6")]
        pub session_id: String,
        #[prost(int32, tag = "7")]
        pub sequence: i32,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct ResponseMeta {
        #[prost(string, tag = "1")]
        pub session_id: String,
        #[prost(int32, tag = "2")]
        pub sequence: i32,
        #[prost(int32, tag = "3")]
        pub status_code: i32,
        #[prost(string, tag = "4")]
        pub message: String,
        #[prost(message, optional, tag = "5")]
        pub billing: Option<Billing>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct BillingItem {
        #[prost(string, tag = "1")]
        pub unit: String,
        #[prost(float, tag = "2")]
        pub quantity: f32,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct Billing {
        #[prost(message, repeated, tag = "1")]
        pub items: Vec<BillingItem>,
        #[prost(int64, tag = "2")]
        pub duration_msec: i64,
        #[prost(int64, tag = "3")]
        pub word_count: i64,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct User {
        #[prost(string, tag = "1")]
        pub uid: String,
        #[prost(string, tag = "2")]
        pub did: String,
        #[prost(string, tag = "3")]
        pub platform: String,
        #[prost(string, tag = "4")]
        pub sdk_version: String,
        #[prost(string, tag = "5")]
        pub app_version: String,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct Audio {
        #[prost(string, tag = "1")]
        pub data: String,
        #[prost(string, tag = "2")]
        pub url: String,
        #[prost(string, tag = "3")]
        pub url_type: String,
        #[prost(string, tag = "4")]
        pub format: String,
        #[prost(string, tag = "5")]
        pub codec: String,
        #[prost(string, tag = "6")]
        pub language: String,
        #[prost(int32, tag = "7")]
        pub rate: i32,
        #[prost(int32, tag = "8")]
        pub bits: i32,
        #[prost(int32, tag = "9")]
        pub channel: i32,
        #[prost(string, tag = "10")]
        pub tos_bucket: String,
        #[prost(string, tag = "11")]
        pub tos_access_key: String,
        #[prost(string, tag = "12")]
        pub audio_tos_object: String,
        #[prost(string, tag = "13")]
        pub role_trn: String,
        #[prost(bytes = "vec", tag = "14")]
        pub binary_data: Vec<u8>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct Corpus {
        #[prost(string, tag = "1")]
        pub context: String,
        #[prost(string, tag = "2")]
        pub boosting_table_id: String,
        #[prost(string, tag = "3")]
        pub boosting_table_name: String,
        #[prost(string, tag = "4")]
        pub boosting_id: String,
        #[prost(string, tag = "5")]
        pub nnlm_id: String,
        #[prost(string, tag = "6")]
        pub correct_table_id: String,
        #[prost(string, tag = "7")]
        pub correct_table_name: String,
        #[prost(string, tag = "8")]
        pub punc_hot_words: String,
        #[prost(string, repeated, tag = "9")]
        pub hot_words_list: Vec<String>,
        #[prost(map = "string, string", tag = "10")]
        pub glossary_list: std::collections::HashMap<String, String>,
        #[prost(string, tag = "11")]
        pub correct_words: String,
        #[prost(string, tag = "12")]
        pub regex_correct_table_id: String,
        #[prost(string, tag = "13")]
        pub regex_correct_table_name: String,
        #[prost(string, tag = "14")]
        pub glossary_table_id: String,
        #[prost(string, tag = "15")]
        pub glossary_table_name: String,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct ReqParams {
        #[prost(string, tag = "1")]
        pub mode: String,
        #[prost(string, tag = "2")]
        pub source_language: String,
        #[prost(string, tag = "3")]
        pub target_language: String,
        #[prost(string, tag = "4")]
        pub speaker_id: String,
        #[prost(int32, tag = "5")]
        pub speech_rate: i32,
        #[prost(bool, optional, tag = "6")]
        pub enable_source_language_detect: Option<bool>,
        #[prost(bool, tag = "7")]
        pub is_custom_speaker: bool,
        #[prost(string, tag = "8")]
        pub tts_resource_id: String,
        #[prost(string, tag = "80")]
        pub extra: String,
        #[prost(message, optional, tag = "100")]
        pub corpus: Option<Corpus>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct TranslateRequest {
        #[prost(message, optional, tag = "1")]
        pub request_meta: Option<RequestMeta>,
        #[prost(int32, tag = "2")]
        pub event: i32,
        #[prost(message, optional, tag = "3")]
        pub user: Option<User>,
        #[prost(message, optional, tag = "4")]
        pub source_audio: Option<Audio>,
        #[prost(message, optional, tag = "5")]
        pub target_audio: Option<Audio>,
        #[prost(message, optional, tag = "6")]
        pub request: Option<ReqParams>,
        #[prost(bool, optional, tag = "7")]
        pub denoise: Option<bool>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct TranslateResponse {
        #[prost(message, optional, tag = "1")]
        pub response_meta: Option<ResponseMeta>,
        #[prost(int32, tag = "2")]
        pub event: i32,
        #[prost(bytes = "vec", tag = "3")]
        pub data: Vec<u8>,
        #[prost(string, tag = "4")]
        pub text: String,
        #[prost(int32, tag = "5")]
        pub start_time: i32,
        #[prost(int32, tag = "6")]
        pub end_time: i32,
        #[prost(bool, tag = "7")]
        pub spk_chg: bool,
        #[prost(int32, tag = "8")]
        pub muted_duration_ms: i32,
        #[prost(string, tag = "9")]
        pub speaker_id: String,
        #[prost(string, optional, tag = "10")]
        pub detected_language: Option<String>,
        #[prost(double, optional, tag = "11")]
        pub language_confidence: Option<f64>,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> DoubaoConfig {
        let mut c = DoubaoConfig::new("secret-api-key", "zh", "en");
        c.app_key = "legacy-app".into();
        c.access_key = "legacy-access".into();
        c
    }

    #[test]
    fn constants_match_official_docs() {
        assert_eq!(
            ENDPOINT,
            "wss://openspeech.bytedance.com/api/v4/ast/v2/translate"
        );
        assert_eq!(RESOURCE_ID, "volc.service_type.10053");
        assert_eq!(AUDIO_IN_RATE, 16_000);
        assert_eq!(AUDIO_OUT_RATE, 16_000);
        assert_eq!(CHUNK_MS, 80);
        assert_eq!(CHUNK_SAMPLES, 1_280);
        assert_eq!(MAX_DICT_ITEMS, 200);
    }

    #[test]
    fn debug_never_prints_credentials_or_glossary() {
        let mut c = cfg();
        c.glossary.entries.push(crate::glossary::GlossaryEntry {
            written: "机密术语".into(),
            translation: "secret term".into(),
            misheard: vec![],
        });
        c.glossary.background = Some("并购会议".into());
        let s = format!("{c:?}");
        assert!(!s.contains("secret-api-key"), "{s}");
        assert!(
            !s.contains("legacy-app") && !s.contains("legacy-access"),
            "{s}"
        );
        assert!(!s.contains("机密术语") && !s.contains("secret term"), "{s}");
        assert!(!s.contains("并购会议"), "{s}");
        assert!(s.contains("api_key"), "结构仍可见：{s}");
    }

    #[test]
    fn redaction_removes_every_credential() {
        // 破坏性自检：删掉 `redact` 里的 replace 循环，本测试必红。
        let c = cfg();
        let message = "auth failed for secret-api-key / legacy-app / legacy-access";
        let redacted = c.redact(message);
        assert!(!redacted.contains("secret-api-key"), "{redacted}");
        assert!(!redacted.contains("legacy-app"), "{redacted}");
        assert!(!redacted.contains("legacy-access"), "{redacted}");
        assert!(redacted.contains("***"), "{redacted}");
        // 空凭据不得把任意文本打成 ***。
        assert_eq!(redact("hello", &[""]), "hello");
    }

    #[test]
    fn credential_prefers_new_console_api_key_then_legacy() {
        let c = cfg();
        assert_eq!(c.credential(), Some(Credential::ApiKey("secret-api-key")));
        let headers = c.headers().expect("credential");
        assert!(headers.contains(&("X-Api-Key", "secret-api-key".to_owned())));
        assert!(headers.contains(&("X-Api-Resource-Id", RESOURCE_ID.to_owned())));
        assert!(!headers.iter().any(|(k, _)| *k == "X-Api-App-Id"));

        let mut legacy = c.clone();
        legacy.api_key.clear();
        assert_eq!(
            legacy.credential(),
            Some(Credential::Legacy {
                app_key: "legacy-app",
                access_key: "legacy-access"
            })
        );
        let headers = legacy.headers().expect("credential");
        assert!(headers.contains(&("X-Api-App-Id", "legacy-app".to_owned())));
        assert!(headers.contains(&("X-Api-Access-Key", "legacy-access".to_owned())));

        let mut missing = legacy.clone();
        missing.access_key.clear();
        assert_eq!(missing.credential(), None);
        assert_eq!(
            missing.validate(),
            Err(DoubaoConfigError::MissingCredential)
        );
        assert!(!format!("{:?}", Credential::ApiKey("secret-api-key")).contains("secret-api-key"));
    }

    #[test]
    fn url_has_no_credentials() {
        // 官方文档：凭据走 HTTP header；URL 必须保持干净。
        assert!(!ENDPOINT.contains("api_key") && !ENDPOINT.contains('?'));
    }

    #[test]
    fn voice_policy_marks_cloning_and_rejects_unsupported_combinations() {
        let mut c = cfg();
        assert!(c.voice_clones_input(), "空 voice = 复刻说话人音色");
        assert_eq!(c.resolved_voice(), None);
        assert_eq!(c.validate(), Ok(()));

        c.voice = VOICE_FEMALE.into();
        assert!(!c.voice_clones_input());
        assert_eq!(c.validate(), Ok(()));

        c.voice = "not-a-public-voice".into();
        assert_eq!(c.validate(), Err(DoubaoConfigError::UnknownVoice));

        // 非 zh/en 目标不支持公版音色；传固定音色会被服务端静默改成复刻，必须拒绝。
        let mut other = cfg();
        other.target_language = "ja".into();
        other.voice = VOICE_MALE.into();
        assert_eq!(
            other.validate(),
            Err(DoubaoConfigError::VoiceUnsupportedForTarget)
        );
        other.voice.clear();
        assert_eq!(other.validate(), Ok(()));
        assert!(other.voice_clones_input());
    }

    #[test]
    fn language_validation_rejects_empty_and_garbage() {
        let mut c = cfg();
        c.target_language.clear();
        assert_eq!(c.validate(), Err(DoubaoConfigError::MissingTargetLanguage));
        c.target_language = "not a language!".into();
        assert_eq!(c.validate(), Err(DoubaoConfigError::BadLanguage));
    }

    #[test]
    fn corpus_projection_shares_glossary_data_and_caps_at_200_items() {
        let mut c = cfg();
        let mut total = 0usize;
        for i in 0..150 {
            c.glossary.entries.push(crate::glossary::GlossaryEntry {
                written: format!("w{i}"),
                translation: format!("t{i}"),
                misheard: vec![format!("m{i}")],
            });
            // 每条：1 个 glossary 对 + 2 个热词 = 3 项；150 条超过 200。
            total += 3;
        }
        let p = c.project_corpus();
        let items = p.glossary_list.len() + p.hot_words.len();
        assert!(
            items <= MAX_DICT_ITEMS,
            "合计 {items} 超过 {MAX_DICT_ITEMS}"
        );
        assert!(p.ignored > 0, "被截断的项要上报");
        assert_eq!(p.glossary_list.get("w0").map(String::as_str), Some("t0"));
        assert!(p.hot_words.contains(&"w0".to_owned()));
        assert!(p.hot_words.contains(&"m0".to_owned()));
        assert!(total > MAX_DICT_ITEMS);
    }

    #[test]
    fn corpus_projection_reports_background_as_ignored_and_never_sends_it() {
        // path-review-1201/09：真实输入带会议背景 → 投影如实计入 ignored，语料里没有背景字段。
        let mut c = cfg();
        c.glossary.background = Some("并购会议".into());
        let p = c.project_corpus();
        assert!(p.is_empty(), "没有词条时只剩背景，也不能投递任何语料");
        assert_eq!(p.ignored, 1, "被丢弃的背景必须计入 ignored");
    }

    #[test]
    fn corpus_projection_is_deterministic() {
        let mut c = cfg();
        for i in 0..10 {
            c.glossary.entries.push(crate::glossary::GlossaryEntry {
                written: format!("w{i}"),
                translation: format!("t{i}"),
                misheard: vec![],
            });
        }
        assert_eq!(c.project_corpus(), c.project_corpus());
    }

    #[test]
    fn session_failure_mapping_never_retries_auth_or_config() {
        // 4xxxxxxx = 客户端错（映射 E_LINK_AUTH、不重试）；5xxxxxxx = 服务端错（E_LINK_DROP）。
        assert_eq!(failure_kind(40_000_000), LinkErrorKind::Auth);
        assert_eq!(failure_kind(45_000_001), LinkErrorKind::Auth);
        assert_eq!(failure_kind(49_999_999), LinkErrorKind::Auth);
        assert_eq!(failure_kind(50_000_000), LinkErrorKind::Drop);
        assert_eq!(failure_kind(55_000_031), LinkErrorKind::Rate);
        assert_eq!(failure_kind(55_000_000), LinkErrorKind::Drop);
        // 51 是事件号（ConnectionFailed），不是状态码：不得再被当成鉴权失败。
        assert_eq!(failure_kind(51), LinkErrorKind::Drop);
        assert!(!classify_session_failure(45_000_001).retryable());
    }

    #[test]
    fn status_ok_is_zero_or_twenty_million() {
        assert!(is_ok(0));
        assert!(is_ok(OK_STATUS));
        assert!(!is_ok(45_000_001));
        assert!(!is_ok(20_000_001));
    }

    #[test]
    fn s2s_requires_chinese_on_one_side_but_s2t_does_not() {
        let mut c = cfg();
        c.source_language = "ko".into();
        c.target_language = "en".into();
        assert_eq!(c.validate(), Err(DoubaoConfigError::S2sRequiresChinese));
        // s2t 不跑 s2s 模型，不做这道门。
        c.mode = DoubaoMode::S2t;
        assert_eq!(c.validate(), Ok(()));
        for (source, target) in [("zh", "en"), ("ja", "zh-CN"), ("zh_TW", "ko")] {
            let mut c = cfg();
            c.source_language = source.into();
            c.target_language = target.into();
            assert_eq!(c.validate(), Ok(()), "{source}→{target} 中文在任一侧");
        }
    }

    #[test]
    fn public_voices_carry_their_tts_resource_id() {
        assert_eq!(tts_resource_for(VOICE_FEMALE), Some(TTS_RESOURCE_V2));
        assert_eq!(tts_resource_for(VOICE_MALE), Some(TTS_RESOURCE_V1));
        assert_eq!(tts_resource_for("not-a-voice"), None);
    }
}
