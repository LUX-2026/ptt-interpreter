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

/// `exclusive` 只在第一次写新跑的 meta 时为真：与 `.jsonl` 一样用 `create_new` 打开，
/// 绝不覆盖已有文件；之后更新同一次运行的 meta 才截断重写。
fn write_meta(path: &Path, meta: &ReplayMeta, exclusive: bool) -> Result<(), ReplayError> {
    let bytes = serde_json::to_vec_pretty(meta).map_err(|_| ReplayError::Io)?;
    let mut opts = OpenOptions::new();
    opts.write(true);
    if exclusive {
        opts.create_new(true);
    } else {
        opts.create(true).truncate(true);
    }
    let mut file = opts.open(path).map_err(|_| ReplayError::Io)?;
    file.write_all(&bytes).map_err(|_| ReplayError::Io)
}

/// 续跑时已有 `.jsonl` 里的句数：`line_count` 报的是总句数，不是本次追加的句数。
fn count_rows(path: &Path) -> Result<u64, ReplayError> {
    let body = std::fs::read_to_string(path).map_err(|_| ReplayError::Io)?;
    Ok(body.lines().filter(|l| !l.trim().is_empty()).count() as u64)
}

/// 续跑前把已写出的句子放进上下文：断点续跑与不中断的一段，翻下一句时看到的上下文相同。
fn seed_history(path: &Path, before_index: u64, context_turns: usize) -> Vec<ContextTurn> {
    let Ok(body) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let keep = context_turns.clamp(0, 20);
    if keep == 0 {
        return Vec::new();
    }
    let mut out: Vec<ContextTurn> = body
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str::<ReplayLine>(l).ok())
        .filter(|line| line.index < before_index)
        .map(|line| ContextTurn {
            speaker: line.speaker,
            src: line.raw,
            dst: line.translated,
        })
        .collect();
    if out.len() > keep {
        out.drain(..out.len() - keep);
    }
    out
}

