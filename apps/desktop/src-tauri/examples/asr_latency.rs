//! 说完到出字延迟实测（开发工具，不进发布包）：用应用自己的识别工厂（`listen::engines::default_factories`，与旁听/发言同一条
//! 构造路径：同模型目录、同线程数）跑真实 SenseVoice 定稿识别，逐行输出 JSON（每行一个测量点）。
//! 由 `scripts/measure-asr-latency.sh` 调用：`asr_latency <wav>...`（16kHz 单声道 16-bit）。不联网、不出声、不含识别文本（只输出字符数）。
//!
//! 测量点：
//! - `load`：引擎创建（含模型加载）耗时；
//! - `infer`：每个音频连续识别 3 遍，`pass=1` 是整个进程的**冷启动第一次**（仅第一个音频），其后为热；`rtf = 耗时/音频时长`；
//! - `embed`：说话人嵌入（旁听识别后紧跟的 `tag_ex` 同类开销）；
//! - `queue`：把所有音频**同时**交给同一把 `Mutex<引擎>`（旁听 actor 的 `Arc<Mutex<Box<dyn ListenAsr>>>` 同款），
//!   记每个音频的“等锁”与“识别”耗时，量化连续来句时的排队；
//! - `parallel_tag`：识别与嵌入串行 vs 并行的总耗时（旁听 `start_asr` 优化前后对比）。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::sync::{Arc, Mutex};
use std::time::Instant;

use ptt_app::composition::model_roots::for_app;
use ptt_app::listen::engines::{default_factories, embedding_extractor};

fn read_wav(p: &str) -> (Vec<f32>, f64) {
    let mut r = hound::WavReader::open(p).expect("open wav");
    let spec = r.spec();
    assert_eq!(spec.sample_rate, 16_000, "需要 16kHz：{p}");
    assert_eq!(spec.channels, 1, "需要单声道：{p}");
    let s: Vec<f32> = r
        .samples::<i16>()
        .map(|x| f32::from(x.unwrap()) / 32768.0)
        .collect();
    let secs = s.len() as f64 / 16_000.0;
    (s, secs)
}

fn ms(t: Instant) -> f64 {
    (t.elapsed().as_secs_f64() * 1000.0 * 10.0).round() / 10.0
}

