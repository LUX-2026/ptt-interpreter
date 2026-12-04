//! 组合根装配测试·“说完到出字”分段计时日志：真实 `compose()` + 旁听链路，抓真实 tracing 输出，
//! 断言一句话经过 说完(VAD 句尾) → 识别发起 → 等锁 → 识别 → 出字(草稿) → 翻译 → 定稿 的每一段都有 `latency_*` 日志，
//! 同一 `utt`、只含时间戳/时长，**不含识别原文与译文**。单独成文件：用进程级 tracing 订阅者（跨线程抓 spawn_blocking 里的日志）。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use common::*;

/// UX-8（2026-11-11）：旁听默认关；这些 e2e 用例沿用“显式开启旁听”的旧路径。
async fn rig(opts: Opts) -> Rig {
    let mut opts = opts;
    let mut patch = opts.patch.clone();
    if let Some(obj) = patch.as_object_mut() {
        let listen = obj.entry("listen").or_insert_with(|| serde_json::json!({}));
        if let Some(l) = listen.as_object_mut() {
            l.insert("enabled".into(), serde_json::json!(true));
        }
    }
    opts.patch = patch;
    common::rig(opts).await
}

use std::io::Write;
use std::sync::Mutex;

use ptt_app::ipc::Outbound;
use ptt_app::ipc_events::UiOut;
use ptt_app::listen::fakes::{tone_stream, wait_until};

static CAPTURED: Mutex<Vec<u8>> = Mutex::new(Vec::new());

struct Cap;
impl Write for Cap {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        CAPTURED.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn e2e_wiring_latency_logs_cover_every_segment_without_text() {
    tracing::subscriber::set_global_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::INFO)
            .with_ansi(false)
            .with_writer(|| Cap)
            .finish(),
    )
    .unwrap();
    let r = rig(Opts {
        asr_text: "Hello everyone this meeting starts now",
        asr_lang: "en",
        ..Opts::default()
    })
    .await;
    r.root.state.session_start().unwrap();
    assert!(wait_until(5, || r.mock.capture.is_active()).await);
    r.play_meeting(&tone_stream(1, 1000, 1000)).await;
    assert!(
        r.wait(|o| matches!(o, Outbound::Ui(UiOut::SubtitleFinal(e)) if e.data.translated.as_deref() == Some("Translated text")))
            .await
    );
    let text = String::from_utf8(CAPTURED.lock().unwrap().clone()).unwrap();
    for stage in [
        "latency_vad_sentence_end",
        "latency_asr_start",
        "latency_asr_lock_wait",
        "latency_asr_infer",
        "latency_draft_shown",
        "latency_translate",
        "latency_final_shown",
    ] {
        let line = text
            .lines()
            .find(|l| l.contains(stage))
            .unwrap_or_else(|| panic!("缺少分段日志 {stage}\n{text}"));
        assert!(line.contains("utt=") && line.contains("ms="), "{line}");
    }
    assert!(!text.contains("Hello everyone"), "日志不得含识别原文");
    assert!(!text.contains("Translated text"), "日志不得含译文");
    r.shutdown();

    // —— 发言链路：松开发言键 → 识别 → 翻译 → 合成 → 写入虚拟麦 ——
    let s = rig(Opts::default()).await;
    let rt = s.root.speak.as_ref().expect("发言运行时应已启动").clone();
    s.hold_and_speak(600).await;
    assert!(
        wait_until(8, || !s.confirm_requests().is_empty()).await,
        "松开后应出现确认面板事件"
    );
    ptt_app::speak::commands::confirm_send(&rt, None, None);
    assert!(
        wait_until(15, || s
            .writer
            .samples
            .load(std::sync::atomic::Ordering::SeqCst)
            > 0)
        .await,
        "确认后应写进虚拟麦"
    );
    let text = String::from_utf8(CAPTURED.lock().unwrap().clone()).unwrap();
    for stage in [
        "latency_speak_release",
        "latency_speak_asr_start",
        "latency_speak_asr_infer",
        "latency_speak_asr_done",
        "latency_speak_translate",
        "latency_speak_translated",
        "latency_speak_synth",
        "latency_speak_vmic_first_write",
    ] {
        let line = text
            .lines()
            .find(|l| l.contains(stage))
            .unwrap_or_else(|| panic!("缺少发言分段日志 {stage}\n{text}"));
        assert!(line.contains("ms="), "{line}");
    }
    assert!(
        !text.contains("大家好我们开始开会"),
        "发言日志不得含识别原文"
    );
    s.shutdown();
}
