//! `ListenHealthTracker` 纯逻辑单测（显式时间，无真实等待）。
//! 测试名统一以 `listen_health_` 开头，便于 `cargo test -p ptt-app listen_health` 过滤。

use super::*;

const LOUD: f32 = 0.1; // −20 dBFS
const QUIET: f32 = 0.0031; // ≈ −50.17 dBFS（低于阈值）
const JUST_OK: f32 = 0.0032; // ≈ −49.9 dBFS（不低于阈值）

fn tracker() -> ListenHealthTracker {
    ListenHealthTracker::new(HealthThresholds::default())
}

/// 开会话 + 采集起跑于 t=0。
fn running() -> ListenHealthTracker {
    let mut t = tracker();
    assert_eq!(t.session_started(0), None);
    assert_eq!(t.capture_started(0), None);
    t
}

fn kind(c: Option<HealthChange>) -> Option<ListenHealth> {
    c.map(|c| c.kind)
}

#[test]
fn listen_health_constants_match_spec_initial_values() {
    assert_eq!(IDLE_AFTER_MS, 3_000);
    assert_eq!(SILENT_FRAMES_AFTER_MS, 60_000);
    assert_eq!(TOO_QUIET_AFTER_MS, 10_000);
    assert!((TOO_QUIET_DBFS - (-50.0)).abs() < f32::EPSILON);
    assert_eq!(ASR_DOWN_AFTER_FAILS, 3);
}

#[test]
fn listen_health_peak_dbfs_values() {
    assert!(peak_dbfs(1.0).abs() < 1e-4);
    assert!((peak_dbfs(0.1) - (-20.0)).abs() < 1e-3);
    assert_eq!(peak_dbfs(0.0), f32::NEG_INFINITY);
    assert!(peak_dbfs(QUIET) < TOO_QUIET_DBFS);
    assert!(peak_dbfs(JUST_OK) >= TOO_QUIET_DBFS);
}

#[test]
fn listen_health_nothing_reported_when_idle() {
    let mut t = tracker();
    // 没开会话/没采集：时间再长也不报。
    assert_eq!(t.tick(1_000_000), None);
    assert_eq!(t.on_frame(5, LOUD), None);
    assert_eq!(t.on_asr(5, false), None);
    assert_eq!(t.current(), ListenHealth::Ok);
}

#[test]
fn listen_health_idle_boundary_includes_exactly_3s() {
    let mut t = running();
    // T-09：与 `silent_frames`/`too_quiet` 统一 `>=`，恰好 3 秒即算。
    let c = t.tick(3_000).expect("恰好 3 秒即报");
    assert_eq!(c.kind, ListenHealth::Idle);
    assert_eq!(c.since_ms, 3_000);
    // 仍无帧：不重复发。
    assert_eq!(t.tick(9_000), None);
}

/// T-09 边界：静音帧阈值（≥60s）与空闲阈值（≥3s）同时满足时，按优先级只报 `silent_frames`，
/// 同一 tick 不会被 `idle` 覆盖；恰好等于阈值的 tick 也必须命中。
#[test]
fn listen_health_silent_frames_wins_over_idle_at_the_same_tick() {
    let mut t = running();
    assert_eq!(t.on_frame(0, 0.0), None, "全零帧先记下");
    let c = t.tick(SILENT_FRAMES_AFTER_MS).expect("恰好 60 秒");
    assert_eq!(c.kind, ListenHealth::SilentFrames);
    assert_eq!(c.since_ms as u64, SILENT_FRAMES_AFTER_MS);
    assert_eq!(t.current(), ListenHealth::SilentFrames);
}

#[test]
fn listen_health_idle_counts_from_last_frame_and_recovers_on_frame() {
    let mut t = running();
    assert_eq!(t.on_frame(100, LOUD), None);
    assert_eq!(t.tick(3_099), None);
    assert_eq!(
        kind(t.tick(3_100)),
        Some(ListenHealth::Idle),
        "恰好 3 秒即算"
    );
    let c = t.on_frame(4_000, LOUD).expect("来帧即恢复");
    assert_eq!(
        c,
        HealthChange {
            kind: ListenHealth::Ok,
            since_ms: 0
        }
    );
    assert_eq!(t.tick(5_000), None);
}

