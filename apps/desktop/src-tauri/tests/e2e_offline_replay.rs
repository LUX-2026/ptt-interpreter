//! 离线回放验收（票 #135，OFF-1…OFF-8）：生成 WAV + 能量 VAD + 假识别/翻译，无设备、无模型。
//!
//! 边界口径：回放与实时走同一个 `ptt_audio::Segmenter`，同一 PCM + 同一 `VadConfig`
//! 必须逐样本一致（OFF-3 是硬断言，不允许“差异可接受”）。
//! 长音频用流式生成/流式读取，测试进程的 RSS 由 `ps` 采样（OFF-7）。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::f32::consts::PI;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ptt_app::listen::fakes::{EnergyVad, EnergyVadFactory};
use ptt_app::listen::ports::{AsrFactory, AsrOut, ListenAsr, SpeakerTagger};
use ptt_app::replay::{
    discard_outputs, probe_recording, read_transcript, run_replay, PcmStream, ReplayControl,
    ReplayDisabled, ReplayError, ReplayHub, ReplayLine, ReplayMode, ReplayRecognizer,
    ReplayRunRequest, ReplaySettings, ReplayState, ReplayTranslateInput, ReplayTranslator,
    WavSegments, REPLAY_SAMPLE_RATE,
};
use ptt_asr::AsrError;
use ptt_audio::{Segment, Segmenter, VadConfig};
use ptt_translate::fake::FakeTranslator;
use tempfile::TempDir;

const SR: u32 = REPLAY_SAMPLE_RATE;
/// 实时链路的采集块（100 ms），OFF-3 的“实时侧”按它喂分段器。
const LIVE_CHUNK: usize = 1600;

// ───────────── WAV / PCM 夹具 ─────────────

fn spec() -> hound::WavSpec {
    hound::WavSpec {
        channels: 1,
        sample_rate: SR,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    }
}

fn quant(x: f32) -> i16 {
    (x * 32767.0).round().clamp(-32768.0, 32767.0) as i16
}

fn write_pcm_wav(path: &Path, pcm: &[f32]) {
    let mut w = hound::WavWriter::create(path, spec()).expect("create wav");
    for &x in pcm {
        w.write_sample(quant(x)).expect("write sample");
    }
    w.finalize().expect("finalize wav");
}

/// 流式写“0.8 s 语音 + 1.2 s 静音”循环，避免长录音在测试里先占一份大 Vec。
fn write_pattern_wav(path: &Path, total_ms: u32) {
    let mut w = hound::WavWriter::create(path, spec()).expect("create wav");
    let mut t = 0u32;
    let mut idx: u64 = 0;
    while t < total_ms {
        let burst = (total_ms - t).min(800);
        for _ in 0..burst * 16 {
            let x = 0.3 * (2.0 * PI * 300.0 * idx as f32 / SR as f32).sin();
            w.write_sample(quant(x)).expect("write speech");
            idx += 1;
        }
        t += burst;
        let gap = (total_ms - t).min(1200);
        for _ in 0..gap * 16 {
            w.write_sample(0i16).expect("write silence");
            idx += 1;
        }
        t += gap;
    }
    w.finalize().expect("finalize wav");
}

/// `(幅度, 毫秒)`：幅度 0 = 静音。
fn pcm_of(parts: &[(f32, u32)]) -> Vec<f32> {
    let mut out = Vec::new();
    let mut idx: u64 = 0;
    for &(amp, ms) in parts {
        for _ in 0..ms * 16 {
            let x = if amp == 0.0 {
                0.0
            } else {
                amp * (2.0 * PI * 300.0 * idx as f32 / SR as f32).sin()
            };
            out.push(x);
            idx += 1;
        }
    }
    out
}

/// 用回放自己的流式读取器读回整段 PCM：实时侧与回放侧因此拿到逐样本相同的输入。
fn read_pcm(path: &Path) -> Vec<f32> {
    let mut st = PcmStream::open(path).expect("open wav");
    let mut all = Vec::new();
    loop {
        let n = st.next_into_buf().expect("read");
        if n == 0 {
            break;
        }
        all.extend_from_slice(st.buf());
    }
    all
}

fn shape(segs: &[Segment]) -> Vec<(u64, Vec<f32>, bool)> {
    segs.iter()
        .map(|s| (s.start_sample, s.samples.clone(), s.forced))
        .collect()
}

/// 实时侧口径：与采集一样按 100 ms 块推入分段器。
fn live_segments(pcm: &[f32], cfg: &VadConfig) -> Vec<(u64, Vec<f32>, bool)> {
    let mut seg = Segmenter::new(EnergyVad, cfg.clone()).expect("segmenter");
    let mut out = Vec::new();
    for chunk in pcm.chunks(LIVE_CHUNK) {
        out.extend(seg.push(chunk).expect("push"));
    }
    out.extend(seg.flush());
    shape(&out)
}

/// 回放侧口径：`run_replay` 用的就是 `WavSegments`。
fn replay_segments(wav: &Path, cfg: &VadConfig) -> Vec<(u64, Vec<f32>, bool)> {
    let mut it = WavSegments::new(wav, EnergyVad, cfg.clone()).expect("wav segments");
    let mut out = Vec::new();
    while let Some(s) = it.next_segment().expect("next segment") {
        out.push(s);
    }
    shape(&out)
}

// ───────────── 端口替身 ─────────────

struct CountingAsr {
    calls: Arc<AtomicU64>,
    sleep: Duration,
}

impl ReplayRecognizer for CountingAsr {
    fn recognize(&mut self, _samples: &[f32]) -> Result<String, ReplayError> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        if !self.sleep.is_zero() {
            std::thread::sleep(self.sleep);
        }
        Ok(format!("sentence {n}"))
    }
}

/// 翻译-only 回放若进入 ASR 就直接失败（OFF-2）。
struct NeverAsr;

impl ReplayRecognizer for NeverAsr {
    fn recognize(&mut self, _samples: &[f32]) -> Result<String, ReplayError> {
        panic!("翻译-only 回放不得进入 ASR");
    }
}

struct MapTranslator {
    calls: Mutex<Vec<ReplayTranslateInput>>,
}

impl MapTranslator {
    fn new() -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
        }
    }

    fn inputs(&self) -> Vec<ReplayTranslateInput> {
        self.calls.lock().expect("lock").clone()
    }
}

impl ReplayTranslator for MapTranslator {
    fn translate(&self, input: &ReplayTranslateInput) -> Result<String, ReplayError> {
        self.calls.lock().expect("lock").push(input.clone());
        Ok(format!("T({})", input.text))
    }
}

/// 长跑用：译文随句生成、不保存调用记录（保持内存平稳）。
struct EchoTranslator;

impl ReplayTranslator for EchoTranslator {
    fn translate(&self, input: &ReplayTranslateInput) -> Result<String, ReplayError> {
        Ok(input.text.clone())
    }
}

// ───────────── 请求 / 目录 ─────────────

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_millis() as i64
}

fn settings() -> ReplaySettings {
    ReplaySettings::default()
}

fn request(dir: &Path, wav: &Path, mode: ReplayMode, run: &str) -> ReplayRunRequest {
    ReplayRunRequest {
        run_id: run.to_string(),
        wav: wav.to_path_buf(),
        mode,
        transcript: None,
        vad: VadConfig::default(),
        settings: settings(),
        now_ms: now_ms(),
        output_jsonl: dir.join(format!("{run}.replay-{run}.jsonl")),
        output_meta: dir.join(format!("{run}.replay-{run}.meta.json")),
        resume: None,
    }
}

