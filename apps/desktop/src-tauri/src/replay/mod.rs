//! 离线回放（票 #135）：把一场已录制的 WAV 重新分段，按所选模式重跑识别/翻译。
//!
//! 契约见 `spec/ipc/21-offline-replay.md`。要点：
//! - 只读原录音，输出永远写到旁边的 `.replay-<run>.jsonl` / `.meta.json`，绝不覆盖输入。
//! - VAD 参数由调用方每次现传（默认 [`ptt_audio::VadConfig::default`]），不改任何全局默认值。
//! - 回放使用独立的 VAD / 识别实例，和实时会话互不影响。
//! - 每写完一句即 `flush`；中断保留已产出结果，可从 `next_index` 续跑或丢弃。

mod hub;
mod runner;
mod wav;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use ptt_audio::VadConfig;
use serde::{Deserialize, Serialize};

pub use hub::{ReplayHub, ReplayRunDto, ReplayStatusDto};
pub use runner::run_replay;
pub use wav::{probe_wav, PcmStream, WavInfo, WavSegments};

pub use ptt_audio::VadEngine;

/// 回放统一按 16 kHz 单声道处理（与实时链路一致）。
pub const REPLAY_SAMPLE_RATE: u32 = 16_000;
/// 保留期取值边界（`privacy.audio_retention_hours`）。
pub const RETENTION_HOURS_MIN: i64 = 1;
pub const RETENTION_HOURS_MAX: i64 = 168;

/// 回放模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplayMode {
    /// 只重跑翻译：复用上次回放 `.jsonl` 里的识别文本，不进入 ASR。
    TranslateOnly,
    /// 重跑分段 + 识别 + 翻译。
    RecognizeTranslate,
    /// 在识别 + 翻译之外再尝试说话人标注。
    Everything,
}

impl ReplayMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "translate_only" => Some(Self::TranslateOnly),
            "recognize_translate" => Some(Self::RecognizeTranslate),
            "everything" => Some(Self::Everything),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::TranslateOnly => "translate_only",
            Self::RecognizeTranslate => "recognize_translate",
            Self::Everything => "everything",
        }
    }

    pub fn needs_asr(self) -> bool {
        !matches!(self, Self::TranslateOnly)
    }
}

/// 一次回放用到的非音频设置（全部来自调用时刻的配置快照）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplaySettings {
    pub retention_hours: u32,
    pub src_lang: String,
    pub dst_lang: String,
    pub context_turns: usize,
    pub context_max_chars: usize,
}

impl Default for ReplaySettings {
    fn default() -> Self {
        Self {
            retention_hours: 24,
            src_lang: "en".to_string(),
            dst_lang: "zh".to_string(),
            context_turns: 8,
            context_max_chars: 1200,
        }
    }
}

/// 续跑目标：同一组输出文件与已写出的句数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayResume {
    pub next_index: u64,
}

/// 一次回放的输入与输出位置。
#[derive(Debug, Clone)]
pub struct ReplayRunRequest {
    pub run_id: String,
    pub wav: PathBuf,
    pub mode: ReplayMode,
    pub transcript: Option<PathBuf>,
    pub vad: VadConfig,
    pub settings: ReplaySettings,
    pub now_ms: i64,
    pub output_jsonl: PathBuf,
    pub output_meta: PathBuf,
    pub resume: Option<ReplayResume>,
}

/// 逐句结果。`Debug` 只输出字符数（日志不写识别/翻译文本）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayLine {
    pub index: u64,
    pub start_sample: u64,
    pub start_ms: u64,
    pub end_ms: u64,
    pub forced: bool,
    pub speaker: Option<String>,
    pub raw: String,
    pub translated: String,
}

impl std::fmt::Debug for ReplayLine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReplayLine")
            .field("index", &self.index)
            .field("start_ms", &self.start_ms)
            .field("end_ms", &self.end_ms)
            .field("forced", &self.forced)
            .field("speaker", &self.speaker)
            .field("raw_chars", &self.raw.chars().count())
            .field("translated_chars", &self.translated.chars().count())
            .finish()
    }
}

/// 回放状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplayState {
    Running,
    Complete,
    Interrupted,
    Failed,
}

impl ReplayState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Complete => "complete",
            Self::Interrupted => "interrupted",
            Self::Failed => "failed",
        }
    }
}

/// 元数据里固定的 VAD 参数快照（回放用了什么，一眼可查）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VadMeta {
    pub sample_rate: u32,
    pub threshold: f32,
    pub hysteresis: f32,
    pub smooth_frames: usize,
    pub min_silence_s: f32,
    pub end_grace_ms: u32,
    pub speech_pad_s: f32,
    pub max_speech_s: f32,
    pub min_speech_s: f32,
    pub force_window_s: f32,
}

