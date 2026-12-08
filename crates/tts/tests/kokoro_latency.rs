//! Kokoro int8 首播延迟真机测量（票 44；需要本机模型，默认 `cargo nextest` 不跑）。
//!
//! 只测量、不优化：不改进引擎行为与默认值。测量口径：
//! - **冷启动首句**：每轮新建 `KokoroEngine`（等价于 `LazyEngine` 首次合成的加载路径），
//!   分别记录加载耗时与首句合成耗时；共 10 轮。
//! - **热态后续句**：同一引擎先做一次不计入的预热合成，随后连续 10 次合成。
//! - **RTF** = 合成耗时 / 音频时长。
//!
//! 运行（模型缺失时 skip，不失败）：
//! ```sh
//! SHERPA_ONNX_ARCHIVE_DIR=$PWD/.cache/sherpa-libs \
//!   cargo test -p ptt-tts --features sherpa --test kokoro_latency -- --ignored --nocapture
//! ```
//! 可选环境变量：
//! - `PTT_MODELS_DIR`：模型根目录（缺省 `<repo>/.cache/models`）。
//! - `PTT_TTS_THREADS`：推理线程数（缺省 8，保持历史首播延迟测量口径；生产线程数现由
//!   `composition` 的 `Tune.tts_threads` 预算决定，见 `spec/audio-pipeline/01b` §2b）。
//! - `PTT_KOKORO_OUT`：结果 Markdown 输出目录（缺省 `<repo>/.cache/eval-tts/kokoro-latency`）。
//!
//! 产物仅供人工/文档引用；不入 git。

#![cfg(feature = "sherpa")]
// 集成测试文件：测量失败即 panic（同 crates/asr/tests/golden.rs）；报告函数参数多只为一次性落盘。
#![allow(clippy::panic, clippy::expect_used, clippy::too_many_arguments)]

use std::path::{Path, PathBuf};
use std::time::Instant;

use ptt_tts::engine::{
    plan_chunks, ChunkConfig, ChunkOptions, KokoroEngine, KokoroPaths, SynthAudio, SynthRequest,
    TtsEngine, KOKORO_DIR_PREFIX,
};
use ptt_tts::numeric_norm::ReadingStyle;

const ROUNDS: usize = 10;

/// 代表性首句：中文约 24 字（一句会中发言人话）。
const ZH_TEXT: &str = "今天下午三点开会，请大家提前十分钟到会议室。";
/// 英文对照句。
const EN_TEXT: &str = "Let's start the meeting at three this afternoon.";
/// 生产分块路径的代表性整句（两句、含逗号），用于测“首块出声”延迟。
const CHUNK_TEXT: &str =
    "我们今天下午三点在二楼会议室开项目同步会，请大家提前十分钟到。第二件事是下周的发布计划。";

fn models_root() -> PathBuf {
    std::env::var_os("PTT_MODELS_DIR").map_or_else(
        || {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(".cache/models")
        },
        PathBuf::from,
    )
}

fn out_dir() -> PathBuf {
    std::env::var_os("PTT_KOKORO_OUT").map_or_else(
        || {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(".cache/eval-tts/kokoro-latency")
        },
        PathBuf::from,
    )
}