#[test]
fn listen_health_peer_silent_but_normal_volume_frames_never_alarm() {
    // “对方没说话”：帧一直正常到达，音量正常（底噪/音乐 > −50 dBFS），只是 VAD 无语音。
    let mut t = running();
    let mut now = 0;
    while now <= 120_000 {
        now += 100;
        assert_eq!(t.on_frame(now, 0.01), None, "t={now}");
        assert_eq!(t.tick(now), None, "t={now}");
    }
    assert_eq!(t.current(), ListenHealth::Ok);
}

#[test]
fn listen_health_too_quiet_boundary_is_10s_inclusive() {
    let mut t = running();
    assert_eq!(t.on_frame(0, LOUD), None, "先听到过正常音量");
    let mut now = 0;
    // 每 100ms 一帧、都太小。
    let mut fired = None;
    while now <= 10_100 {
        now += 100;
        if let Some(c) = t.on_frame(now, QUIET) {
            fired = Some((now, c));
            break;
        }
    }
    // 起点为第一帧 t=100；≥10s 即 t=10_100 触发（t=10_000 时才 9_900）。
    let (at, c) = fired.expect("应触发 too_quiet");
    assert_eq!(at, 10_100);
    assert_eq!(c.kind, ListenHealth::TooQuiet);
    assert_eq!(c.since_ms, 10_000);
}

#[test]
fn listen_health_too_quiet_just_below_boundary_does_not_fire() {
    let mut t = running();
    assert_eq!(t.on_frame(0, LOUD), None);
    for now in (100..10_100).step_by(100) {
        assert_eq!(t.on_frame(now, QUIET), None, "t={now}");
    }
    assert_eq!(t.tick(10_099), None);
    assert_eq!(kind(t.tick(10_100)), Some(ListenHealth::TooQuiet));
}

#[test]
fn listen_health_peak_at_threshold_is_not_quiet() {
    let mut t = running();
    for now in (0..=20_000).step_by(100) {
        assert_eq!(t.on_frame(now, JUST_OK), None, "t={now}");
    }
}

#[test]
fn listen_health_a_single_normal_frame_resets_quiet_streak() {
    let mut t = running();
    assert_eq!(t.on_frame(0, LOUD), None);
    for now in (100..9_000).step_by(100) {
        assert_eq!(t.on_frame(now, QUIET), None);
    }
    assert_eq!(t.on_frame(9_000, 0.01), None, "来一帧正常音量，计时重来");
    for now in (9_100..19_000).step_by(100) {
        assert_eq!(t.on_frame(now, QUIET), None, "t={now}");
    }
    assert_eq!(
        kind(t.on_frame(19_100, QUIET)),
        Some(ListenHealth::TooQuiet)
    );
    // 恢复：正常音量帧 → ok。
    assert_eq!(kind(t.on_frame(19_200, LOUD)), Some(ListenHealth::Ok));
}

#[test]
fn listen_health_silent_frames_after_60s_all_zero_and_never_too_quiet() {
    // 从没出现过正常音量：全 0 帧不报 too_quiet（对方沉默/输出一开始就静音）；
    // 但连续全零 ≥60s 视为“有帧但一直全零”（输出被静音/授权未生效），报 silent_frames。
    let mut t = running();
    for now in (0..60_000).step_by(100) {
        assert_eq!(t.on_frame(now, 0.0), None, "t={now}");
    }
    assert_eq!(t.current(), ListenHealth::Ok, "60 秒内不报");
    let c = t.on_frame(60_000, 0.0).expect("连续全零 60 秒报");
    assert_eq!(c.kind, ListenHealth::SilentFrames);
    assert_eq!(c.since_ms, 60_000);
    // 来一帧有声即恢复。
    assert_eq!(kind(t.on_frame(60_100, LOUD)), Some(ListenHealth::Ok));
}

