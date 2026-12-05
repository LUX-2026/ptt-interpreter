//! 发言识别前处理评测（开发工具，不进发布包；`scripts/measure-asr-latency.sh --prep` 调用）。
//! 用 `tests/fixtures/synthetic`（zh/en 合成句 + expected.json 参考文本）逐句比较：
//!   `base`  = 首尾各补 1.5s 低电平噪声（模拟按键前后停顿）后原样送识别、auto 语种（改动前的发言链路）；
//!   `trim`  = 同上再经 `composition::asr_prep::prepare`（Silero VAD 裁首尾静音 + 短音频补零）、auto；
//!   `lang`  = trim 后用固定语种引擎（zh/en）；
//!   `clean` = 不补噪声的原句（参照，上限）。
//! 输出每个变体的平均耗时与平均 CER（只打印数字，不打印识别文本），以及 `mem` 行：识别器实例数与 RSS。
//! 用法：`asr_prep_eval <fixtures 目录>`；`ASR_THREADS` 指定推理线程（默认 2）。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::time::Instant;

use ptt_app::composition::asr_prep::prepare;
use ptt_app::composition::model_roots::for_app;
use ptt_app::listen::engines::{asr_dir_name, default_factories};
use ptt_asr::{cer, AsrEngine, SherpaModelPaths, SherpaSenseVoice};
use ptt_audio::{SmoothedVad, TrimCfg, VadConfig};

fn read_wav_16k(p: &std::path::Path) -> Vec<f32> {
    let mut r = hound::WavReader::open(p).expect("open wav");
    let sr = r.spec().sample_rate as f64;
    let s: Vec<f32> = r
        .samples::<i16>()
        .map(|x| f32::from(x.unwrap()) / 32768.0)
        .collect();
    if (sr - 16_000.0).abs() < 1.0 {
        return s;
    }
    // 线性插值重采样（评测用，足够）
    let n = (s.len() as f64 * 16_000.0 / sr) as usize;
    (0..n)
        .map(|i| {
            let x = i as f64 * sr / 16_000.0;
            let (a, f) = (x as usize, (x - x.floor()) as f32);
            let b = (a + 1).min(s.len() - 1);
            s[a] * (1.0 - f) + s[b] * f
        })
        .collect()
}

fn noise(n: usize, seed: &mut u64) -> Vec<f32> {
    (0..n)
        .map(|_| {
            *seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (((*seed >> 33) as f32 / (1u64 << 31) as f32) - 0.5) * 0.008
        })
        .collect()
}

fn rss_mb() -> f64 {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .expect("ps");
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<f64>()
        .unwrap_or(0.0)
        / 1024.0
}

/// `footprint -p`（phys_footprint，卸载后比 RSS 更能反映真实占用）。
fn footprint_mb() -> f64 {
    let out = std::process::Command::new("footprint")
        .args(["-p", &std::process::id().to_string()])
        .output()
        .expect("footprint");
    let t = String::from_utf8_lossy(&out.stdout).to_string();
    let l = t.lines().find(|l| l.contains("Footprint:")).unwrap_or("");
    let mut w = l
        .split("Footprint:")
        .nth(1)
        .unwrap_or("")
        .split_whitespace();
    let v: f64 = w.next().and_then(|x| x.parse().ok()).unwrap_or(0.0);
    match w.next() {
        Some("KB") => v / 1024.0,
        Some("GB") => v * 1024.0,
        _ => v,
    }
}

struct Acc {
    ms: f64,
    cer: f64,
    n: u32,
}

