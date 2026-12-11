//! 回放服务：把真实识别/翻译/标注装配到执行器上，并保存运行状态供 IPC 查询。
//!
//! 每次运行用独立识别引擎与 VAD 实例；翻译走当前配置的翻译路由（同步端口内部 `block_on`，
//! 运行在普通工作线程上）。文本只经状态交给界面与落盘文件，不写日志。

use std::collections::HashMap;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

use ptt_audio::VadEngine;
use ptt_core::{Chain, Lang, UtteranceId};
use ptt_translate::prompt::{build_request, PromptOptions};
use ptt_translate::Translator;
use serde::{Deserialize, Serialize};

use crate::listen::ports::{AsrFactory, AsrRole, ListenAsr, SpeakerTagger, VadFactory};

use super::runner::run_replay;
use super::{
    discard_outputs, probe_recording, ReplayControl, ReplayDiarizer, ReplayDisabled, ReplayError,
    ReplayLine, ReplayMode, ReplayRecognizer, ReplayRunRequest, ReplaySettings, ReplayState,
    ReplayTranslateInput, ReplayTranslator,
};

/// 状态里最多保留的逐句结果（界面轮询用；完整结果在 `.jsonl`）。
const MAX_STATUS_LINES: usize = 200;

/// `replay_start` / `replay_resume` 的返回。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct ReplayRunDto {
    pub run_id: String,
    pub output_jsonl: String,
    pub output_meta: String,
}

/// `replay_current` 的返回：入口三种字（无运行 / 运行中 / 有中断）都从这里来。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct ReplayCurrentDto {
    /// 在跑或可续跑的那次运行；两者都没有（含已跑完、已失败）时 `None`。
    pub run_id: Option<String>,
    /// `running` / `interrupted`；没有可回到的运行记录时 `None`。
    pub state: Option<String>,
    pub done: u64,
}

/// `replay_status` 的返回。产物路径只在文件真的在时给出（没产物就是 `None`，不返回指向空处的路径）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct ReplayStatusDto {
    pub run_id: String,
    pub state: String,
    pub done: u64,
    pub next_index: u64,
    pub output_jsonl: Option<String>,
    pub output_meta: Option<String>,
    pub failure: Option<String>,
    pub diarization: Option<String>,
    pub lines: Vec<ReplayLineDto>,
}

/// 一句回放结果（只给界面）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct ReplayLineDto {
    pub index: u64,
    pub start_ms: u64,
    pub end_ms: u64,
    pub raw: String,
    pub translated: String,
    pub speaker: Option<String>,
}

impl From<&ReplayLine> for ReplayLineDto {
    fn from(l: &ReplayLine) -> Self {
        Self {
            index: l.index,
            start_ms: l.start_ms,
            end_ms: l.end_ms,
            raw: l.raw.clone(),
            translated: l.translated.clone(),
            speaker: l.speaker.clone(),
        }
    }
}

/// 一次运行的不可变输入。
#[derive(Debug, Clone)]
struct RunSpec {
    wav: PathBuf,
    mode: ReplayMode,
    transcript: Option<PathBuf>,
    settings: ReplaySettings,
    vad: ptt_audio::VadConfig,
    run_id: String,
    output_jsonl: PathBuf,
    output_meta: PathBuf,
    /// 对齐输入的 SHA-256（#180）：只活在本进程，续跑前重算比对。
    alignment_digest: [u8; 32],
}

#[derive(Debug, Default)]
struct RunState {
    state: Option<ReplayState>,
    done: u64,
    next_index: u64,
    failure: Option<String>,
    /// `off` / `on` / `unavailable`（`super::diarization_state`），启动时定下、续跑沿用。
    diarization: Option<String>,
    lines: VecDeque<ReplayLine>,
}