#[test]
fn listen_health_perm_lost_outranks_silent_frames_and_clears_on_restart() {
    let mut t = running();
    // 连续全零 60 秒 → silent_frames
    for now in (0..60_000).step_by(100) {
        assert_eq!(t.on_frame(now, 0.0), None, "t={now}");
    }
    assert_eq!(
        kind(t.on_frame(60_000, 0.0)),
        Some(ListenHealth::SilentFrames)
    );
    // 采集层报“疑似权限失效” → 压过 silent_frames
    let c = t.on_perm_lost(61_000).expect("报 perm_lost");
    assert_eq!(c.kind, ListenHealth::PermLost);
    assert_eq!(c.since_ms, 0);
    assert_eq!(t.tick(62_000), None, "保持不重复发");
    // 用户“重新检测/恢复授权”：重启采集后重新给宽限
    assert_eq!(kind(t.capture_started(63_000)), Some(ListenHealth::Ok));
    assert_eq!(kind(t.tick(66_001)), Some(ListenHealth::Idle));
}

#[test]
fn listen_health_capture_failed_clears_on_recovered_without_restart() {
    let mut t = running();
    t.on_frame(10, LOUD);
    let c = t.on_capture_failed(1_000).expect("报 capture_failed");
    assert_eq!(c.kind, ListenHealth::CaptureFailed);
    assert_eq!(c.since_ms, 0);
    // 降级期间（平台慢轮询自动重试、采集没停）：时间推进/来帧都不改变分类
    assert_eq!(t.tick(60_000), None);
    assert_eq!(t.current(), ListenHealth::CaptureFailed);
    // 慢轮询重新打开成功 → `Recovered` 自动清除，无需用户“重新检测”；并给 idle 新宽限
    assert_eq!(
        kind(t.on_capture_recovered(61_000)),
        Some(ListenHealth::Ok),
        "恢复事件应自动清除 capture_failed"
    );
    assert_eq!(t.tick(62_000), None, "刚恢复不立刻误报 idle");
    assert_eq!(
        kind(t.tick(61_000 + IDLE_AFTER_MS + 1)),
        Some(ListenHealth::Idle),
        "恢复后无帧仍按正常空闲判定"
    );
    // 再次降级仍能报上来；用户自己暂停也复位
    let c = t
        .on_capture_failed(71_000)
        .expect("再次失败报 capture_failed");
    assert_eq!(c.kind, ListenHealth::CaptureFailed);
    assert_eq!(kind(t.capture_stopped(72_000)), Some(ListenHealth::Ok));
}

#[test]
fn listen_health_quiet_but_nonzero_without_prior_signal_does_not_report() {
    // 一开始就很小声（−50 dBFS 以下但非 0），从没出现过正常音量：不报。
    let mut t = running();
    for now in (0..=30_000).step_by(100) {
        assert_eq!(t.on_frame(now, QUIET), None, "t={now}");
    }
}

#[test]
fn listen_health_peer_goes_silent_all_zero_frames_for_10s_does_not_alarm() {
    // 真实场景：对方先说话（正常音量），然后沉默 ≥10 秒，tap 送来全 0 帧：不是“声音太小”。
    let mut t = running();
    assert_eq!(t.on_frame(0, LOUD), None);
    for now in (100..=30_000).step_by(100) {
        assert_eq!(t.on_frame(now, 0.0), None, "t={now}");
        assert_eq!(t.tick(now), None, "t={now}");
    }
    assert_eq!(t.current(), ListenHealth::Ok);
}

#[test]
fn listen_health_signal_memory_resets_with_new_capture() {
    // 暂停/恢复后要重新听到正常音量，才可能再报 too_quiet。
    let mut t = running();
    assert_eq!(t.on_frame(0, LOUD), None);
    assert_eq!(t.capture_stopped(50), None);
    assert_eq!(t.capture_started(100), None);
    for now in (100..=20_000).step_by(100) {
        assert_eq!(t.on_frame(now, QUIET), None, "t={now}");
    }
}

