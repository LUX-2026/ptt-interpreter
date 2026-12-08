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
    rig.state.session_start().expect("session_start");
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
    rig.state.session_start().expect("session_start");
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
