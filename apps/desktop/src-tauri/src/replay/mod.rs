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
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use ptt_audio::VadConfig;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub use hub::{ReplayCurrentDto, ReplayHub, ReplayRunDto, ReplayStatusDto};
pub use runner::run_replay;
pub use wav::{probe_wav, PcmStream, WavInfo, WavSegments};

pub use ptt_audio::VadEngine;

/// 回放统一按 16 kHz 单声道处理（与实时链路一致）。
pub const REPLAY_SAMPLE_RATE: u32 = 16_000;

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

/// 这次回放说话人标注的处境：`off`（模式不做）/`on`（有可用标注器）/`unavailable`（要标注但没有）。
/// `status` 与 `.meta.json` 共用这一处判定，免得两边各算一套。
pub fn diarization_state(mode: ReplayMode, tagger_enabled: bool) -> &'static str {
    match mode {
        ReplayMode::Everything if tagger_enabled => "on",
        ReplayMode::Everything => "unavailable",
        _ => "off",
    }
}

/// 一次回放用到的非音频设置（全部来自调用时刻的配置快照）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplaySettings {
    pub src_lang: String,
    pub dst_lang: String,
    pub context_turns: usize,
    pub context_max_chars: usize,
}

impl Default for ReplaySettings {
    fn default() -> Self {
        Self {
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
    #[error("翻译-only 回放需要上次的识别结果（.jsonl）")]
    TranscriptMissing,
    #[error("已有一个回放在跑：同一时间只允许一次未完成的回放")]
    Running,
    /// 还有一次没做完（中断）的回放：同一时间只允许一次未完成的回放，换文件先结束它。
    #[error("还有一次没做完的回放，先结束它再开始新的")]
    Unfinished,
    /// 中断后对齐输入的内容变了：断点对不上，不能再往下写（#180）。
    #[error("原录音或上次的识别结果在中断后变过了")]
    SourceChanged,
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
            Self::TranscriptMissing => "invalid:transcript_missing",
            Self::Running => "invalid:replay_running",
            Self::Unfinished => "invalid:replay_unfinished",
            Self::SourceChanged => "invalid:source_changed",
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
    UnsupportedFormat,
    TranscriptMissing,
}

impl ReplayDisabled {
    pub fn code(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::UnsupportedFormat => "unsupported_format",
            Self::TranscriptMissing => "transcript_missing",
        }
    }
}

/// 探活结果。`enabled=false` 时 `reason` 必填。
///
/// WAV 头读得出来时时长/采样率/声道照常给出（缺转写时也不清零）：界面在已选态要显示这组值，
/// 不能因为翻译-only 缺转写就渲染成 0。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayProbe {
    pub enabled: bool,
    pub reason: Option<ReplayDisabled>,
    /// 给 IPC 失败文案用的格式细节（`detail` 不下发，界面按 `reason` 自己映射）。
    pub detail: Option<String>,
    pub duration_ms: u64,
    pub sample_rate: u32,
    pub channels: u16,
    /// 同一录音最近一次回放产出的 `.jsonl`：隔天重开应用也能「只重新翻译」。
    pub latest_jsonl: Option<PathBuf>,
    /// 上面那个文件的修改时刻（诊断用，界面不显示）。
    pub latest_jsonl_ms: Option<i64>,
}

fn disabled(
    reason: ReplayDisabled,
    detail: Option<String>,
    info: Option<wav::WavInfo>,
) -> ReplayProbe {
    ReplayProbe {
        enabled: false,
        reason: Some(reason),
        detail,
        duration_ms: info.map_or(0, wav::WavInfo::duration_ms),
        sample_rate: info.map_or(0, |i| i.sample_rate),
        channels: info.map_or(0, |i| i.channels),
        latest_jsonl: None,
        latest_jsonl_ms: None,
    }
}