#[test]
fn listen_health_asr_down_after_three_consecutive_failures() {
    let mut t = running();
    t.on_frame(10, LOUD);
    assert_eq!(t.on_asr(100, false), None);
    assert_eq!(t.on_asr(200, false), None);
    let c = t.on_asr(300, false).expect("第 3 次连续失败");
    assert_eq!(
        c,
        HealthChange {
            kind: ListenHealth::AsrDown,
            since_ms: 200
        }
    );
    assert_eq!(t.on_asr(400, false), None, "不重复发");
    assert_eq!(kind(t.on_asr(500, true)), Some(ListenHealth::Ok));
}

#[test]
fn listen_health_asr_success_between_failures_resets_count() {
    let mut t = running();
    t.on_frame(10, LOUD);
    assert_eq!(t.on_asr(100, false), None);
    assert_eq!(t.on_asr(200, false), None);
    assert_eq!(t.on_asr(300, true), None);
    assert_eq!(t.on_asr(400, false), None);
    assert_eq!(t.on_asr(500, false), None);
    assert_eq!(kind(t.on_asr(600, false)), Some(ListenHealth::AsrDown));
}

#[test]
fn listen_health_priority_asr_over_idle_over_too_quiet_over_sharing() {
    let mut t = running();
    assert_eq!(
        kind(t.set_sharing_hidden(0, true)),
        Some(ListenHealth::SharingHidden)
    );
    // 太小压过共享隐藏（先听到过正常音量）
    t.on_frame(0, LOUD);
    t.on_frame(100, QUIET);
    assert_eq!(
        kind(t.on_frame(10_100, QUIET)),
        Some(ListenHealth::TooQuiet)
    );
    // 帧断了 → idle 压过 too_quiet
    assert_eq!(kind(t.tick(10_100 + 3_001)), Some(ListenHealth::Idle));
    // asr 连败压过 idle
    t.on_asr(14_000, false);
    t.on_asr(14_001, false);
    assert_eq!(kind(t.on_asr(14_002, false)), Some(ListenHealth::AsrDown));
    // 逐级回落
    assert_eq!(kind(t.on_asr(14_003, true)), Some(ListenHealth::Idle));
    assert_eq!(
        kind(t.on_frame(14_100, LOUD)),
        Some(ListenHealth::SharingHidden)
    );
    assert_eq!(
        kind(t.set_sharing_hidden(14_200, false)),
        Some(ListenHealth::Ok)
    );
}

#[test]
fn listen_health_pause_resets_and_resume_gets_fresh_grace() {
    let mut t = running();
    assert_eq!(kind(t.tick(3_001)), Some(ListenHealth::Idle));
    // 暂停（采集停）→ 复位，立刻发 ok。
    assert_eq!(kind(t.capture_stopped(5_000)), Some(ListenHealth::Ok));
    // 暂停期间不论多久都不报。
    assert_eq!(t.tick(500_000), None);
    assert_eq!(t.on_frame(500_001, QUIET), None, "未采集时的帧忽略");
    // 恢复：从 500_100 起重新给 3 秒宽限。
    assert_eq!(t.capture_started(500_100), None);
    assert_eq!(t.tick(503_099), None);
    assert_eq!(
        kind(t.tick(503_100)),
        Some(ListenHealth::Idle),
        "恰好 3 秒即算"
    );
}