fn tmp(name: &str) -> TempDir {
    tempfile::Builder::new()
        .prefix(&format!("ptt-replay-{name}-"))
        .tempdir()
        .expect("tempdir")
}

fn jsonl_lines(path: &Path) -> Vec<serde_json::Value> {
    fs::read_to_string(path)
        .expect("read jsonl")
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("jsonl line"))
        .collect()
}

// ───────────── OFF-1 ─────────────

/// 5 分钟录音回放出转写与译文；原文件之后逐字节相同。
#[test]
fn e2e_offline_replay_off1_five_minutes_keeps_original() {
    let dir = tmp("off1");
    let wav = dir.path().join("meeting.wav");
    write_pattern_wav(&wav, 5 * 60 * 1000);
    let before = fs::read(&wav).expect("read original");

    let rig = hub_rig(Duration::from_millis(1));
    let start = Instant::now();
    let run = rig
        .hub
        .start(
            wav.clone(),
            ReplayMode::RecognizeTranslate,
            None,
            settings(),
        )
        .expect("start replay");
    let status = rig.wait(&run.run_id, Duration::from_secs(60), |s| {
        s.state != "running"
    });
    assert_eq!(status.state, "complete", "回放应正常跑完：{status:?}");
    assert!(
        start.elapsed() < Duration::from_secs(60),
        "5 分钟录音不应慢于 1 分钟"
    );
    assert!(
        status.done >= 100,
        "5 分钟按 2 秒一句应产出一百多句，实际 {}",
        status.done
    );
    assert!(
        status
            .lines
            .iter()
            .all(|l| !l.raw.is_empty() && !l.translated.is_empty()),
        "每句都要有转写与译文"
    );

    // 输出在原文件旁边，不覆盖原文件。
    let out_dir = Path::new(&run.output_jsonl).parent().expect("parent");
    assert_eq!(out_dir, wav.parent().expect("wav parent"));
    assert!(run.output_jsonl.contains(".replay-"), "输出必须带回放标记");
    let after = fs::read(&wav).expect("read original again");
    assert_eq!(before, after, "原录音必须逐字节不变");

    // 元数据带时间与本次所用设置（Work item 3）。
    let meta: serde_json::Value =
        serde_json::from_slice(&fs::read(&run.output_meta).expect("read meta")).expect("meta json");
    assert!(meta["created_at_ms"].as_i64().unwrap_or(0) > 0);
    assert_eq!(meta["mode"], "recognize_translate");
    assert_eq!(meta["state"], "complete");
    let min_silence = meta["vad"]["min_silence_s"]
        .as_f64()
        .expect("min_silence_s");
    assert!(
        (min_silence - 0.4).abs() < 1e-6,
        "VAD 快照应为默认值：{min_silence}"
    );
    assert_eq!(meta["vad"]["end_grace_ms"], 400);
    assert_eq!(meta["lang"]["src"], "en");
    assert_eq!(meta["lang"]["dst"], "zh");
    assert_eq!(meta["context"]["turns"], 8);
    assert_eq!(meta["context"]["max_chars"], 1200);
}

// ───────────── OFF-2 ─────────────

/// 翻译-only 复用上次的识别文本，且一次都不进入 ASR。
#[test]
fn e2e_offline_replay_off2_translate_only_skips_asr() {
    let dir = tmp("off2");
    let wav = dir.path().join("talk.wav");
    write_pcm_wav(&wav, &pcm_of(&[(0.3, 800), (0.0, 1000)]));
    let transcript = dir.path().join("prior.replay-old.jsonl");
    fs::write(
        &transcript,
        concat!(
            r#"{"index":0,"start_ms":0,"end_ms":800,"raw":"hello","translated":""}"#,
            "\n",
            r#"{"index":1,"start_ms":1800,"end_ms":2600,"raw":"world","translated":""}"#,
            "\n"
        ),
    )
    .expect("write transcript");

    let translator = MapTranslator::new();
    let mut req = request(dir.path(), &wav, ReplayMode::TranslateOnly, "off2");
    req.transcript = Some(transcript.clone());
    let control = ReplayControl::default();
    let mut lines = Vec::new();
    let mut never = NeverAsr;
    let out = run_replay(
        &req,
        None,
        Some(&mut never),
        &translator,
        None,
        &control,
        &mut |l: &ReplayLine| lines.push(l.clone()),
    )
    .expect("translate-only replay");

    assert_eq!(out.state, ReplayState::Complete);
    assert_eq!(out.lines_written, 2);
    let inputs = translator.inputs();
    assert_eq!(
        inputs.iter().map(|i| i.text.as_str()).collect::<Vec<_>>(),
        vec!["hello", "world"],
        "翻译输入必须来自存储的识别文本"
    );
    assert_eq!(
        lines.iter().map(|l| l.raw.as_str()).collect::<Vec<_>>(),
        vec!["hello", "world"]
    );
    assert_eq!(lines[0].translated, "T(hello)");
    // 上次的 .jsonl 只读，不被改写。
    let stored = read_transcript(&transcript).expect("transcript still readable");
    assert_eq!(stored.len(), 2);
    assert_eq!(stored[0].raw, "hello");
}

// ───────────── OFF-3 ─────────────

/// 同一 PCM + 同一 `VadConfig`：回放分段与实时逐样本一致（含强切段）。
#[test]
fn e2e_offline_replay_off3_boundaries_match_live_exactly() {
    let dir = tmp("off3");
    let wav = dir.path().join("boundaries.wav");
    // 短句 + 长句（16 秒连续语音必然触发 max_speech 强切）。
    let pcm = pcm_of(&[
        (0.3, 800),
        (0.0, 1000),
        (0.25, 500),
        (0.0, 900),
        (0.3, 16_000),
        (0.0, 1000),
    ]);
    write_pcm_wav(&wav, &pcm);
    let decoded = read_pcm(&wav);
    let cfg = VadConfig::default();

    let live = live_segments(&decoded, &cfg);
    let replay = replay_segments(&wav, &cfg);
    assert!(
        live.len() >= 4,
        "夹具应切出多段（含强切），实际 {}",
        live.len()
    );
    assert!(live.iter().any(|(_, _, forced)| *forced), "夹具应触发强切");
    assert_eq!(replay, live, "OFF-3：回放与实时的段边界/内容必须逐样本相同");

    // 执行器写的句子起点也要落在实时边界上。
    let translator = MapTranslator::new();
    let control = ReplayControl::default();
    let calls = Arc::new(AtomicU64::new(0));
    let mut lines = Vec::new();
    let req = request(dir.path(), &wav, ReplayMode::RecognizeTranslate, "off3");
    run_replay(
        &req,
        Some(Box::new(EnergyVad)),
        Some(&mut CountingAsr {
            calls: Arc::clone(&calls),
            sleep: Duration::ZERO,
        }),
        &translator,
        None,
        &control,
        &mut |l: &ReplayLine| lines.push(l.clone()),
    )
    .expect("replay");
    let live_starts: Vec<u64> = live
        .iter()
        .map(|(s, _, _)| s * 1000 / u64::from(SR))
        .collect();
    let got: Vec<u64> = lines.iter().map(|l| l.start_ms).collect();
    assert_eq!(got, live_starts, "回放句子起点必须与实时分段一致");
}

// ───────────── OFF-4 ─────────────