fn threads() -> i32 {
    std::env::var("PTT_TTS_THREADS")
        .ok()
        .and_then(|v| v.trim().parse::<i32>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(8)
}

/// 与 `ptt_tts::engine::chunk` 同口径的长度单位：CJK 2、其它 1（仅用于报告）。
fn units(s: &str) -> usize {
    s.chars()
        .map(|c| match c as u32 {
            0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF => 2,
            _ => 1,
        })
        .sum()
}

fn req(text: &str, lang: &str) -> SynthRequest {
    SynthRequest {
        text: text.into(),
        lang: lang.into(),
        voice: None,
        speed: 1.0,
    }
}

#[derive(Default, Clone)]
struct Samples {
    /// 合成耗时（毫秒）。
    synth_ms: Vec<f64>,
    /// 音频时长（毫秒）。
    audio_ms: Vec<f64>,
    /// 加载耗时（毫秒，仅冷启动路径有）。
    load_ms: Vec<f64>,
}

impl Samples {
    fn push(&mut self, synth_ms: f64, audio_ms: f64) {
        self.synth_ms.push(synth_ms);
        self.audio_ms.push(audio_ms);
    }

    fn push_load(&mut self, load_ms: f64) {
        self.load_ms.push(load_ms);
    }
}

fn pct(values: &[f64], p: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut v = values.to_vec();
    v.sort_by(|a, b| a.total_cmp(b));
    let idx = ((v.len() as f64 - 1.0) * p).round() as usize;
    v[idx]
}

fn max(values: &[f64]) -> f64 {
    values.iter().copied().fold(0.0_f64, f64::max)
}

fn summary(values: &[f64]) -> String {
    format!(
        "P50 {:.1} / P90 {:.1} / max {:.1}",
        pct(values, 0.50),
        pct(values, 0.90),
        max(values)
    )
}

fn rtf_stats(samples: &Samples) -> String {
    let rtfs: Vec<f64> = samples
        .synth_ms
        .iter()
        .zip(&samples.audio_ms)
        .filter(|(_, audio)| **audio > 0.0)
        .map(|(synth, audio)| synth / audio)
        .collect();
    summary(&rtfs)
}

/// 合成一次并返回（耗时毫秒，音频时长毫秒，音频）。空音频直接 panic：测量对象失效时不许静默通过。
fn synth_once(engine: &KokoroEngine, text: &str, lang: &str) -> (f64, f64, SynthAudio) {
    let start = Instant::now();
    let audio = engine
        .synth(&req(text, lang))
        .unwrap_or_else(|e| panic!("Kokoro 合成失败（{lang}）：{e}"));
    let synth_ms = start.elapsed().as_secs_f64() * 1000.0;
    assert!(
        !audio.samples.is_empty() && audio.sample_rate > 0,
        "Kokoro 返回空音频（{lang}）"
    );
    (synth_ms, audio.duration_ms() as f64, audio)
}

/// 生产分块路径：按默认 `ChunkConfig` 切块，测**首块**的冷启动与热态合成（首块合成完才可能出声）。
fn measure_first_chunk(
    paths: &KokoroPaths,
    text: &str,
    threads: i32,
) -> (Vec<String>, Samples, Samples) {
    let chunks = plan_chunks(text, &ChunkOptions::new(ReadingStyle::Cjk));
    assert!(!chunks.is_empty(), "分块结果为空");
    eprintln!("分块（共 {} 块）：", chunks.len());
    for c in &chunks {
        eprintln!("  [{}] {} 字：{}", c.index, c.text.chars().count(), c.text);
    }
    let first = chunks.first().map(|c| c.text.as_str()).unwrap_or_default();

    let mut cold = Samples::default();
    for round in 0..ROUNDS {
        let load_start = Instant::now();
        let engine = KokoroEngine::new(paths, threads)
            .unwrap_or_else(|e| panic!("首块冷启动第 {} 轮加载失败：{e}", round + 1));
        let load_ms = load_start.elapsed().as_secs_f64() * 1000.0;
        let (synth_ms, audio_ms, _) = synth_once(&engine, first, "zh");
        eprintln!(
            "  first-chunk-cold[{:02}] load {:.1} ms + synth {:.1} ms（音频 {:.0} ms）",
            round + 1,
            load_ms,
            synth_ms,
            audio_ms
        );
        cold.push_load(load_ms);
        cold.push(synth_ms, audio_ms);
        drop(engine);
    }

    let mut warm = Samples::default();
    let engine = KokoroEngine::new(paths, threads).expect("首块热态加载失败");
    // 允许丢弃：预热合成只用于加载/预热，结果不参与统计（失败会在 synth_once 内 panic）。
    let _ = synth_once(&engine, first, "zh");
    for round in 0..ROUNDS {
        let (synth_ms, audio_ms, _) = synth_once(&engine, first, "zh");
        eprintln!(
            "  first-chunk-warm[{:02}] synth {:.1} ms（音频 {:.0} ms）",
            round + 1,
            synth_ms,
            audio_ms
        );
        warm.push(synth_ms, audio_ms);
    }
    (chunks.into_iter().map(|c| c.text).collect(), cold, warm)
}

/// 冷启动：每轮新建引擎（加载 + 首句合成）。
fn measure_cold(paths: &KokoroPaths, text: &str, lang: &str, threads: i32) -> Samples {
    let mut out = Samples::default();
    for round in 0..ROUNDS {
        let load_start = Instant::now();
        let engine = KokoroEngine::new(paths, threads)
            .unwrap_or_else(|e| panic!("第 {} 轮 Kokoro 加载失败：{e}", round + 1));
        let load_ms = load_start.elapsed().as_secs_f64() * 1000.0;
        let (synth_ms, audio_ms, audio) = synth_once(&engine, text, lang);
        eprintln!(
            "  cold[{:02}] load {:.1} ms + synth {:.1} ms（音频 {:.0} ms，{} 采样 @ {} Hz）",
            round + 1,
            load_ms,
            synth_ms,
            audio_ms,
            audio.samples.len(),
            audio.sample_rate
        );
        out.push_load(load_ms);
        out.push(synth_ms, audio_ms);
        drop(engine);
    }
    out
}

/// 热态：同一引擎，预热一次后连续 10 次。
fn measure_warm(paths: &KokoroPaths, text: &str, lang: &str, threads: i32) -> Samples {
    let mut out = Samples::default();
    let engine = KokoroEngine::new(paths, threads).expect("热态 Kokoro 加载失败");
    let (warm_synth, warm_audio, _) = synth_once(&engine, text, lang);
    eprintln!(
        "  warm  预热一次 {:.1} ms（音频 {:.0} ms）",
        warm_synth, warm_audio
    );
    for round in 0..ROUNDS {
        let (synth_ms, audio_ms, _) = synth_once(&engine, text, lang);
        eprintln!(
            "  warm[{:02}] synth {:.1} ms（音频 {:.0} ms）",
            round + 1,
            synth_ms,
            audio_ms
        );
        out.push(synth_ms, audio_ms);
    }
    out
}

fn total_ms(cold: &Samples) -> Vec<f64> {
    cold.load_ms
        .iter()
        .zip(&cold.synth_ms)
        .map(|(l, s)| l + s)
        .collect()
}

fn write_report(
    dir: &Path,
    machine: &str,
    threads: i32,
    load_end: &str,
    cold_zh: &Samples,
    warm_zh: &Samples,
    cold_en: &Samples,
    warm_en: &Samples,
    chunks: &[String],
    chunk_cold: &Samples,
    chunk_warm: &Samples,
    chunks_min: &[String],
    chunk_min_cold: &Samples,
    chunk_min_warm: &Samples,
) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let raw = format!(
        "# Kokoro int8 首播延迟原始数据\n\n\
         - 机器：{machine}\n\
         - 线程数：{threads}\n\
         - 轮数：冷/热各 {ROUNDS} 次；中文句 `{ZH_TEXT}`；英文句 `{EN_TEXT}`\n\
         - 结束负载：{load_end}\n\n\
         ## 中文\n\
         - 冷加载 ms：{:?}\n\
         - 冷首句合成 ms：{:?}\n\
         - 冷加载+首句 ms：{:?}\n\
         - 热态合成 ms：{:?}\n\
         - 热态音频 ms：{:?}\n\n\
         ## 英文\n\
         - 冷加载 ms：{:?}\n\
         - 冷首句合成 ms：{:?}\n\
         - 冷加载+首句 ms：{:?}\n\
         - 热态合成 ms：{:?}\n\
         - 热态音频 ms：{:?}\n\n\
         ## 生产分块路径（默认 ChunkConfig）\n\
         - 输入：`{CHUNK_TEXT}`\n\
         - 分块：{chunks:?}\n\
         - 首块冷加载 ms：{:?}\n\
         - 首块冷合成 ms：{:?}\n\
         - 首块冷加载+合成 ms：{:?}\n\
         - 首块热合成 ms：{:?}\n\
         - 首块热音频 ms：{:?}\n\n\
         ## 生产分块路径（8 字后逗号，首块 18 单位）\n\
         - 输入：`{ZH_TEXT}`\n\
         - 分块：{chunks_min:?}\n\
         - 首块冷加载 ms：{:?}\n\
         - 首块冷合成 ms：{:?}\n\
         - 首块冷加载+合成 ms：{:?}\n\
         - 首块热合成 ms：{:?}\n\
         - 首块热音频 ms：{:?}\n",
        cold_zh.load_ms,
        cold_zh.synth_ms,
        total_ms(cold_zh),
        warm_zh.synth_ms,
        warm_zh.audio_ms,
        cold_en.load_ms,
        cold_en.synth_ms,
        total_ms(cold_en),
        warm_en.synth_ms,
        warm_en.audio_ms,
        chunk_cold.load_ms,
        chunk_cold.synth_ms,
        total_ms(chunk_cold),
        chunk_warm.synth_ms,
        chunk_warm.audio_ms,
        chunk_min_cold.load_ms,
        chunk_min_cold.synth_ms,
        total_ms(chunk_min_cold),
        chunk_min_warm.synth_ms,
        chunk_min_warm.audio_ms,
    );
    std::fs::write(dir.join("raw.md"), raw)?;
    Ok(())
}

