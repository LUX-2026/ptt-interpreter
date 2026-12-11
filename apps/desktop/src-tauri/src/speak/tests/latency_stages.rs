//! 真实发言状态机（假引擎、真状态机）产出三个延迟点日志：首字 / 首译（草稿）/ 出声；
//! 同一批日志再交给诊断页汇聚层（`ipc_diag::parse_metrics`），证明「埋点 → 本场指标」整条链可用。
//! 延迟值取链路自己写的 `ms`，这里不按时间戳另算。
//!
//! 说明：tracing 的 callsite 兴趣缓存是进程级的，线程局部订阅者会被并行跑的其他用例抢先缓存成
//! “不采集”；本用例用进程级订阅者（本文件只有这一个用例），并在独立 runtime 里跑真实链路。
use super::*;

use ptt_translate::fake::{FakeStreamTranslator, StreamPlan};
use ptt_translate::Translator;
use std::io::Write;
use std::sync::{Arc, Mutex};

#[derive(Clone)]
struct Buf(Arc<Mutex<Vec<u8>>>);
impl Write for Buf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Buf {
    type Writer = Buf;
    fn make_writer(&'a self) -> Buf {
        self.clone()
    }
}

#[test]
fn speak_chain_logs_the_three_latency_points_and_metrics_parse() {
    let buf = Buf(Arc::default());
    let sub = tracing_subscriber::fmt()
        .json()
        .with_max_level(tracing::Level::INFO)
        .with_ansi(false)
        .with_writer(buf.clone())
        .finish();
    tracing::subscriber::set_global_default(sub).expect("setting global tracing subscriber once");

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .expect("runtime");
    rt.block_on(async {
        let tr = Arc::new(FakeStreamTranslator::new(
            vec![StreamPlan::ok(&[(100, "Hel"), (100, "lo")], "Hello")],
            vec![],
        ));
        let mut h = Harness::with_translator(
            cfg(),
            vec![Ok("你好")],
            tr as Arc<dyn Translator>,
            FakeSynth::new(24_000, 500),
            None,
        );
        h.speak(500);
        h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
            .await;
        h.h.send(Input::Confirm {
            utt_id: None,
            text_dst: None,
        });
        // 暂停时钟下要主动推进时间：播放侧按 20ms 节拍写虚拟麦，只 yield 不会到写出那一拍。
        for _ in 0..50 {
            if !h.sink.samples().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        h.wait_phase(Phase::Idle).await;
        h.settle().await;
        assert!(!h.sink.samples().is_empty(), "没有写进虚拟麦");
    });

    let log = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    for stage in [
        crate::ipc_diag::FIRST_TEXT_STAGE,
        crate::ipc_diag::FIRST_TRANSLATED_STAGE,
        crate::ipc_diag::FIRST_AUDIO_STAGE,
    ] {
        assert!(log.contains(stage), "缺分段日志 {stage}：\n{log}");
    }

    // 与 `logging::read_recent_lines` 同序（新到旧）；并行用例可能也往同一订阅者写过，
    // 因此只断言本链路这三类样本至少各有一个。
    let lines: Vec<String> = log.lines().rev().map(str::to_string).collect();
    let m = crate::ipc_diag::parse_metrics(&lines);
    assert!(m.first_text.n >= 1, "{log}");
    assert!(m.first_translated.n >= 1, "首译只记第一段译文草稿：{log}");
    assert!(m.first_audio.n >= 1, "{log}");
    assert!(!log.contains("你好"), "日志不得含识别原文");
    assert!(!log.contains("Hello"), "日志不得含译文");
}
