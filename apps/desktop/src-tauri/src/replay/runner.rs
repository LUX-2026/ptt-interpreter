//! 回放执行器：流式读 WAV → 分段 → 识别 → 翻译 → 逐句落盘。
//!
//! 执行器只依赖端口（识别/翻译/标注），不碰 Tauri、不读写配置；`hub.rs` 负责装配真实实现。

use std::fs::OpenOptions;
use std::io::{BufWriter, Write};
use std::path::Path;

use ptt_audio::{VadConfig, VadEngine};
use ptt_translate::ContextTurn;

use crate::listen::ports::DynVad;

use super::{
    probe_recording, read_transcript, LangMeta, ReplayControl, ReplayDiarizer, ReplayError,
    ReplayLine, ReplayMeta, ReplayMode, ReplayOutcome, ReplayProbe, ReplayRecognizer,
    ReplayRunRequest, ReplayState, ReplayTranslateInput, ReplayTranslator, VadMeta, WavSegments,
    REPLAY_SAMPLE_RATE,
};

/// 每句完成后回调（落盘已 flush；供进度/状态）。
pub type LineSink<'a> = &'a mut dyn FnMut(&ReplayLine);

fn now_or(req: &ReplayRunRequest) -> i64 {
    req.now_ms
}

fn ms_of(sample: u64) -> u64 {
    sample.saturating_mul(1000) / u64::from(REPLAY_SAMPLE_RATE)
}

fn end_ms(start_sample: u64, len: usize) -> u64 {
    ms_of(start_sample.saturating_add(len as u64))
}

fn write_meta(path: &Path, meta: &ReplayMeta) -> Result<(), ReplayError> {
    let bytes = serde_json::to_vec_pretty(meta).map_err(|_| ReplayError::Io)?;
    std::fs::write(path, bytes).map_err(|_| ReplayError::Io)
}

fn base_meta(req: &ReplayRunRequest, run_id: &str, now: i64) -> ReplayMeta {
    let source_bytes = std::fs::metadata(&req.wav).map(|m| m.len()).unwrap_or(0);
    let diarization = if req.mode == ReplayMode::Everything {
        "unavailable"
    } else {
        "off"
    };
    ReplayMeta {
        schema: 1,
        run_id: run_id.to_string(),
        source_wav: req.wav.display().to_string(),
        source_bytes,
        created_at_ms: now,
        finished_at_ms: None,
        state: ReplayState::Running,
        mode: req.mode.as_str().to_string(),
        next_index: 0,
        line_count: 0,
        vad: VadMeta::from(&req.vad),
        lang: LangMeta {
            src: req.settings.src_lang.clone(),
            dst: req.settings.dst_lang.clone(),
        },
        context: super::ContextMeta {
            turns: req.settings.context_turns,
            max_chars: req.settings.context_max_chars,
        },
        diarization: diarization.to_string(),
        output: req.output_jsonl.display().to_string(),
        failure: None,
    }
}

fn same_lang(req: &ReplayRunRequest) -> bool {
    req.settings.src_lang == req.settings.dst_lang
}

fn translation_input(
    _req: &ReplayRunRequest,
    index: u64,
    text: &str,
    speaker: Option<String>,
    history: &[ContextTurn],
) -> ReplayTranslateInput {
    ReplayTranslateInput {
        index,
        text: text.to_string(),
        speaker,
        history: history.to_vec(),
    }
}

/// 把一句话加入有界上下文（条数由 `context_turns` 限制，字符预算由 `prompt::build_request` 再裁）。
fn push_context(
    req: &ReplayRunRequest,
    history: &mut Vec<ContextTurn>,
    raw: &str,
    translated: &str,
    speaker: Option<String>,
) {
    history.push(ContextTurn {
        speaker,
        src: raw.to_string(),
        dst: translated.to_string(),
    });
    let keep = req.settings.context_turns.clamp(1, 20);
    if history.len() > keep {
        let drop = history.len() - keep;
        history.drain(..drop);
    }
}

struct LineWriter {
    w: BufWriter<std::fs::File>,
    count: u64,
    next_index: u64,
}