fn main() {
    let dir = std::path::PathBuf::from(
        std::env::args()
            .nth(1)
            .expect("用法：asr_prep_eval <fixtures 目录>"),
    );
    let threads: i32 = std::env::var("ASR_THREADS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2);
    let items: Vec<serde_json::Value> =
        serde_json::from_slice(&std::fs::read(dir.join("expected.json")).unwrap()).unwrap();
    // 不能退回纯字典序 `locate`：两版权重共存时会选回 2025-09-09 旧权重，以清单目录名为准。
    let roots = for_app(None, None);
    let paths = SherpaModelPaths::locate_preferring(roots.resolve(), asr_dir_name().as_deref())
        .expect("模型");
    println!(
        r#"{{"kind":"mem","stage":"start","instances":0,"rss_mb":{:.0},"footprint_mb":{:.0}}}"#,
        rss_mb(),
        footprint_mb()
    );
    let mut auto = SherpaSenseVoice::new(&paths, threads).unwrap();
    println!(
        r#"{{"kind":"mem","stage":"one_engine","instances":1,"rss_mb":{:.0},"footprint_mb":{:.0}}}"#,
        rss_mb(),
        footprint_mb()
    );
    let mut zh = SherpaSenseVoice::new_with_lang(&paths, threads, Some("zh")).unwrap();
    let mut en = SherpaSenseVoice::new_with_lang(&paths, threads, Some("en")).unwrap();
    println!(
        r#"{{"kind":"mem","stage":"three_engines","instances":3,"rss_mb":{:.0},"footprint_mb":{:.0}}}"#,
        rss_mb(),
        footprint_mb()
    );
    let vad_f = default_factories(&roots).1;
    let mut vad = SmoothedVad::new(
        ptt_app::listen::ports::DynVad(vad_f.create().expect("vad")),
        &VadConfig::default(),
    );
    let mut seed = 7u64;
    let mut acc: Vec<(&str, Acc)> = ["clean", "base", "trim", "lang"]
        .iter()
        .map(|k| {
            (
                *k,
                Acc {
                    ms: 0.0,
                    cer: 0.0,
                    n: 0,
                },
            )
        })
        .collect();
    let mut kept = (0usize, 0usize);
    for it in &items {
        let (file, lang, text) = (
            it["file"].as_str().unwrap(),
            it["lang"].as_str().unwrap(),
            it["text"].as_str().unwrap(),
        );
        let clean = read_wav_16k(&dir.join(file));
        let mut padded = noise(24_000, &mut seed);
        padded.extend(&clean);
        padded.extend(noise(24_000, &mut seed));
        let (trimmed, _) = prepare(Some(&mut vad), &padded, &TrimCfg::default());
        kept.0 += padded.len();
        kept.1 += trimmed.len();
        let mut run = |k: usize, e: &mut SherpaSenseVoice, pcm: &[f32]| {
            let t = Instant::now();
            let hyp = e.transcribe(pcm, 16_000).unwrap();
            let a = &mut acc[k].1;
            a.ms += t.elapsed().as_secs_f64() * 1000.0;
            a.cer += f64::from(cer(text, &hyp));
            a.n += 1;
        };
        // 先各跑一遍预热同一条（不计），再计
        let _ = auto.transcribe(&clean, 16_000);
        run(0, &mut auto, &clean);
        run(1, &mut auto, &padded);
        run(2, &mut auto, &trimmed);
        let fixed = if lang == "zh" { &mut zh } else { &mut en };
        run(3, fixed, &trimmed);
    }
    for (k, a) in &acc {
        println!(
            r#"{{"kind":"prep","variant":"{k}","clips":{},"avg_ms":{:.1},"avg_cer":{:.4}}}"#,
            a.n,
            a.ms / f64::from(a.n),
            a.cer / f64::from(a.n)
        );
    }
    println!(
        r#"{{"kind":"prep_len","padded_samples":{},"after_trim_samples":{}}}"#,
        kept.0, kept.1
    );
    // 内存：共享（1 个实例）vs 各一份（2 个实例）≈ 差值；卸载后回落
    drop(en);
    drop(zh);
    println!(
        r#"{{"kind":"mem","stage":"back_to_one","instances":1,"rss_mb":{:.0},"footprint_mb":{:.0}}}"#,
        rss_mb(),
        footprint_mb()
    );
    drop(auto);
    println!(
        r#"{{"kind":"mem","stage":"unloaded","instances":0,"rss_mb":{:.0},"footprint_mb":{:.0}}}"#,
        rss_mb(),
        footprint_mb()
    );
    // 卸载/重载循环：单个实例创建→识别一次→丢弃，反复两轮（空闲卸载是否真的还内存）
    for round in 1..=2 {
        let mut e = SherpaSenseVoice::new(&paths, threads).unwrap();
        let _ = e.transcribe(&read_wav_16k(&dir.join("zh_0_A.wav")), 16_000);
        println!(
            r#"{{"kind":"mem","stage":"cycle{round}_loaded","instances":1,"rss_mb":{:.0},"footprint_mb":{:.0}}}"#,
            rss_mb(),
            footprint_mb()
        );
        drop(e);
        println!(
            r#"{{"kind":"mem","stage":"cycle{round}_dropped","instances":0,"rss_mb":{:.0},"footprint_mb":{:.0}}}"#,
            rss_mb(),
            footprint_mb()
        );
    }
}
