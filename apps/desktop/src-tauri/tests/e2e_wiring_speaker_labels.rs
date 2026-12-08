//! 组合根装配测试·说话人标注异步化（AC-03）：定稿不等标注、标注晚到只补 `subtitle_patch{field:"speaker"}`、
//! 开会话区分时不再合并短段、已生成的纪要快照不被 patch 改写。夹具见 common/mod.rs。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use common::*;

use std::sync::Arc;
use std::time::{Duration, Instant};

use ptt_app::ipc::Outbound;
use ptt_app::ipc_events::UiOut;
use ptt_app::listen::fakes::{tone_stream, wait_until, DelayedTagger, FixedTagger};
use serde_json::json;

/// AC3-a：标注延迟 3s 时，定稿相对无标注基线的额外延迟上限（毫秒）。
const DIAR_FINAL_MARGIN_MS: u64 = 500;

fn listen_patch() -> serde_json::Value {
    json!({"listen": {"enabled": true}})
}

async fn rig(opts: Opts) -> Rig {
    common::rig(Opts {
        patch: listen_patch(),
        ..opts
    })
    .await
}

fn has_listen_final() -> impl Fn(&Outbound) -> bool {
    |o| matches!(o, Outbound::Ui(UiOut::SubtitleFinal(e)) if e.data.chain == ptt_app::ipc::ChainTag::Listen)
}

/// 跑一句并返回「开始送帧 → 定稿」的墙钟耗时。
async fn final_latency(opts: Opts) -> Duration {
    let r = rig(opts).await;
    r.root.state.session_start().unwrap();
    assert!(
        wait_until(5, || r.mock.capture.is_active()).await,
        "开始旁听后采集应启动"
    );
    let t0 = Instant::now();
    r.play_meeting(&tone_stream(1, 1000, 1000)).await;
    assert!(r.wait(has_listen_final()).await, "应出旁听定稿字幕");
    let dt = t0.elapsed();
    r.shutdown();
    dt
}

