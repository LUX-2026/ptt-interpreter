//! `both` 合流去重与自适应噪声门（票 A3）：真实 actor + 状态机 + mock 平台。
//!
//! 覆盖：两路同句只产生一条可见定稿/一次翻译；噪声门内的环境声不触发识别；房间腿缺失/失效时系统腿继续、错误只报一次。

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use ptt_asr::AsrError;
use ptt_audio::{VadEngine, VadError};
use ptt_translate::fake::{FakeTranslator, Step};
use ptt_translate::{BoxFuture, Sleeper};

use crate::listen::fakes::{
    ok_steps, tone_stream, wait_until, NoneTagger, OnceAsrFactory, Rig, RigOpts,
};
use crate::listen::ports::{AsrFactory, AsrOut, ListenAsr, Secret, VadFactory};

fn both_patch(uid: Option<&str>) -> serde_json::Value {
    match uid {
        Some(uid) => serde_json::json!({"link": {"listen": {"source": "both", "room_mic": uid}}}),
        None => serde_json::json!({"link": {"listen": {"source": "both"}}}),
    }
}

fn both_rig(uid: Option<&str>, texts: &[&'static str]) -> Rig {
    Rig::new(RigOpts {
        config_patch: Some(both_patch(uid)),
        ..RigOpts::new(
            Box::new(OnceAsrFactory::scripted(
                texts.iter().map(|t| Ok(*t)).collect(),
            )),
            ok_steps(texts.len().max(1)),
        )
    })
}

#[tokio::test]
async fn both_legs_hearing_the_same_sentence_show_it_once() {
    // 同一句话先由系统腿听到、再由房间腿听到：房间副本必须静默摘除（不翻译、不定稿、不落库）。
    let rig = both_rig(Some("uid-both"), &["Same sentence.", "Same sentence."]);
    rig.state.session_start().expect("session_start");
    // 等 actor 侧房间腿真正 Running（不是只等设备层），避免迟到的云端接管把房间麦停掉。
    assert!(
        rig.wait_room_ready().await,
        "both 两条腿都应启动，房间腿应为 active；实际 {:?}",
        rig.sink.room_legs()
    );
    let audio = tone_stream(1, 1000, 1200);
    rig.play(&audio).await;
    assert!(
        wait_until(5, || rig.sink.finals().len() == 1).await,
        "系统腿先出定稿；实际 {:?}",
        rig.sink.finals()
    );
    // 房间腿听到同一句（晚 ~2.7s，仍在 3s 时间窗内）。
    rig.play_room(&audio).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        rig.sink.finals().len(),
        1,
        "两路同句只能有一条可见定稿；实际 {:?}",
        rig.sink.finals()
    );
    assert_eq!(rig.tr.calls(), 1, "被抑制的房间句不得翻译");
    assert_eq!(
        rig.sink.finals()[0].raw,
        Secret("Same sentence.".into()),
        "保留系统腿（质量更好的一路）"
    );
    rig.state.session_end();
}

/// 真等（`FakeTranslator` 默认 sleeper 只记录不等待）：制造“房间句已放行、译文尚未上屏”的窗口。
struct RealSleeper;

impl Sleeper for RealSleeper {
    fn sleep(&self, ms: u64) -> BoxFuture<'_, ()> {
        Box::pin(async move { tokio::time::sleep(Duration::from_millis(ms)).await })
    }
}

#[tokio::test]
async fn late_system_line_is_suppressed_after_the_room_line_was_shown() {
    // N-1291 路径 2：房间句先放行并已上屏；系统句因识别积压晚到。已显示的字幕不得撤回，
    // 晚到的系统句必须被静默抑制（不翻译、不落库、不出第二行）。
    let rig = both_rig(Some("uid-both"), &["Same sentence.", "Same sentence."]);
    rig.state.session_start().expect("session_start");
    assert!(
        rig.wait_room_ready().await,
        "both 两条腿都应启动，房间腿应为 active；实际 {:?}",
        rig.sink.room_legs()
    );
    let audio = tone_stream(1, 1000, 1200);
    rig.play_room(&audio).await;
    assert!(
        wait_until(5, || rig.sink.finals().len() == 1).await,
        "房间句应先出定稿；实际 {:?}",
        rig.sink.finals()
    );
    assert_eq!(
        rig.sink.finals()[0].raw,
        Secret("Same sentence.".into()),
        "先显示的是房间句"
    );
    // 系统腿的同一句晚到（模拟 ASR 排队/落盘补识别晚于保持窗口）。
    rig.play(&audio).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        rig.sink.finals().len(),
        1,
        "已上屏的房间句不得再出第二行；实际 {:?}",
        rig.sink.finals()
    );
    assert_eq!(rig.tr.calls(), 1, "晚到的系统句不得翻译");
    assert_eq!(
        rig.sink.finals()[0].raw,
        Secret("Same sentence.".into()),
        "已显示的房间句保持不动"
    );
    rig.state.session_end();
}

