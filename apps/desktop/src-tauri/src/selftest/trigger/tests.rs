//! 自动触发调度单测：节流表驱动、全停/运行中闸门（不消耗额度）、去抖、空闲补测、原因映射。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

use super::*;

const T: Timing = Timing {
    startup_delay_ms: 8_000,
    device_debounce_ms: 3_000,
    wake_settle_ms: 3_000,
    meeting_gap_ms: 600_000,
    error_gap_ms: 600_000,
    idle_poll_ms: 1_000,
    idle_max_ms: 5_000,
};

// ───────────── 纯节流表 ─────────────

#[test]
fn policy_table_driven() {
    let mut p = Policy::default();
    let m = |s: &str| Source::Meeting(s.into());
    let e = |s: &str| Source::Error(s.into());
    // 会议软件：同软件 10 分钟 ≤ 1 次；不同软件互不影响；窗口过后可再触发
    assert_eq!(p.admit(&m("zoom"), 0, false, &T), Admit::Now);
    assert_eq!(
        p.admit(&m("zoom"), 599_999, false, &T),
        Admit::Skip(Skip::Throttled)
    );
    assert_eq!(p.admit(&m("teams"), 1_000, false, &T), Admit::Now);
    assert_eq!(p.admit(&m("zoom"), 600_000, false, &T), Admit::Now);
    // "没声音没字幕"类错误：同因 10 分钟 ≤ 1 次
    assert_eq!(p.admit(&e("device_lost"), 0, false, &T), Admit::Now);
    assert_eq!(
        p.admit(&e("device_lost"), 10, false, &T),
        Admit::Skip(Skip::Throttled)
    );
    assert_eq!(p.admit(&e("perm_mic"), 10, false, &T), Admit::Now);
    assert_eq!(p.admit(&e("device_lost"), 600_000, false, &T), Admit::Now);
    // 从全停恢复：每次都测
    assert_eq!(p.admit(&Source::Resume, 5, false, &T), Admit::Now);
    assert_eq!(p.admit(&Source::Resume, 6, false, &T), Admit::Now);
}

#[test]
fn device_changes_debounce_three_seconds_and_wake_settles() {
    let mut p = Policy::default();
    let a = p.admit(&Source::Device, 0, false, &T);
    let b = p.admit(&Source::Device, 1_000, false, &T);
    let (Admit::After { ms: 3_000, gen: g1 }, Admit::After { ms: 3_000, gen: g2 }) = (a, b) else {
        panic!("{a:?} {b:?}");
    };
    assert!(!p.due(&Source::Device, g1), "更晚的设备变化取代前一次");
    assert!(p.due(&Source::Device, g2));
    // 唤醒与设备变化各自去抖，互不取代
    let Admit::After { ms: 3_000, gen: w } = p.admit(&Source::Wake, 0, false, &T) else {
        panic!()
    };
    let _ = p.admit(&Source::Device, 5_000, false, &T);
    assert!(p.due(&Source::Wake, w));
}

#[test]
fn startup_once_per_process_and_only_when_needed() {
    let mut p = Policy::default();
    assert_eq!(
        p.admit(&Source::Startup, 0, false, &T),
        Admit::Skip(Skip::NotNeeded),
        "引导没完成/上次已通过：不测"
    );
    assert_eq!(
        p.admit(&Source::Startup, 1, true, &T),
        Admit::Skip(Skip::Throttled),
        "本进程只判一次"
    );
    let mut q = Policy::default();
    assert_eq!(
        q.admit(&Source::Startup, 0, true, &T),
        Admit::After { ms: 8_000, gen: 0 }
    );
}

#[test]
fn startup_wanted_reads_guided_not_done() {
    // 引导已完成、但四项地基退化（done=false）：启动自测必须仍触发，把退化测出来（票 22）。
    assert!(startup_wanted(true, false, None));
    assert!(startup_wanted(true, false, Some("fail")));
    assert!(startup_wanted(true, false, Some("step")));
    // 引导未完成：向导末步自己会测，不补一次启动自测。
    assert!(!startup_wanted(false, true, None));
    assert!(!startup_wanted(false, false, Some("fail")));
    // 上次已通过：不重复测。
    assert!(!startup_wanted(true, true, Some("ok")));
}

