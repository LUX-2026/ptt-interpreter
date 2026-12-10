//! #153 听状态快照的 actor 级验收：注入 `SystemAudioPermProbe`，不碰真机 TCC。
//!
//! 覆盖 AUD-1 / AUD-2 / AUD-4 的**快照事实**（intent 由既有 `listen` 承载；
//! 受限文案与互斥由前端组件测试覆盖）。每个测试顶部标注对应验收条目。

use super::*;
use crate::quick::{ListenSourceActual, ListenState, SystemAudioPermission, TrayState};
use ptt_platform::{CaptureEvent, PlatformError, TapProbe, TccPreflight};

fn both_patch() -> serde_json::Value {
    serde_json::json!({"link": {"listen": {"source": "both", "room_mic": "uid-both"}}})
}

fn room_patch() -> serde_json::Value {
    serde_json::json!({"link": {"listen": {"source": "room", "room_mic": "uid-room"}}})
}

fn rig_with(patch: Option<serde_json::Value>) -> Rig {
    Rig::new(RigOpts {
        config_patch: patch,
        ..RigOpts::new(Box::new(script(&["sentence"])), ok_steps(1))
    })
}

/// 等快照出现并返回同一帧的 `TrayState`（权限/来源/流三字段都到齐）。
async fn wait_tray(rig: &Rig) -> TrayState {
    assert!(
        wait_until(5, || {
            let st = rig.state.tray_state();
            st.permission.is_some() && st.source.is_some() && st.stream.is_some()
        })
        .await,
        "听状态快照应在采集启动后出现"
    );
    rig.state.tray_state()
}

/// AUD-1：权限从未授予（preflight `NotDetermined`）→ `not_determined`、`source = none`、
/// `frames_1s = 0`；intent 仍为 On，且不建 tap（行 4）。
#[tokio::test]
async fn aud1_not_determined_is_visible_with_zero_frames() {
    let rig = rig_with(None);
    rig.caps
        .system_audio_perm
        .set_preflight(TccPreflight::NotDetermined);
    rig.start_session().await;

    let st = wait_tray(&rig).await;
    assert_eq!(st.listen, crate::quick::ListenState::On, "intent 仍是在听");
    let snap = st.permission.as_ref().expect("permission");
    assert_eq!(snap.system_audio, SystemAudioPermission::NotDetermined);
    assert_eq!(
        st.source,
        Some(ListenSourceActual::None),
        "没授权 = 系统腿不算在收"
    );
    let stream = st.stream.as_ref().expect("stream");
    assert_eq!(stream.frames_1s, 0);
    assert_eq!(stream.silent_ms, None, "还没有帧，不能据此断言静音");
    assert_eq!(
        rig.caps.system_audio_perm.tap_calls(),
        0,
        "preflight NotDetermined 不建 tap（不弹框）"
    );
    rig.state.session_end();
}

/// AUD-1：preflight 不可用 + tap 未验证 → `unknown`（与 `not_determined` 同一句文案，快照仍区分）。
#[tokio::test]
async fn aud1_unavailable_with_unverified_tap_reads_unknown() {
    let rig = rig_with(None);
    rig.caps
        .system_audio_perm
        .set_preflight(TccPreflight::Unavailable);
    rig.caps
        .system_audio_perm
        .set_tap_result(Ok(TapProbe::Unverified));
    rig.start_session().await;

    let st = wait_tray(&rig).await;
    assert_eq!(
        st.permission.as_ref().expect("permission").system_audio,
        SystemAudioPermission::Unknown
    );
    assert_eq!(st.source, Some(ListenSourceActual::None));
    assert_eq!(
        rig.caps.system_audio_perm.tap_calls(),
        1,
        "Unavailable 才回退建 tap"
    );
    rig.state.session_end();
}

/// AUD-2：已授权 + 桌面没放声 → 仍 `granted` / `system_audio` / 0 帧；有声音后帧数与 RMS 上来。
#[tokio::test]
async fn aud2_granted_stays_granted_with_zero_frames_then_counts_frames() {
    let rig = rig_with(None);
    rig.caps
        .system_audio_perm
        .set_preflight(TccPreflight::Granted);
    rig.start_session().await;

    let st = wait_tray(&rig).await;
    assert_eq!(
        st.permission.as_ref().expect("permission").system_audio,
        SystemAudioPermission::Granted
    );
    assert_eq!(
        st.source,
        Some(ListenSourceActual::SystemAudio),
        "授权即系统腿在收，哪怕全零帧"
    );
    assert_eq!(st.stream.as_ref().expect("stream").frames_1s, 0);

    rig.play(&tone_stream(1, 1000, 500)).await;
    assert!(
        wait_until(5, || {
            rig.state
                .tray_state()
                .stream
                .is_some_and(|s| s.frames_1s > 0 && s.nonzero_rms_1s > 0.0)
        })
        .await,
        "有声音后 stream 必须给出帧数与非零 RMS"
    );
    let st = rig.state.tray_state();
    assert_eq!(
        st.permission.as_ref().expect("permission").system_audio,
        SystemAudioPermission::Granted,
        "帧只喂 stream，不改写 permission"
    );
    rig.state.session_end();
}