/// 首块上限候选测量（N-1124）：同一引擎热态，各候选值测 5 轮，选「≤1.5s 且不把句子切碎」的最大值。
/// 只用于本次标定，日常门禁不跑。
#[test]
#[ignore = "需要本机 Kokoro 模型；首块上限标定（N-1124）"]
fn kokoro_first_chunk_candidates() {
    let root = models_root();
    let Ok(paths) = KokoroPaths::from_dir(&root.join(KOKORO_DIR_PREFIX)) else {
        eprintln!("SKIP: Kokoro 模型不在 {}", root.display());
        return;
    };
    let threads = threads();
    let engine = KokoroEngine::new(&paths, threads).expect("候选测量加载失败");
    // 预热一次，排除冷加载对候选对比的影响。
    // 允许丢弃：仅用于预热，结果不参与统计（失败会在 synth_once 内 panic）。
    let _ = synth_once(&engine, "预热。", "zh");
    eprintln!("开始负载：{}", loadavg());

    const ROUNDS_CANDIDATE: usize = 5;
    let candidates = [20usize, 24, 28, 32, 40];
    for (label, text) in [("CHUNK_TEXT", CHUNK_TEXT), ("ZH_TEXT", ZH_TEXT)] {
        for fm in candidates {
            let opts = ChunkOptions {
                cfg: ChunkConfig {
                    first_max_units: fm,
                    ..ChunkConfig::default()
                },
                style: ReadingStyle::Cjk,
                normalize_numbers: true,
            };
            let chunks = plan_chunks(text, &opts);
            let first = chunks.first().map(|c| c.text.clone()).unwrap_or_default();
            let mut samples = Samples::default();
            for _ in 0..ROUNDS_CANDIDATE {
                let (synth_ms, audio_ms, _) = synth_once(&engine, &first, "zh");
                samples.push(synth_ms, audio_ms);
            }
            eprintln!(
                "candidate {label} first_max={fm}: 首块 {} 字 / {} 单位；合成 {}；RTF {}；块长 {:?}",
                first.chars().count(),
                units(&first),
                summary(&samples.synth_ms),
                rtf_stats(&samples),
                chunks.iter().map(|c| units(&c.text)).collect::<Vec<_>>()
            );
        }
    }
}