fn main() {
    let paths: Vec<String> = std::env::args().skip(1).collect();
    assert!(!paths.is_empty(), "用法：asr_latency <wav>...");
    let wavs: Vec<(String, Vec<f32>, f64)> = paths
        .iter()
        .map(|p| {
            let (s, d) = read_wav(p);
            (p.clone(), s, d)
        })
        .collect();
    let roots = for_app(None, None);
    println!(
        r#"{{"kind":"env","model_root_set":{},"asr_threads":{}}}"#,
        roots.resolve().is_dir(),
        std::env::var("ASR_THREADS").unwrap_or_else(|_| "2".into())
    );

    let threads: i32 = std::env::var("ASR_THREADS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2);
    let (default_f, _) = default_factories(&roots);
    let asr_f: std::sync::Arc<dyn ptt_app::listen::ports::AsrFactory> = if threads == 2 {
        default_f
    } else {
        std::sync::Arc::new(ptt_app::listen::engines::SherpaAsrFactory {
            roots: roots.clone(),
            threads,
            tune: None,
        })
    };
    let t = Instant::now();
    let mut engine = match asr_f.create() {
        Ok(e) => e,
        Err(e) => {
            println!(r#"{{"kind":"error","what":"asr_create","err":"{e}"}}"#);
            std::process::exit(3);
        }
    };
    println!(r#"{{"kind":"load","ms":{}}}"#, ms(t));

    for (i, (p, s, dur)) in wavs.iter().enumerate() {
        for pass in 1..=3 {
            let t = Instant::now();
            let out = engine.transcribe(s, 16_000).expect("transcribe");
            let m = ms(t);
            println!(
                r#"{{"kind":"infer","file":{:?},"audio_s":{:.2},"pass":{},"cold_process":{},"ms":{},"rtf":{:.3},"chars":{}}}"#,
                std::path::Path::new(p)
                    .file_name()
                    .unwrap()
                    .to_string_lossy(),
                dur,
                pass,
                i == 0 && pass == 1,
                m,
                m / 1000.0 / dur,
                out.text.chars().count()
            );
        }
    }

    // 嵌入
    let ext = embedding_extractor(&roots);
    let mut embed_ms: Vec<f64> = Vec::new();
    if let Some(mut e) = ext {
        let mut out = vec![0f32; e.dim()];
        for (p, s, dur) in &wavs {
            let t = Instant::now();
            e.extract_into(s, &mut out).expect("embed");
            let m = ms(t);
            embed_ms.push(m);
            println!(
                r#"{{"kind":"embed","file":{:?},"audio_s":{:.2},"ms":{},"rtf":{:.3}}}"#,
                std::path::Path::new(p)
                    .file_name()
                    .unwrap()
                    .to_string_lossy(),
                dur,
                m,
                m / 1000.0 / dur
            );
        }
    } else {
        println!(r#"{{"kind":"embed","unavailable":true}}"#);
    }

    // 排队：同一把锁，所有音频同时到达（线程按给定顺序先后抢锁，间隔 5ms 保证顺序稳定）
    let shared = Arc::new(Mutex::new(engine));
    let t0 = Instant::now();
    let handles: Vec<_> = wavs
        .iter()
        .enumerate()
        .map(|(i, (p, s, dur))| {
            let (shared, s, p, dur) = (Arc::clone(&shared), s.clone(), p.clone(), *dur);
            std::thread::sleep(std::time::Duration::from_millis(5));
            std::thread::spawn(move || {
                let arrive = Instant::now();
                let mut g = shared.lock().unwrap();
                let wait = ms(arrive);
                let t = Instant::now();
                let _ = g.transcribe(&s, 16_000).expect("transcribe");
                let infer = ms(t);
                drop(g);
                println!(
                    r#"{{"kind":"queue","idx":{},"file":{:?},"audio_s":{:.2},"lock_wait_ms":{},"infer_ms":{},"text_ready_after_ms":{}}}"#,
                    i,
                    std::path::Path::new(&p).file_name().unwrap().to_string_lossy(),
                    dur,
                    wait,
                    infer,
                    ms(t0)
                );
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }

    // 串行 vs 并行（识别 + 嵌入）：取最长的音频
    if let (Some((_, s, dur)), Some(mut e)) = (
        wavs.iter().max_by(|a, b| a.2.total_cmp(&b.2)),
        embedding_extractor(&roots),
    ) {
        let mut out = vec![0f32; e.dim()];
        let mut g = shared.lock().unwrap();
        let t = Instant::now();
        let _ = g.transcribe(s, 16_000).unwrap();
        e.extract_into(s, &mut out).unwrap();
        let serial = ms(t);
        let t = Instant::now();
        std::thread::scope(|sc| {
            let h = sc.spawn(|| e.extract_into(s, &mut out));
            let _ = g.transcribe(s, 16_000).unwrap();
            h.join().unwrap().unwrap();
        });
        let parallel = ms(t);
        println!(
            r#"{{"kind":"parallel_tag","audio_s":{dur:.2},"serial_ms":{serial},"parallel_ms":{parallel}}}"#
        );
    }

    // 草稿（流式）通道实测：把音频按**真实时间**（每 100ms 一块）喂给 `DraftWorker`（与旁听同款线程/节流/引擎工厂），
    // 记“说话中首个草稿字出现时间”（距说话起点）与草稿更新次数；句尾再补 0.5s 静音（x-asr 需要尾静音）。
    // 取最长不超过 8 秒的音频（真实时间喂，别太久）。
    if let Some((p, s, dur)) = wavs
        .iter()
        .filter(|w| w.2 <= 8.5)
        .max_by(|a, b| a.2.total_cmp(&b.2))
    {
        use ptt_app::listen::draft::{DraftSink, DraftWorker, RuntimeTune, DRAFT_THROTTLE};
        let tune = Arc::new(RuntimeTune::default());
        let f = ptt_app::listen::engines::draft_factory(&roots, &tune);
        let t = Instant::now();
        match f.as_ref().map(|f| f.create()) {
            Some(Ok(engine)) => {
                let load = ms(t);
                let marks: Arc<Mutex<Vec<(f64, usize)>>> = Arc::default();
                let m2 = Arc::clone(&marks);
                let t0 = Instant::now();
                let sink: DraftSink = Arc::new(move |o| {
                    m2.lock().unwrap().push((ms(t0), o.text.chars().count()));
                });
                let mut w = DraftWorker::spawn(
                    engine,
                    sink,
                    DRAFT_THROTTLE,
                    Arc::new(std::sync::atomic::AtomicU64::new(0)),
                );
                let mut dropped_feed = 0u32;
                for c in s.chunks(1_600) {
                    if !w.feed(c) {
                        dropped_feed += 1;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                let speech_end_ms = ms(t0);
                for _ in 0..5 {
                    w.feed(&[0.0; 1_600]);
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                std::thread::sleep(std::time::Duration::from_millis(400));
                let m = marks.lock().unwrap().clone();
                println!(
                    r#"{{"kind":"draft","file":{:?},"audio_s":{:.2},"load_ms":{},"updates":{},"first_text_ms":{},"speech_end_ms":{},"last_update_ms":{},"final_chars":{},"dropped_feed":{}}}"#,
                    std::path::Path::new(p)
                        .file_name()
                        .unwrap()
                        .to_string_lossy(),
                    dur,
                    load,
                    m.len(),
                    m.first().map_or(-1.0, |x| x.0),
                    speech_end_ms,
                    m.last().map_or(-1.0, |x| x.0),
                    m.last().map_or(0, |x| x.1),
                    dropped_feed
                );
            }
            Some(Err(e)) => println!(r#"{{"kind":"draft","unavailable":true,"err":"{e}"}}"#),
            None => println!(r#"{{"kind":"draft","unavailable":true}}"#),
        }
    }
}