/// AUD-4：`both` + 已授权 → `source = system_audio`，即使系统腿此刻全零。
#[tokio::test]
async fn aud4_both_granted_resolves_system_even_when_all_zero() {
    let rig = rig_with(Some(both_patch()));
    rig.caps
        .system_audio_perm
        .set_preflight(TccPreflight::Granted);
    rig.state.session_start().expect("session_start");
    assert!(rig.wait_room_ready().await, "both 的房间影子腿应就绪");

    let st = wait_tray(&rig).await;
    assert_eq!(
        st.permission.as_ref().expect("permission").system_audio,
        SystemAudioPermission::Granted
    );
    assert_eq!(st.source, Some(ListenSourceActual::SystemAudio));
    assert_eq!(st.stream.as_ref().expect("stream").frames_1s, 0);
    rig.state.session_end();
}

/// AUD-4：`both` + 未授权、房间麦在收 → `source = microphone`，帧事实取房间腿；
/// 系统腿全零不改变来源。来源腿自己停帧后仍由 `silent_ms` 表达静音。
#[tokio::test]
async fn aud4_both_unauthorized_falls_back_to_microphone() {
    let rig = rig_with(Some(both_patch()));
    rig.caps
        .system_audio_perm
        .set_preflight(TccPreflight::Denied);
    rig.state.session_start().expect("session_start");
    assert!(rig.wait_room_ready().await, "both 的房间影子腿应就绪");

    rig.play_room(&tone_stream(1, 1000, 500)).await;
    // 等的是快照要断言的那件事本身：来源落在房间麦且非零样本已被记进 stream。
    // 只等 `frames_1s > 0` 会在前 500ms 静音刚计完时就成了（发布可能落在馈送中途），
    // 那时 `nonzero_rms_1s` 还是 0，断言与等待对不上，调度快慢一换就翻。
    assert!(
        wait_until(5, || {
            let st = rig.state.tray_state();
            st.source == Some(ListenSourceActual::Microphone)
                && st
                    .stream
                    .as_ref()
                    .is_some_and(|s| s.frames_1s > 0 && s.nonzero_rms_1s > 0.0)
        })
        .await,
        "系统腿没授权时来源应落到房间麦，且 stream 里要有房间麦的非零样本"
    );
    let st = rig.state.tray_state();
    assert_eq!(
        st.permission.as_ref().expect("permission").system_audio,
        SystemAudioPermission::Denied
    );
    assert!(
        st.stream.as_ref().expect("stream").nonzero_rms_1s > 0.0,
        "房间麦的非零样本必须出现在 stream 里"
    );
    rig.state.session_end();
}

/// AUD-4：`both` 两条腿都没在收（系统未授权 + 房间腿启动失败）→ `source = none`。
#[tokio::test]
async fn aud4_both_neither_leg_counting_resolves_none() {
    let rig = rig_with(Some(both_patch()));
    rig.caps
        .system_audio_perm
        .set_preflight(TccPreflight::Denied);
    rig.caps
        .room_mic
        .fail_next_start(PlatformError::DeviceNotFound("uid-both".into()));
    rig.state.session_start().expect("session_start");
    assert!(
        wait_until(5, || matches!(
            rig.sink.room_legs().last(),
            Some(Some(s)) if s.state == crate::quick::RoomLegState::Failed
        ))
        .await,
        "房间腿失败应上报"
    );

    let st = wait_tray(&rig).await;
    assert_eq!(st.source, Some(ListenSourceActual::None));
    assert_eq!(
        st.permission.as_ref().expect("permission").system_audio,
        SystemAudioPermission::Denied
    );
    rig.state.session_end();
}

/// AUD-4：听源 `room` → `permission.system_audio = not_applicable`、`source = microphone`，
/// 永不读系统音频权限、永不建 tap。
#[tokio::test]
async fn aud4_room_source_is_not_applicable_and_never_touches_the_probe() {
    let rig = rig_with(Some(room_patch()));
    rig.caps
        .system_audio_perm
        .set_preflight(TccPreflight::Denied);
    rig.start_session_room().await;

    let st = wait_tray(&rig).await;
    assert_eq!(
        st.permission.as_ref().expect("permission").system_audio,
        SystemAudioPermission::NotApplicable
    );
    assert_eq!(st.source, Some(ListenSourceActual::Microphone));
    assert_eq!(
        rig.caps.system_audio_perm.tap_calls(),
        0,
        "room 听源不进入系统音频权限映射表"
    );
    rig.state.session_end();
}

