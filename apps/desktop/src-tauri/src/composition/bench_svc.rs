//! 真实基准服务（V2-8b，G24）：`state.json benchmark`/`tier` 的读写、取消/并发闸、真实探测（`AppProbes`）。
//!
//! - 纯逻辑（编排/判档/缓存有效性）在 `ptt_capability::bench`；本文件只做 IO 与装配。
//! - **只有 `bench_run` 命令会跑基准**（`ipc_wizard.rs`）；自动触发路径（G27）与 `capability_report` 只读缓存。
//!   `tests::only_the_bench_run_command_starts_a_real_bench` 用源码扫描守住这一点。
//! - 写 `state.json` 与 `quick_mru`/`ui` 共用 [`STATE_FILE_LOCK`]，只动 `benchmark` 与 `tier` 两个键。
//! - 探测不出声：识别/嵌入走本地引擎；TTS 走 `TtsHub::synth` 只取回样本，不进任何播放/虚拟麦路径。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ptt_capability::{BenchProbes, BenchRecord, Benchmark, HwFingerprint, Probe};
use ptt_core::{Lang, VoiceKind};
use serde_json::{json, Map, Value};
use tokio_util::sync::CancellationToken;

use super::tts_wiring::TtsHub;
use super::ui_state_svc::STATE_FILE_LOCK;
use crate::listen::ports::ListenAsr;
use crate::speak::ports::SynthReq;

// ───────────── 记录 <-> JSON ─────────────

fn num(v: Option<f64>) -> Value {
    v.filter(|x| x.is_finite())
        .map_or(Value::Null, |x| json!(x))
}

/// 记录 → `state.json.benchmark`（缺项写 null，读时按未测）。
pub fn record_to_json(r: &BenchRecord) -> Value {
    let chip = match r.hw.chip {
        ptt_capability::Chip::AppleSilicon => "apple_silicon",
        ptt_capability::Chip::Intel => "intel",
    };
    json!({
        "measured_at_ms": r.measured_at_ms,
        "hw": {"chip": chip, "mem_gb": r.hw.mem_gb, "cores": r.hw.cores},
        "asr_rtf": num(r.bench.asr_rtf),
        "embed_rtf": num(r.embed_rtf),
        "cpu_peak": num(r.bench.cpu_peak),
        "kokoro_s": num(r.bench.kokoro_s),
        "headroom_gb": num(r.headroom_gb),
        "incomplete": r.incomplete,
    })
}

/// `state.json.benchmark` → 记录；类型不对/缺硬件指纹 = `None`（当没记录，不报错）。
pub fn record_from_json(v: &Value) -> Option<BenchRecord> {
    let o = v.as_object()?;
    let hw = o.get("hw")?.as_object()?;
    let chip = match hw.get("chip")?.as_str()? {
        "apple_silicon" => ptt_capability::Chip::AppleSilicon,
        "intel" => ptt_capability::Chip::Intel,
        _ => return None,
    };
    let u32_of = |k: &str| {
        hw.get(k)
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
    };
    let f = |k: &str| o.get(k).and_then(Value::as_f64);
    let bench = Benchmark {
        asr_rtf: f("asr_rtf"),
        cpu_peak: f("cpu_peak"),
        kokoro_s: f("kokoro_s"),
    }
    .sanitized();
    Some(BenchRecord {
        measured_at_ms: o.get("measured_at_ms").and_then(Value::as_u64),
        hw: HwFingerprint {
            chip,
            mem_gb: u32_of("mem_gb")?,
            cores: u32_of("cores")?,
        },
        bench,
        embed_rtf: f("embed_rtf").filter(|x| x.is_finite() && *x >= 0.0),
        headroom_gb: f("headroom_gb").filter(|x| x.is_finite() && *x >= 0.0),
        incomplete: o
            .get("incomplete")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

// ───────────── 服务 ─────────────

#[derive(Debug, PartialEq, Eq)]
pub struct Busy;

pub struct BenchService {
    path: Option<PathBuf>,
    rec: Mutex<Option<BenchRecord>>,
    running: AtomicBool,
    cancel: Arc<AtomicBool>,
}

/// 占住“同一时刻只一个基准”；Drop 时放开并清取消标志。
pub struct RunGuard<'a>(&'a BenchService);

impl Drop for RunGuard<'_> {
    fn drop(&mut self) {
        self.0.cancel.store(false, Ordering::SeqCst);
        self.0.running.store(false, Ordering::SeqCst);
    }
}

impl BenchService {
    /// `path` = `state.json`。文件缺失/损坏/`benchmark` 类型不对 = 没记录。
    pub fn open(path: Option<PathBuf>) -> Self {
        let rec = path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v.get("benchmark").and_then(record_from_json));
        Self {
            path,
            rec: Mutex::new(rec),
            running: AtomicBool::new(false),
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn cached(&self) -> Option<BenchRecord> {
        *self.rec.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel)
    }

    /// 请求取消（没在跑也无害：下一次开始时标志会被清掉）。
    pub fn request_cancel(&self) {
        if self.running.load(Ordering::SeqCst) {
            self.cancel.store(true, Ordering::SeqCst);
        }
    }

    pub fn try_begin(&self) -> Result<RunGuard<'_>, Busy> {
        if self.running.swap(true, Ordering::SeqCst) {
            return Err(Busy);
        }
        self.cancel.store(false, Ordering::SeqCst);
        Ok(RunGuard(self))
    }

    /// 落盘（读-改-写，只动 `benchmark`/`tier`）并更新内存。写盘失败只记告警（基准结果仍返回给调用方）。
    pub fn store(&self, rec: &BenchRecord, tier: &str) {
        *self.rec.lock().unwrap_or_else(|e| e.into_inner()) = Some(*rec);
        let Some(path) = &self.path else {
            return;
        };
        let _g = STATE_FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut root = std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| match v {
                Value::Object(m) => Some(m),
                _ => None,
            })
            .unwrap_or_else(Map::new);
        root.insert("benchmark".into(), record_to_json(rec));
        root.insert("tier".into(), json!(tier));
        let text = serde_json::to_string_pretty(&Value::Object(root)).unwrap_or_default();
        if let Err(e) = ptt_platform::fs_perm::write_atomic_private(path, text.as_bytes()) {
            tracing::warn!(target: "ptt::app", err = %e, "benchmark write failed");
        }
    }
}