fn base_meta(req: &ReplayRunRequest, run_id: &str, now: i64) -> ReplayMeta {
    let source_bytes = std::fs::metadata(&req.wav).map(|m| m.len()).unwrap_or(0);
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
        diarization: String::new(),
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
    let keep = req.settings.context_turns.clamp(0, 20);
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
        let (file, count) = if resume {
            let count = count_rows(path)?;
            let file = OpenOptions::new()
                .append(true)
                .open(path)
                .map_err(|_| ReplayError::Io)?;
            (file, count)
        } else {
            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
                .map_err(|_| ReplayError::Io)?;
            (file, 0)
        };
        Ok(Self {
            w: BufWriter::new(file),
            count,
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
    if req.mode == ReplayMode::TranslateOnly {
        // 这个模式只读上次的 `.jsonl`，录音从来不开——它不在不该挡住续跑（#196 裁定 1）。
        if super::alignment_input(&req.wav, req.transcript.as_deref(), req.mode).is_none() {
            return Err(ReplayError::TranscriptMissing);
        }
    } else {
        let probe: ReplayProbe = probe_recording(&req.wav, req.transcript.as_deref(), req.mode);
        if !probe.enabled {
            let reason = probe.reason.unwrap_or(super::ReplayDisabled::Missing);
            return Err(match reason {
                super::ReplayDisabled::UnsupportedFormat => ReplayError::UnsupportedFormat(
                    probe.detail.unwrap_or_else(|| "不是 WAV".to_string()),
                ),
                super::ReplayDisabled::TranscriptMissing => ReplayError::TranscriptMissing,
                super::ReplayDisabled::Missing => ReplayError::Missing,
            });
        }
    }

    let now = now_or(req);
    let mut meta = base_meta(req, &req.run_id, now);
    // 与 `replay_status` 同一判定（`diarization_state`），界面与 meta 不会说不一致的话。
    meta.diarization = super::diarization_state(req.mode, diarizer.is_some()).to_string();
    let resume = req.resume.is_some();
    let mut writer = match LineWriter::new(&req.output_jsonl, resume) {
        Ok(w) => w,
        Err(e) => {
            // `.jsonl` 没拿到就没有本次运行的产物：不写 meta（写 meta 会碰不属于这次的路径）。
            return Err(e);
        }
    };
    writer.next_index = req.resume.as_ref().map(|r| r.next_index).unwrap_or(0);
    meta.next_index = writer.next_index;
    if write_meta(&req.output_meta, &meta, !resume).is_err() {
        // meta 拿不到（例如同名文件已存在）：撤掉刚建的 `.jsonl`，整体按失败处理。
        if !resume {
            let _ = std::fs::remove_file(&req.output_jsonl);
        }
        return Err(ReplayError::Io);
    }

    // 续跑：把已写出的句子补回上下文，断点前后的翻译请求看到同样的历史。
    let mut history: Vec<ContextTurn> = if resume {
        seed_history(
            &req.output_jsonl,
            writer.next_index,
            req.settings.context_turns,
        )
    } else {
        Vec::new()
    };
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
            meta.line_count = writer.count;
        }
        Err(e) => {
            meta.state = ReplayState::Failed;
            meta.failure = Some(e.detail_code().to_string());
            meta.next_index = writer.next_index;
        }
    }
    meta.finished_at_ms = Some(finished);
    write_meta(&req.output_meta, &meta, false)?;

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
    loop {
        // 分段扫描可能在一段长静音里跑很久；扫描返回后先看取消，别把扫完当成「跑完」。
        if control.is_cancelled() {
            return Ok(ReplayState::Interrupted);
        }
        let Some(seg) = segments.next_segment()? else {
            break;
        };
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

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::{count_rows, seed_history};

    fn line(index: u64, raw: &str, translated: &str) -> String {
        format!(
            r#"{{"index":{index},"start_sample":0,"start_ms":0,"end_ms":0,"forced":false,"speaker":null,"raw":"{raw}","translated":"{translated}"}}"#
        )
    }

    /// 续跑时 `line_count` 报总句数：已写出的行也算进去。
    #[test]
    fn row_count_includes_the_rows_already_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.wav.replay-r1.jsonl");
        std::fs::write(
            &path,
            format!("{}\n{}\n", line(0, "a", "甲"), line(1, "b", "乙")),
        )
        .unwrap();
        assert_eq!(count_rows(&path).unwrap(), 2);
    }

    struct EchoTranslator;

    impl super::ReplayTranslator for EchoTranslator {
        fn translate(
            &self,
            input: &super::ReplayTranslateInput,
        ) -> Result<String, super::ReplayError> {
            Ok(format!("译:{}", input.text))
        }
    }

    fn tone_wav(path: &std::path::Path) {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(path, spec).unwrap();
        for i in 0..3_200u64 {
            let x = 0.3 * (2.0 * std::f32::consts::PI * 300.0 * i as f32 / 16_000.0).sin();
            w.write_sample((x * 32767.0).round() as i16).unwrap();
        }
        w.finalize().unwrap();
    }

    /// 新跑的输出用 `create_new`：meta 已在同名路径上时整体失败，不覆盖旧文件、也不留半份 jsonl。
    #[test]
    fn an_existing_meta_file_stops_a_new_run_and_keeps_the_old_files() {
        use crate::replay::{ReplayMode, ReplayRunRequest, ReplaySettings};
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("s.wav");
        tone_wav(&wav);
        let transcript = dir.path().join("t.jsonl");
        std::fs::write(&transcript, format!("{}\n", line(0, "a", "甲"))).unwrap();
        let jsonl = dir.path().join("s.wav.replay-r1.jsonl");
        let meta = dir.path().join("s.wav.replay-r1.meta.json");
        std::fs::write(&meta, b"old-meta").unwrap();

        let req = ReplayRunRequest {
            run_id: "r1".to_string(),
            wav,
            mode: ReplayMode::TranslateOnly,
            transcript: Some(transcript),
            vad: ptt_audio::VadConfig::default(),
            settings: ReplaySettings::default(),
            now_ms: 1,
            output_jsonl: jsonl.clone(),
            output_meta: meta.clone(),
            resume: None,
        };
        let err = super::run_replay(
            &req,
            None,
            None,
            &EchoTranslator,
            None,
            &crate::replay::ReplayControl::default(),
            &mut |_| {},
        )
        .unwrap_err();
        assert!(matches!(err, crate::replay::ReplayError::Io), "{err}");
        assert!(!jsonl.exists(), "本次拿不到 meta 就撤掉刚建的 jsonl");
        assert_eq!(std::fs::read(&meta).unwrap(), b"old-meta", "旧文件原样");
    }

    /// 续跑前的上下文从已写出的句子来，且只取游标之前、按 `context_turns` 截断。
    #[test]
    fn resume_history_comes_from_committed_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.wav.replay-r1.jsonl");
        std::fs::write(
            &path,
            format!(
                "{}\n{}\n{}\n",
                line(0, "a", "甲"),
                line(1, "b", "乙"),
                line(2, "c", "丙")
            ),
        )
        .unwrap();

        let seeded = seed_history(&path, 3, 2);
        assert_eq!(seeded.len(), 2);
        assert_eq!(seeded[0].src, "b");
        assert_eq!(seeded[1].src, "c");

        // 游标之前的行才进上下文；0 条预算就是不要上下文。
        let before = seed_history(&path, 2, 8);
        assert_eq!(before.len(), 2);
        assert!(seed_history(&path, 3, 0).is_empty());
    }
}
