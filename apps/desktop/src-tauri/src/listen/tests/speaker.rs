//! 说话人标注的收尾路径（AC-03 minor 4）：空标签与标注超时都不发 `subtitle_patch{field:"speaker"}`，
//! 且定稿后标注槽被摘（`finished` / `final_seen` 两条清槽路径）。真实 actor + 状态机 + mock 平台。

use std::sync::Arc;
use std::time::Duration;

use crate::listen::fakes::{
    ok_steps, tone_stream, wait_until, DelayedTagger, FixedTagger, OnceAsrFactory, Rig, RigOpts,
};

fn rig(tagger: Arc<dyn crate::listen::ports::SpeakerTagger>) -> Rig {
    Rig::new(RigOpts {
        tagger: Some(tagger),
        ..RigOpts::new(
            Box::new(OnceAsrFactory::scripted(vec![Ok(
                "Hello everyone this meeting starts now",
            )])),
            ok_steps(1),
        )
    })
}

/// 标注返回空标签：不发 speaker patch，行保持空称呼；槽在定稿后摘掉。
#[tokio::test]
async fn empty_label_emits_no_speaker_patch_and_clears_the_slot() {
    let rig = rig(Arc::new(FixedTagger("")));
    rig.start_session().await;
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(
        wait_until(5, || !rig.sink.finals().is_empty()).await,
        "应出旁听定稿；实际 {:?}",
        rig.sink.finals()
    );
    let utt = rig.sink.finals()[0].utt_id;
    assert_eq!(rig.sink.finals()[0].speaker, "", "空标签不得写进定稿");
    // 等标注任务（立即返回空标签）跑完再查：空标签只置 `finished`，随后由定稿或这里摘槽。
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        rig.sink.patches().is_empty(),
        "空标签不发 speaker patch；实际 {:?}",
        rig.sink.patches()
    );
    assert!(
        !rig.pipeline.diar_has(utt).await,
        "定稿后标注槽应被摘掉（finished 路径）"
    );
    rig.state.session_end();
}

/// 标注超过 `DIAR_TIMEOUT`（5s）：按失败丢弃，不发 speaker patch；定稿照常，槽被摘。
#[tokio::test]
async fn timed_out_label_emits_no_speaker_patch_and_clears_the_slot() {
    let rig = rig(Arc::new(DelayedTagger {
        label: "spk9",
        delay: Duration::from_secs(6),
    }));
    rig.start_session().await;
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(
        wait_until(5, || !rig.sink.finals().is_empty()).await,
        "定稿不等标注；实际 {:?}",
        rig.sink.finals()
    );
    let utt = rig.sink.finals()[0].utt_id;
    assert_eq!(rig.sink.finals()[0].speaker, "", "超时前定稿按空标签上屏");
    // 5s 超时 + 余量：超时后的 Failed 置 `finished`，定稿已置 `final_seen`，槽应已摘。
    tokio::time::sleep(Duration::from_millis(6_300)).await;
    assert!(
        rig.sink.patches().is_empty(),
        "超时的标注不发 speaker patch；实际 {:?}",
        rig.sink.patches()
    );
    assert!(
        !rig.pipeline.diar_has(utt).await,
        "超时后标注槽应被摘掉（finished 路径）"
    );
    rig.state.session_end();
}

/// AC-03 回归：同一句重识别会重起标注；旧尝试晚到的标签必须丢弃，
/// 不能贴到重识别的句子上、更不能摘掉新尝试的槽让它真正的标签无处可落。
#[tokio::test]
async fn superseded_diarization_result_does_not_overwrite_the_retry() {
    use std::sync::atomic::{AtomicU32, Ordering};

    use crate::listen::ports::ListenReplay;

    /// 第一次识别失败（留下可重识别），之后成功。
    struct FailOnceAsr(AtomicU32);
    impl crate::listen::ports::ListenAsr for FailOnceAsr {
        fn transcribe(
            &mut self,
            _: &[f32],
            _: u32,
        ) -> Result<crate::listen::ports::AsrOut, ptt_asr::AsrError> {
            if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
                return Err(ptt_asr::AsrError::ModelUnavailable("boom".into()));
            }
            Ok(crate::listen::ports::AsrOut {
                text: "Hello everyone this meeting starts now".into(),
                lang: Some("<|en|>".into()),
            })
        }
    }

    /// 第 1 次标注（旧尝试）500ms 后给 `spk-old`；第 2 次（重识别后的尝试）1.2s 后给 `spk-new`。
    #[derive(Default)]
    struct TwoAttempts(AtomicU32);
    impl crate::listen::ports::SpeakerTagger for TwoAttempts {
        fn tag(&self, _: u64, _: &[f32]) -> Option<String> {
            if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
                std::thread::sleep(Duration::from_millis(500));
                Some("spk-old".into())
            } else {
                std::thread::sleep(Duration::from_millis(1_200));
                Some("spk-new".into())
            }
        }
    }

    let rig = Rig::new(RigOpts {
        tagger: Some(Arc::new(TwoAttempts::default())),
        ..RigOpts::new(
            Box::new(OnceAsrFactory::new(Box::new(FailOnceAsr(AtomicU32::new(
                0,
            ))))),
            ok_steps(1),
        )
    });
    rig.start_session().await;
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(
        wait_until(6, || !rig
            .pipeline
            .shared
            .retryable
            .lock()
            .map(|v| v.is_empty())
            .unwrap_or(true))
        .await,
        "首次识别失败应留下可重识别的句子"
    );
    let utt = {
        let g = rig.pipeline.shared.retryable.lock().unwrap();
        *g.iter().next().expect("有可重识别句")
    };
    assert!(rig.pipeline.retry_asr(utt), "有保留音频 → 受理重识别");
    assert!(
        wait_until(8, || !rig.sink.finals().is_empty()).await,
        "重识别成功后应出定稿"
    );
    // 旧尝试（500ms）已经回来：不得把它的标签贴到重识别的句子上。
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert!(
        !rig.sink.patches().iter().any(|p| p.text.0 == "spk-old"),
        "旧尝试的标签不得落到重识别的句子上；实际 {:?}",
        rig.sink.patches()
    );
    assert!(
        wait_until(5, || rig
            .sink
            .patches()
            .iter()
            .any(|p| p.text.0 == "spk-new"))
        .await,
        "新尝试的标签应补成 speaker patch；实际 {:?}",
        rig.sink.patches()
    );
    rig.state.session_end();
}

/// AC-03 回归：一键全停后，已在途的标注不得再给已作废的句子补 speaker patch。
#[tokio::test]
async fn panic_stop_invalidates_pending_diarization() {
    let rig = rig(Arc::new(DelayedTagger {
        label: "spk9",
        delay: Duration::from_secs(2),
    }));
    rig.start_session().await;
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(
        wait_until(5, || !rig.sink.finals().is_empty()).await,
        "定稿不等标注；实际 {:?}",
        rig.sink.finals()
    );
    // 一句话已定稿、标注还在跑：一键全停把在途句作废。
    rig.state.panic_stop();
    tokio::time::sleep(Duration::from_millis(2_500)).await;
    assert!(
        rig.sink.patches().is_empty(),
        "全停后不得再补 speaker patch；实际 {:?}",
        rig.sink.patches()
    );
    rig.state.session_end();
}