// ───────────── 真实探测 ─────────────

/// 合成的确定性“类语音”测试音（16kHz）：基频缓慢滑动 + 谐波 + 音节包络。只用来量速度，不量准确率。
pub fn synthetic_speechlike(seconds: f32) -> Vec<f32> {
    let n = (16_000.0 * seconds) as usize;
    (0..n)
        .map(|i| {
            let t = i as f32 / 16_000.0;
            let f0 = 120.0 + 30.0 * (t * 1.3).sin();
            let env = 0.5 + 0.5 * (t * 2.0 * std::f32::consts::PI * 3.0).sin();
            let ph = 2.0 * std::f32::consts::PI * f0 * t;
            0.25 * env * (ph.sin() + 0.5 * (2.0 * ph).sin() + 0.25 * (3.0 * ph).sin()) / 1.75
        })
        .collect()
}

const ASR_SECONDS: f32 = 6.0;
const EMBED_SECONDS: f32 = 4.0;
const PRESSURE: Duration = Duration::from_secs(3);
const SYNTH_TIMEOUT: Duration = Duration::from_secs(8);
const PROBE_TEXT: &str = "今天的会议我们先过一下议程。";

pub struct AppProbes {
    model_roots: ptt_models::roots::ModelRoots,
    tts: Option<Arc<TtsHub>>,
    cancel: Arc<AtomicBool>,
    asr: Option<Box<dyn ListenAsr>>,
    emb: Option<Box<dyn ptt_diar::EmbeddingExtractor>>,
}