#[test]
fn trigger_names_are_the_contract_enum() {
    use crate::selftest::service::TRIGGERS;
    for s in [
        Source::Startup,
        Source::Device,
        Source::Meeting("zoom".into()),
        Source::Resume,
        Source::Wake,
        Source::Error("x".into()),
    ] {
        assert!(TRIGGERS.contains(&s.trigger()), "{s:?}");
    }
}

#[test]
fn error_and_health_causes_only_cover_no_sound_no_caption_classes() {
    // 没声音没字幕类 → 有原因键；翻译慢/限流/热键等 → 不触发
    for c in [
        "E_NO_INPUT_DEVICE",
        "E_DEVICE_LOST",
        "E_PERM_MIC",
        "E_PERM_REVOKED",
        "E_PERM_SYSAUDIO",
        "E_DRIVER_ABSENT",
        "E_DRIVER_NOT_LOADED",
        "E_ASR_FAIL",
        "E_MODEL_MISSING",
    ] {
        assert!(error_cause(c).is_some(), "{c}");
    }
    for c in [
        "E_TR_TIMEOUT",
        "E_TR_RATE",
        "E_HOTKEY_CONFLICT",
        "E_ASR_EMPTY",
        "E_TTS_FAIL",
        "E_INTERNAL",
    ] {
        assert!(error_cause(c).is_none(), "{c}");
    }
    use crate::quick::ListenHealth as H;
    assert!(health_cause(H::PermLost).is_some());
    assert!(health_cause(H::SilentFrames).is_some());
    assert!(health_cause(H::TooQuiet).is_some());
    assert!(health_cause(H::AsrDown).is_some());
    assert!(health_cause(H::CaptureFailed).is_some());
    assert!(health_cause(H::Ok).is_none());
    assert!(
        health_cause(H::Idle).is_none(),
        "没有系统输出（等待对方说话）不是故障"
    );
    assert!(
        health_cause(H::SharingHidden).is_none(),
        "共享屏幕时字幕窗被藏不是故障"
    );
}

// ───────────── 带闸门的调度 ─────────────

#[derive(Default)]
struct Host {
    stopped: AtomicBool,
    running: AtomicBool,
    busy: AtomicBool,
    wanted: AtomicBool,
    now: AtomicU64,
    started: Mutex<Vec<String>>,
}

impl TriggerHost for Host {
    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }
    fn running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }
    fn busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }
    fn startup_wanted(&self) -> bool {
        self.wanted.load(Ordering::SeqCst)
    }
    fn start(&self, trigger: &str) -> bool {
        self.started.lock().unwrap().push(trigger.to_string());
        true
    }
    fn now_ms(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }
}

fn auto() -> (Arc<AutoTrigger>, Arc<Host>) {
    let h = Arc::new(Host::default());
    (
        AutoTrigger::new(
            Arc::clone(&h) as Arc<dyn TriggerHost>,
            T,
            tokio::runtime::Handle::current(),
        ),
        h,
    )
}

fn started(h: &Host) -> Vec<String> {
    h.started.lock().unwrap().clone()
}

#[tokio::test]
async fn stopped_never_triggers_and_does_not_burn_throttle_quota() {
    let (a, h) = auto();
    h.stopped.store(true, Ordering::SeqCst);
    for s in [
        Source::Resume,
        Source::Meeting("zoom".into()),
        Source::Error("device_lost".into()),
        Source::Device,
        Source::Wake,
        Source::Startup,
    ] {
        assert_eq!(a.notify(s), Outcome::Skipped(Skip::Stopped));
    }
    assert!(started(&h).is_empty(), "全停时不触发（一键全停=真停）");
    // 恢复后同一软件/同一原因马上还能触发：全停期间没消耗节流额度
    h.stopped.store(false, Ordering::SeqCst);
    assert_eq!(
        a.notify(Source::Meeting("zoom".into())),
        Outcome::Fired("meeting")
    );
    assert_eq!(
        a.notify(Source::Error("device_lost".into())),
        Outcome::Fired("error")
    );
}

#[tokio::test]
async fn running_run_is_never_joined_or_doubled() {
    let (a, h) = auto();
    h.running.store(true, Ordering::SeqCst);
    assert_eq!(a.notify(Source::Resume), Outcome::Skipped(Skip::Running));
    assert!(started(&h).is_empty(), "运行中不并发");
    h.running.store(false, Ordering::SeqCst);
    assert_eq!(a.notify(Source::Resume), Outcome::Fired("resume"));
    assert_eq!(started(&h), vec!["resume"]);
}