#[tokio::test]
async fn e2e_wiring_diar_delayed_label_does_not_delay_final_and_arrives_as_patch() {
    let baseline = final_latency(Opts {
        asr_text: "Hello everyone this meeting starts now",
        asr_lang: "en",
        ..Opts::default()
    })
    .await;

    let r = rig(Opts {
        asr_text: "Hello everyone this meeting starts now",
        asr_lang: "en",
        tagger: Some(Arc::new(DelayedTagger {
            label: "spk1",
            delay: Duration::from_secs(3),
        })),
        ..Opts::default()
    })
    .await;
    r.root.state.session_start().unwrap();
    assert!(
        wait_until(5, || r.mock.capture.is_active()).await,
        "开始旁听后采集应启动"
    );
    let t0 = Instant::now();
    r.play_meeting(&tone_stream(1, 1000, 1000)).await;
    assert!(r.wait(has_listen_final()).await, "应出旁听定稿字幕");
    let delayed = t0.elapsed();
    assert!(
        delayed <= baseline + Duration::from_millis(DIAR_FINAL_MARGIN_MS),
        "标注延迟 3s 不得拖慢定稿：baseline={baseline:?} delayed={delayed:?}"
    );
    let f = r.listen_finals().pop().expect("定稿事件");
    assert_eq!(f.speaker, "", "定稿不等标注：先按空标签上屏");
    assert!(!f.speaker_uncertain);

    // 标注 3s 后才到：只补一条 speaker patch，文本/译文不动。
    assert!(
        wait_until(8, || r.patches().iter().any(|p| p.field == "speaker")).await,
        "晚到的标注应发 subtitle_patch{{field:\"speaker\"}}"
    );
    assert!(
        t0.elapsed() >= Duration::from_secs(2),
        "标注应确实晚于定稿到达"
    );
    let p = r
        .patches()
        .into_iter()
        .find(|p| p.field == "speaker")
        .unwrap();
    assert_eq!(p.utt_id, f.utt_id);
    assert_eq!(p.text, "spk1");
    assert_eq!(p.speaker_uncertain, Some(false));
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_diar_on_does_not_merge_two_sentences() {
    // AC3-f：两句都无句末标点且间隔在旧合并窗口内；开启说话人区分后必须各自成行（不合并、不暂缓）。
    let r = rig(Opts {
        asr_text: "hello there",
        asr_lang: "en",
        tagger: Some(Arc::new(FixedTagger("spk2"))),
        ..Opts::default()
    })
    .await;
    r.root.state.session_start().unwrap();
    assert!(
        wait_until(5, || r.mock.capture.is_active()).await,
        "开始旁听后采集应启动"
    );
    r.play_meeting(&tone_stream(2, 800, 1200)).await;
    assert!(
        wait_until(8, || r.listen_finals().len() >= 2).await,
        "句子区分开启时两句各自定稿：{:?}",
        r.listen_finals().len()
    );
    let finals = r.listen_finals();
    assert_eq!(finals.len(), 2, "不得合并成一行");
    assert_ne!(finals[0].utt_id, finals[1].utt_id);
    // 不合并 = 不得出现改写文本/译文的 patch；说话人晚到的 speaker patch 是允许的（它不是合并）。
    let text_patches: Vec<_> = r
        .patches()
        .into_iter()
        .filter(|p| p.field != "speaker")
        .collect();
    assert!(
        text_patches.is_empty(),
        "不得发合并 patch（文本/译文）：{text_patches:?}"
    );
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_diar_patch_keeps_minutes_snapshot_and_does_not_retranslate() {
    let r = rig(Opts {
        asr_text: "Hello everyone this meeting starts now",
        asr_lang: "en",
        tagger: Some(Arc::new(DelayedTagger {
            label: "spk3",
            delay: Duration::from_secs(2),
        })),
        ..Opts::default()
    })
    .await;
    let sid = r.start_meeting().await;
    let sid_i = i64::try_from(sid).unwrap();
    assert!(wait_until(5, || r.mock.capture.is_active()).await);
    r.play_meeting(&tone_stream(1, 1000, 1000)).await;
    assert!(r.wait(has_listen_final()).await, "应出旁听定稿字幕");
    // 等这一句落库（patch 到达前已生成的行就是“快照”）。
    assert!(
        wait_until(5, || {
            !r.root
                .state
                .services()
                .store
                .lock()
                .unwrap()
                .list_utterances(sid_i)
                .is_empty()
        })
        .await,
        "定稿句应落库"
    );
    {
        let mut store = r.root.state.services().store.lock().unwrap();
        let mid = store.ensure_minutes(sid_i, 1).unwrap();
        store
            .commit_minutes_round(ptt_store::store::MinutesCommit {
                minutes_id: mid,
                new_cursor: 0,
                topics: Some("已生成的纪要".into()),
                items: vec![ptt_store::NewItem {
                    kind: ptt_store::ItemKind::Point,
                    text: "已生成的一条".into(),
                    src_utt_ids: vec![],
                }],
                round: 1,
                now: 1,
                delete_item_ids: vec![],
            })
            .unwrap();
    }
    let before_minutes = r
        .root
        .state
        .services()
        .store
        .lock()
        .unwrap()
        .minutes_for_session(sid_i)
        .expect("纪要已生成");
    let before_utts = r
        .root
        .state
        .services()
        .store
        .lock()
        .unwrap()
        .list_utterances(sid_i);
    let before_reqs = r.srv.received_requests().await.unwrap().len();

    assert!(
        wait_until(8, || r.patches().iter().any(|p| p.field == "speaker")).await,
        "晚到的标注应发 speaker patch"
    );
    // 不重新翻译：patch 前后翻译请求数不变。
    assert_eq!(
        r.srv.received_requests().await.unwrap().len(),
        before_reqs,
        "speaker patch 不得触发重新翻译"
    );
    // 已生成的纪要快照不被改写。
    let after_minutes = r
        .root
        .state
        .services()
        .store
        .lock()
        .unwrap()
        .minutes_for_session(sid_i)
        .expect("纪要仍在");
    assert_eq!(
        before_minutes, after_minutes,
        "speaker patch 不得改写已生成的纪要"
    );
    // 已落库的句子不被 patch 重写（speaker_id 已在写入时定稿）。
    let after_utts = r
        .root
        .state
        .services()
        .store
        .lock()
        .unwrap()
        .list_utterances(sid_i);
    assert_eq!(
        before_utts, after_utts,
        "speaker patch 不得回写已落库的句子"
    );
    r.shutdown();
}