#[test]
#[ignore = "需要本机 Kokoro 模型；手动运行（见文件头命令）"]
fn kokoro_int8_first_play_latency() {
    let root = models_root();
    let Ok(paths) = KokoroPaths::from_dir(&root.join(KOKORO_DIR_PREFIX)) else {
        eprintln!(
            "SKIP: Kokoro 模型不在 {}（先运行 scripts/fetch-models.sh 的 tts_fixed 子集）",
            root.display()
        );
        return;
    };
    let threads = threads();

    eprintln!("模型：{}", paths.model.display());
    eprintln!("线程数：{threads}，冷/热各 {ROUNDS} 次");
    eprintln!("开始负载：{}", loadavg());

    eprintln!("== 中文冷启动 ==");
    let cold_zh = measure_cold(&paths, ZH_TEXT, "zh", threads);
    eprintln!("== 中文热态 ==");
    let warm_zh = measure_warm(&paths, ZH_TEXT, "zh", threads);
    eprintln!("== 英文冷启动 ==");
    let cold_en = measure_cold(&paths, EN_TEXT, "en", threads);
    eprintln!("== 英文热态 ==");
    let warm_en = measure_warm(&paths, EN_TEXT, "en", threads);
    eprintln!("== 生产分块路径：首块（CHUNK_TEXT） ==");
    let (chunks, chunk_cold, chunk_warm) = measure_first_chunk(&paths, CHUNK_TEXT, threads);
    eprintln!("== 生产分块路径：首块（ZH_TEXT） ==");
    let (chunks_min, chunk_min_cold, chunk_min_warm) =
        measure_first_chunk(&paths, ZH_TEXT, threads);

    let load_end = loadavg();
    eprintln!("结束负载：{load_end}");
    let machine = format!(
        "{}｜macOS {}｜{} 逻辑核｜{} GB 内存",
        sysctl("machdep.cpu.brand_string"),
        sw_vers(),
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(0),
        sysctl("hw.memsize")
            .parse::<u64>()
            .map(|b| b / 1024 / 1024 / 1024)
            .unwrap_or(0)
    );

    let report = format!(
        "\n===== Kokoro int8 首播延迟（{machine}；{threads} 线程；结束负载 {load_end}）=====\n\
         中文：\n\
           冷加载       {}
           冷首句合成   {}
           冷加载+首句  {}
           热态合成     {}
           热态 RTF     {}\n\
         英文：\n\
           冷加载       {}
           冷首句合成   {}
           冷加载+首句  {}
           热态合成     {}
           热态 RTF     {}\n\
         生产分块首块（{} 块，首块 {} 字，{} 单位）：\n\
           冷加载       {}
           冷首块合成   {}
           冷加载+首块  {}
           热首块合成   {}
           热首块 RTF   {}\n\
         生产分块首块（{} 块，首块 {} 字，{} 单位）：\n\
           冷加载       {}
           冷首块合成   {}
           冷加载+首块  {}
           热首块合成   {}
           热首块 RTF   {}\n\
         判据：用户可感知等待 ≤ 1500 ms（超过即不达标）。\n\
         ========================================================\n",
        summary(&cold_zh.load_ms),
        summary(&cold_zh.synth_ms),
        summary(&total_ms(&cold_zh)),
        summary(&warm_zh.synth_ms),
        rtf_stats(&warm_zh),
        summary(&cold_en.load_ms),
        summary(&cold_en.synth_ms),
        summary(&total_ms(&cold_en)),
        summary(&warm_en.synth_ms),
        rtf_stats(&warm_en),
        chunks.len(),
        chunks.first().map_or(0, |c| c.chars().count()),
        chunks.first().map_or(0, |c| units(c)),
        summary(&chunk_cold.load_ms),
        summary(&chunk_cold.synth_ms),
        summary(&total_ms(&chunk_cold)),
        summary(&chunk_warm.synth_ms),
        rtf_stats(&chunk_warm),
        chunks_min.len(),
        chunks_min.first().map_or(0, |c| c.chars().count()),
        chunks_min.first().map_or(0, |c| units(c)),
        summary(&chunk_min_cold.load_ms),
        summary(&chunk_min_cold.synth_ms),
        summary(&total_ms(&chunk_min_cold)),
        summary(&chunk_min_warm.synth_ms),
        rtf_stats(&chunk_min_warm),
    );
    eprintln!("{report}");

    let dir = out_dir();
    if let Err(e) = write_report(
        &dir,
        &machine,
        threads,
        &load_end,
        &cold_zh,
        &warm_zh,
        &cold_en,
        &warm_en,
        &chunks,
        &chunk_cold,
        &chunk_warm,
        &chunks_min,
        &chunk_min_cold,
        &chunk_min_warm,
    ) {
        eprintln!("警告：写报告失败（{}）：{e}", dir.display());
    } else {
        eprintln!("原始数据：{}", dir.join("raw.md").display());
    }
}

/// 1 分钟平均负载（`vm.loadavg`）；失败返回 `unknown`。用于标注测量时的系统噪声。
fn loadavg() -> String {
    let raw = sysctl("vm.loadavg");
    raw.trim_matches(|c| c == '{' || c == '}')
        .trim()
        .to_string()
}

/// 读 sysctl 值；失败返回 `unknown`（来源本机，不是测量对象）。
fn sysctl(key: &str) -> String {
    std::process::Command::new("sysctl")
        .args(["-n", key])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".into())
}

fn sw_vers() -> String {
    ["ProductVersion", "BuildVersion"]
        .iter()
        .filter_map(|k| {
            std::process::Command::new("sw_vers")
                .arg(format!("-{k}"))
                .output()
                .ok()
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .map(|s| s.trim().to_string())
        })
        .collect::<Vec<_>>()
        .join(" ")
}