#[tokio::test]
async fn late_system_line_suppression_clears_the_diar_slot() {
    // AC-03 minor 2：晚到系统句被静默摘除时，标注槽必须一起清掉。标注已结束（None）而句又不在在途表时
    // 槽不会自行消失；漏摘会一直留到会话结束（`suppress_shadow` 已清，这条路径漏了）。
    let tagger = Arc::new(NoneTagger::default());
    let rig = Rig::new(RigOpts {
        config_patch: Some(both_patch(Some("uid-both"))),
        tagger: Some(tagger.clone()),
        ..RigOpts::new(
            Box::new(OnceAsrFactory::scripted(vec![
                Ok("Same sentence."),
                Ok("Same sentence."),
            ])),
            ok_steps(2),
        )
    });
    rig.state.session_start().expect("session_start");
    assert!(
        rig.wait_room_ready().await,
        "both 两条腿都应启动，房间腿应为 active；实际 {:?}",
        rig.sink.room_legs()
    );
    let audio = tone_stream(1, 1000, 1200);
    rig.play_room(&audio).await;
    assert!(
        wait_until(5, || rig.sink.finals().len() == 1).await,
        "房间句应先出定稿；实际 {:?}",
        rig.sink.finals()
    );
    rig.play(&audio).await;
    assert!(
        wait_until(5, || tagger.seen().len() >= 2).await,
        "两条腿的句子都应起过标注；实际 {:?}",
        tagger.seen()
    );
    // 等 DiarDone(None) 回到 actor 被处理完：此后再查槽，晚到的 None 不会再清任何东西。
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        rig.sink.finals().len(),
        1,
        "被摘除的系统句不得出第二行；实际 {:?}",
        rig.sink.finals()
    );
    for utt in tagger.seen() {
        assert!(
            !rig.pipeline.diar_has(utt).await,
            "句 {utt} 的标注槽应已清掉（不许留到会话结束）"
        );
    }
    rig.state.session_end();
}

#[tokio::test]
async fn late_system_line_replaces_a_room_line_not_yet_shown() {
    // N-1291 路径 1：房间句已放行、译文尚未上屏（翻译中）；此时系统句晚到 → 补抑制房间句，
    // 让系统句成为唯一一行，房间句迟到的译文作废。
    let tr = Arc::new(
        FakeTranslator::new(vec![
            Step::ok("房间译文").delayed(500),
            Step::ok("系统译文"),
        ])
        .with_sleeper(Box::new(RealSleeper)),
    );
    let rig = Rig::new(RigOpts {
        config_patch: Some(both_patch(Some("uid-both"))),
        translator: Some(tr.clone()),
        ..RigOpts::new(
            Box::new(OnceAsrFactory::scripted(vec![
                Ok("Same sentence."),
                Ok("Same sentence."),
            ])),
            ok_steps(1),
        )
    });
    rig.state.session_start().expect("session_start");
    assert!(
        rig.wait_room_ready().await,
        "both 两条腿都应启动，房间腿应为 active；实际 {:?}",
        rig.sink.room_legs()
    );
    let audio = tone_stream(1, 1000, 1200);
    rig.play_room(&audio).await;
    assert!(
        wait_until(5, || tr.calls() == 1).await,
        "房间句应已进入翻译（尚未上屏）"
    );
    assert!(
        rig.sink.finals().is_empty(),
        "房间句译文此时不得已上屏；实际 {:?}",
        rig.sink.finals()
    );
    // 系统句晚到：房间句未上屏 → 抑制房间句，系统句照常出唯一一行。
    rig.play(&audio).await;
    assert!(
        wait_until(5, || rig.sink.finals().len() == 1).await,
        "系统句应成为唯一一行；实际 {:?}",
        rig.sink.finals()
    );
    assert_eq!(
        rig.sink.finals()[0].translated,
        Some(Secret("系统译文".into())),
        "可见的一行是晚到的系统句"
    );
    // 等房间句那段被挡住的翻译返回：不得再补出一行。
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(
        rig.sink.finals().len(),
        1,
        "未上屏的房间句被抑制后不得再出第二行；实际 {:?}",
        rig.sink.finals()
    );
    assert_eq!(
        tr.calls(),
        2,
        "房间句与系统句各发起一次翻译（房间结果作废）"
    );
    rig.state.session_end();
}