#[test]
fn listen_health_pause_clears_asr_failures_and_quiet_streak() {
    let mut t = running();
    t.on_frame(0, LOUD);
    t.on_frame(1, QUIET);
    t.on_asr(1, false);
    t.on_asr(2, false);
    assert_eq!(t.capture_stopped(3), None);
    assert_eq!(t.capture_started(4), None);
    // 失败计数已清：再 1 次不够。
    assert_eq!(t.on_asr(5, false), None);
    // 太小计时已清：恢复后先听到正常音量，再从新帧重新数。
    assert_eq!(t.on_frame(5, LOUD), None);
    assert_eq!(t.on_frame(6, QUIET), None);
    for now in (1_006..10_006).step_by(1_000) {
        assert_eq!(t.on_frame(now, QUIET), None, "t={now}");
    }
    assert_eq!(
        kind(t.on_frame(10_006, QUIET)),
        Some(ListenHealth::TooQuiet)
    );
}

#[test]
fn listen_health_session_end_resets_everything() {
    let mut t = running();
    t.set_sharing_hidden(1, true);
    t.tick(3_001);
    assert_eq!(t.current(), ListenHealth::Idle);
    assert_eq!(kind(t.session_ended(4_000)), Some(ListenHealth::Ok));
    assert_eq!(t.tick(900_000), None);
    // 下个会话：共享仍隐藏 → 开会话即报 sharing_hidden；采集健康从零开始。
    assert_eq!(
        kind(t.session_started(900_100)),
        Some(ListenHealth::SharingHidden)
    );
    assert_eq!(t.capture_started(900_200), None);
}

#[test]
fn listen_health_sharing_hidden_only_while_session_lives() {
    let mut t = tracker();
    // 没有会话：不报。
    assert_eq!(t.set_sharing_hidden(10, true), None);
    let c = t.session_started(1_010).expect("会话开始后才报");
    assert_eq!(
        c,
        HealthChange {
            kind: ListenHealth::SharingHidden,
            since_ms: 1_000
        }
    );
    assert_eq!(
        kind(t.set_sharing_hidden(2_000, false)),
        Some(ListenHealth::Ok)
    );
    // 重复设置不重复发。
    assert_eq!(t.set_sharing_hidden(2_001, false), None);
    assert_eq!(
        kind(t.set_sharing_hidden(3_000, true)),
        Some(ListenHealth::SharingHidden)
    );
    assert_eq!(t.set_sharing_hidden(3_001, true), None);
}

#[test]
fn listen_health_sharing_hidden_is_not_cleared_by_pause() {
    let mut t = running();
    assert_eq!(
        kind(t.set_sharing_hidden(10, true)),
        Some(ListenHealth::SharingHidden)
    );
    assert_eq!(
        t.capture_stopped(20),
        None,
        "暂停不影响“字幕被隐藏”这一事实"
    );
    assert_eq!(t.current(), ListenHealth::SharingHidden);
}

#[test]
fn listen_health_only_emits_on_change() {
    let mut t = running();
    let mut emitted = 0;
    for now in (0..=2_900).step_by(100) {
        emitted += usize::from(t.on_frame(now, LOUD).is_some());
        emitted += usize::from(t.tick(now).is_some());
    }
    assert_eq!(emitted, 0);
}

#[test]
fn listen_health_playback_pause_outranks_idle_and_clears_on_resume() {
    let mut t = running();
    // 播报开始 → 暂停事实；持续再久也不是 idle。
    assert_eq!(
        kind(t.pause_for_playback(100)),
        Some(ListenHealth::PlaybackPaused)
    );
    assert_eq!(t.tick(10_000), None, "已在 playback_paused，不重复发");
    assert_eq!(t.current(), ListenHealth::PlaybackPaused);
    // 播完 + 冷却恢复 → 回 ok，并重新给 idle 宽限（不立刻补报空闲）。
    assert_eq!(kind(t.resume_after_playback(5_000)), Some(ListenHealth::Ok));
    assert_eq!(t.tick(7_999), None, "恢复后 3 秒内不报 idle");
    assert_eq!(kind(t.tick(8_000)), Some(ListenHealth::Idle));
}

#[test]
fn listen_health_playback_pause_not_reported_while_capture_stopped() {
    let mut t = tracker();
    assert_eq!(t.pause_for_playback(10), None, "采集没在跑时不报暂停事实");
    assert_eq!(t.current(), ListenHealth::Ok);
}
