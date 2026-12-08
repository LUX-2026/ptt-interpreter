//! T-TPB-1（issue #109）TPB-7 真机门禁：本地 TTS 在预算后的线程数下连续合成 10 分钟。
//!
//! 口径（spec/audio-pipeline/01b §2b）：
//! - Kokoro 与 Melo 各自连续合成 10 分钟，线程数取 `PTT_TTS_THREADS`（缺省 4，即预算下限）。
//! - **RTF** = 总合成耗时 / 总音频时长；门禁 ≤ 0.85。
//! - **可听断音**：把每次合成结果当成一个播放块（无额外预缓冲），上一块播完时下一块还没合成好
//!   记一次断音；门禁 0 次。这是 R2 `tts_underrun` 同一语义的单引擎近似，不含 app 层 pacing。
//!
//! 默认 `cargo nextest` 不跑。运行（机器需落在 8–13 物理核档）：
//! ```sh
//! PTT_MODELS_DIR=$PWD/.cache/models \
//!   cargo test -p ptt-tts --features sherpa --test thread_budget_gate -- --ignored --nocapture
//! ```
//! 可选：`PTT_TTS_THREADS`（缺省 4）、`PTT_GATE_SECONDS`（缺省 600）。
//!
//! 产物仅供人工/PR 引用；不入 git。

#![allow(clippy::panic, clippy::expect_used, clippy::too_many_arguments)]

/// 真机门禁本体（只有 sherpa 构建才编得出来）。
#[cfg(feature = "sherpa")]
mod sherpa {

    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use ptt_tts::engine::{
        KokoroEngine, KokoroPaths, MeloEngine, MeloPaths, SynthRequest, TtsEngine,
        KOKORO_DIR_PREFIX, MELO_DIR_PREFIX,
    };

    /// 代表性中文整句（会中一句发言人话，约 6 秒音频）。
    const TEXT: &str = "今天下午三点开会，请大家提前十分钟到会议室。";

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

    fn threads() -> i32 {
        std::env::var("PTT_TTS_THREADS")
            .ok()
            .and_then(|v| v.trim().parse::<i32>().ok())
            .filter(|n| *n > 0)
            .unwrap_or(4)
    }