impl LineWriter {
    fn new(path: &Path, resume: bool) -> Result<Self, ReplayError> {
        let file = if resume {
            OpenOptions::new()
                .append(true)
                .open(path)
                .map_err(|_| ReplayError::Io)?
        } else {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
                .map_err(|_| ReplayError::Io)?
        };
        Ok(Self {
            w: BufWriter::new(file),
            count: 0,
            next_index: 0,
        })
    }

    fn write(&mut self, line: &ReplayLine) -> Result<(), ReplayError> {
        let body = serde_json::to_string(line).map_err(|_| ReplayError::Io)?;
        self.w
            .write_all(body.as_bytes())
            .and_then(|_| self.w.write_all(b"\n"))
            .and_then(|_| self.w.flush())
            .map_err(|_| ReplayError::Io)?;
        self.count += 1;
        self.next_index = line.index + 1;
        Ok(())
    }
}

/// 回放主循环。`engine` 在识别模式下必填；`recognizer` 同理。翻译-only 时两者可为 `None`。
pub fn run_replay(
    req: &ReplayRunRequest,
    engine: Option<Box<dyn VadEngine + Send>>,
    recognizer: Option<&mut dyn ReplayRecognizer>,
    translator: &dyn ReplayTranslator,
    diarizer: Option<&mut dyn ReplayDiarizer>,
    control: &ReplayControl,
    on_line: LineSink<'_>,
) -> Result<ReplayOutcome, ReplayError> {
    validate_vad(&req.vad)?;
    let probe: ReplayProbe = probe_recording(
        &req.wav,
        req.transcript.as_deref(),
        req.mode,
        req.settings.retention_hours,
        req.now_ms,
    );
    if !probe.enabled {
        let reason = probe.reason.unwrap_or(super::ReplayDisabled::Missing);
        return Err(match reason {
            super::ReplayDisabled::Expired => ReplayError::Expired {
                hours: probe.retention_hours,
            },
            super::ReplayDisabled::UnsupportedFormat => ReplayError::UnsupportedFormat(
                probe.detail.unwrap_or_else(|| "不是 WAV".to_string()),
            ),
            super::ReplayDisabled::TranscriptMissing => ReplayError::TranscriptMissing,
            super::ReplayDisabled::Missing => ReplayError::Missing,
        });
    }

    let now = now_or(req);
    let mut meta = base_meta(req, &req.run_id, now);
    if req.mode == ReplayMode::Everything && diarizer.is_some() {
        meta.diarization = "on".to_string();
    }
    let resume = req.resume.is_some();
    let mut writer = match LineWriter::new(&req.output_jsonl, resume) {
        Ok(w) => w,
        Err(e) => {
            meta.state = ReplayState::Failed;
            meta.failure = Some(e.detail_code().to_string());
            meta.finished_at_ms = Some(now);
            let _ = write_meta(&req.output_meta, &meta);
            return Err(e);
        }
    };
    writer.next_index = req.resume.as_ref().map(|r| r.next_index).unwrap_or(0);
    meta.next_index = writer.next_index;
    write_meta(&req.output_meta, &meta)?;

    let mut history: Vec<ContextTurn> = Vec::new();
    let result = run_inner(
        req,
        engine,
        recognizer,
        translator,
        diarizer,
        control,
        on_line,
        &mut writer,
        &mut history,
    );

    let finished = now_or(req);
    match &result {
        Ok(state) => {
            meta.state = *state;
            meta.next_index = writer.next_index;
            meta.line_count = writer.count
                + if resume {
                    req.resume.as_ref().map_or(0, |r| r.next_index)
                } else {
                    0
                };
            if *state == ReplayState::Interrupted {
                meta.diarization = if req.mode == ReplayMode::Everything && meta.diarization == "on"
                {
                    "on".to_string()
                } else if req.mode == ReplayMode::Everything {
                    "unavailable".to_string()
                } else {
                    "off".to_string()
                };
            }
        }
        Err(e) => {
            meta.state = ReplayState::Failed;
            meta.failure = Some(e.detail_code().to_string());
            meta.next_index = writer.next_index;
        }
    }
    meta.finished_at_ms = Some(finished);
    write_meta(&req.output_meta, &meta)?;

    match result {
        Ok(state) => Ok(ReplayOutcome {
            output_jsonl: req.output_jsonl.clone(),
            output_meta: req.output_meta.clone(),
            lines_written: writer.count,
            state,
        }),
        Err(e) => {
            // 失败也要保留已产出的部分（Work item 4 的口径延伸到失败）。
            Err(e)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_inner(
    req: &ReplayRunRequest,
    engine: Option<Box<dyn VadEngine + Send>>,
    recognizer: Option<&mut dyn ReplayRecognizer>,
    translator: &dyn ReplayTranslator,
    mut diarizer: Option<&mut dyn ReplayDiarizer>,
    control: &ReplayControl,
    on_line: LineSink<'_>,
    writer: &mut LineWriter,
    history: &mut Vec<ContextTurn>,
) -> Result<ReplayState, ReplayError> {
    if req.mode == ReplayMode::TranslateOnly {
        let path = req
            .transcript
            .as_ref()
            .ok_or(ReplayError::TranscriptMissing)?;
        let stored = read_transcript(path)?;
        for line in stored {
            if line.index < writer.next_index {
                continue;
            }
            if control.is_cancelled() {
                return Ok(ReplayState::Interrupted);
            }
            let translated = if same_lang(req) {
                line.raw.clone()
            } else {
                translator.translate(&translation_input(
                    req,
                    line.index,
                    &line.raw,
                    line.speaker.clone(),
                    history,
                ))?
            };
            let out = ReplayLine {
                index: line.index,
                start_sample: line.start_sample,
                start_ms: line.start_ms,
                end_ms: line.end_ms,
                forced: line.forced,
                speaker: line.speaker,
                raw: line.raw.clone(),
                translated: translated.clone(),
            };
            writer.write(&out)?;
            push_context(req, history, &out.raw, &out.translated, out.speaker.clone());
            on_line(&out);
        }
        return Ok(ReplayState::Complete);
    }

    let engine = engine.ok_or(ReplayError::Decode)?;
    let recognizer = recognizer.ok_or(ReplayError::Asr)?;
    let mut segments = WavSegments::new(&req.wav, DynVad(engine), req.vad.clone())?;
    let mut index = 0u64;
    while let Some(seg) = segments.next_segment()? {
        let current = index;
        index += 1;
        if current < writer.next_index {
            continue;
        }
        if control.is_cancelled() {
            return Ok(ReplayState::Interrupted);
        }
        let raw = recognizer.recognize(&seg.samples)?;
        if raw.trim().is_empty() {
            // 没识别出文字的段不产出句子（与实时链路“没听清不出行”一致）。
            continue;
        }
        let speaker = diarizer
            .as_mut()
            .and_then(|d| d.label(current, &seg.samples));
        let translated = if same_lang(req) {
            raw.clone()
        } else {
            translator.translate(&translation_input(
                req,
                current,
                &raw,
                speaker.clone(),
                history,
            ))?
        };
        let out = ReplayLine {
            index: current,
            start_sample: seg.start_sample,
            start_ms: ms_of(seg.start_sample),
            end_ms: end_ms(seg.start_sample, seg.samples.len()),
            forced: seg.forced,
            speaker,
            raw: raw.clone(),
            translated: translated.clone(),
        };
        writer.write(&out)?;
        push_context(req, history, &out.raw, &out.translated, out.speaker.clone());
        on_line(&out);
    }
    Ok(ReplayState::Complete)
}

/// 显式传入一份 VAD 配置时的校验（配置非法时 `Segmenter::new` 会报错）。
pub fn validate_vad(cfg: &VadConfig) -> Result<(), ReplayError> {
    if cfg.sample_rate != REPLAY_SAMPLE_RATE {
        return Err(ReplayError::UnsupportedFormat(format!(
            "{} Hz",
            cfg.sample_rate
        )));
    }
    Ok(())
}