/// 用改过的 `VadConfig` 回放时，并发跑的实时分段不受影响，全局默认值也不被改。
#[test]
fn e2e_offline_replay_off4_modified_vad_leaves_live_untouched() {
    let dir = tmp("off4");
    let wav = dir.path().join("concurrent.wav");
    let pcm = pcm_of(&[
        (0.3, 800),
        (0.0, 700),
        (0.3, 500),
        (0.0, 900),
        (0.3, 12_000),
        (0.0, 1000),
    ]);
    write_pcm_wav(&wav, &pcm);
    let decoded = read_pcm(&wav);
    let snapshot = VadConfig::default();
    let baseline = live_segments(&decoded, &snapshot);

    let modified = VadConfig {
        min_silence_s: 0.1,
        end_grace_ms: 0,
        speech_pad_s: 0.0,
        max_speech_s: 4.0,
        min_speech_s: 0.1,
        force_window_s: 0.5,
        ..VadConfig::default()
    };

    let mut req = request(dir.path(), &wav, ReplayMode::RecognizeTranslate, "off4");
    req.vad = modified.clone();
    let calls = Arc::new(AtomicU64::new(0));
    let replay = std::thread::spawn(move || {
        let translator = EchoTranslator;
        let control = ReplayControl::default();
        run_replay(
            &req,
            Some(Box::new(EnergyVad)),
            Some(&mut CountingAsr {
                calls,
                sleep: Duration::from_millis(2),
            }),
            &translator,
            None,
            &control,
            &mut |_: &ReplayLine| {},
        )
    });

    // 回放在另一线程跑的同一时刻，实时侧继续按默认配置分段。
    let during = live_segments(&decoded, &VadConfig::default());
    replay.join().expect("join replay").expect("replay");

    assert_eq!(during, baseline, "OFF-4：实时分段必须与回放前完全一致");
    assert_eq!(
        VadConfig::default(),
        snapshot,
        "OFF-4：回放不得改动全局默认 VAD 配置"
    );
    let with_modified = replay_segments(&wav, &modified);
    assert_ne!(
        with_modified, baseline,
        "改过的配置必须真的生效，否则本用例证明不了隔离"
    );
}

// ───────────── OFF-5 ─────────────

/// 中断保留已产出的句子；续跑从断点接着写，序号连续无重复。
#[test]
fn e2e_offline_replay_off5_interrupt_keeps_partial_and_resumes() {
    let dir = tmp("off5");
    let wav = dir.path().join("interrupt.wav");
    write_pattern_wav(&wav, 10_000);
    let cfg = VadConfig::default();
    let total = live_segments(&read_pcm(&wav), &cfg).len();
    assert!(total >= 3, "夹具应至少切出 3 段，实际 {total}");

    let translator = MapTranslator::new();
    let req = request(dir.path(), &wav, ReplayMode::RecognizeTranslate, "off5");
    let control = Arc::new(ReplayControl::default());
    let stopper = Arc::clone(&control);
    let calls = Arc::new(AtomicU64::new(0));
    let mut seen = 0u64;
    let mut lines = Vec::new();
    let out = run_replay(
        &req,
        Some(Box::new(EnergyVad)),
        Some(&mut CountingAsr {
            calls,
            sleep: Duration::ZERO,
        }),
        &translator,
        None,
        &control,
        &mut |l: &ReplayLine| {
            lines.push(l.clone());
            seen += 1;
            if seen == 2 {
                stopper.cancel();
            }
        },
    )
    .expect("interrupted replay");
    assert_eq!(out.state, ReplayState::Interrupted);
    assert_eq!(out.lines_written, 2);
    assert_eq!(
        jsonl_lines(&req.output_jsonl).len(),
        2,
        "中断要保留已写出的两句"
    );
    let meta: serde_json::Value =
        serde_json::from_slice(&fs::read(&req.output_meta).expect("meta")).expect("meta json");
    assert_eq!(meta["state"], "interrupted");
    assert_eq!(meta["next_index"], 2);

    // 续跑：从第 2 句接着写同一份输出。
    let mut resume = request(dir.path(), &wav, ReplayMode::RecognizeTranslate, "off5");
    resume.output_jsonl = req.output_jsonl.clone();
    resume.output_meta = req.output_meta.clone();
    resume.resume = Some(ptt_app::replay::ReplayResume { next_index: 2 });
    let translator2 = MapTranslator::new();
    let control2 = ReplayControl::default();
    let out = run_replay(
        &resume,
        Some(Box::new(EnergyVad)),
        Some(&mut CountingAsr {
            calls: Arc::new(AtomicU64::new(0)),
            sleep: Duration::ZERO,
        }),
        &translator2,
        None,
        &control2,
        &mut |_: &ReplayLine| {},
    )
    .expect("resume replay");
    assert_eq!(out.state, ReplayState::Complete);
    let rows = jsonl_lines(&req.output_jsonl);
    assert_eq!(rows.len(), total, "续跑后应有完整结果");
    let indexes: Vec<u64> = rows
        .iter()
        .map(|r| r["index"].as_u64().expect("index"))
        .collect();
    assert_eq!(
        indexes,
        (0..total as u64).collect::<Vec<_>>(),
        "序号连续无重复"
    );
    let raw: Vec<&str> = rows
        .iter()
        .map(|r| r["raw"].as_str().expect("raw"))
        .collect();
    assert_eq!(raw[0], "sentence 0", "中断前的结果不得被重写");

    // 丢弃：只删回放产物，原录音还在。
    discard_outputs(&req.output_jsonl, &req.output_meta).expect("discard");
    assert!(!req.output_jsonl.exists());
    assert!(!req.output_meta.exists());
    assert!(wav.exists(), "丢弃不得碰原录音");
    // 误传原录音路径时必须拒绝且不删。
    assert!(matches!(
        discard_outputs(&wav, &req.output_meta),
        Err(ReplayError::BadState)
    ));
    assert!(wav.exists(), "拒绝时也不得删除原录音");
}

/// 服务层：取消 → 中断 → 续跑 → 丢弃（`replay_cancel/resume/discard` 的真实路径）。
#[test]
fn e2e_offline_replay_off5_hub_cancel_resume_discard() {
    let dir = tmp("off5hub");
    let wav = dir.path().join("hub.wav");
    write_pattern_wav(&wav, 10_000);
    let rig = hub_rig(Duration::from_millis(120));
    let run = rig
        .hub
        .start(
            wav.clone(),
            ReplayMode::RecognizeTranslate,
            None,
            settings(),
        )
        .expect("start");
    rig.wait(&run.run_id, Duration::from_secs(10), |s| s.done >= 1);
    rig.hub.cancel(&run.run_id).expect("cancel");
    let interrupted = rig.wait(&run.run_id, Duration::from_secs(10), |s| {
        s.state == "interrupted"
    });
    assert!(
        interrupted.next_index >= 1,
        "中断点应停在某句边界：{interrupted:?}"
    );
    assert!(
        std::path::Path::new(&run.output_jsonl).exists(),
        "中断也要保留部分结果"
    );
    let kept = jsonl_lines(Path::new(&run.output_jsonl)).len() as u64;
    assert_eq!(kept, interrupted.next_index);

    rig.hub.resume(&run.run_id).expect("resume");
    let done = rig.wait(&run.run_id, Duration::from_secs(30), |s| {
        s.state != "running"
    });
    assert_eq!(done.state, "complete", "{done:?}");
    assert!(done.done > kept, "续跑应补齐剩余句子");

    rig.hub.discard(&run.run_id).expect("discard");
    assert!(!Path::new(&run.output_jsonl).exists());
    assert!(!Path::new(&run.output_meta).exists());
    assert!(wav.exists(), "丢弃不得碰原录音");
    assert!(matches!(
        rig.hub.status(&run.run_id),
        Err(ReplayError::NotFound)
    ));
}