impl AppProbes {
    pub fn new(
        model_roots: ptt_models::roots::ModelRoots,
        tts: Option<Arc<TtsHub>>,
        cancel: Arc<AtomicBool>,
    ) -> Self {
        Self {
            model_roots,
            tts,
            cancel,
            asr: None,
            emb: None,
        }
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    fn ensure_asr(&mut self) -> bool {
        if self.asr.is_none() {
            let (f, _) = crate::listen::engines::default_factories(&self.model_roots);
            self.asr = f.create().ok();
        }
        self.asr.is_some()
    }

    fn ensure_emb(&mut self) -> bool {
        if self.emb.is_none() {
            self.emb = crate::listen::engines::embedding_extractor(&self.model_roots);
        }
        self.emb.is_some()
    }

    /// 经 `TtsHub::synth` 合成一句，只取样本；每 100ms 查一次取消，超时按 `SYNTH_TIMEOUT`。
    /// 返回 (耗时秒, 音频秒)；`Err(true)` = 取消，`Err(false)` = 失败。
    fn synth_once(&self, kind: VoiceKind) -> Result<(f64, f64), bool> {
        let hub = self.tts.as_ref().ok_or(false)?;
        let synth = hub.synth();
        let req = SynthReq {
            text: PROBE_TEXT.to_string(),
            voice: kind,
            lang: Lang::new("zh"),
            speed: None,
        };
        let token = CancellationToken::new();
        let cancel = Arc::clone(&self.cancel);
        let start = Instant::now();
        let out = tauri::async_runtime::block_on(async {
            let fut = synth.synth(req, token.clone());
            tokio::pin!(fut);
            loop {
                tokio::select! {
                    r = &mut fut => break Some(r),
                    () = tokio::time::sleep(Duration::from_millis(100)) => {
                        if cancel.load(Ordering::SeqCst) { token.cancel(); break None; }
                        if start.elapsed() >= SYNTH_TIMEOUT { token.cancel(); return Err(false); }
                    }
                }
            }
            .ok_or(true)
        });
        let elapsed = start.elapsed().as_secs_f64();
        match out {
            Err(c) => Err(c),
            Ok(Ok(chunks)) => {
                let audio: f64 = chunks
                    .iter()
                    .map(|c| {
                        if c.sample_rate == 0 {
                            0.0
                        } else {
                            c.samples.len() as f64 / f64::from(c.sample_rate)
                        }
                    })
                    .sum();
                Ok((elapsed, audio))
            }
            Ok(Err(_)) => Err(false),
        }
    }
}

impl BenchProbes for AppProbes {
    fn asr_rtf(&mut self) -> Probe<f64> {
        if self.cancelled() {
            return Probe::Cancelled;
        }
        if !self.ensure_asr() {
            return Probe::Unavailable;
        }
        let audio = synthetic_speechlike(ASR_SECONDS);
        let Some(asr) = self.asr.as_mut() else {
            return Probe::Unavailable;
        };
        // 第一遍预热（加载/缓存），第二遍计时。
        if asr.transcribe(&audio, 16_000).is_err() {
            return Probe::Unavailable;
        }
        if self.cancel.load(Ordering::SeqCst) {
            return Probe::Cancelled;
        }
        let t = Instant::now();
        if asr.transcribe(&audio, 16_000).is_err() {
            return Probe::Unavailable;
        }
        Probe::Value(t.elapsed().as_secs_f64() / f64::from(ASR_SECONDS))
    }

    fn embed_rtf(&mut self) -> Probe<f64> {
        if self.cancelled() {
            return Probe::Cancelled;
        }
        if !self.ensure_emb() {
            return Probe::Unavailable;
        }
        let audio = synthetic_speechlike(EMBED_SECONDS);
        let Some(emb) = self.emb.as_mut() else {
            return Probe::Unavailable;
        };
        let mut out = vec![0f32; emb.dim()];
        if emb.extract_into(&audio, &mut out).is_err() {
            return Probe::Unavailable;
        }
        let t = Instant::now();
        for _ in 0..2 {
            if emb.extract_into(&audio, &mut out).is_err() {
                return Probe::Unavailable;
            }
        }
        Probe::Value(t.elapsed().as_secs_f64() / (2.0 * f64::from(EMBED_SECONDS)))
    }

    fn tts_fixed_s(&mut self) -> Probe<f64> {
        if self.cancelled() {
            return Probe::Cancelled;
        }
        match self.synth_once(VoiceKind::Fixed) {
            Ok((s, _)) => Probe::Value(s),
            Err(true) => Probe::Cancelled,
            Err(false) => Probe::Unavailable,
        }
    }

