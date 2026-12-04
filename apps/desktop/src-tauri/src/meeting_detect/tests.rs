use super::*;
use ptt_platform::meeting::StaticMeetingProbe;
use std::sync::atomic::Ordering;

fn zoom() -> Option<Vec<MeetingApp>> {
    Some(vec![MeetingApp::Zoom])
}

#[test]
fn needs_app_and_mic_in_use_and_not_self() {
    assert_eq!(
        decide(zoom(), Some(true), false),
        Some(vec![MeetingApp::Zoom])
    );
    assert_eq!(
        decide(zoom(), Some(false), false),
        None,
        "软件开着但麦克风没人用：不算开会"
    );
    assert_eq!(
        decide(Some(vec![]), Some(true), false),
        None,
        "没有已知会议软件：不判定（浏览器会议不在 v1）"
    );
    assert_eq!(
        decide(zoom(), None, false),
        None,
        "读不到麦克风状态（如蓝牙）：不判定，漏判而非误判"
    );
    assert_eq!(decide(None, Some(true), false), None);
    assert_eq!(decide(zoom(), Some(true), true), None, "自占用不自触发");
}

#[test]
fn debounced_and_only_once_per_meeting_until_rearmed() {
    let mut d = Detector::default();
    assert_eq!(d.observe(zoom()), None, "第 1 次只记录");
    assert!(d.observe(zoom()).is_some(), "连续 2 次才提示");
    for _ in 0..10 {
        assert_eq!(d.observe(zoom()), None, "同一场会不重复提示");
    }
    // 离开不足 REARM_TICKS 又回来：仍不重复
    d.observe(None);
    d.observe(zoom());
    assert_eq!(d.observe(zoom()), None);
    // 连续离开够久后再进入：重新提示
    for _ in 0..REARM_TICKS {
        d.observe(None);
    }
    assert_eq!(d.observe(zoom()), None);
    assert!(d.observe(zoom()).is_some());
}

#[test]
fn disabled_never_touches_the_probe() {
    let p = StaticMeetingProbe::default();
    p.set(zoom(), Some(true));
    let mut d = Detector::default();
    for _ in 0..10 {
        assert_eq!(tick(&p, &mut d, false, false), None);
    }
    assert_eq!(p.calls.load(Ordering::SeqCst), 0, "开关关闭时不得调用探针");
}

#[test]
fn enabled_notifies_after_two_ticks_and_self_mic_guard_suppresses() {
    // 整个函数体持锁：`SELF_MIC` 是进程级全局，别的用例（自测探测/向导回环）并行持守卫会误抑制前两行 tick。
    let _mic = mic_test_lock();
    let p = StaticMeetingProbe::default();
    p.set(zoom(), Some(true));
    let mut d = Detector::default();
    assert_eq!(tick(&p, &mut d, true, false), None);
    assert!(tick(&p, &mut d, true, false).is_some());

    // 回环自测等持有自占用守卫期间：不判定，也不会累计
    let mut d = Detector::default();
    let g = SelfMicGuard::acquire();
    assert!(self_mic_busy());
    for _ in 0..10 {
        assert_eq!(tick(&p, &mut d, true, false), None);
    }
    drop(g);
    assert!(!self_mic_busy());
    // 会话在跑（own_using）同理
    let mut d = Detector::default();
    for _ in 0..10 {
        assert_eq!(tick(&p, &mut d, true, true), None);
    }
}

// ───────────── G26：会议软件探针（受 meeting_detect.enabled 控制，N-302） ─────────────

#[test]
fn app_edges_report_only_newly_started_apps_and_prime_silently() {
    let mut e = AppEdges::default();
    assert!(
        e.observe(zoom()).is_empty(),
        "第一次读到只记录（启动时已在运行的由 startup 触发覆盖）"
    );
    assert!(e.observe(zoom()).is_empty(), "仍在运行不重复");
    assert!(e.observe(None).is_empty(), "读不到进程列表：不改变状态");
    assert_eq!(
        e.observe(Some(vec![MeetingApp::Zoom, MeetingApp::Teams])),
        vec!["teams"]
    );
    assert!(e.observe(Some(vec![])).is_empty(), "退出不触发");
    assert_eq!(e.observe(zoom()), vec!["zoom"], "退出后再启动 = 新出现");
}

#[test]
fn selftest_probe_disabled_never_reads_process_list() {
    let p = StaticMeetingProbe::default();
    p.set(Some(vec![MeetingApp::Zoom]), None);
    let mut e = AppEdges::default();
    for _ in 0..10 {
        assert!(tick_selftest_probe(&p, &mut e, false).is_empty());
    }
    assert_eq!(
        p.calls.load(Ordering::SeqCst),
        0,
        "meeting_detect.enabled 关闭时不得读取进程列表"
    );
}

#[test]
fn selftest_probe_enabled_reads_only_process_names_and_reports_new_apps() {
    // 探针只读"已知会议软件在运行"：不看麦克风占用（`default_input_in_use` 不计入调用次数）。
    let p = StaticMeetingProbe::default();
    p.set(Some(vec![MeetingApp::Zoom]), None);
    let mut e = AppEdges::default();
    assert!(
        tick_selftest_probe(&p, &mut e, true).is_empty(),
        "首读只记录"
    );
    p.set(Some(vec![MeetingApp::Zoom, MeetingApp::Webex]), None);
    assert_eq!(
        tick_selftest_probe(&p, &mut e, true),
        vec!["webex"],
        "新出现的软件才触发"
    );
    assert_eq!(
        p.calls.load(Ordering::SeqCst),
        2,
        "每次只读一次进程名，不读麦克风占用"
    );
}

#[test]
fn selftest_probe_reenable_primes_silently() {
    // 关闭期间不读进程列表，且清空基线；重新打开后已在运行的软件不算"新出现"。
    let p = StaticMeetingProbe::default();
    p.set(Some(vec![MeetingApp::Zoom]), None);
    let mut e = AppEdges::default();
    assert!(tick_selftest_probe(&p, &mut e, true).is_empty());
    assert!(tick_selftest_probe(&p, &mut e, false).is_empty());
    p.set(Some(vec![MeetingApp::Zoom, MeetingApp::Teams]), None);
    assert!(
        tick_selftest_probe(&p, &mut e, true).is_empty(),
        "重开后首读只记录"
    );
    p.set(
        Some(vec![
            MeetingApp::Zoom,
            MeetingApp::Teams,
            MeetingApp::Feishu,
        ]),
        None,
    );
    assert_eq!(tick_selftest_probe(&p, &mut e, true), vec!["feishu"]);
}