    fn seconds() -> u64 {
        std::env::var("PTT_GATE_SECONDS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|n| *n > 0)
            .unwrap_or(600)
    }

    fn req() -> SynthRequest {
        SynthRequest {
            text: TEXT.into(),
            lang: "zh".into(),
            voice: None,
            speed: 1.0,
        }
    }

    #[derive(Default)]
    struct Run {
        chunks: u64,
        synth_ms: f64,
        audio_ms: f64,
        /// 单块 RTF（合成耗时 / 音频时长）。
        rtfs: Vec<f64>,
        /// 上一块播完时下一块还没合成的次数（可听断音）。
        gaps: u64,
        /// 最严重的一次断音晚到毫秒。
        worst_gap_ms: f64,
    }

    impl Run {
        fn push(&mut self, synth_ms: f64, audio_ms: f64, late_ms: f64) {
            self.chunks += 1;
            self.synth_ms += synth_ms;
            self.audio_ms += audio_ms;
            if audio_ms > 0.0 {
                self.rtfs.push(synth_ms / audio_ms);
            }
            if late_ms > 0.0 {
                self.gaps += 1;
                self.worst_gap_ms = self.worst_gap_ms.max(late_ms);
            }
        }

        fn rtf(&self) -> f64 {
            if self.audio_ms > 0.0 {
                self.synth_ms / self.audio_ms
            } else {
                f64::INFINITY
            }
        }

        fn pct(&self, p: f64) -> f64 {
            if self.rtfs.is_empty() {
                return 0.0;
            }
            let mut v = self.rtfs.clone();
            v.sort_by(|a, b| a.total_cmp(b));
            let idx = ((v.len() as f64 - 1.0) * p).round() as usize;
            v[idx]
        }

        fn max_rtf(&self) -> f64 {
            self.rtfs.iter().copied().fold(0.0_f64, f64::max)
        }
    }

    /// 连续合成直到 `duration`；每块按“上一块播完前必须交付”的播放模型记断音。
    fn run_engine<E: TtsEngine>(engine: &E, label: &str, duration: Duration) -> Run {
        // 预热一次，排除模型加载与首次分配；不计入统计。
        let warm_t0 = Instant::now();
        let warm = engine.synth(&req()).expect("预热合成失败");
        assert!(!warm.samples.is_empty(), "预热返回空音频");
        eprintln!(
            "[{label}] 预热 {} ms（音频 {} ms）",
            warm_t0.elapsed().as_millis(),
            warm.duration_ms()
        );

        let started = Instant::now();
        let mut run = Run::default();
        // `arrive` = 累计合成时刻；`play_end` = 上一块播放结束时刻（同一时间轴，毫秒）。
        let mut arrive_ms = 0.0_f64;
        let mut play_end_ms = 0.0_f64;
        while started.elapsed() < duration {
            let t0 = Instant::now();
            let audio = engine
                .synth(&req())
                .unwrap_or_else(|e| panic!("[{label}] 合成失败：{e}"));
            let synth_ms = t0.elapsed().as_secs_f64() * 1000.0;
            let audio_ms = audio.duration_ms() as f64;
            assert!(!audio.samples.is_empty() && audio_ms > 0.0, "空音频");
            arrive_ms += synth_ms;
            // 第一块就绪即开播，不存在“上一块播完还没交付”；只有后续块才可能断音。
            let late_ms = if run.chunks == 0 {
                0.0
            } else {
                (arrive_ms - play_end_ms).max(0.0)
            };
            run.push(synth_ms, audio_ms, late_ms);
            play_end_ms = arrive_ms.max(play_end_ms) + audio_ms;
        }
        run
    }

    fn report(label: &str, run: &Run, threads: i32, duration: Duration) {
        eprintln!(
        "[{label}] 线程 {threads}｜时长 {:?}｜块数 {}｜总合成 {:.0} ms｜总音频 {:.0} ms\n\
         [{label}] RTF 总 {:.3}｜单块 P50 {:.3} / P90 {:.3} / max {:.3}｜断音 {} 次（最差 {:.0} ms）",
        duration,
        run.chunks,
        run.synth_ms,
        run.audio_ms,
        run.rtf(),
        run.pct(0.50),
        run.pct(0.90),
        run.max_rtf(),
        run.gaps,
        run.worst_gap_ms,
    );
    }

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

    #[test]
    #[ignore = "需要本机 Kokoro/Melo 模型；TPB-7 真机门禁（10 分钟 x 2，见文件头）"]
    fn tts_continuous_synthesis_at_budget_threads() {
        let root = models_root();
        let threads = threads();
        let duration = Duration::from_secs(seconds());
        let kokoro = KokoroPaths::from_dir(&root.join(KOKORO_DIR_PREFIX));
        let melo = MeloPaths::from_dir(&root.join(MELO_DIR_PREFIX));
        if kokoro.is_err() || melo.is_err() {
            // 缺模型不是“跳过”，是门禁未通过：否则没有模型的机器也会显示 PASS。
            panic!(
                "TPB-7 门禁未通过：模型缺失——Kokoro {:?} / Melo {:?}（根 {}）。先备好模型再跑。",
                kokoro.err(),
                melo.err(),
                root.display()
            );
        }
        let machine = format!(
            "{}｜macOS {}｜{} 物理核｜{} 逻辑核｜{} GB 内存",
            sysctl("machdep.cpu.brand_string"),
            sysctl("kern.osproductversion"),
            sysctl("hw.physicalcpu"),
            sysctl("hw.logicalcpu"),
            sysctl("hw.memsize")
                .parse::<u64>()
                .map(|b| b / 1024 / 1024 / 1024)
                .unwrap_or(0),
        );
        let load = sysctl("vm.loadavg");
        eprintln!(
            "TPB-7 machine: {machine}｜threads {threads}｜duration {:?}｜load {load}",
            duration
        );

        let mut failed = Vec::new();
        {
            let engine = KokoroEngine::new(&kokoro.expect("Kokoro 路径已检查"), threads)
                .expect("Kokoro 创建失败");
            let run = run_engine(&engine, "kokoro", duration);
            report("kokoro", &run, threads, duration);
            if run.rtf() > 0.85 || run.gaps > 0 {
                failed.push(format!(
                    "kokoro: RTF {:.3}（门禁 ≤0.85），断音 {}（门禁 0）",
                    run.rtf(),
                    run.gaps
                ));
            }
        }
        {
            let engine =
                MeloEngine::new(&melo.expect("Melo 路径已检查"), threads).expect("Melo 创建失败");
            let run = run_engine(&engine, "melo", duration);
            report("melo", &run, threads, duration);
            if run.rtf() > 0.85 || run.gaps > 0 {
                failed.push(format!(
                    "melo: RTF {:.3}（门禁 ≤0.85），断音 {}（门禁 0）",
                    run.rtf(),
                    run.gaps
                ));
            }
        }
        eprintln!("TPB-7 end load: {}", sysctl("vm.loadavg"));
        assert!(failed.is_empty(), "TPB-7 门禁未过：{}", failed.join("；"));
    }
} // mod sherpa

/// 默认构建里整份门禁代码都不存在（`sherpa` 关闭）。这条测试保持 ignored，只在有人
/// `--ignored` 想跑门禁却没开 feature 时失败，避免“0 个测试”被当成通过。
#[cfg(not(feature = "sherpa"))]
#[test]
#[ignore = "默认构建不跑；--ignored 时用它提示必须开 sherpa feature"]
fn sherpa_feature_is_required_for_the_real_machine_gate() {
    panic!(
        "TPB-7 真机门禁需要 sherpa：cargo test -p ptt-tts --features sherpa \
         --test thread_budget_gate -- --ignored --nocapture"
    );
}