struct RunEntry {
    spec: RunSpec,
    state: Mutex<RunState>,
    control: Arc<ReplayControl>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl RunEntry {
    fn new(spec: RunSpec) -> Self {
        Self {
            spec,
            state: Mutex::new(RunState::default()),
            control: Arc::new(ReplayControl::default()),
            thread: Mutex::new(None),
        }
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, RunState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn current_state(&self) -> Option<ReplayState> {
        self.lock_state().state
    }

    fn push_line(&self, line: &ReplayLine) {
        let mut st = self.lock_state();
        // `done` = 已写出的句数（`spec/ipc/21`）；空段不产出句子，index 会跳号，不能用 index+1。
        st.done += 1;
        st.next_index = line.index + 1;
        st.lines.push_back(line.clone());
        if st.lines.len() > MAX_STATUS_LINES {
            st.lines.pop_front();
        }
    }

    fn finish(&self, result: Result<super::ReplayOutcome, ReplayError>) {
        let mut st = self.lock_state();
        match result {
            // `push_line` 已按句维护 done/next_index；这里只落终态。
            Ok(out) => st.state = Some(out.state),
            Err(e) => {
                st.state = Some(ReplayState::Failed);
                st.failure = Some(e.detail_code().to_string());
            }
        }
    }

    /// `resume = None` 表示新跑（必须新建输出）；`Some(n)` 表示续跑到第 `n` 句（追加已有输出）。
    fn spec_for(&self, resume: Option<u64>) -> ReplayRunRequest {
        ReplayRunRequest {
            run_id: self.spec.run_id.clone(),
            wav: self.spec.wav.clone(),
            mode: self.spec.mode,
            transcript: self.spec.transcript.clone(),
            vad: self.spec.vad.clone(),
            settings: self.spec.settings.clone(),
            now_ms: now_ms(),
            output_jsonl: self.spec.output_jsonl.clone(),
            output_meta: self.spec.output_meta.clone(),
            resume: resume.map(|next_index| super::ReplayResume { next_index }),
        }
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

fn stamp(now: i64) -> String {
    // run id 只用于文件名与状态键：unix 毫秒 + 进程内序号，避免同毫秒撞车。
    format!("{now:013}")
}

/// 真实识别端口。
struct AsrAdapter(Box<dyn ListenAsr>);

impl ReplayRecognizer for AsrAdapter {
    fn recognize(&mut self, samples: &[f32]) -> Result<String, ReplayError> {
        self.0
            .transcribe(samples, super::REPLAY_SAMPLE_RATE)
            .map(|o| o.text)
            .map_err(|_| ReplayError::Asr)
    }
}

/// 说话人标注只在 `everything` 模式启用（`spec/ipc/21`）：其余模式即使配置了标注器也不调用，
/// 否则状态与 `.meta.json` 说 `diarization:"off"`，句子却带了 speaker。
fn diarizer_for(mode: ReplayMode, tagger: Option<Arc<dyn SpeakerTagger>>) -> Option<TaggerAdapter> {
    if mode != ReplayMode::Everything {
        return None;
    }
    tagger.filter(|t| t.enabled()).map(TaggerAdapter)
}

/// 真实说话人标注端口。
struct TaggerAdapter(Arc<dyn SpeakerTagger>);

impl ReplayDiarizer for TaggerAdapter {
    fn label(&mut self, index: u64, samples: &[f32]) -> Option<String> {
        self.0.tag(index, samples)
    }
}

/// 真实翻译端口：组装与实时旁听同一套提示词，再在当前翻译路由上同步等待。
struct ChatTranslator {
    inner: Arc<dyn Translator>,
    rt: tokio::runtime::Handle,
    settings: ReplaySettings,
}

impl ReplayTranslator for ChatTranslator {
    fn translate(&self, input: &ReplayTranslateInput) -> Result<String, ReplayError> {
        let speaker = input.speaker.as_deref();
        let req = build_request(
            UtteranceId(input.index),
            Chain::Listen,
            Lang::new(&self.settings.src_lang),
            Lang::new(&self.settings.dst_lang),
            &input.text,
            speaker,
            &input.history,
            &PromptOptions {
                context_turns: Some(self.settings.context_turns),
                context_max_chars: Some(self.settings.context_max_chars),
                speaker_labels: speaker.is_some(),
                fixes: false,
                ..PromptOptions::default()
            },
        );
        self.rt
            .block_on(self.inner.translate(&req))
            .map(|r| r.text)
            .map_err(|_| ReplayError::Translate)
    }
}

/// 离线回放服务。
pub struct ReplayHub {
    asr: Arc<dyn AsrFactory>,
    vad: Arc<dyn VadFactory>,
    translator: Arc<dyn Translator>,
    tagger: Option<Arc<dyn SpeakerTagger>>,
    rt: tokio::runtime::Handle,
    runs: Mutex<HashMap<String, Arc<RunEntry>>>,
    seq: AtomicU64,
}

impl ReplayHub {
    pub fn new(
        asr: Arc<dyn AsrFactory>,
        vad: Arc<dyn VadFactory>,
        translator: Arc<dyn Translator>,
        tagger: Option<Arc<dyn SpeakerTagger>>,
        rt: tokio::runtime::Handle,
    ) -> Self {
        Self {
            asr,
            vad,
            translator,
            tagger,
            rt,
            runs: Mutex::new(HashMap::new()),
            seq: AtomicU64::new(0),
        }
    }

    fn runs(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<RunEntry>>> {
        self.runs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 探活（只读）。
    pub fn probe(
        &self,
        wav: PathBuf,
        transcript: Option<PathBuf>,
        mode: ReplayMode,
    ) -> super::ReplayProbe {
        probe_recording(&wav, transcript.as_deref(), mode)
    }

    /// 启动一次回放；返回运行 id 与输出路径。
    pub fn start(
        &self,
        wav: PathBuf,
        mode: ReplayMode,
        transcript: Option<PathBuf>,
        settings: ReplaySettings,
    ) -> Result<ReplayRunDto, ReplayError> {
        let probe = probe_recording(&wav, transcript.as_deref(), mode);
        if !probe.enabled {
            return Err(match probe.reason.unwrap_or(ReplayDisabled::Missing) {
                ReplayDisabled::UnsupportedFormat => ReplayError::UnsupportedFormat(
                    probe.detail.unwrap_or_else(|| "不是 WAV".to_string()),
                ),
                ReplayDisabled::TranscriptMissing => ReplayError::TranscriptMissing,
                ReplayDisabled::Missing => ReplayError::Missing,
            });
        }
        // 开跑时记下对齐输入的内容摘要（#180）：续跑前用它判断文件是不是被换过。
        // 读不到就是一次读失败（与其它读失败同码），不留半条运行记录。
        let alignment_digest =
            super::alignment_digest(&wav, transcript.as_deref(), mode).ok_or(ReplayError::Io)?;
        // 同一时间只允许一次未完成的回放：已有 running 拒（同一场或别的录音都一样），
        // 只有中断记录也拒——换文件先 `abandon` 再 start。检查与登记在同一把锁里，避免并发 start 各自通过。
        let mut runs = self.runs();
        let mut interrupted = false;
        for entry in runs.values() {
            match entry.current_state() {
                Some(ReplayState::Running) => return Err(ReplayError::Running),
                Some(ReplayState::Interrupted) => interrupted = true,
                _ => {}
            }
        }
        if interrupted {
            return Err(ReplayError::Unfinished);
        }
        let run_id = format!(
            "{}-{:04x}",
            stamp(now_ms()),
            self.seq.fetch_add(1, Ordering::SeqCst) & 0xffff
        );
        let (output_jsonl, output_meta) = outputs_next_to(&wav, &run_id);
        let spec = RunSpec {
            wav,
            mode,
            transcript,
            settings,
            vad: ptt_audio::VadConfig::default(),
            run_id: run_id.clone(),
            output_jsonl,
            output_meta,
            alignment_digest,
        };
        let entry = Arc::new(RunEntry::new(spec));
        {
            let mut st = entry.lock_state();
            st.state = Some(ReplayState::Running);
            st.diarization = Some(
                super::diarization_state(mode, self.tagger.as_ref().is_some_and(|t| t.enabled()))
                    .to_string(),
            );
        }
        runs.insert(run_id.clone(), Arc::clone(&entry));
        drop(runs);
        // 线程没起来就没有 worker 去改写状态：撤掉记录，别把这次当作在跑。
        if self.spawn(entry.clone(), None).is_err() {
            self.runs().remove(&run_id);
            return Err(ReplayError::Io);
        }
        Ok(run_dto(&entry))
    }

    /// 从 `next_index` 续跑（只允许 `interrupted`）。
    pub fn resume(&self, run_id: &str) -> Result<ReplayRunDto, ReplayError> {
        let entry = self
            .runs()
            .get(run_id)
            .cloned()
            .ok_or(ReplayError::NotFound)?;
        // 对齐输入不在就先停在这里：状态、断点、产物一律不动，文件放回来还能接着跑
        // （#196 裁定 2；只有 `interrupted` 才有断点要保，所以放在状态检查之后）。
        {
            let st = entry.lock_state();
            if st.state != Some(ReplayState::Interrupted) {
                return Err(ReplayError::BadState);
            }
        }
        if super::alignment_input(
            &entry.spec.wav,
            entry.spec.transcript.as_deref(),
            entry.spec.mode,
        )
        .is_none()
        {
            return Err(ReplayError::Missing);
        }
        // 读得到 ≠ 内容没变：重算摘要，和开跑时记下的比（#180 RSG-1/2）。
        // 读失败按“暂时不在/读不到”处理（保持中断）；内容不同才是终止态。
        let Some(digest) = super::alignment_digest(
            &entry.spec.wav,
            entry.spec.transcript.as_deref(),
            entry.spec.mode,
        ) else {
            return Err(ReplayError::Missing);
        };
        let next = {
            let mut st = entry.lock_state();
            if st.state != Some(ReplayState::Interrupted) {
                return Err(ReplayError::BadState);
            }
            if digest != entry.spec.alignment_digest {
                // 内容变了：断点对不上，运行成为 failed（产物一个字节都不动）。
                st.state = Some(ReplayState::Failed);
                st.failure = Some("replay_source_changed".to_string());
                return Err(ReplayError::SourceChanged);
            }
            st.state = Some(ReplayState::Running);
            st.failure = None;
            st.next_index
        };
        entry.control.reset();
        // 线程没起来：退回 interrupted（还能再续跑），不留在 running 卡住入口。
        if self.spawn(entry.clone(), Some(next)).is_err() {
            entry.lock_state().state = Some(ReplayState::Interrupted);
            return Err(ReplayError::Io);
        }
        Ok(run_dto(&entry))
    }

    /// 请求在下一句边界停止。
    pub fn cancel(&self, run_id: &str) -> Result<(), ReplayError> {
        let entry = self
            .runs()
            .get(run_id)
            .cloned()
            .ok_or(ReplayError::NotFound)?;
        entry.control.cancel();
        Ok(())
    }

    pub fn status(&self, run_id: &str) -> Result<ReplayStatusDto, ReplayError> {
        let entry = self
            .runs()
            .get(run_id)
            .cloned()
            .ok_or(ReplayError::NotFound)?;
        let st = entry.lock_state();
        Ok(ReplayStatusDto {
            run_id: run_id.to_string(),
            state: st
                .state
                .unwrap_or(ReplayState::Running)
                .as_str()
                .to_string(),
            done: st.done,
            next_index: st.next_index,
            output_jsonl: entry
                .spec
                .output_jsonl
                .is_file()
                .then(|| entry.spec.output_jsonl.display().to_string()),
            output_meta: entry
                .spec
                .output_meta
                .is_file()
                .then(|| entry.spec.output_meta.display().to_string()),
            failure: st.failure.clone(),
            diarization: st.diarization.clone(),
            lines: st.lines.iter().map(ReplayLineDto::from).collect(),
        })
    }

    /// 现在有没有在跑、或可以先继续的回放：先取在跑的，再取中断的。
    /// 同一类可能有多场不同录音，取 run id 最大的一场（结果稳定）。完成/失败不算。
    pub fn current(&self) -> ReplayCurrentDto {
        let rows: Vec<(String, ReplayState, u64)> = self
            .runs()
            .iter()
            .filter_map(|(id, entry)| {
                let st = entry.lock_state();
                st.state.map(|state| (id.clone(), state, st.done))
            })
            .collect();
        match pick_current(&rows) {
            Some((run_id, state, done)) => ReplayCurrentDto {
                run_id: Some(run_id),
                state: Some(state.as_str().to_string()),
                done,
            },
            None => ReplayCurrentDto {
                run_id: None,
                state: None,
                done: 0,
            },
        }
    }

    /// 结束一段中断的回放记录，**不删**任何产物（界面上是「换文件」）。只收 `interrupted`。
    pub fn abandon(&self, run_id: &str) -> Result<(), ReplayError> {
        let entry = self
            .runs()
            .get(run_id)
            .cloned()
            .ok_or(ReplayError::NotFound)?;
        if entry.current_state() != Some(ReplayState::Interrupted) {
            return Err(ReplayError::BadState);
        }
        self.runs().remove(run_id);
        Ok(())
    }

    /// 丢弃产物：运行中拒绝；终态删除 `.replay-*` 文件并从状态表移除。
    pub fn discard(&self, run_id: &str) -> Result<(), ReplayError> {
        let Some(entry) = self.runs().get(run_id).cloned() else {
            // 已丢弃/从未存在：幂等成功（界面重复点“丢弃”不该报错）。
            return Ok(());
        };
        {
            let st = entry.lock_state();
            if st.state == Some(ReplayState::Running) {
                return Err(ReplayError::Running);
            }
        }
        discard_outputs(&entry.spec.output_jsonl, &entry.spec.output_meta)?;
        self.runs().remove(run_id);
        Ok(())
    }

    fn spawn(&self, entry: Arc<RunEntry>, resume: Option<u64>) -> std::io::Result<()> {
        let worker = Arc::clone(&entry);
        let asr = Arc::clone(&self.asr);
        let vad = Arc::clone(&self.vad);
        let translator = Arc::clone(&self.translator);
        let tagger = self.tagger.clone();
        let rt = self.rt.clone();
        let handle = std::thread::Builder::new()
            .name("ptt-replay".to_string())
            .spawn(move || {
                let mode = worker.spec.mode;
                let mut recognizer = if mode.needs_asr() {
                    match asr.create_for(AsrRole::Listen) {
                        Ok(e) => Some(AsrAdapter(e)),
                        Err(_) => {
                            worker.finish(Err(ReplayError::Asr));
                            return;
                        }
                    }
                } else {
                    None
                };
                let engine: Option<Box<dyn VadEngine + Send>> = if mode.needs_asr() {
                    match vad.create() {
                        Ok(e) => Some(e),
                        Err(_) => {
                            worker.finish(Err(ReplayError::Decode));
                            return;
                        }
                    }
                } else {
                    None
                };
                let settings = worker.spec.settings.clone();
                let chat = ChatTranslator {
                    inner: translator,
                    rt,
                    settings,
                };
                let mut tagger = diarizer_for(mode, tagger);
                let req = worker.spec_for(resume);
                let line_entry = Arc::clone(&worker);
                let mut on_line = move |line: &ReplayLine| line_entry.push_line(line);
                let rec = recognizer.as_mut().map(|r| r as &mut dyn ReplayRecognizer);
                let dia = tagger.as_mut().map(|d| d as &mut dyn ReplayDiarizer);
                let out = run_replay(&req, engine, rec, &chat, dia, &worker.control, &mut on_line);
                worker.finish(out);
            })?;
        if let Ok(mut slot) = entry.thread.lock() {
            *slot = Some(handle);
        }
        Ok(())
    }
}

fn run_dto(entry: &RunEntry) -> ReplayRunDto {
    ReplayRunDto {
        run_id: entry.spec.run_id.clone(),
        output_jsonl: entry.spec.output_jsonl.display().to_string(),
        output_meta: entry.spec.output_meta.display().to_string(),
    }
}

/// `<原文件名>.replay-<run_id>.jsonl/meta.json`，与原文件同目录。
fn outputs_next_to(wav: &std::path::Path, run_id: &str) -> (PathBuf, PathBuf) {
    let dir = wav.parent().unwrap_or_else(|| std::path::Path::new("."));
    let name = wav
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("recording.wav");
    let base = format!("{name}.replay-{run_id}");
    (
        dir.join(format!("{base}.jsonl")),
        dir.join(format!("{base}.meta.json")),
    )
}

/// 入口该回到哪一次运行：`running` 优先，其次 `interrupted`（同类取 run_id 最大）；完成/失败不回带。
/// 纯函数，优先级可单测（`start` 只允许一次未完成回放，运行态与中断态同时存在只是并发窗口里的过渡）。
fn pick_current(rows: &[(String, ReplayState, u64)]) -> Option<(String, ReplayState, u64)> {
    let mut best: Option<&(String, ReplayState, u64)> = None;
    for row in rows {
        let running = row.1 == ReplayState::Running;
        if !running && row.1 != ReplayState::Interrupted {
            continue;
        }
        let better = match best {
            None => true,
            Some(b) => (running, &row.0) > (b.1 == ReplayState::Running, &b.0),
        };
        if better {
            best = Some(row);
        }
    }
    best.cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_prefers_running_over_interrupted_and_ignores_finished() {
        let running = "a-0001".to_string();
        let rows = vec![
            ("z-0002".to_string(), ReplayState::Interrupted, 7),
            (running.clone(), ReplayState::Running, 3),
            ("m-0003".to_string(), ReplayState::Complete, 9),
            ("n-0004".to_string(), ReplayState::Failed, 9),
        ];
        let picked = pick_current(&rows).expect("有未完成的回放");
        assert_eq!(picked.0, running, "running 优先，即使 run_id 更小");
        assert_eq!(picked.1, ReplayState::Running);
        assert_eq!(picked.2, 3, "带回该次运行的 done");
        // 没有 running：中断记录照常带回，同类取 run_id 最大的一条。
        let interrupted = vec![
            ("a-0001".to_string(), ReplayState::Interrupted, 3),
            ("z-0002".to_string(), ReplayState::Interrupted, 5),
        ];
        let picked = pick_current(&interrupted).expect("中断记录要带回");
        assert_eq!((picked.0.as_str(), picked.2), ("z-0002", 5));
        // 完成/失败不算未完成，也不回带。
        let finished = vec![
            ("a-0001".to_string(), ReplayState::Complete, 9),
            ("z-0002".to_string(), ReplayState::Failed, 9),
        ];
        assert!(pick_current(&finished).is_none(), "完成/失败不回带");
    }

    #[test]
    fn outputs_are_next_to_the_source_and_marked() {
        let (j, m) = outputs_next_to(std::path::Path::new("/x/session.wav"), "r1");
        assert_eq!(
            j,
            std::path::PathBuf::from("/x/session.wav.replay-r1.jsonl")
        );
        assert_eq!(
            m,
            std::path::PathBuf::from("/x/session.wav.replay-r1.meta.json")
        );
        assert_ne!(j, std::path::PathBuf::from("/x/session.wav"));
    }

    struct FakeTagger {
        enabled: bool,
        calls: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl SpeakerTagger for FakeTagger {
        fn tag(&self, _utt_id: u64, _pcm_16k: &[f32]) -> Option<String> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Some("spk1".to_string())
        }
        fn enabled(&self) -> bool {
            self.enabled
        }
    }

    /// 标注只在 `everything` 下接上；其它模式即使标注器可用也不调用。
    #[test]
    fn diarizer_is_only_wired_in_everything_mode() {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let tagger = || {
            Some(Arc::new(FakeTagger {
                enabled: true,
                calls: Arc::clone(&calls),
            }) as Arc<dyn SpeakerTagger>)
        };
        assert!(diarizer_for(ReplayMode::TranslateOnly, tagger()).is_none());
        assert!(diarizer_for(ReplayMode::RecognizeTranslate, tagger()).is_none());
        assert!(diarizer_for(ReplayMode::Everything, tagger()).is_some());
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    /// `done` 是已写出的句数：空段不产句子、index 会跳号，不能拿 index+1 当句数。
    #[test]
    fn done_counts_written_rows_not_segment_index() {
        let entry = RunEntry::new(RunSpec {
            wav: PathBuf::from("/x/s.wav"),
            mode: ReplayMode::RecognizeTranslate,
            transcript: None,
            settings: ReplaySettings::default(),
            vad: ptt_audio::VadConfig::default(),
            run_id: "r1".to_string(),
            output_jsonl: PathBuf::from("/x/s.wav.replay-r1.jsonl"),
            output_meta: PathBuf::from("/x/s.wav.replay-r1.meta.json"),
            alignment_digest: [0; 32],
        });
        let line = |index: u64| ReplayLine {
            index,
            start_sample: 0,
            start_ms: 0,
            end_ms: 0,
            forced: false,
            speaker: None,
            raw: "a".to_string(),
            translated: "甲".to_string(),
        };
        entry.push_line(&line(0));
        entry.push_line(&line(2));
        let st = entry.lock_state();
        assert_eq!(st.done, 2, "两句写出就该是 2，即使 index 跳到了 2");
        assert_eq!(st.next_index, 3, "续跑游标仍是下一段的 index");
    }

    /// 标注器自己关着时，`everything` 也不接（沿用 `unavailable` 回退）。
    #[test]
    fn disabled_tagger_stays_unavailable_in_everything_mode() {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let tagger = Some(Arc::new(FakeTagger {
            enabled: false,
            calls,
        }) as Arc<dyn SpeakerTagger>);
        assert!(diarizer_for(ReplayMode::Everything, tagger).is_none());
    }
}