struct CountAsr(Arc<AtomicU32>);

impl ListenAsr for CountAsr {
    fn transcribe(&mut self, _: &[f32], _: u32) -> Result<AsrOut, AsrError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(AsrOut {
            text: "room noise".into(),
            lang: None,
        })
    }
}

struct CountAsrFactory(Arc<AtomicU32>);

impl AsrFactory for CountAsrFactory {
    fn create(&self) -> Result<Box<dyn ListenAsr>, AsrError> {
        Ok(Box::new(CountAsr(Arc::clone(&self.0))))
    }
}

/// 门限很低的 VAD：没有噪声门时，0.003 的环境底噪也会被判成语音（用来证明门真的生效）。
struct QuietVad;

impl VadEngine for QuietVad {
    fn frame_len(&self) -> usize {
        512
    }
    fn probability(&mut self, frame: &[f32]) -> Result<f32, VadError> {
        let rms = (frame.iter().map(|s| s * s).sum::<f32>() / frame.len() as f32).sqrt();
        Ok(if rms > 0.002 { 0.95 } else { 0.02 })
    }
}

struct QuietVadFactory;

impl VadFactory for QuietVadFactory {
    fn create(&self) -> Result<Box<dyn VadEngine + Send>, VadError> {
        Ok(Box::new(QuietVad))
    }
}

#[tokio::test]
async fn both_room_noise_under_the_adaptive_gate_never_reaches_asr() {
    let calls = Arc::new(AtomicU32::new(0));
    let rig = Rig::new(RigOpts {
        config_patch: Some(both_patch(Some("uid-both"))),
        vad: Some(Arc::new(QuietVadFactory)),
        ..RigOpts::new(Box::new(CountAsrFactory(Arc::clone(&calls))), ok_steps(2))
    });
    rig.state.session_start().expect("session_start");
    assert!(
        rig.wait_room_ready().await,
        "both 两条腿都应启动，房间腿应为 active；实际 {:?}",
        rig.sink.room_legs()
    );
    // 5s 稳态底噪（RMS 0.003）：自适应门限（热身 0.004 → 2×0.003=0.006）把它整段置零。
    rig.play_room(&vec![0.003; 16_000 * 5]).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(calls.load(Ordering::SeqCst), 0, "噪声不得触发识别");
    assert!(
        rig.sink.finals().is_empty(),
        "噪声不得产生字幕；实际 {:?}",
        rig.sink.finals()
    );
    // 真正的房间说话（0.3 远高于门限）照常识别。
    rig.play_room(&tone_stream(1, 1000, 1200)).await;
    assert!(
        wait_until(5, || rig.sink.finals().len() == 1).await,
        "门限之上的语音必须放行；实际 {:?}",
        rig.sink.finals()
    );
    assert!(calls.load(Ordering::SeqCst) >= 1);
    rig.state.session_end();
}

#[tokio::test]
async fn both_without_room_mic_keeps_the_system_leg_and_reports_once() {
    let rig = both_rig(None, &["system only."]);
    rig.state.session_start().expect("session_start");
    assert!(
        wait_until(5, || rig.caps.capture.is_active()).await,
        "both 未选房间麦时系统腿必须照常启动"
    );
    assert_eq!(rig.caps.room_mic.start_count(), 0, "未选不得打开默认输入");
    assert!(
        wait_until(5, || super::banners(&rig)
            .iter()
            .any(|c| c == "E_LISTEN_ROOM_UNSET"))
        .await,
        "未选房间麦报一次；实际 {:?}",
        super::banners(&rig)
    );
    assert!(
        wait_until(5, || matches!(
            rig.sink.room_legs().last(),
            Some(Some(s)) if s.state == crate::quick::RoomLegState::Failed
                && s.reason.as_deref() == Some("unset")
        ))
        .await,
        "未选房间麦时 room_leg 应为 failed/unset；实际 {:?}",
        rig.sink.room_legs()
    );
    rig.play(&tone_stream(1, 1000, 1200)).await;
    assert!(
        wait_until(5, || rig.sink.finals().len() == 1).await,
        "系统腿照常出字幕；实际 {:?}",
        rig.sink.finals()
    );
    rig.state.session_end();
}