// ───────────── OFF-6（已改判：保留期不再是回放门槛） ─────────────

/// 录音文件再旧也能回放：保留期只管 `asr_spill` 的单句副本，不参与重跑门槛
/// （2026-12-10 需求决定；原 OFF-6「超保留期禁用」作废）。
#[test]
fn e2e_offline_replay_off6_old_recording_stays_replayable() {
    let dir = tmp("off6");
    let wav = dir.path().join("old.wav");
    write_pcm_wav(&wav, &pcm_of(&[(0.3, 500)]));
    // 把 mtime 拨到 30 天前：远超原来的 24h 保留期。
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(30 * 24 * 3600);
    std::fs::File::options()
        .write(true)
        .open(&wav)
        .expect("open")
        .set_modified(old)
        .expect("set mtime");

    let probe = probe_recording(&wav, None, ReplayMode::RecognizeTranslate);
    assert!(probe.enabled, "老旧录音不得因保留期被挡：{probe:?}");
    assert_eq!(probe.reason, None);
    assert!(probe.duration_ms > 0);
}

// ───────────── OFF-7 ─────────────

#[cfg(unix)]
fn rss_kb() -> u64 {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .expect("ps");
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse()
        .expect("rss number")
}

/// 20 分钟录音回放：第 1 分钟与结束时的 RSS 都报出来，增长 ≤ 50 MB。
/// 只在 unix 上跑：RSS 采样用 `ps -o rss=`。
#[cfg(unix)]
#[test]
fn e2e_offline_replay_off7_twenty_minutes_rss_bounded() {
    let dir = tmp("off7");
    let wav = dir.path().join("long.wav");
    write_pattern_wav(&wav, 20 * 60 * 1000);
    let req = request(dir.path(), &wav, ReplayMode::RecognizeTranslate, "off7");
    let control = Arc::new(ReplayControl::default());
    // 20 分钟音频约 600 句；每句识别占 110 ms，保证完整跑过 1 分钟（测量点才有意义）。
    let lines = Arc::new(AtomicU64::new(0));
    let counter = Arc::clone(&lines);
    let started = Instant::now();
    let worker = std::thread::spawn(move || {
        let translator = EchoTranslator;
        run_replay(
            &req,
            Some(Box::new(EnergyVad)),
            Some(&mut CountingAsr {
                calls: Arc::new(AtomicU64::new(0)),
                sleep: Duration::from_millis(110),
            }),
            &translator,
            None,
            &control,
            &mut |_: &ReplayLine| {
                counter.fetch_add(1, Ordering::SeqCst);
            },
        )
    });

    let mut at_1min = None;
    while !worker.is_finished() {
        std::thread::sleep(Duration::from_millis(250));
        if at_1min.is_none() && started.elapsed() >= Duration::from_secs(60) {
            at_1min = Some(rss_kb());
        }
    }
    let out = worker.join().expect("join").expect("20 分钟回放应成功");
    let end = rss_kb();
    let base = at_1min.expect("回放必须跑过 1 分钟，否则 OFF-7 的测量点不成立");
    let growth = end.saturating_sub(base);
    eprintln!(
        "OFF-7 RSS：1 分钟 {base} KB，结束 {end} KB，增长 {growth} KB（阈值 51200 KB）；句数 {}，耗时 {:?}",
        lines.load(Ordering::SeqCst),
        started.elapsed()
    );
    assert_eq!(out.state, ReplayState::Complete);
    assert!(out.lines_written >= 500, "20 分钟应有数百句");
    assert!(
        growth <= 50 * 1024,
        "OFF-7：第一分钟后 RSS 增长 {growth} KB 超过 50 MB（1min={base} KB end={end} KB）"
    );
}

// ───────────── OFF-8 ─────────────

/// 非 WAV 与不合规 WAV 都被拒绝，消息点名支持的格式；不产出任何文件。
#[test]
fn e2e_offline_replay_off8_rejects_non_wav_naming_format() {
    let dir = tmp("off8");
    let mp3 = dir.path().join("talk.mp3");
    fs::write(&mp3, b"ID3 not really audio").expect("write mp3");
    let probe = probe_recording(&mp3, None, ReplayMode::RecognizeTranslate);
    assert!(!probe.enabled);
    assert_eq!(probe.reason, Some(ReplayDisabled::UnsupportedFormat));
    // 界面文案只按 reason 映射；格式细节仍留在 detail 里供诊断与自检。
    let detail = probe.detail.expect("拒绝要带格式细节");
    assert!(detail.contains("WAV"), "细节必须点名 WAV：{detail}");
    assert!(detail.contains("mp3"), "细节应带上实际收到的格式：{detail}");

    let req = request(dir.path(), &mp3, ReplayMode::RecognizeTranslate, "off8");
    let err = run_replay(
        &req,
        Some(Box::new(EnergyVad)),
        Some(&mut NeverAsr),
        &EchoTranslator,
        None,
        &ReplayControl::default(),
        &mut |_: &ReplayLine| {},
    )
    .expect_err("压缩音频不得回放");
    match &err {
        ReplayError::UnsupportedFormat(m) => {
            assert!(m.contains("WAV"), "错误消息必须点名 WAV：{m}")
        }
        other => panic!("应报不支持的格式，实际 {other:?}"),
    }
    assert!(!req.output_jsonl.exists(), "被拒绝时不得产出结果文件");
    assert!(!req.output_meta.exists(), "被拒绝时不得产出元数据");

    // 名字是 .wav 但布局不合规（48 kHz）同样拒绝。
    let mut bad = spec();
    bad.sample_rate = 48_000;
    let bad_wav = dir.path().join("48k.wav");
    let mut w = hound::WavWriter::create(&bad_wav, bad).expect("create 48k");
    w.write_sample(0i16).expect("sample");
    w.finalize().expect("finalize");
    let probe = probe_recording(&bad_wav, None, ReplayMode::RecognizeTranslate);
    assert_eq!(probe.reason, Some(ReplayDisabled::UnsupportedFormat));
    let detail = probe.detail.expect("细节");
    assert!(detail.contains("48000"), "细节应带上实际采样率：{detail}");
}

// ───────────── 服务层测试台 ─────────────

struct AlwaysAsr {
    calls: Arc<AtomicU64>,
    sleep: Duration,
}

impl ListenAsr for AlwaysAsr {
    fn transcribe(&mut self, _pcm: &[f32], _sample_rate: u32) -> Result<AsrOut, AsrError> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        if !self.sleep.is_zero() {
            std::thread::sleep(self.sleep);
        }
        Ok(AsrOut {
            text: format!("line {n}"),
            lang: Some("en".to_string()),
        })
    }
}

struct AlwaysAsrFactory {
    calls: Arc<AtomicU64>,
    sleep: Duration,
}

impl AsrFactory for AlwaysAsrFactory {
    fn create(&self) -> Result<Box<dyn ListenAsr>, AsrError> {
        Ok(Box::new(AlwaysAsr {
            calls: Arc::clone(&self.calls),
            sleep: self.sleep,
        }))
    }
}

struct HubRig {
    hub: ReplayHub,
    _rt: tokio::runtime::Runtime,
}

