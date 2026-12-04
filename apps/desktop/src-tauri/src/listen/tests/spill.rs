//! 识别落盘补识别与“重新识别”（N-286，G18）：队列满的段音频保留、空闲时按序补识别；识别失败的句子音频保留，
//! 用户 `retry_asr` 后重新识别并回到字幕。真实 actor + 真实状态机 + 真实 `AsrSpill`，识别引擎用可控替身。

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use super::*;
use crate::listen::ports::{AsrOut, ListenAsr, ListenReplay};

type Gate = Arc<(Mutex<bool>, Condvar)>;

/// 可控识别引擎：`open=false` 时阻塞在 `transcribe`；前 `fail_first` 次调用返回错误。
struct Controlled {
    gate: Gate,
    calls: Arc<AtomicU32>,
    fail_first: u32,
}

impl ListenAsr for Controlled {
    fn transcribe(&mut self, _: &[f32], _: u32) -> Result<AsrOut, ptt_asr::AsrError> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        let (m, cv) = &*self.gate;
        let mut g = m.lock().unwrap();
        while !*g {
            g = cv.wait(g).unwrap();
        }
        drop(g);
        if n < self.fail_first {
            return Err(ptt_asr::AsrError::ModelUnavailable("boom".into()));
        }
        Ok(AsrOut {
            text: format!("sentence number {n}"),
            lang: None,
        })
    }
}

fn open_gate(g: &Gate) {
    *g.0.lock().unwrap() = true;
    g.1.notify_all();
}

fn rig_with(fail_first: u32, open: bool, queue_max: u32) -> (Rig, Gate, Arc<AtomicU32>) {
    let gate: Gate = Arc::new((Mutex::new(open), Condvar::new()));
    let calls = Arc::new(AtomicU32::new(0));
    let eng = Controlled {
        gate: Arc::clone(&gate),
        calls: Arc::clone(&calls),
        fail_first,
    };
    let rig = Rig::new(RigOpts::new(
        Box::new(OnceAsrFactory::new(Box::new(eng))),
        ok_steps(8),
    ));
    rig.state
        .services()
        .config
        .set_patch(&serde_json::json!({"pipeline": {"asr_queue_max": queue_max}}))
        .unwrap();
    rig.state
        .config_changed(vec!["pipeline.asr_queue_max".into()]);
    (rig, gate, calls)
}

fn retryable(rig: &Rig) -> Vec<u64> {
    rig.pipeline
        .shared
        .retryable
        .lock()
        .unwrap()
        .iter()
        .copied()
        .collect()
}

#[tokio::test]
async fn full_queue_spills_audio_then_catches_up_in_order() {
    let (rig, gate, calls) = rig_with(0, false, 1);
    rig.start_session().await;
    rig.play(&tone_stream(3, 700, 900)).await;
    // 第 1 句卡在识别里（占满深度 1 的队列），后两句音频落盘保留
    assert!(
        wait_until(6, || retryable(&rig).len() == 2).await,
        "后两句应落盘等补识别，实际 {:?}",
        retryable(&rig)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1, "队列满时不并行起识别");
    assert!(rig.sink.finals().is_empty());
    open_gate(&gate);
    assert!(wait_until(10, || rig.sink.finals().len() == 3).await);
    let ids: Vec<u64> = rig.sink.finals().iter().map(|f| f.utt_id).collect();
    let mut sorted = ids.clone();
    sorted.sort_unstable();
    assert_eq!(ids, sorted, "补识别按序，字幕不乱序");
    assert!(retryable(&rig).is_empty(), "补完即清（音频不久留）");
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn failed_recognition_keeps_audio_and_retry_asr_recovers_the_sentence() {
    let (rig, _gate, _calls) = rig_with(1, true, 3);
    rig.start_session().await;
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(wait_until(6, || !retryable(&rig).is_empty()).await);
    assert!(rig.sink.finals().is_empty());
    let utt = retryable(&rig)[0];
    assert!(rig.pipeline.retry_asr(utt), "有保留音频 → 受理");
    assert!(
        wait_until(8, || rig.sink.finals().len() == 1).await,
        "重新识别成功后走完翻译定稿"
    );
    assert_eq!(rig.sink.finals()[0].utt_id, utt);
    assert!(wait_until(3, || retryable(&rig).is_empty()).await);
    assert!(
        !rig.pipeline.retry_asr(utt),
        "已识别完，音频已清：再点 → 没有保留的音频"
    );
}

#[tokio::test]
async fn retry_asr_for_unknown_sentence_is_refused() {
    let (rig, _gate, _calls) = rig_with(0, true, 3);
    assert!(!rig.pipeline.retry_asr(12345));
}

/// 补识别重试耗尽（N-286）：每句最多自动补识别 3 次，之后标失败、**音频继续保留**（用户仍可手动
/// `asr_retry` 重来，次数清零），不会无限重试。
#[tokio::test]
async fn catchup_stops_after_three_attempts_and_keeps_audio_for_manual_retry() {
    let (rig, gate, calls) = rig_with(u32::MAX, false, 1);
    rig.start_session().await;
    rig.play(&tone_stream(3, 700, 900)).await;
    // 第 1 句卡在识别里（占满队列），后两句落盘。
    assert!(wait_until(6, || retryable(&rig).len() == 2).await);
    open_gate(&gate);
    // 第 1 句直播识别失败（直接落盘等手动重试）+ 后两句各补识别 3 次，共 1 + 3 + 3 = 7 次调用。
    assert!(
        wait_until(15, || calls.load(Ordering::SeqCst) >= 7).await,
        "补识别应逐句尝试，实际 {} 次",
        calls.load(Ordering::SeqCst)
    );
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        calls.load(Ordering::SeqCst),
        7,
        "每句补识别最多 3 次，超过不再自动重试"
    );
    assert!(rig.sink.finals().is_empty(), "识别全失败：不应有定稿字幕");
    assert_eq!(
        retryable(&rig).len(),
        3,
        "失败句音频都保留，等待手动重新识别"
    );
    // 手动“重新识别”仍受理（次数清零，重新给 3 次机会）。
    let utt = retryable(&rig)[0];
    assert!(rig.pipeline.retry_asr(utt));
    assert!(
        wait_until(10, || calls.load(Ordering::SeqCst) > 7).await,
        "手动重试应重新发起识别"
    );
}