/// #163 major 1：`both` 启动时已授权，运行中权限被撤销——快照读的权限证据必须**重新探测**，
/// 不能沿用启动时那份 `granted`；即便历史 `live_signal_seen` 仍为 true，也不得把它翻回 `granted`。
/// 同时 both 例外要求两条腿都不停，房间兜底腿的帧继续进入快照。
#[tokio::test]
async fn both_permission_lost_refreshes_evidence_despite_stale_live_signal() {
    let rig = rig_with(Some(both_patch()));
    rig.caps
        .system_audio_perm
        .set_preflight(TccPreflight::Granted);
    // 历史非零信号要到停采集才清（`listen/status.rs` 行 5）；失权后它不能当授权证据。
    rig.caps.system_audio_perm.set_live_signal_seen(true);
    rig.state.session_start().expect("session_start");
    assert!(rig.wait_room_ready().await, "both 的房间影子腿应就绪");

    let st = wait_tray(&rig).await;
    assert_eq!(
        st.permission.as_ref().expect("permission").system_audio,
        SystemAudioPermission::Granted
    );
    assert_eq!(st.source, Some(ListenSourceActual::SystemAudio));

    // 运行中撤销：探测回读 Denied，平台报 PermissionLost（both 下不停采集）。
    rig.caps
        .system_audio_perm
        .set_preflight(TccPreflight::Denied);
    rig.caps.capture.emit(CaptureEvent::PermissionLost);

    assert!(
        wait_until(5, || {
            rig.state.tray_state().permission.as_ref().is_some_and(|p| {
                matches!(
                    p.system_audio,
                    SystemAudioPermission::Denied | SystemAudioPermission::Unknown
                )
            })
        })
        .await,
        "失权后快照必须重新探测并落在 denied/unknown，不能被 live_signal_seen 翻回 granted"
    );

    let st = rig.state.tray_state();
    assert_eq!(st.listen, ListenState::On, "失权不改写在听意图");
    assert_eq!(
        st.source,
        Some(ListenSourceActual::Microphone),
        "系统腿失权后来源落到房间兜底腿"
    );
    assert!(rig.caps.capture.is_active(), "both 例外：系统腿不得被停");
    assert!(rig.caps.room_mic.is_active(), "房间兜底腿不得被停");

    rig.play_room(&tone_stream(1, 1000, 500)).await;
    assert!(
        wait_until(5, || {
            rig.state
                .tray_state()
                .stream
                .is_some_and(|s| s.frames_1s > 0 && s.nonzero_rms_1s > 0.0)
        })
        .await,
        "失权后房间兜底腿的帧必须继续进入快照"
    );
    rig.state.session_end();
}

/// AUD-3：系统腿报 `PermissionLost` 不得切断麦克风兜底：意图不变、来源仍是房间麦、
/// 兜底腿继续采，快照继续给出在收事实。
#[tokio::test]
async fn aud3_permission_lost_does_not_cut_the_microphone_fallback() {
    let rig = rig_with(Some(both_patch()));
    rig.caps
        .system_audio_perm
        .set_preflight(TccPreflight::Denied);
    rig.state.session_start().expect("session_start");
    assert!(rig.wait_room_ready().await, "both 的房间影子腿应就绪");

    rig.play_room(&tone_stream(1, 1000, 500)).await;
    assert!(
        wait_until(5, || {
            rig.state.tray_state().source == Some(ListenSourceActual::Microphone)
        })
        .await,
        "系统腿没授权时来源先落到房间麦"
    );

    rig.caps.capture.emit(CaptureEvent::PermissionLost);
    assert!(rig.caps.room_mic.is_active(), "失权事件后兜底腿不得被停");

    let st = wait_tray(&rig).await;
    assert_eq!(st.listen, ListenState::On, "失权事件不改写在听意图");
    assert_eq!(
        st.source,
        Some(ListenSourceActual::Microphone),
        "系统腿失权后仍收房间麦"
    );
    assert!(rig.caps.room_mic.is_active(), "兜底腿不得被停");

    rig.play_room(&tone_stream(2, 1000, 300)).await;
    assert!(
        wait_until(5, || {
            rig.state
                .tray_state()
                .stream
                .is_some_and(|s| s.frames_1s > 0)
        })
        .await,
        "失权后兜底腿的新帧必须继续进入快照"
    );
    rig.state.session_end();
}