    fn cpu_pressure(&mut self) -> Probe<f64> {
        if self.cancelled() {
            return Probe::Cancelled;
        }
        let (have_asr, have_emb) = (self.ensure_asr(), self.ensure_emb());
        if !have_asr && !have_emb {
            return Probe::Unavailable;
        }
        let mut asr = if have_asr { self.asr.take() } else { None };
        let mut emb = if have_emb { self.emb.take() } else { None };
        let stop = AtomicBool::new(false);
        let cancel = Arc::clone(&self.cancel);
        let a_audio = synthetic_speechlike(ASR_SECONDS);
        let e_audio = synthetic_speechlike(EMBED_SECONDS);
        let mut peak = 0f64;
        std::thread::scope(|s| {
            if let Some(a) = asr.as_mut() {
                let (stop, cancel, audio) = (&stop, &cancel, &a_audio);
                s.spawn(move || {
                    while !stop.load(Ordering::SeqCst) && !cancel.load(Ordering::SeqCst) {
                        let _ = a.transcribe(audio, 16_000);
                    }
                });
            }
            if let Some(e) = emb.as_mut() {
                let (stop, cancel, audio) = (&stop, &cancel, &e_audio);
                s.spawn(move || {
                    let mut out = vec![0f32; e.dim()];
                    while !stop.load(Ordering::SeqCst) && !cancel.load(Ordering::SeqCst) {
                        let _ = e.extract_into(audio, &mut out);
                    }
                });
            }
            let mut sys = sysinfo::System::new();
            sys.refresh_cpu_usage();
            let start = Instant::now();
            while start.elapsed() < PRESSURE && !cancel.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(250));
                sys.refresh_cpu_usage();
                peak = peak.max(f64::from(sys.global_cpu_usage()) / 100.0);
            }
            stop.store(true, Ordering::SeqCst);
        });
        self.asr = asr;
        self.emb = emb;
        if self.cancelled() {
            return Probe::Cancelled;
        }
        Probe::Value(peak.clamp(0.0, 1.0))
    }

    fn headroom_gb(&mut self) -> Option<f64> {
        let mut sys = sysinfo::System::new();
        sys.refresh_memory();
        let gb = sys.available_memory() as f64 / (1u64 << 30) as f64;
        (gb.is_finite() && gb >= 0.0).then_some((gb * 10.0).round() / 10.0)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use ptt_capability::{Chip, OsVersion};

    fn rec() -> BenchRecord {
        BenchRecord {
            measured_at_ms: Some(1_000),
            hw: HwFingerprint {
                chip: Chip::AppleSilicon,
                mem_gb: 16,
                cores: 8,
            },
            bench: Benchmark {
                asr_rtf: Some(0.2),
                cpu_peak: Some(0.5),
                kokoro_s: Some(0.9),
            },
            embed_rtf: Some(0.1),
            headroom_gb: Some(6.5),
            incomplete: false,
        }
    }

    #[test]
    fn json_roundtrip_and_bad_shapes_are_no_record() {
        let r = rec();
        assert_eq!(record_from_json(&record_to_json(&r)), Some(r));
        assert_eq!(record_from_json(&json!(1)), None);
        assert_eq!(record_from_json(&json!({"hw": {"chip": "arm"}})), None);
        assert_eq!(record_from_json(&json!({"asr_rtf": 0.1})), None);
        // NaN/负数按未测
        let mut v = record_to_json(&r);
        v["asr_rtf"] = json!(-1.0);
        assert_eq!(record_from_json(&v).unwrap().bench.asr_rtf, None);
        let _ = OsVersion::MIN_SUPPORTED;
    }

    #[test]
    fn store_writes_only_benchmark_and_tier_and_reopens() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state.json");
        std::fs::write(
            &p,
            r#"{"state_version":1,"quick_mru":[{"id":"x"}],"ui":{"a":1}}"#,
        )
        .unwrap();
        let s = BenchService::open(Some(p.clone()));
        assert_eq!(s.cached(), None);
        s.store(&rec(), "B");
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["tier"], "B");
        assert_eq!(v["quick_mru"][0]["id"], "x");
        assert_eq!(v["ui"]["a"], 1);
        assert_eq!(v["state_version"], 1);
        assert_eq!(BenchService::open(Some(p)).cached(), Some(rec()));
    }

    #[test]
    fn corrupt_state_file_is_no_record_and_gets_rewritten() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state.json");
        std::fs::write(&p, "{nope").unwrap();
        let s = BenchService::open(Some(p.clone()));
        assert_eq!(s.cached(), None);
        s.store(&rec(), "A");
        assert_eq!(BenchService::open(Some(p)).cached(), Some(rec()));
    }

    #[test]
    fn only_one_bench_at_a_time_and_cancel_flag_resets() {
        let s = BenchService::open(None);
        s.request_cancel(); // 没在跑：无效
        let g = s.try_begin().unwrap();
        assert!(s.try_begin().is_err());
        s.request_cancel();
        assert!(s.cancel_flag().load(Ordering::SeqCst));
        drop(g);
        assert!(!s.cancel_flag().load(Ordering::SeqCst));
        assert!(s.try_begin().is_ok());
    }

    #[test]
    fn synthetic_audio_is_deterministic_and_bounded() {
        let a = synthetic_speechlike(1.0);
        assert_eq!(a.len(), 16_000);
        assert_eq!(a, synthetic_speechlike(1.0));
        assert!(a.iter().all(|x| x.abs() <= 0.26));
    }

    /// 8c 约束：自动触发路径无法触发基准——只有 `ipc_wizard.rs` 的 `bench_run` 命令能起真基准。
    #[test]
    fn only_the_bench_run_command_starts_a_real_bench() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut hits = Vec::new();
        let mut stack = vec![root];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    let t = std::fs::read_to_string(&p).unwrap();
                    if t.contains("AppProbes::new") && !p.ends_with("bench_svc.rs") {
                        hits.push(p.file_name().unwrap().to_string_lossy().into_owned());
                    }
                }
            }
        }
        assert_eq!(
            hits,
            ["ipc_wizard.rs"],
            "只有 bench_run 命令可以构造真实探测"
        );
    }
}