#[tokio::test(start_paused = true)]
async fn device_burst_runs_once_after_three_seconds_of_quiet() {
    let (a, h) = auto();
    assert_eq!(a.notify(Source::Device), Outcome::Scheduled);
    tokio::time::sleep(Duration::from_millis(2_000)).await;
    assert_eq!(a.notify(Source::Device), Outcome::Scheduled);
    tokio::time::sleep(Duration::from_millis(2_000)).await;
    assert!(started(&h).is_empty(), "最后一次变化后还没满 3 秒");
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    assert_eq!(started(&h), vec!["device"], "连续变化只测一次");
}

#[tokio::test(start_paused = true)]
async fn scheduled_run_rechecks_the_gate_when_it_fires() {
    let (a, h) = auto();
    assert_eq!(a.notify(Source::Wake), Outcome::Scheduled);
    h.stopped.store(true, Ordering::SeqCst); // 等待期间用户全停了
    tokio::time::sleep(Duration::from_millis(4_000)).await;
    assert!(started(&h).is_empty(), "到点发现全停：放弃");
}

#[tokio::test(start_paused = true)]
async fn startup_runs_once_after_delay_only_when_wanted() {
    let (a, h) = auto();
    assert_eq!(
        a.notify(Source::Startup),
        Outcome::Skipped(Skip::NotNeeded),
        "上次通过/引导没完成：不测"
    );
    let (b, h2) = auto();
    h2.wanted.store(true, Ordering::SeqCst);
    assert_eq!(b.notify(Source::Startup), Outcome::Scheduled);
    tokio::time::sleep(Duration::from_millis(7_000)).await;
    assert!(started(&h2).is_empty(), "等 8 秒让服务就绪");
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    assert_eq!(started(&h2), vec!["startup"]);
    assert!(started(&h).is_empty());
}

fn done(partial: Option<bool>) -> SelftestDoneData {
    SelftestDoneData {
        run_id: "r".into(),
        verdict: "ok".into(),
        fixes: vec![],
        issues: vec![],
        unverified: vec![],
        at: 1,
        partial,
        items: vec![],
    }
}

#[tokio::test(start_paused = true)]
async fn partial_result_is_retested_once_when_idle() {
    let (a, h) = auto();
    assert_eq!(
        a.notify(Source::Meeting("zoom".into())),
        Outcome::Fired("meeting")
    );
    h.busy.store(true, Ordering::SeqCst);
    a.on_done(&done(Some(true)));
    tokio::time::sleep(Duration::from_millis(3_000)).await;
    assert_eq!(started(&h).len(), 1, "还在活动中：不补测");
    h.busy.store(false, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(2_000)).await;
    assert_eq!(
        started(&h),
        vec!["meeting", "meeting"],
        "空闲后补测一次，沿用原 trigger"
    );
    // 补测结果若仍 partial，不再补（最多一次）；非 partial 清零后才有新的额度
    a.on_done(&done(Some(true)));
    tokio::time::sleep(Duration::from_millis(6_000)).await;
    assert_eq!(started(&h).len(), 2);
    a.on_done(&done(None));
    a.on_done(&done(Some(true)));
    tokio::time::sleep(Duration::from_millis(2_000)).await;
    assert_eq!(started(&h).len(), 3);
}

#[tokio::test(start_paused = true)]
async fn retest_is_abandoned_when_stopped() {
    let (a, h) = auto();
    let _ = a.notify(Source::Resume);
    a.on_done(&done(Some(true)));
    h.stopped.store(true, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(6_000)).await;
    assert_eq!(started(&h).len(), 1, "全停：不补测");
}

#[tokio::test]
async fn disabled_trigger_never_starts_anything() {
    let (a, h) = auto();
    a.set_enabled(false);
    assert_eq!(a.notify(Source::Resume), Outcome::Skipped(Skip::Disabled));
    a.post(Source::Resume);
    tokio::task::yield_now().await;
    assert!(started(&h).is_empty());
    a.set_enabled(true);
    assert_eq!(a.notify(Source::Resume), Outcome::Fired("resume"));
}