impl HubRig {
    fn wait(
        &self,
        run_id: &str,
        timeout: Duration,
        mut pred: impl FnMut(&ptt_app::replay::ReplayStatusDto) -> bool,
    ) -> ptt_app::replay::ReplayStatusDto {
        let deadline = Instant::now() + timeout;
        loop {
            let st = self.hub.status(run_id).expect("status");
            if pred(&st) {
                return st;
            }
            assert!(
                Instant::now() < deadline,
                "等回放状态超时，最后状态：{st:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn hub_rig(sleep: Duration) -> HubRig {
    hub_rig_with(sleep, None)
}

fn hub_rig_with(sleep: Duration, tagger: Option<Arc<dyn SpeakerTagger>>) -> HubRig {
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let hub = ReplayHub::new(
        Arc::new(AlwaysAsrFactory {
            calls: Arc::new(AtomicU64::new(0)),
            sleep,
        }) as Arc<dyn AsrFactory>,
        Arc::new(EnergyVadFactory) as Arc<dyn ptt_app::listen::ports::VadFactory>,
        Arc::new(FakeTranslator::new(Vec::new())) as Arc<dyn ptt_translate::Translator>,
        tagger,
        rt.handle().clone(),
    );
    HubRig { hub, _rt: rt }
}

/// 标注器桩：`enabled()` 由构造时给定，用来分辨「有标注器但关着」与「真的开着」。
struct StubTagger {
    on: bool,
}

impl SpeakerTagger for StubTagger {
    fn tag(&self, _utt: u64, _pcm: &[f32]) -> Option<String> {
        Some("spk1".to_string())
    }
    fn enabled(&self) -> bool {
        self.on
    }
}

/// `replay_status.diarization`：界面读不到 `.meta.json`，完成态那句「没有可用标注器」
/// 只能从 status 来；三档与模式/标注器开闭一一对应。
#[test]
fn e2e_offline_replay_status_reports_diarization_state() {
    let dir = tmp("off-dia");
    let wav = dir.path().join("talk.wav");
    write_pcm_wav(&wav, &pcm_of(&[(0.3, 300)]));

    let off = hub_rig(Duration::ZERO);
    let run = off
        .hub
        .start(
            wav.clone(),
            ReplayMode::RecognizeTranslate,
            None,
            settings(),
        )
        .expect("start");
    let st = off.hub.status(&run.run_id).expect("status");
    assert_eq!(
        st.diarization.as_deref(),
        Some("off"),
        "不做标注的模式为 off"
    );

    let no_tagger = hub_rig(Duration::ZERO);
    let run = no_tagger
        .hub
        .start(wav.clone(), ReplayMode::Everything, None, settings())
        .expect("start");
    let st = no_tagger.hub.status(&run.run_id).expect("status");
    assert_eq!(
        st.diarization.as_deref(),
        Some("unavailable"),
        "everything 但没有标注器为 unavailable"
    );

    let disabled = hub_rig_with(
        Duration::ZERO,
        Some(Arc::new(StubTagger { on: false }) as Arc<dyn SpeakerTagger>),
    );
    let run = disabled
        .hub
        .start(wav.clone(), ReplayMode::Everything, None, settings())
        .expect("start");
    let st = disabled.hub.status(&run.run_id).expect("status");
    assert_eq!(
        st.diarization.as_deref(),
        Some("unavailable"),
        "标注器关着（enabled=false）同样算 unavailable"
    );

    let on = hub_rig_with(
        Duration::ZERO,
        Some(Arc::new(StubTagger { on: true }) as Arc<dyn SpeakerTagger>),
    );
    let run = on
        .hub
        .start(wav, ReplayMode::Everything, None, settings())
        .expect("start");
    let st = on.hub.status(&run.run_id).expect("status");
    assert_eq!(st.diarization.as_deref(), Some("on"), "有可用标注器为 on");
}

// ───────────── probe 最新产物 / replay_current（门 1b 后新增）─────────────

fn set_mtime(path: &Path, secs: i64) {
    let t = std::time::UNIX_EPOCH + Duration::from_secs(u64::try_from(secs).expect("secs"));
    fs::File::options()
        .write(true)
        .open(path)
        .expect("open")
        .set_modified(t)
        .expect("set mtime");
}

/// 探活要在同目录里认出**这段录音**最新的那次产物：隔天重开应用也能「只重新翻译」。
#[test]
fn e2e_offline_replay_probe_reports_latest_output_of_the_same_recording() {
    let dir = tmp("off-latest");
    let wav = dir.path().join("talk.wav");
    write_pcm_wav(&wav, &pcm_of(&[(0.3, 300)]));

    let older = dir.path().join("talk.wav.replay-0000000000001-0000.jsonl");
    let newer = dir.path().join("talk.wav.replay-0000000000002-0000.jsonl");
    let other = dir.path().join("other.wav.replay-0000000000003-0000.jsonl");
    for p in [&older, &newer, &other] {
        fs::write(p, "").expect("write artifact");
    }
    set_mtime(&older, 1_700_000_000);
    set_mtime(&newer, 1_700_000_500);
    set_mtime(&other, 1_700_000_900);

    let probe = probe_recording(&wav, None, ReplayMode::RecognizeTranslate);
    assert!(probe.enabled, "有 WAV 就能重跑：{probe:?}");
    assert_eq!(
        probe.latest_jsonl.as_deref(),
        Some(newer.as_path()),
        "只认同一录音的最新产物，别把别的录音算进来"
    );
    assert_eq!(probe.latest_jsonl_ms, Some(1_700_000_500_000));

    // 只重新翻译缺上次识别结果：这一档不可用，但最新产物与文件事实照常给出
    // （界面据此判这一档可用性；已选态的时长/采样率/声道不因此变 0）。
    let off = probe_recording(&wav, None, ReplayMode::TranslateOnly);
    assert!(!off.enabled);
    assert_eq!(off.reason, Some(ReplayDisabled::TranscriptMissing));
    assert_eq!(off.latest_jsonl.as_deref(), Some(newer.as_path()));
    assert!(off.duration_ms > 0, "时长不得因缺转写清零：{off:?}");
    assert_eq!(off.sample_rate, SR);
    assert_eq!(off.channels, 1);
}

/// `replay_current`：窗口关掉重开要能回到运行视图；跑完/app 重启后不报「在跑」。
#[test]
fn e2e_offline_replay_current_tracks_the_running_run() {
    let dir = tmp("off-current");
    let wav = dir.path().join("meeting.wav");
    write_pattern_wav(&wav, 4_000);
    // 每句 30 ms：状态在 `start` 里同步置为 running，这里读到的必然是运行中。
    let rig = hub_rig(Duration::from_millis(30));

    let before = rig.hub.current();
    assert!(before.run_id.is_none(), "还没开跑：{before:?}");
    assert!(before.state.is_none());

    let run = rig
        .hub
        .start(wav, ReplayMode::RecognizeTranslate, None, settings())
        .expect("start");
    let during = rig.hub.current();
    assert_eq!(
        during.state.as_deref(),
        Some("running"),
        "正在跑：{during:?}"
    );
    assert_eq!(during.run_id.as_deref(), Some(run.run_id.as_str()));

    // 中断后关掉面板，入口要能变成「继续未完成的重跑」：中断态也得从 current 报出来。
    rig.hub.cancel(&run.run_id).expect("cancel");
    let stopped = rig.wait(&run.run_id, Duration::from_secs(30), |s| {
        s.state == "interrupted"
    });
    assert_eq!(stopped.state, "interrupted");
    let paused = rig.hub.current();
    assert_eq!(paused.state.as_deref(), Some("interrupted"), "{paused:?}");
    assert_eq!(paused.run_id.as_deref(), Some(run.run_id.as_str()));

    // 完成/失败不算：跑完就不再带回来。
    rig.hub.resume(&run.run_id).expect("resume");
    let done = rig.wait(&run.run_id, Duration::from_secs(30), |s| {
        s.state != "running"
    });
    assert_eq!(done.state, "complete");
    let after = rig.hub.current();
    assert!(after.run_id.is_none(), "跑完就不再带回：{after:?}");
    assert!(after.state.is_none());
}

/// 「换文件」：结束中断记录但不删产物；删产物仍只走 discard。入口随后回到普通态。
#[test]
fn e2e_offline_replay_abandon_keeps_artifacts() {
    let dir = tmp("off-abandon");
    let wav = dir.path().join("meeting.wav");
    write_pattern_wav(&wav, 4_000);
    let rig = hub_rig(Duration::from_millis(30));
    let run = rig
        .hub
        .start(wav, ReplayMode::RecognizeTranslate, None, settings())
        .expect("start");
    rig.hub.cancel(&run.run_id).expect("cancel");
    let st = rig.wait(&run.run_id, Duration::from_secs(30), |s| {
        s.state == "interrupted"
    });
    let jsonl = st.output_jsonl.clone().expect("中断态有输出");
    let meta = st.output_meta.clone().expect("中断态有元数据");
    assert!(Path::new(&jsonl).exists() && Path::new(&meta).exists());

    rig.hub.abandon(&run.run_id).expect("abandon");
    assert!(rig.hub.current().run_id.is_none(), "结束时入口要回到普通态");
    assert!(Path::new(&jsonl).is_file(), "结束不删结果文件");
    assert!(Path::new(&meta).is_file(), "结束不删元数据");
    let err = rig.hub.status(&run.run_id).expect_err("记录已结束");
    assert_eq!(err.detail_code(), "not_found:replay_run");
}

/// 同一时间只允许一次未完成的回放：别的录音在跑也拒；中断记录没结束也拒（换文件先 abandon）。
#[test]
fn e2e_offline_replay_start_refuses_while_another_run_is_unfinished() {
    let dir = tmp("off-one-unfinished");
    let first = dir.path().join("first.wav");
    let second = dir.path().join("second.wav");
    write_pattern_wav(&first, 4_000);
    write_pattern_wav(&second, 4_000);
    // 每句 200 ms：断言期间第一次回放必须还在跑。
    let rig = hub_rig(Duration::from_millis(200));
    let run = rig
        .hub
        .start(first, ReplayMode::RecognizeTranslate, None, settings())
        .expect("start");

    // 另一段录音也不行：不是「同一场」才算冲突。
    let err = rig
        .hub
        .start(
            second.clone(),
            ReplayMode::RecognizeTranslate,
            None,
            settings(),
        )
        .expect_err("已有回放在跑时拒绝");
    assert_eq!(err.detail_code(), "invalid:replay_running");

    // 中断记录同样算未完成：先结束它，或继续跑完。
    rig.hub.cancel(&run.run_id).expect("cancel");
    rig.wait(&run.run_id, Duration::from_secs(30), |s| {
        s.state == "interrupted"
    });
    let err = rig
        .hub
        .start(
            second.clone(),
            ReplayMode::RecognizeTranslate,
            None,
            settings(),
        )
        .expect_err("有中断记录时拒绝");
    assert_eq!(
        err.detail_code(),
        "invalid:replay_unfinished",
        "中断记录要给可分辨的拒绝原因"
    );

    // 结束中断记录（不删产物）后就能开始新的。
    rig.hub.abandon(&run.run_id).expect("abandon");
    rig.hub
        .start(second, ReplayMode::RecognizeTranslate, None, settings())
        .expect("结束了未完成回放就能开始新的");
}

/// abandon 只收中断记录：运行中、已完成/失败都要拒绝（`invalid:replay_state`），记录与产物不动。
#[test]
fn e2e_offline_replay_abandon_rejects_runs_that_are_not_interrupted() {
    let dir = tmp("off-abandon-state");
    let wav = dir.path().join("meeting.wav");
    write_pattern_wav(&wav, 4_000);
    let rig = hub_rig(Duration::from_millis(200));
    let run = rig
        .hub
        .start(wav, ReplayMode::RecognizeTranslate, None, settings())
        .expect("start");
    let err = rig.hub.abandon(&run.run_id).expect_err("运行中不能结束");
    assert_eq!(err.detail_code(), "invalid:replay_state");

    let done = rig.wait(&run.run_id, Duration::from_secs(30), |s| {
        s.state != "running"
    });
    assert_eq!(done.state, "complete");
    let err = rig.hub.abandon(&run.run_id).expect_err("完成记录不能结束");
    assert_eq!(err.detail_code(), "invalid:replay_state");
    // 拒绝不改状态：记录还在，产物也还在。
    let kept = rig.hub.status(&run.run_id).expect("记录还在");
    assert_eq!(kept.state, "complete");
    let jsonl = kept.output_jsonl.expect("完成态有输出");
    assert!(Path::new(&jsonl).is_file(), "拒绝结束时不删结果文件");
}

struct FailingAsrFactory;

impl AsrFactory for FailingAsrFactory {
    fn create(&self) -> Result<Box<dyn ListenAsr>, AsrError> {
        Err(AsrError::ModelUnavailable("测试用：模型不可用".to_string()))
    }
}

/// 产物路径只在文件真的存在时给出：后台失败到一句都没写出来时是 `null`，不返回指向空处的路径。
#[test]
fn e2e_offline_replay_status_hides_outputs_that_do_not_exist() {
    let dir = tmp("off-noout");
    let wav = dir.path().join("talk.wav");
    write_pcm_wav(&wav, &pcm_of(&[(0.3, 300)]));

    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let hub = ReplayHub::new(
        Arc::new(FailingAsrFactory) as Arc<dyn AsrFactory>,
        Arc::new(EnergyVadFactory) as Arc<dyn ptt_app::listen::ports::VadFactory>,
        Arc::new(FakeTranslator::new(Vec::new())) as Arc<dyn ptt_translate::Translator>,
        None,
        rt.handle().clone(),
    );
    let run = hub
        .start(wav, ReplayMode::RecognizeTranslate, None, settings())
        .expect("start");
    let st = hub.status(&run.run_id).expect("status");
    if st.state == "running" {
        // 引擎创建失败在起跑线程里立刻发生；等到终态再断言。
        let deadline = Instant::now() + Duration::from_secs(10);
        while hub.status(&run.run_id).expect("status").state == "running" {
            assert!(Instant::now() < deadline, "等终态超时");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    let st = hub.status(&run.run_id).expect("status");
    assert_eq!(st.state, "failed");
    assert_eq!(st.failure.as_deref(), Some("replay_asr_failed"));
    assert_eq!(st.output_jsonl, None, "没写出结果时不返回路径：{st:?}");
    assert_eq!(st.output_meta, None, "没写出元数据时不返回路径：{st:?}");
    drop(rt);
}

// ───────────── RMI（#196：续跑时对齐输入不在，保持中断） ─────────────

/// 上次识别的 `.jsonl`（`translate_only` 的输入），按真实行形状写。
fn write_transcript(path: &Path, n: u64) {
    let mut body = String::new();
    for i in 0..n {
        body.push_str(&format!(
            "{{\"index\":{i},\"start_ms\":{},\"end_ms\":{},\"raw\":\"line {i}\",\"translated\":\"\"}}\n",
            i * 1000,
            i * 1000 + 900
        ));
    }
    fs::write(path, body).expect("write transcript");
}

/// RMI-1 / RMI-2：录音被挪走后续跑，返回 `invalid:missing` 且运行仍是 `interrupted`，
/// 断点与两份产物一个字节都不动；放回去就能从断点继续（续跑不重句）。
#[test]
fn e2e_offline_replay_rmi1_missing_input_on_resume_keeps_interrupted() {
    let dir = tmp("rmi1");
    let wav = dir.path().join("rmi1.wav");
    write_pattern_wav(&wav, 10_000);
    let rig = hub_rig(Duration::from_millis(120));
    let run = rig
        .hub
        .start(
            wav.clone(),
            ReplayMode::RecognizeTranslate,
            None,
            settings(),
        )
        .expect("start");
    rig.wait(&run.run_id, Duration::from_secs(10), |s| s.done >= 1);
    rig.hub.cancel(&run.run_id).expect("cancel");
    let before = rig.wait(&run.run_id, Duration::from_secs(10), |s| {
        s.state == "interrupted"
    });
    let jsonl_before = fs::read(&run.output_jsonl).expect("read jsonl");
    let meta_before = fs::read(&run.output_meta).expect("read meta");

    let away = dir.path().join("away.wav");
    fs::rename(&wav, &away).expect("move wav away");
    let err = rig.hub.resume(&run.run_id).expect_err("缺源文件不得续跑");
    assert!(matches!(err, ReplayError::Missing), "要报 Missing：{err:?}");
    assert_eq!(err.detail_code(), "invalid:missing");

    let after = rig.hub.status(&run.run_id).expect("status");
    assert_eq!(
        after.state, "interrupted",
        "缺源文件必须保持中断：{after:?}"
    );
    assert_eq!(after.failure, None, "中断态不写失败原因");
    assert_eq!(after.next_index, before.next_index, "断点不许动");
    assert_eq!(
        fs::read(&run.output_jsonl).expect("read jsonl"),
        jsonl_before,
        "续跑被挡时结果文件一个字节都不许变"
    );
    assert_eq!(
        fs::read(&run.output_meta).expect("read meta"),
        meta_before,
        "续跑被挡时元数据一个字节都不许变"
    );
    assert_eq!(
        rig.hub.current().state.as_deref(),
        Some("interrupted"),
        "入口仍要带回这次中断"
    );

    fs::rename(&away, &wav).expect("put wav back");
    rig.hub.resume(&run.run_id).expect("放回去就能续");
    let done = rig.wait(&run.run_id, Duration::from_secs(30), |s| {
        s.state != "running"
    });
    assert_eq!(done.state, "complete", "{done:?}");
    assert!(done.done > before.done, "续跑要从断点补齐，不重头来");
    let lines = jsonl_lines(Path::new(&run.output_jsonl));
    let mut indexes: Vec<u64> = lines
        .iter()
        .map(|l| l["index"].as_u64().expect("index"))
        .collect();
    let unique = {
        let mut v = indexes.clone();
        v.sort_unstable();
        v.dedup();
        v.len()
    };
    assert_eq!(unique, indexes.len(), "续跑不得写出重复句子");
    indexes.clear();
}

/// RMI-3：`translate_only` 的对齐输入是上次的 `.jsonl`——它不在要报 `invalid:missing`
/// 并保持中断；只有录音不在不挡续跑（这个模式从来不开录音）。
#[test]
fn e2e_offline_replay_rmi3_translate_only_needs_the_transcript_not_the_wav() {
    let dir = tmp("rmi3");
    let wav = dir.path().join("rmi3.wav");
    write_pcm_wav(&wav, &pcm_of(&[(0.3, 300)]));
    let transcript = dir.path().join("prev.replay-r1.jsonl");
    // 行数要多：取消要落在循环中间，才能得到真正的中断态。
    write_transcript(&transcript, 200_000);
    let rig = hub_rig(Duration::ZERO);
    let run = rig
        .hub
        .start(
            wav.clone(),
            ReplayMode::TranslateOnly,
            Some(transcript.clone()),
            settings(),
        )
        .expect("start");
    rig.hub.cancel(&run.run_id).expect("cancel");
    rig.wait(&run.run_id, Duration::from_secs(30), |s| {
        s.state == "interrupted"
    });

    let away = dir.path().join("prev.moved.jsonl");
    fs::rename(&transcript, &away).expect("move transcript away");
    let err = rig
        .hub
        .resume(&run.run_id)
        .expect_err("上次的识别结果不在不得续跑");
    assert!(matches!(err, ReplayError::Missing), "要报 Missing：{err:?}");
    assert_eq!(err.detail_code(), "invalid:missing");
    assert_eq!(
        rig.hub.status(&run.run_id).expect("status").state,
        "interrupted",
        "缺识别结果也要保持中断"
    );

    // 录音不在不挡续跑：直接走执行器，`translate_only` 从头到尾不碰 WAV。
    let dir2 = tmp("rmi3b");
    let small = dir2.path().join("prev.replay-r2.jsonl");
    write_transcript(&small, 3);
    let gone = dir2.path().join("never-written.wav");
    assert!(!gone.exists(), "这条用例的前提是录音真的不在");
    let mut req = request(dir2.path(), &gone, ReplayMode::TranslateOnly, "rmi3b");
    req.transcript = Some(small);
    req.resume = Some(ptt_app::replay::ReplayResume { next_index: 0 });
    // 续跑是往已有产物上追加：先让它在，和真实的中断记录一致。
    fs::write(&req.output_jsonl, b"").expect("resume 目标文件先存在");
    let control = ReplayControl::default();
    let translator = EchoTranslator;
    let mut written = 0usize;
    let mut sink = |_: &ReplayLine| written += 1;
    let out = run_replay(&req, None, None, &translator, None, &control, &mut sink);
    assert!(
        out.is_ok(),
        "translate_only 只读识别结果，录音不在也要能续跑：{out:?}"
    );
    assert_eq!(written, 3, "三行都要翻译出来");
}

// ───────────── RSG（#180：续跑对齐输入内容变了 = 失败） ─────────────

/// 内容变、字节数不变：改中间一个字节，证明只比大小/mtime 不够。
fn flip_middle_byte(path: &Path) {
    let mut bytes = fs::read(path).expect("read source");
    assert!(bytes.len() > 8, "夹具要有可改的中间字节");
    let mid = bytes.len() / 2;
    bytes[mid] ^= 0x01;
    fs::write(path, bytes).expect("write changed source");
}

/// 把同一份字节写回去但换一个 mtime（内容不变必须仍可续）。
fn rewrite_same_bytes_new_mtime(path: &Path) {
    let bytes = fs::read(path).expect("read source");
    std::thread::sleep(Duration::from_millis(25));
    fs::write(path, bytes).expect("rewrite source");
}

fn interrupt_recognize_run(rig: &HubRig, wav: &Path) -> ptt_app::replay::ReplayRunDto {
    let run = rig
        .hub
        .start(
            wav.to_path_buf(),
            ReplayMode::RecognizeTranslate,
            None,
            settings(),
        )
        .expect("start");
    rig.wait(&run.run_id, Duration::from_secs(10), |s| s.done >= 1);
    rig.hub.cancel(&run.run_id).expect("cancel");
    rig.wait(&run.run_id, Duration::from_secs(10), |s| {
        s.state == "interrupted"
    });
    run
}

/// RSG-1：续跑前对齐输入内容变了（同字节数、只改中间一个字节）→
/// `invalid:source_changed`，运行成为 `failed` / `replay_source_changed`，两份产物一个字节都不动。
#[test]
fn e2e_offline_replay_rsg1_changed_input_fails_resume() {
    let dir = tmp("rsg1");
    let wav = dir.path().join("rsg1.wav");
    write_pattern_wav(&wav, 10_000);
    let rig = hub_rig(Duration::from_millis(120));
    let run = interrupt_recognize_run(&rig, &wav);
    let before = rig.hub.status(&run.run_id).expect("status");
    let jsonl_before = fs::read(&run.output_jsonl).expect("read jsonl");
    let meta_before = fs::read(&run.output_meta).expect("read meta");

    flip_middle_byte(&wav);
    let err = rig.hub.resume(&run.run_id).expect_err("内容变了不得续跑");
    assert_eq!(
        err.detail_code(),
        "invalid:source_changed",
        "要报 SourceChanged：{err:?}"
    );

    let after = rig.hub.status(&run.run_id).expect("status");
    assert_eq!(after.state, "failed", "内容变了是终止态：{after:?}");
    assert_eq!(after.failure.as_deref(), Some("replay_source_changed"));
    assert_eq!(after.done, before.done, "已出句数不动");
    assert_eq!(
        fs::read(&run.output_jsonl).expect("read jsonl"),
        jsonl_before,
        "失败时结果文件一个字节都不许变"
    );
    assert_eq!(
        fs::read(&run.output_meta).expect("read meta"),
        meta_before,
        "失败时元数据一个字节都不许变"
    );
    assert!(rig.hub.current().run_id.is_none(), "失败态不再带回入口");
}

/// RSG-2：同一份内容放回来、mtime 变了 → 仍可续跑（不能只比 mtime / 大小）。
#[test]
fn e2e_offline_replay_rsg2_same_bytes_new_mtime_still_resumes() {
    let dir = tmp("rsg2");
    let wav = dir.path().join("rsg2.wav");
    write_pattern_wav(&wav, 10_000);
    let rig = hub_rig(Duration::from_millis(120));
    let run = interrupt_recognize_run(&rig, &wav);
    let before = rig.hub.status(&run.run_id).expect("status");

    rewrite_same_bytes_new_mtime(&wav);
    let resumed = rig.hub.resume(&run.run_id).expect("同一份内容要能续");
    assert_eq!(resumed.run_id, run.run_id);
    let done = rig.wait(&run.run_id, Duration::from_secs(30), |s| {
        s.state != "running"
    });
    assert_eq!(done.state, "complete", "{done:?}");
    assert!(done.done > before.done, "续跑从断点往后，不重头来");
}

/// RSG-4：状态不对 + 文件也变了 → 先报 `invalid:replay_state`（状态检查在内容检查之前）。
#[test]
fn e2e_offline_replay_rsg4_state_is_checked_before_content() {
    let dir = tmp("rsg4");
    let wav = dir.path().join("rsg4.wav");
    write_pcm_wav(&wav, &pcm_of(&[(0.3, 300)]));
    let rig = hub_rig(Duration::ZERO);
    let run = rig
        .hub
        .start(
            wav.clone(),
            ReplayMode::RecognizeTranslate,
            None,
            settings(),
        )
        .expect("start");
    rig.wait(&run.run_id, Duration::from_secs(30), |s| {
        s.state == "complete"
    });

    flip_middle_byte(&wav);
    let err = rig.hub.resume(&run.run_id).expect_err("终态不得续跑");
    assert!(
        matches!(err, ReplayError::BadState),
        "要报 BadState：{err:?}"
    );
    assert_eq!(err.detail_code(), "invalid:replay_state");
}

/// RSG-5：`translate_only` 的对齐输入是上次的 `.jsonl`——换掉它 → `source_changed` 失败；
/// 只换录音 WAV → 照常续跑（这个模式从不读 WAV）。
#[test]
fn e2e_offline_replay_rsg5_translate_only_aligns_against_the_transcript() {
    let dir = tmp("rsg5");
    let wav = dir.path().join("rsg5.wav");
    write_pcm_wav(&wav, &pcm_of(&[(0.3, 300)]));
    let transcript = dir.path().join("prev.replay-r1.jsonl");
    write_transcript(&transcript, 200_000);
    let rig = hub_rig(Duration::ZERO);
    let run = rig
        .hub
        .start(
            wav.clone(),
            ReplayMode::TranslateOnly,
            Some(transcript.clone()),
            settings(),
        )
        .expect("start");
    rig.hub.cancel(&run.run_id).expect("cancel");
    rig.wait(&run.run_id, Duration::from_secs(30), |s| {
        s.state == "interrupted"
    });

    flip_middle_byte(&transcript);
    let err = rig
        .hub
        .resume(&run.run_id)
        .expect_err("识别结果变了不得续跑");
    assert_eq!(
        err.detail_code(),
        "invalid:source_changed",
        "要报 SourceChanged：{err:?}"
    );
    let after = rig.hub.status(&run.run_id).expect("status");
    assert_eq!(after.state, "failed", "{after:?}");
    assert_eq!(after.failure.as_deref(), Some("replay_source_changed"));

    // 只换 WAV：`translate_only` 不读它，续跑照常完成。
    let rig2 = hub_rig(Duration::ZERO);
    let transcript2 = dir.path().join("prev2.replay-r2.jsonl");
    write_transcript(&transcript2, 200_000);
    let run2 = rig2
        .hub
        .start(
            wav.clone(),
            ReplayMode::TranslateOnly,
            Some(transcript2.clone()),
            settings(),
        )
        .expect("start");
    rig2.hub.cancel(&run2.run_id).expect("cancel");
    rig2.wait(&run2.run_id, Duration::from_secs(30), |s| {
        s.state == "interrupted"
    });
    fs::write(&wav, b"not a wav anymore").expect("replace wav");
    rig2.hub
        .resume(&run2.run_id)
        .expect("换 WAV 不挡 translate_only");
    let done = rig2.wait(&run2.run_id, Duration::from_secs(30), |s| {
        s.state != "running"
    });
    assert_eq!(done.state, "complete", "{done:?}");
}

/// RMI-4：新跑（没有断点要保）遇到源文件不在，照旧按失败报出去，不留入口记录。
#[test]
fn e2e_offline_replay_rmi4_new_run_with_a_missing_wav_still_fails() {
    let dir = tmp("rmi4");
    let gone = dir.path().join("never-written.wav");
    let rig = hub_rig(Duration::ZERO);
    let err = rig
        .hub
        .start(gone, ReplayMode::RecognizeTranslate, None, settings())
        .expect_err("新跑缺源文件照样报错");
    assert!(matches!(err, ReplayError::Missing), "要报 Missing：{err:?}");
    assert_eq!(err.detail_code(), "invalid:missing");
    assert!(
        rig.hub.current().run_id.is_none(),
        "被拒绝的新跑不得留在入口"
    );

    // 另一半：`hub.start` 已经点下去、文件在 worker 打开前不见了（这里直接用执行器复现那一跳）。
    // 新跑没有断点要保，所以不套续跑那套「保持 interrupted」，就是 Missing（裁定 3）。
    let dir2 = tmp("rmi4b");
    let gone2 = dir2.path().join("vanished-after-start.wav");
    assert!(!gone2.exists(), "这条用例的前提是文件真的不在");
    let req = request(dir2.path(), &gone2, ReplayMode::RecognizeTranslate, "rmi4b");
    assert!(req.resume.is_none(), "这条走新跑路径，不带断点");
    let control = ReplayControl::default();
    let translator = EchoTranslator;
    let mut sink = |_: &ReplayLine| {};
    let out = run_replay(&req, None, None, &translator, None, &control, &mut sink);
    match out {
        Err(ReplayError::Missing) => {}
        other => panic!("新跑缺源文件要报 Missing：{other:?}"),
    }
}