/// 没在听时快照清空（前端据此回落旧行为，权限横幅也随之撤下）。
#[tokio::test]
async fn status_clears_when_listening_stops() {
    let rig = rig_with(None);
    rig.caps
        .system_audio_perm
        .set_preflight(TccPreflight::NotDetermined);
    rig.start_session().await;
    let _ = wait_tray(&rig).await;

    rig.state.session_end();
    assert!(
        wait_until(5, || {
            let st = rig.state.tray_state();
            st.permission.is_none() && st.source.is_none() && st.stream.is_none()
        })
        .await,
        "停止旁听后 tray_state 不再携带听状态快照"
    );
    assert!(
        rig.sink
            .statuses
            .lock()
            .map(|g| g.iter().any(Option::is_none))
            .unwrap_or(false),
        "actor 必须显式上报 None 清空"
    );
}

/// #163 major 1（授权方向）：`both` 启动时系统音频被拒 → 运行中授权——平台事件必须把听 actor 叫醒，
/// 在后台重读证据后快照回 `granted` / `source = system_audio`；两条采集腿都不重建（不重开 tap、不停房间腿）。
#[tokio::test]
async fn both_permission_granted_while_running_refreshes_evidence() {
    let rig = rig_with(Some(both_patch()));
    rig.caps
        .system_audio_perm
        .set_preflight(TccPreflight::Denied);
    rig.state.session_start().expect("session_start");
    assert!(rig.wait_room_ready().await, "both 的房间影子腿应就绪");

    let st = wait_tray(&rig).await;
    assert_eq!(
        st.permission.as_ref().expect("permission").system_audio,
        SystemAudioPermission::Denied
    );
    assert_eq!(st.source, Some(ListenSourceActual::Microphone));
    let taps = rig.caps.system_audio_perm.tap_calls();
    let room_starts = rig.caps.room_mic.start_count();
    let sys_starts = rig.caps.capture.start_count();

    // 用户去系统设置里授权：平台发权限事件，听 actor 不凭事件改结论，后台重读证据。
    rig.caps
        .system_audio_perm
        .set_preflight(TccPreflight::Granted);
    crate::composition::pipeline::PipelineHandle::system_audio_perm_changed(&*rig.pipeline, true);

    assert!(
        wait_until(5, || {
            let st = rig.state.tray_state();
            st.permission
                .as_ref()
                .is_some_and(|p| p.system_audio == SystemAudioPermission::Granted)
                && st.source == Some(ListenSourceActual::SystemAudio)
        })
        .await,
        "授权后快照应回到 granted / 系统腿，实际 {:?}",
        rig.state.tray_state()
    );
    assert_eq!(
        rig.caps.system_audio_perm.tap_calls(),
        taps,
        "授权方向不重建 tap"
    );
    assert_eq!(
        rig.caps.room_mic.start_count(),
        room_starts,
        "授权方向不停/不重建房间腿"
    );
    assert_eq!(
        rig.caps.capture.start_count(),
        sys_starts,
        "授权方向不重建系统腿"
    );
    rig.state.session_end();
}

/// #163 门 3 minor：失权瞬间那一帧。`PermissionLost` 处理完立即发布「已失权」口径，
/// 重读还没回来——此刻证据仍是启动时的 `granted`，快照只能报 `unknown`，不得继续报 granted。
/// 用 preflight 延迟把重读按住，断言这一帧是确定的（不靠轮询碰运气）。
#[tokio::test]
async fn both_permission_lost_publishes_unknown_before_the_reread_lands() {
    let rig = rig_with(Some(both_patch()));
    rig.caps
        .system_audio_perm
        .set_preflight(TccPreflight::Granted);
    rig.state.session_start().expect("session_start");
    assert!(rig.wait_room_ready().await, "both 的房间影子腿应就绪");
    assert_eq!(
        wait_tray(&rig)
            .await
            .permission
            .expect("permission")
            .system_audio,
        SystemAudioPermission::Granted
    );

    // 重读被按住 500ms：这段时间里快照的权限只能来自「已失权」覆盖位。
    rig.caps
        .system_audio_perm
        .set_preflight_delay(Some(std::time::Duration::from_millis(500)));
    rig.caps
        .system_audio_perm
        .set_preflight(TccPreflight::Denied);
    rig.caps.capture.emit(CaptureEvent::PermissionLost);

    assert!(
        wait_until(2, || {
            rig.state
                .tray_state()
                .permission
                .as_ref()
                .is_some_and(|p| p.system_audio != SystemAudioPermission::Granted)
        })
        .await,
        "失权后不得继续报 granted"
    );
    assert_eq!(
        rig.state
            .tray_state()
            .permission
            .expect("permission")
            .system_audio,
        SystemAudioPermission::Unknown,
        "重读回来之前的这一帧必须是 unknown（证据仍是启动时的 granted）"
    );

    // 放行重读：落 denied。
    rig.caps.system_audio_perm.set_preflight_delay(None);
    assert!(
        wait_until(5, || {
            rig.state
                .tray_state()
                .permission
                .as_ref()
                .is_some_and(|p| p.system_audio == SystemAudioPermission::Denied)
        })
        .await,
        "重读回来后应落 denied"
    );
    rig.state.session_end();
}