impl From<&VadConfig> for VadMeta {
    fn from(c: &VadConfig) -> Self {
        Self {
            sample_rate: c.sample_rate,
            threshold: c.threshold,
            hysteresis: c.hysteresis,
            smooth_frames: c.smooth_frames,
            min_silence_s: c.min_silence_s,
            end_grace_ms: c.end_grace_ms,
            speech_pad_s: c.speech_pad_s,
            max_speech_s: c.max_speech_s,
            min_speech_s: c.min_speech_s,
            force_window_s: c.force_window_s,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LangMeta {
    pub src: String,
    pub dst: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextMeta {
    pub turns: usize,
    pub max_chars: usize,
}

/// 回放元数据（时间 + 用到的设置，Work item 3）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplayMeta {
    pub schema: u32,
    pub run_id: String,
    pub source_wav: String,
    pub source_bytes: u64,
    pub created_at_ms: i64,
    pub finished_at_ms: Option<i64>,
    pub state: ReplayState,
    pub mode: String,
    pub next_index: u64,
    pub line_count: u64,
    pub vad: VadMeta,
    pub lang: LangMeta,
    pub context: ContextMeta,
    /// `on` / `off` / `unavailable`。
    pub diarization: String,
    pub output: String,
    pub failure: Option<String>,
}

/// 回放错误。消息可给用户看，不含识别/翻译文本与路径。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReplayError {
    #[error("只支持 WAV（16 kHz 单声道）音频，收到的是 {0}")]
    UnsupportedFormat(String),
    #[error("找不到这段录音文件")]
    Missing,
    #[error("这场录音已超过保留期（{hours} 小时），不能回放")]
    Expired { hours: u32 },
    #[error("翻译-only 回放需要上次的识别结果（.jsonl）")]
    TranscriptMissing,
    #[error("回放需要单独启动；同一场录音已有回放在跑")]
    Running,
    #[error("当前状态不能这样操作")]
    BadState,
    #[error("找不到这次回放")]
    NotFound,
    #[error("回放时读不了这个文件")]
    Io,
    #[error("WAV 解码失败")]
    Decode,
    #[error("语音识别出错")]
    Asr,
    #[error("翻译失败")]
    Translate,
}

impl ReplayError {
    /// 给 IPC 的 `detail` 代号（不含文本）。
    pub fn detail_code(&self) -> &'static str {
        match self {
            Self::UnsupportedFormat(_) => "invalid:unsupported_format",
            Self::Missing => "invalid:missing",
            Self::Expired { .. } => "invalid:expired",
            Self::TranscriptMissing => "invalid:transcript_missing",
            Self::Running => "invalid:replay_running",
            Self::BadState => "invalid:replay_state",
            Self::NotFound => "not_found:replay_run",
            Self::Io => "replay_io",
            Self::Decode => "replay_decode",
            Self::Asr => "replay_asr_failed",
            Self::Translate => "replay_translate_failed",
        }
    }
}

/// 回放不可用的原因（探活结果，界面据此禁用入口并说明理由）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplayDisabled {
    Missing,
    Expired,
    UnsupportedFormat,
    TranscriptMissing,
}

impl ReplayDisabled {
    pub fn code(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Expired => "expired",
            Self::UnsupportedFormat => "unsupported_format",
            Self::TranscriptMissing => "transcript_missing",
        }
    }

    pub fn message(self, retention_hours: u32, detail: Option<&str>) -> String {
        match self {
            Self::Missing => "找不到这段录音文件。".to_string(),
            Self::Expired => format!("这场录音已超过保留期（{retention_hours} 小时），不能回放。"),
            Self::UnsupportedFormat => {
                let extra = detail.map(|d| format!("（{d}）")).unwrap_or_default();
                format!("只支持 WAV（16 kHz 单声道）音频{extra}。")
            }
            Self::TranscriptMissing => {
                "翻译-only 回放需要上次的识别结果（.jsonl）；这个录音还没有可用的转写。".to_string()
            }
        }
    }
}

/// 探活结果。`enabled=false` 时 `reason` 与 `message` 必填。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayProbe {
    pub enabled: bool,
    pub reason: Option<ReplayDisabled>,
    pub message: Option<String>,
    pub detail: Option<String>,
    pub recorded_at_ms: i64,
    pub expires_at_ms: i64,
    pub retention_hours: u32,
    pub duration_ms: u64,
    pub sample_rate: u32,
    pub channels: u16,
}

fn mtime_ms(path: &Path) -> Option<i64> {
    let t = fs::metadata(path).ok()?.modified().ok()?;
    let d = t.duration_since(std::time::UNIX_EPOCH).ok()?;
    i64::try_from(d.as_millis()).ok()
}

