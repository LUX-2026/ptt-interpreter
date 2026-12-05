//! 发言增量识别评测（开发工具，不进发布包；`scripts/measure-asr-latency.sh --incremental` 调用）。
//! 用 `tests/fixtures/synthetic` 里的 zh 合成句（带 expected.json 参考文本）拼成“说话—停顿—说话…”的长录音（句间 1.0s 静音），
//! 对每个长度 N（2/4/6 句）对比：
//!   `whole` = 现行：松键后整段识别（先过发言识别前处理 `prepare`：裁首尾静音/补零；固定 zh，同应用默认）；
//!   `inc`   = 增量：真实 Silero VAD 的 `PauseSplitter` 在“按住期间”切出已完成段 → 逐段识别（耗时记为“按住期间”，不在松键后）；
//!             松键后只识别尾段 → 按序合并（`speak::incremental::merge`）。
//! 输出（只打印数字，不打印识别文本）：松键后等待（whole 的整段识别 vs inc 的尾段识别）、两者对参考文本的平均 CER、
//! 两者文本是否逐字相同、切出的段数。`ASR_THREADS` 指定线程（默认 2）。
//! 用法：`asr_incremental_eval <fixtures 目录>`。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::time::Instant;

use ptt_app::composition::asr_prep::prepare;
use ptt_app::composition::model_roots::for_app;
use ptt_app::listen::engines::{asr_dir_name, default_factories};
use ptt_app::listen::ports::DynVad;
use ptt_app::speak::incremental::merge;
use ptt_asr::{cer, AsrEngine, SherpaModelPaths, SherpaSenseVoice};
use ptt_audio::{PauseCfg, PauseSplitter, SmoothedVad, TrimCfg, VadConfig};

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

fn main() {
    let dir = std::path::PathBuf::from(
        std::env::args()
            .nth(1)
            .expect("用法：asr_incremental_eval <fixtures 目录>"),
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
    let vad_f = default_factories(&roots).1;
    let mk_vad = || SmoothedVad::new(DynVad(vad_f.create().expect("vad")), &VadConfig::default());
    let mut trim_vad = mk_vad();
    let gap = vec![0.0_f32; 16_000];
    for (lang, n) in [
        ("zh", 2usize),
        ("zh", 4),
        ("zh", 6),
        ("en", 2),
        ("en", 4),
        ("en", 6),
    ] {
        let clips: Vec<(String, String)> = items
            .iter()
            .filter(|it| it["lang"].as_str() == Some(lang))
            .map(|it| {
                (
                    it["file"].as_str().unwrap().to_string(),
                    it["text"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        assert!(clips.len() >= 6, "需要至少 6 条 {lang} 合成句");
        // 固定语种引擎（同应用默认：发言按 lang.mine 固定）；每个语种建一次，预热一遍
        let mut eng = SherpaSenseVoice::new_with_lang(&paths, threads, Some(lang)).unwrap();
        let _ = eng.transcribe(&read_wav_16k(&dir.join(&clips[0].0)), 16_000);
        let mut pcm: Vec<f32> = vec![0.0; 8_000];
        let mut expected = String::new();
        for (i, (file, text)) in clips.iter().take(n).enumerate() {
            if i > 0 {
                pcm.extend(&gap);
            }
            pcm.extend(read_wav_16k(&dir.join(file)));
            if lang == "en" && i > 0 {
                expected.push(' ');
            }
            expected.push_str(text);
        }
        pcm.extend(vec![0.0_f32; 4_800]); // 松键前的一点尾静音
        let secs = pcm.len() as f64 / 16_000.0;

        // —— whole：松键后整段识别（含前处理）
        let t = Instant::now();
        let (p, _) = prepare(Some(&mut trim_vad), &pcm, &TrimCfg::default());
        let whole = eng.transcribe(&p, 16_000).unwrap();
        let whole_ms = t.elapsed().as_secs_f64() * 1000.0;

        // —— inc：按住期间 100ms 一块喂切分器，切出的段逐段识别（计入 hold_ms）；松键后只识别尾段
        let mut sp = PauseSplitter::new(mk_vad(), 16_000, PauseCfg::default());
        let (mut parts_txt, mut hold_ms, mut parts) = (Vec::<String>::new(), 0.0_f64, 0usize);
        for chunk in pcm.chunks(1_600) {
            let ranges = sp.push(chunk).unwrap();
            for r in ranges {
                let t = Instant::now();
                let (p, _) = prepare(Some(&mut trim_vad), &pcm[r], &TrimCfg::default());
                parts_txt.push(eng.transcribe(&p, 16_000).unwrap());
                hold_ms += t.elapsed().as_secs_f64() * 1000.0;
                parts += 1;
            }
        }
        let t = Instant::now();
        let from = sp.committed();
        let (p, _) = prepare(Some(&mut trim_vad), &pcm[from..], &TrimCfg::default());
        parts_txt.push(eng.transcribe(&p, 16_000).unwrap());
        let tail_ms = t.elapsed().as_secs_f64() * 1000.0;
        let refs: Vec<&str> = parts_txt.iter().map(String::as_str).collect();
        let inc = merge(&refs);

        println!(
            r#"{{"kind":"incremental","lang":"{lang}","sentences":{n},"audio_s":{secs:.1},"parts_before_release":{parts},"whole_after_release_ms":{whole_ms:.0},"inc_after_release_ms":{tail_ms:.0},"inc_during_hold_ms":{hold_ms:.0},"whole_cer":{:.4},"inc_cer":{:.4},"identical":{}}}"#,
            cer(&expected, &whole),
            cer(&expected, &inc),
            whole == inc
        );
    }
}