#[tokio::test]
async fn both_room_leg_start_failure_keeps_the_system_leg_and_reports_once() {
    let rig = both_rig(Some("uid-gone"), &["system still hears."]);
    rig.caps
        .room_mic
        .fail_next_start(ptt_platform::PlatformError::DeviceNotFound(
            "uid-gone".into(),
        ));
    rig.state.session_start().expect("session_start");
    assert!(
        wait_until(5, || rig.caps.capture.is_active()).await,
        "房间腿失效不得停系统声音腿"
    );
    assert!(
        wait_until(5, || super::banners(&rig)
            .iter()
            .filter(|c| *c == "E_LISTEN_ROOM_LOST")
            .count()
            == 1)
        .await,
        "房间腿丢失报一次；实际 {:?}",
        super::banners(&rig)
    );
    assert!(!rig.caps.room_mic.is_active());
    rig.play(&tone_stream(1, 1000, 1200)).await;
    assert!(
        wait_until(5, || rig.sink.finals().len() == 1).await,
        "系统腿继续出字幕；实际 {:?}",
        rig.sink.finals()
    );
    assert_eq!(
        super::banners(&rig)
            .iter()
            .filter(|c| *c == "E_LISTEN_ROOM_LOST")
            .count(),
        1,
        "同一次失效只报一次"
    );
    assert!(
        wait_until(5, || matches!(
            rig.sink.room_legs().last(),
            Some(Some(s)) if s.state == crate::quick::RoomLegState::Failed
                && s.reason.as_deref() == Some("lost")
        ))
        .await,
        "打开失败时 room_leg 应为 failed/lost；实际 {:?}",
        rig.sink.room_legs()
    );
    rig.state.session_end();
}

struct MockCloudState {
    active: std::sync::atomic::AtomicBool,
    suspended: std::sync::atomic::AtomicBool,
    fed: AtomicU32,
}

impl crate::listen::ports::CloudAudioSink for MockCloudState {
    fn active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }
    fn suspended(&self) -> bool {
        self.suspended.load(Ordering::SeqCst)
    }
    fn feed_16k(&self, _pcm_16k: &[f32]) {
        self.fed.fetch_add(1, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn both_cloud_engaged_blocks_running_room_leg_frames_and_resumes_on_local() {
    let calls = Arc::new(AtomicU32::new(0));
    let rig = Rig::new(RigOpts {
        config_patch: Some(both_patch(Some("uid-both"))),
        ..RigOpts::new(Box::new(CountAsrFactory(Arc::clone(&calls))), ok_steps(2))
    });
    let cloud = Arc::new(MockCloudState {
        active: std::sync::atomic::AtomicBool::new(false),
        suspended: std::sync::atomic::AtomicBool::new(false),
        fed: AtomicU32::new(0),
    });
    rig.cloud.bind(cloud.clone());
    rig.state.session_start().expect("session_start");
    assert!(
        rig.wait_room_ready().await,
        "本地 both 启动应打开双采集且房间腿就绪；实际 {:?}",
        rig.sink.room_legs()
    );

    // 云端接管期间推房间帧：不得识别、不得出本地字幕、不得落库。
    cloud.active.store(true, Ordering::SeqCst);
    rig.play_room(&tone_stream(1, 1000, 1200)).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "云端接管期房间帧不得进 ASR"
    );
    assert!(
        rig.sink.finals().is_empty(),
        "云端接管期房间帧不得出本地定稿"
    );

    // 云端挂起期间（如 fallback_local=false 降级）同样拦截。
    cloud.active.store(false, Ordering::SeqCst);
    cloud.suspended.store(true, Ordering::SeqCst);
    rig.play_room(&tone_stream(1, 1000, 1200)).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "云端挂起期房间帧不得进 ASR"
    );
    assert!(
        rig.sink.finals().is_empty(),
        "云端挂起期房间帧不得出本地定稿"
    );

    // 回本地后房间腿恢复工作。
    cloud.suspended.store(false, Ordering::SeqCst);
    rig.play_room(&tone_stream(1, 1000, 1200)).await;
    assert!(
        wait_until(5, || rig.sink.finals().len() == 1).await,
        "回到本地后房间帧应正常成句；实际 {:?}",
        rig.sink.finals()
    );
    rig.state.session_end();
}
