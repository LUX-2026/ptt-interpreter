//! M3-a（“直说 + 按键翻译”）与 R2（合成声不断续）的发言链路测试（tests/e2e/README.md §2，N-975）。
//!
//! **分层**（C-04）：前两个用例是**组件级**（`Harness` + `FakeSynth`、虚拟时间），只测发言 actor/播放装配，
//! 用替身隔离合成引擎；不得自称 L2 装配。最后 `r2_compose_path_*` 才是 **compose 级**（真实组合根 + 真实 `TtsHub`
//! + mock 平台），断言写端不断流。L3（真实 CoreAudio）见 `tests/e2e/l3/`。
//!
//! 同一口径的 Python 实现见 `tests/e2e/ptt_e2e/metrics.py`，两边对拍见 `tests/e2e_metrics_parity.rs`。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use common::{rig, Opts};

use std::sync::atomic::Ordering;

use ptt_app::ipc::PhaseDto;
use ptt_app::listen::fakes::wait_until;
use ptt_app::loopback_analysis::{analyze, gaps, Span};
use ptt_app::speak::commands as cmds;
use ptt_app::speak::fakes::{read_wav_f32, FakeSynth};
use ptt_app::speak::testkit::Harness;
use ptt_app::speak::{Input, Notice, SpeakCfg};
use ptt_core::Phase;
use ptt_translate::fake::Step;

const SRC: &str = "请在明天会议开始之前把报告发给我";
const DST: &str = "Please send me the report before tomorrow's meeting starts";

async fn run_m3a(synth_ms: u32) -> (u32, Vec<f32>, u32, Vec<usize>) {
    let cfg = SpeakCfg::new("zh", "en");
    let lead_in_ms = cfg.lead_in_ms;
    let mut h = Harness::new(
        cfg,
        vec![Ok(SRC)],
        vec![Step::ok(DST)],
        FakeSynth::new(24_000, synth_ms),
    );
    h.speak(800);
    let req = h
        .wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    // 确认窗文本 = 识别原文 + 桩译文（M3-a 的“窗口里看到什么”）。
    match req {
        Notice::ConfirmRequest { src, dst, .. } => {
            assert_eq!(src.0, SRC);
            assert_eq!(dst.0, DST);
        }
        other => panic!("期望 ConfirmRequest，得到 {other:?}"),
    }
    // 确认前虚拟麦无写入；发送后整句写入，回到 Idle。
    h.settle().await;
    assert!(h.sink.samples().is_empty(), "确认前不得写虚拟麦");
    h.h.send(Input::Confirm {
        utt_id: None,
        text_dst: None,
    });
    h.wait_phase(Phase::Idle).await;
    let path =
        std::env::temp_dir().join(format!("ptt_e2e_m3a_{}_{synth_ms}.wav", std::process::id()));
    h.sink.write_wav(&path).unwrap();
    let (fmt, samples) = read_wav_f32(&path).unwrap();
    // 允许丢弃：临时文件/目录清理，失败不影响断言
    let _ = std::fs::remove_file(&path);
    let mono: Vec<f32> = samples
        .chunks(usize::from(fmt.channels))
        .map(|f| f[0])
        .collect();
    // E-19：FakeSynth 的音频是常量音，单看“无缺口”证明力有限；这里取回“每次合成了多长的文本”，
    // 断言整句译文是一次合成送进去的（而不是空文本/空合成），至少证明被度量的对象是完整译句。
    let text_lens = h
        .synth
        .text_lens
        .lock()
        .map(|v| v.clone())
        .unwrap_or_default();
    (fmt.sample_rate, mono, lead_in_ms, text_lens)
}

#[tokio::test(start_paused = true)]
async fn m3a_confirm_then_send_writes_translated_voice() {
    let (rate, mono, lead_in_ms, lens) = run_m3a(2_000).await;
    let a = analyze(&mono, rate);
    assert_eq!(lens, vec![DST.chars().count()], "合成应一次送入整句译文");
    // 前导静音之后开始有声；整句时长 = 前导 + 译音。
    assert!(a.first_active_ms.is_some());
    let expect_ms = u64::from(lead_in_ms) + 2_000;
    assert!(
        a.duration_ms.abs_diff(expect_ms) <= 100,
        "时长 {} 应约 {expect_ms}",
        a.duration_ms
    );
}

#[tokio::test(start_paused = true)]
async fn r2_long_translation_has_no_intra_sentence_gaps() {
    let (rate, mono, _, lens) = run_m3a(20_000).await;
    let a = analyze(&mono, rate);
    // E-19：整段 20 秒音频必须来自“整句译文”的一次合成（FakeSynth 是常量音，只验装配与时长）。
    assert_eq!(lens, vec![DST.chars().count()], "长译文应一次整句送入合成");
    let (lo, hi) = (a.first_active_ms.unwrap(), a.last_active_ms.unwrap());
    let g = gaps(
        &a,
        &[Span {
            start_ms: lo,
            end_ms: hi,
        }],
    );
    assert!(g.is_empty(), "20 秒译音句内出现断续缺口：{g:?}");
    assert!(
        hi - lo >= 19_500,
        "有声区间 {}ms 短于约 20 秒（被截断？）",
        hi - lo
    );
    assert!(a.active_ratio > 0.8);
}

/// C-04：R2 的 **compose 级**用例——真实组合根 + 真实 `TtsHub`（系统朗读 mock）+ mock 虚拟麦。
/// 系统朗读 mock 只产生静音，幅度分析没有意义，因此这里看**写端有没有断流**：
/// 写入样本覆盖整句译文，且“到达跨度 − 实际写入时长” ≤ 150ms（与 L3 R2 的缺口口径一致）。
#[tokio::test]
async fn r2_compose_path_writes_translation_without_write_stalls() {
    let r = rig(Opts::default()).await;
    let rt = r.root.speak.as_ref().expect("发言运行时应已启动").clone();
    r.writer.start_recording();
    r.hold_and_speak(600).await;
    assert!(
        wait_until(8, || !r.confirm_requests().is_empty()).await,
        "识别→翻译→确认面板"
    );
    cmds::confirm_send(&rt, None, None);
    assert!(
        wait_until(15, || r.writer.samples.load(Ordering::SeqCst) > 0).await,
        "确认后应往虚拟麦写译音"
    );
    assert!(r.wait(r.speak_phase(PhaseDto::Idle)).await, "播完回空闲");
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    // 正证据：整句译文都写出来了（mock 系统朗读 50ms/字，24k 单声道）。
    let written = r.writer.samples.load(Ordering::SeqCst);
    assert!(
        written >= 15 * 50 * 24,
        "整句译文的写入样本不足（实得 {written}）"
    );
    let stall = r.writer.write_stall_ms();
    assert!(
        stall <= 150,
        "写端断流 {stall}ms（R2 口径：句内不得出现 >150ms 空档）"
    );
    assert_eq!(
        r.opener.opens.load(Ordering::SeqCst),
        1,
        "写入端惰性打开一次"
    );
    r.shutdown();
}