/// 同目录里 `<原文件名>.replay-<run_id>.jsonl` 中最新的一条（先比修改时刻，再比文件名）。
/// run id 里不含 `.`；带 `.` 的尾巴属于另一段录音（例如 `a.wav.replay-copy.wav` 的产物），不算。
fn latest_replay_output(path: &Path) -> Option<(PathBuf, i64)> {
    let name = path.file_name()?.to_str()?;
    let prefix = format!("{name}.replay-");
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let mut best: Option<(PathBuf, i64)> = None;
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let candidate = entry.path();
        let Some(fname) = candidate.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(run_id) = fname
            .strip_prefix(&prefix)
            .and_then(|rest| rest.strip_suffix(".jsonl"))
        else {
            continue;
        };
        if run_id.is_empty() || run_id.contains('.') || !candidate.is_file() {
            continue;
        }
        let mtime = fs::metadata(&candidate)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .and_then(|d| i64::try_from(d.as_millis()).ok())
            .unwrap_or(0);
        let better = match &best {
            None => true,
            Some((best_path, best_ms)) => {
                mtime > *best_ms || (mtime == *best_ms && candidate > *best_path)
            }
        };
        if better {
            best = Some((candidate, mtime));
        }
    }
    best
}

/// 续跑要读的那份「对齐输入」：`translate_only` 读上次的 `.jsonl`，其余模式读录音 WAV。
///
/// 返回 `None` 表示缺失或打不开——续跑要停在 `interrupted`，因为文件可能只是暂时不在
/// （外接盘没挂上），断点不能被烧掉（#196 裁定 1、2）。
pub fn alignment_input<'a>(
    wav: &'a Path,
    transcript: Option<&'a Path>,
    mode: ReplayMode,
) -> Option<&'a Path> {
    let path = match mode {
        ReplayMode::TranslateOnly => transcript?,
        _ => wav,
    };
    std::fs::File::open(path).ok().map(|_| path)
}

/// 对齐输入的内容摘要（#180）：开跑时记在内存里，续跑前重算比对。
///
/// 只用于同一次应用运行内的比较，不落 `.meta.json`、不跨进程。读不到返回 `None`。
pub fn alignment_digest(
    wav: &Path,
    transcript: Option<&Path>,
    mode: ReplayMode,
) -> Option<[u8; 32]> {
    let path = match mode {
        ReplayMode::TranslateOnly => transcript?,
        _ => wav,
    };
    let mut file = fs::File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Some(hasher.finalize().into())
}

/// 判断一段录音能否回放（只读，不创建任何文件）。
pub fn probe_recording(path: &Path, transcript: Option<&Path>, mode: ReplayMode) -> ReplayProbe {
    if !path.is_file() {
        return disabled(ReplayDisabled::Missing, None, None);
    }
    let info = match probe_wav(path) {
        Ok(i) => i,
        Err(ReplayError::UnsupportedFormat(detail)) => {
            return disabled(ReplayDisabled::UnsupportedFormat, Some(detail), None)
        }
        Err(_) => return disabled(ReplayDisabled::Missing, None, None),
    };
    let (latest_jsonl, latest_jsonl_ms) = match latest_replay_output(path) {
        Some((p, ms)) => (Some(p), Some(ms)),
        None => (None, None),
    };
    let transcript_missing =
        mode == ReplayMode::TranslateOnly && transcript.is_none_or(|t| !t.is_file());
    ReplayProbe {
        enabled: !transcript_missing,
        reason: transcript_missing.then_some(ReplayDisabled::TranscriptMissing),
        detail: None,
        duration_ms: info.duration_ms(),
        sample_rate: info.sample_rate,
        channels: info.channels,
        latest_jsonl,
        latest_jsonl_ms,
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

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::latest_replay_output;

    /// `a.wav` 只认自己的 `.replay-<run>.jsonl`，别把 `a.wav.replay-copy.wav` 的产物算进来。
    #[test]
    fn latest_output_stays_with_the_same_recording() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("a.wav");
        let decoy_source = dir.path().join("a.wav.replay-copy.wav");
        std::fs::write(&source, b"src").unwrap();
        std::fs::write(&decoy_source, b"decoy").unwrap();
        let own = dir.path().join("a.wav.replay-r1.jsonl");
        std::fs::write(&own, b"{}\n").unwrap();
        // 另一段录音的产物更新，若按前缀匹配会被误当成 `a.wav` 的最新产物。
        std::thread::sleep(std::time::Duration::from_millis(20));
        let decoy = dir.path().join("a.wav.replay-copy.wav.replay-r2.jsonl");
        std::fs::write(&decoy, b"{}\n").unwrap();

        let (path, _) = latest_replay_output(&source).expect("有本段录音的产物");
        assert_eq!(path, own);
        let (decoy_path, _) = latest_replay_output(&decoy_source).expect("另一段录音也有产物");
        assert_eq!(decoy_path, decoy);
    }
}