fn disabled(
    reason: ReplayDisabled,
    detail: Option<String>,
    recorded_at_ms: i64,
    expires_at_ms: i64,
    retention_hours: u32,
) -> ReplayProbe {
    ReplayProbe {
        enabled: false,
        reason: Some(reason),
        message: Some(reason.message(retention_hours, detail.as_deref())),
        detail,
        recorded_at_ms,
        expires_at_ms,
        retention_hours,
        duration_ms: 0,
        sample_rate: 0,
        channels: 0,
    }
}

/// 判断一段录音能否回放（只读，不创建任何文件）。
pub fn probe_recording(
    path: &Path,
    transcript: Option<&Path>,
    mode: ReplayMode,
    retention_hours: u32,
    now_ms: i64,
) -> ReplayProbe {
    let hours = retention_hours.clamp(RETENTION_HOURS_MIN as u32, RETENTION_HOURS_MAX as u32);
    if !path.is_file() {
        return disabled(ReplayDisabled::Missing, None, 0, 0, hours);
    }
    let recorded_at = mtime_ms(path).unwrap_or(now_ms);
    let expires_at = recorded_at.saturating_add(i64::from(hours) * 3_600_000);
    let info = match probe_wav(path) {
        Ok(i) => i,
        Err(ReplayError::UnsupportedFormat(detail)) => {
            return disabled(
                ReplayDisabled::UnsupportedFormat,
                Some(detail),
                recorded_at,
                expires_at,
                hours,
            )
        }
        Err(_) => {
            return disabled(
                ReplayDisabled::Missing,
                None,
                recorded_at,
                expires_at,
                hours,
            )
        }
    };
    if now_ms >= expires_at {
        return disabled(
            ReplayDisabled::Expired,
            None,
            recorded_at,
            expires_at,
            hours,
        );
    }
    if mode == ReplayMode::TranslateOnly && transcript.is_none_or(|t| !t.is_file()) {
        return disabled(
            ReplayDisabled::TranscriptMissing,
            None,
            recorded_at,
            expires_at,
            hours,
        );
    }
    ReplayProbe {
        enabled: true,
        reason: None,
        message: None,
        detail: None,
        recorded_at_ms: recorded_at,
        expires_at_ms: expires_at,
        retention_hours: hours,
        duration_ms: info.duration_ms(),
        sample_rate: info.sample_rate,
        channels: info.channels,
    }
}

/// 上次回放 `.jsonl` 的一行（翻译-only 的输入）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredLine {
    pub index: u64,
    #[serde(default)]
    pub start_sample: u64,
    #[serde(default)]
    pub start_ms: u64,
    #[serde(default)]
    pub end_ms: u64,
    #[serde(default)]
    pub forced: bool,
    #[serde(default)]
    pub speaker: Option<String>,
    pub raw: String,
    #[serde(default)]
    pub translated: String,
}

/// 读上次回放的 `.jsonl`；坏行直接报解码失败（不猜、不跳过）。
pub fn read_transcript(path: &Path) -> Result<Vec<StoredLine>, ReplayError> {
    let text = fs::read_to_string(path).map_err(|_| ReplayError::Io)?;
    let mut out = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let stored: StoredLine = serde_json::from_str(line).map_err(|_| ReplayError::Decode)?;
        out.push(stored);
    }
    Ok(out)
}

/// 当前回放的取消开关。
#[derive(Debug, Default)]
pub struct ReplayControl {
    cancel: AtomicBool,
}

impl ReplayControl {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    pub fn reset(&self) {
        self.cancel.store(false, Ordering::SeqCst);
    }
}

/// 识别端口（回放线程同步调用）。
pub trait ReplayRecognizer: Send {
    fn recognize(&mut self, samples: &[f32]) -> Result<String, ReplayError>;
}

/// 翻译端口。
pub trait ReplayTranslator: Send + Sync {
    fn translate(&self, input: &ReplayTranslateInput) -> Result<String, ReplayError>;
}

/// 说话人标注端口（`everything` 模式可选）。
pub trait ReplayDiarizer: Send {
    /// `index` = 本次回放的句号（与 `.jsonl` 的 `index` 一致），供标注器按句记账。
    fn label(&mut self, index: u64, samples: &[f32]) -> Option<String>;
}

/// 一次翻译的输入。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayTranslateInput {
    pub index: u64,
    pub text: String,
    pub speaker: Option<String>,
    pub history: Vec<ptt_translate::ContextTurn>,
}

/// 一次回放的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayOutcome {
    pub output_jsonl: PathBuf,
    pub output_meta: PathBuf,
    pub lines_written: u64,
    pub state: ReplayState,
}

/// 丢弃一次回放的产物：只删本模块生成的 `.replay-*` 文件，不碰原录音/原转写。
pub fn discard_outputs(jsonl: &Path, meta: &Path) -> Result<(), ReplayError> {
    for p in [jsonl, meta] {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        if !name.contains(".replay-") {
            return Err(ReplayError::BadState);
        }
        match fs::remove_file(p) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(ReplayError::Io),
        }
    }
    Ok(())
}
