//! 旁听写库失败/磁盘满与识别适配器。

use super::*;
use crate::listen::fakes::ManualClock;

// ───────────── 写库失败 / 磁盘满：暂停保存 + 横幅 + 自动恢复 ─────────────

fn saved_count(rig: &Rig) -> usize {
    let sid = i64::try_from(rig.state.snapshot().session_id.unwrap()).unwrap();
    rig.state
        .services()
        .store
        .lock()
        .unwrap()
        .list_utterances(sid)
        .len()
}

fn storage_banner_kind(rig: &Rig) -> Option<crate::quick::BannerKind> {
    rig.state.services().quick.banner().map(|b| b.kind)
}

#[tokio::test]
async fn disk_full_pauses_saving_once_keeps_subtitles_and_resumes_when_space_returns() {
    use crate::listen::save_guard::PROBE_GAP_MS;
    let clock = Arc::new(ManualClock::default());
    let mut o = RigOpts::new(
        Box::new(script(&[
            "sentence number one",
            "sentence number two",
            "sentence number three",
            "sentence number four",
            "sentence number five",
            "sentence number six",
            "sentence number seven",
        ])),
        ok_steps(7),
    );
    o.clock = Some(clock.clone());
    let rig = Rig::new(o);
    // 本用例只验证“不保存历史”横幅；系统音频权限视为已授，避免 #153 权限横幅按既有优先级压过它。
    rig.caps
        .system_audio_perm
        .set_preflight(ptt_platform::TccPreflight::Granted);
    *rig.write_fault.lock().unwrap() = Some(ptt_store::StoreError::DiskFull);
    rig.start_session().await;
    rig.play(&tone_stream(3, 1000, 1000)).await;
    // 字幕不受影响：三句都定稿；但一句都没入库。
    assert!(wait_until(5, || rig.sink.finals().len() == 3).await);
    assert_eq!(saved_count(&rig), 0);
    // 只上报一次“暂停”（不是每句一次），并挂上“本次不保存历史”横幅。
    assert_eq!(rig.sink.save_pauses(), [true]);
    assert_eq!(
        storage_banner_kind(&rig),
        Some(crate::quick::BannerKind::Storage)
    );
    // 空间恢复后，间隔未到之前仍不探测（不重试风暴）。
    *rig.write_fault.lock().unwrap() = None;
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(wait_until(5, || rig.sink.finals().len() == 4).await);
    assert_eq!(saved_count(&rig), 0, "暂停期间间隔未到，不探测");
    assert_eq!(rig.sink.save_pauses(), [true]);
    // 间隔到了：下一句探测写成功 → 自动恢复并撤横幅。
    clock.advance(PROBE_GAP_MS + 1);
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(wait_until(5, || saved_count(&rig) == 1).await, "探测写成功");
    assert_eq!(rig.sink.save_pauses(), [true], "只成功一次还不撤横幅");
    rig.play(&tone_stream(2, 1000, 1000)).await;
    assert!(wait_until(5, || saved_count(&rig) == 3).await);
    assert!(wait_until(5, || rig.sink.save_pauses() == [true, false]).await);
    assert_eq!(storage_banner_kind(&rig), None, "连续成功 3 次后撤横幅");
}

#[tokio::test]
async fn session_end_while_paused_clears_the_banner() {
    let mut o = RigOpts::new(Box::new(script(&["only one sentence"])), ok_steps(1));
    o.clock = Some(Arc::new(ManualClock::default()));
    let rig = Rig::new(o);
    *rig.write_fault.lock().unwrap() = Some(ptt_store::StoreError::DiskFull);
    rig.start_session().await;
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(wait_until(5, || rig.sink.save_pauses() == [true]).await);
    assert!(storage_banner_kind(&rig).is_some());
    let _ = rig.state.session_end();
    assert!(wait_until(5, || rig.sink.save_pauses() == [true, false]).await);
    assert_eq!(storage_banner_kind(&rig), None);
}

#[tokio::test]
async fn repeated_non_disk_failures_pause_only_after_a_streak() {
    let mut o = RigOpts::new(
        Box::new(script(&["aaa one", "bbb two", "ccc three"])),
        ok_steps(3),
    );
    o.clock = Some(Arc::new(ManualClock::default()));
    let rig = Rig::new(o);
    *rig.write_fault.lock().unwrap() = Some(ptt_store::StoreError::Io("sqlite IoErr".into()));
    rig.start_session().await;
    rig.play(&tone_stream(2, 1000, 1000)).await;
    assert!(wait_until(5, || rig.sink.finals().len() == 2).await);
    assert!(rig.sink.save_pauses().is_empty(), "两次失败还没到连续阈值");
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(wait_until(5, || rig.sink.save_pauses() == [true]).await);
    assert_eq!(rig.sink.finals().len(), 3, "字幕照常");
}

#[test]
fn asr_adapter_reports_unknown_language() {
    use crate::listen::ports::ListenAsr;
    let mut a = AsrAdapter(crate::speak::fakes::FakeAsr::new(vec![Ok("hi there")]));
    let out = a.transcribe(&[0.0; 10], 16_000).unwrap();
    assert_eq!(out.text, "hi there");
    assert!(out.lang.is_none());
    let _ = ErrorCode::AsrFail;
}
