//! 自测引擎单测：verdict 判定表驱动、写端故障注入、每个 `issues` id 一个夹具、进度事件顺序、服务单例/取消/存盘。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use ptt_platform::BoxFuture;

use super::engine::*;
use super::service::{LastStore, SelfTestService, SelftestEvent};
use super::*;
use crate::speak::vmic::VmicStats;

#[derive(Clone)]
struct Fake {
    perm_mic: PermFact,
    perm_sys: PermFact,
    perm_im: PermFact,
    mic: MicFact,
    driver: DriverFact,
    out: Option<OutputFact>,
    stats: Option<VmicStats>,
    listen: ListenFact,
    models: ModelsFact,
    tr: TranslateFact,
    muted: bool,
    stopped: bool,
    bench: bool,
    recog: RecogFact,
    signal: Option<crate::listen::signal::CaptureSignal>,
    /// 主动探测注入（spec/ipc/18）；`None` = 不探测（旧口径）。
    pmic: Option<probes::MicProbe>,
    pcap: Option<probes::CaptureProbe>,
    pvmic: Option<probes::VmicProbe>,
    /// 主动探测被调用的次数（让路时必须为 0）。
    pcalls: Arc<std::sync::atomic::AtomicUsize>,
    busy: bool,
    setup: Option<SetupFact>,
    /// 两方向方案（N-1298）；默认全本地。
    cloud: CloudSchemes,
}

fn healthy_stats() -> VmicStats {
    VmicStats {
        running: true,
        cb_age_ms: Some(4),
        callbacks: 10,
        underruns: 0,
        dropped: 0,
        is_alive: true,
        rate_hz: 48_000,
        channels: 2,
    }
}

impl Fake {
    fn healthy_with_silent_signal() -> Self {
        let mut f = Self::healthy();
        f.signal = Some(crate::listen::signal::CaptureSignal::SilentFrames);
        f
    }
    fn healthy() -> Self {
        Self {
            perm_mic: PermFact::Granted,
            perm_sys: PermFact::Granted,
            perm_im: PermFact::Granted,
            mic: MicFact::Level(-62.0),
            driver: DriverFact::Present,
            out: Some(OutputFact {
                name: "MacBook Pro Speakers".into(),
                is_blackhole: false,
            }),
            stats: Some(healthy_stats()),
            listen: ListenFact {
                running: true,
                paused_by_user: None,
                capture_alive: Some(true),
            },
            models: ModelsFact::Ready,
            tr: TranslateFact::Ok { ms: 420 },
            muted: false,
            stopped: false,
            bench: true,
            recog: RecogFact::Ok { ms: 300 },
            signal: None,
            pmic: None,
            pcap: None,
            pvmic: None,
            pcalls: Arc::default(),
            busy: false,
            setup: None,
            cloud: CloudSchemes::default(),
        }
    }
}

impl SelfTestEnv for Fake {
    fn capture_signal(&self) -> Option<crate::listen::signal::CaptureSignal> {
        self.signal
    }
    fn perm_mic(&self) -> PermFact {
        self.perm_mic
    }
    fn perm_system_audio(&self) -> PermFact {
        self.perm_sys
    }
    fn perm_input_monitoring(&self) -> PermFact {
        self.perm_im
    }
    fn mic(&self) -> MicFact {
        self.mic
    }
    fn driver(&self) -> DriverFact {
        self.driver
    }
    fn output_device(&self) -> Option<OutputFact> {
        self.out.clone()
    }
    fn vmic_stats(&self) -> Option<VmicStats> {
        self.stats
    }
    fn listen(&self) -> ListenFact {
        self.listen
    }
    fn models(&self) -> ModelsFact {
        self.models
    }
    fn translate(&self) -> BoxFuture<TranslateFact> {
        let t = self.tr;
        Box::pin(async move { t })
    }
    fn cloud_schemes(&self) -> CloudSchemes {
        self.cloud
    }
    fn muted(&self) -> bool {
        self.muted
    }
    fn stopped(&self) -> bool {
        self.stopped
    }
    fn bench_cached(&self) -> bool {
        self.bench
    }
    fn recognition(&self) -> BoxFuture<RecogFact> {
        let r = self.recog;
        Box::pin(async move { r })
    }
    fn probe_mic(&self) -> BoxFuture<Option<probes::MicProbe>> {
        self.pcalls.fetch_add(1, Ordering::SeqCst);
        let r = self.pmic;
        Box::pin(async move { r })
    }
    fn probe_capture(&self) -> BoxFuture<Option<probes::CaptureProbe>> {
        self.pcalls.fetch_add(1, Ordering::SeqCst);
        let r = self.pcap;
        Box::pin(async move { r })
    }
    fn probe_vmic(&self) -> BoxFuture<Option<probes::VmicProbe>> {
        self.pcalls.fetch_add(1, Ordering::SeqCst);
        let r = self.pvmic;
        Box::pin(async move { r })
    }
    fn busy(&self) -> bool {
        self.busy
    }
    fn setup(&self) -> Option<SetupFact> {
        self.setup
    }
}

fn th() -> Thresholds {
    Thresholds {
        window_ms: 10,
        step_ms: 5,
        total_ms: 30_000,
    }
}

async fn run_fake(f: Fake) -> (SelfTestResult, Vec<SelftestProgressData>) {
    let ev = Arc::new(Mutex::new(Vec::new()));
    let ev2 = Arc::clone(&ev);
    let emit = move |p: SelftestProgressData| ev2.lock().unwrap().push(p);
    let cancel = AtomicBool::new(false);
    let r = engine::run(Arc::new(f), th(), "r1", "manual", 1_000, &emit, &cancel)
        .await
        .expect("未取消应有结果");
    let v = ev.lock().unwrap().clone();
    (r, v)
}

fn ids(r: &SelfTestResult) -> Vec<&str> {
    r.done.issues.iter().map(|i| i.id.as_str()).collect()
}

fn state_of(ev: &[SelftestProgressData], stage: &str) -> String {
    ev.iter()
        .rev()
        .find(|e| e.stage == stage)
        .map(|e| e.state.clone())
        .unwrap()
}

#[tokio::test]
async fn healthy_everything_is_ok_with_no_issues() {
    let (r, ev) = run_fake(Fake::healthy()).await;
    assert_eq!(r.done.verdict, "ok");
    assert!(r.done.issues.is_empty() && r.done.unverified.is_empty());
    for s in STAGES {
        assert_eq!(state_of(&ev, s), "ok", "{s}");
    }
    assert_eq!(r.trigger, "manual");
    assert_eq!(r.done.at, 1_000);
}

/// 写端判据：故障注入（欠载/丢弃增量需要观察窗内变化 → 用会变化的 env 单独测）。
struct Ticking {
    base: Fake,
    n: std::sync::atomic::AtomicU64,
    bump: fn(&mut VmicStats, u64),
}

impl SelfTestEnv for Ticking {
    fn perm_mic(&self) -> PermFact {
        self.base.perm_mic()
    }
    fn perm_system_audio(&self) -> PermFact {
        self.base.perm_system_audio()
    }
    fn perm_input_monitoring(&self) -> PermFact {
        self.base.perm_input_monitoring()
    }
    fn mic(&self) -> MicFact {
        self.base.mic()
    }
    fn driver(&self) -> DriverFact {
        self.base.driver()
    }
    fn output_device(&self) -> Option<OutputFact> {
        self.base.output_device()
    }
    fn vmic_stats(&self) -> Option<VmicStats> {
        let n = self.n.fetch_add(1, Ordering::SeqCst);
        let mut s = healthy_stats();
        (self.bump)(&mut s, n);
        Some(s)
    }
    fn listen(&self) -> ListenFact {
        self.base.listen()
    }
    fn models(&self) -> ModelsFact {
        self.base.models()
    }
    fn translate(&self) -> BoxFuture<TranslateFact> {
        self.base.translate()
    }
    fn muted(&self) -> bool {
        false
    }
    fn stopped(&self) -> bool {
        false
    }
    fn bench_cached(&self) -> bool {
        true
    }
}

async fn run_ticking(bump: fn(&mut VmicStats, u64)) -> (SelfTestResult, Vec<SelftestProgressData>) {
    let env = Ticking {
        base: Fake::healthy(),
        n: Default::default(),
        bump,
    };
    let ev = Arc::new(Mutex::new(Vec::new()));
    let ev2 = Arc::clone(&ev);
    let emit = move |p: SelftestProgressData| ev2.lock().unwrap().push(p);
    let r = engine::run(
        Arc::new(env),
        th(),
        "r",
        "device",
        1,
        &emit,
        &AtomicBool::new(false),
    )
    .await
    .unwrap();
    let v = ev.lock().unwrap().clone();
    (r, v)
}

#[tokio::test]
async fn write_side_fault_injection_is_bad_with_loop_broken() {
    // 欠载增量
    let (r, ev) = run_ticking(|s, n| s.underruns = n).await;
    assert_eq!(
        (r.done.verdict.as_str(), ids(&r)),
        ("fail", vec!["loop_broken"])
    );
    assert_eq!(state_of(&ev, "out"), "bad");
    // 丢弃增量
    let (r, _) = run_ticking(|s, n| s.dropped = n * 480).await;
    assert_eq!(ids(&r), vec!["loop_broken"]);
    // 回调中断
    let (r, _) = run_ticking(|s, _| s.cb_age_ms = Some(900)).await;
    assert_eq!(ids(&r), vec!["loop_broken"]);
    // 设备消失
    let (r, _) = run_ticking(|s, _| s.is_alive = false).await;
    assert_eq!(ids(&r), vec!["loop_broken"]);
    // 历史累计非零但无增量：正常
    let (r, _) = run_ticking(|s, _| s.underruns = 9).await;
    assert_eq!(r.done.verdict, "ok");
}

#[tokio::test]
async fn unavailable_write_metrics_is_unverified_not_bad_and_never_ok() {
    // 底噪线程未运行（直通关/全停/未开麦）
    let mut f = Fake::healthy();
    f.stats = Some(VmicStats {
        running: false,
        ..healthy_stats()
    });
    let (r, ev) = run_fake(f).await;
    assert_eq!(state_of(&ev, "out"), "unverified", "无法确认≠通过");
    assert_eq!(r.done.unverified, vec!["out"]);
    assert!(r.done.issues.is_empty(), "无法确认不是问题");
    assert_eq!(
        r.done.verdict, "ok",
        "不影响结论，但必须出现在 unverified 列表"
    );
    // 指标不可得
    let mut f = Fake::healthy();
    f.stats = None;
    let (r, ev) = run_fake(f).await;
    assert_eq!(state_of(&ev, "out"), "unverified");
    assert_eq!(r.done.unverified, vec!["out"]);
}

/// 每个 `issues` id 至少一个夹具；同时断言 verdict 严重度。
#[tokio::test]
async fn every_issue_id_has_a_fixture() {
    type Mut = fn(&mut Fake);
    let cases: Vec<(&str, Mut, &str)> = vec![
        ("perm_mic", |f| f.perm_mic = PermFact::Denied, "fail"),
        ("perm_sys", |f| f.perm_sys = PermFact::Denied, "fail"),
        (
            "need_restart_app",
            |f| f.listen.capture_alive = Some(false),
            "step",
        ),
        ("bh_missing", |f| f.driver = DriverFact::Missing, "fail"),
        (
            "bh_restart",
            |f| f.driver = DriverFact::NeedsRestart,
            "step",
        ),
        // loop_broken 的注入见 write_side_fault_injection（需要观察窗内变化）；这里用设备消失
        (
            "loop_broken",
            |f| {
                f.stats = Some(VmicStats {
                    is_alive: false,
                    ..healthy_stats()
                })
            },
            "fail",
        ),
        ("mic_silent", |f| f.mic = MicFact::Silent, "fail"),
        (
            "out_is_bh",
            |f| {
                f.out = Some(OutputFact {
                    name: "BlackHole 2ch".into(),
                    is_blackhole: true,
                })
            },
            "fail",
        ),
        ("models_broken", |f| f.models = ModelsFact::Broken, "fail"),
        ("net_down", |f| f.tr = TranslateFact::Down, "fail"),
        ("key_invalid", |f| f.tr = TranslateFact::KeyInvalid, "fail"),
        ("muted", |f| f.muted = true, "step"),
        ("stopped", |f| f.stopped = true, "step"),
        (
            "listen_paused",
            |f| f.listen.paused_by_user = Some(true),
            "step",
        ),
        ("quota_out", |f| f.tr = TranslateFact::Quota, "fail"),
    ];
    let mut seen: Vec<&str> = Vec::new();
    for (id, m, verdict) in cases {
        let mut f = Fake::healthy();
        m(&mut f);
        let (r, _) = run_fake(f).await;
        assert!(ids(&r).contains(&id), "{id}：{:?}", ids(&r));
        assert_eq!(r.done.verdict, verdict, "{id}");
        let iss = r.done.issues.iter().find(|i| i.id == id).unwrap();
        let meta = issue_meta(id).unwrap();
        assert_eq!(
            (iss.stage.as_str(), iss.primary.action.as_str()),
            (meta.stage, meta.action),
            "{id}"
        );
        seen.push(id);
    }
    // 15 项全覆盖（枚举表与夹具同步）
    let mut all: Vec<&str> = ISSUES.iter().map(|m| m.id).collect();
    all.sort_unstable();
    seen.sort_unstable();
    assert_eq!(all, seen, "每个 issues id 一个夹具");
    assert_eq!(ISSUES.len(), 15);
}

#[tokio::test]
async fn issue_order_follows_the_priority_table_and_ids_are_deduplicated() {
    let mut f = Fake::healthy();
    f.tr = TranslateFact::Quota;
    f.perm_mic = PermFact::Denied;
    f.driver = DriverFact::Missing;
    f.muted = true; // 驱动缺失时提前返回，不会出 muted
    let (r, _) = run_fake(f).await;
    assert_eq!(ids(&r), vec!["perm_mic", "bh_missing", "quota_out"]);
    assert_eq!(r.done.verdict, "fail");
}

#[tokio::test]
async fn honest_states_for_unset_preparing_and_not_open() {
    // 翻译未设置且需要翻译：如实"未设置"= warn，结论"还差一步"，不是绿色
    let mut f = Fake::healthy();
    f.tr = TranslateFact::Unset { needed: true };
    let (r, ev) = run_fake(f).await;
    assert_eq!(
        (state_of(&ev, "asr_tr").as_str(), r.done.verdict.as_str()),
        ("warn", "step")
    );
    // 发言方式为"不翻译"：非阻塞，skipped
    let mut f = Fake::healthy();
    f.tr = TranslateFact::Unset { needed: false };
    let (r, ev) = run_fake(f).await;
    assert_eq!(
        (state_of(&ev, "asr_tr").as_str(), r.done.verdict.as_str()),
        ("skipped", "ok")
    );
    // 模型仍在下载：准备中 = warn
    let mut f = Fake::healthy();
    f.models = ModelsFact::Preparing;
    let (r, ev) = run_fake(f).await;
    assert_eq!(
        (state_of(&ev, "asr_tr").as_str(), r.done.verdict.as_str()),
        ("warn", "step")
    );
    // 麦克风流没开：不为自测另开流 → 无法确认
    let mut f = Fake::healthy();
    f.mic = MicFact::NotOpen;
    let (r, ev) = run_fake(f).await;
    assert_eq!(state_of(&ev, "mic"), "unverified");
    assert_eq!(r.done.unverified, vec!["mic"]);
    // 旁听没跑/回调未知：③ 无法确认（识别验证由 8a-2 补）
    let mut f = Fake::healthy();
    f.listen = ListenFact {
        running: false,
        paused_by_user: None,
        capture_alive: None,
    };
    let (r, ev) = run_fake(f).await;
    assert_eq!(state_of(&ev, "listen"), "unverified");
    assert!(r.done.unverified.contains(&"listen".to_string()));
    // 没有基准缓存：非阻塞 skipped（自测绝不跑基准）
    let mut f = Fake::healthy();
    f.bench = false;
    let (_, ev) = run_fake(f).await;
    assert_eq!(state_of(&ev, "bench"), "skipped");
}

/// N-1298：双方向云端实时时，本地翻译往返代表不了云端腿——阶段跳过、不判「未设置」，结论仍为通过。
#[tokio::test]
async fn both_cloud_skips_local_translate_probe_and_never_reports_unset() {
    let mut f = Fake::healthy();
    f.tr = TranslateFact::Unset { needed: true };
    f.cloud = CloudSchemes {
        listen: true,
        speak: true,
    };
    f.setup = Some(SetupFact {
        translate_set: false,
        translate_needed: true,
        lang_pair_ok: true,
        hotkey_conflicts: 0,
        speak_mode_chosen: true,
    });
    let (r, ev) = run_fake(f).await;
    assert_eq!(state_of(&ev, "asr_tr"), "skipped");
    assert_eq!(r.done.verdict, "ok");
    assert!(r.done.unverified.is_empty());
    let env_t = item_of(&r, "env.translate");
    assert_eq!(
        (env_t.state.as_str(), env_t.reason.as_str()),
        ("na", "cloud_untested")
    );
    assert!(env_t.message.contains("本次没测云端腿"));
    let setup_t = item_of(&r, "setup.translate");
    assert_eq!(
        (setup_t.state.as_str(), setup_t.reason.as_str()),
        ("na", "cloud_only")
    );
    assert!(!setup_t.message.contains("还没设置"));
}

#[tokio::test]
async fn progress_events_are_pending_then_running_then_final_with_real_readings() {
    let (_, ev) = run_fake(Fake::healthy()).await;
    // 前 5 条 pending，之后每个阶段至少 running → 终态
    assert!(ev[..5].iter().all(|e| e.state == "pending"));
    for s in STAGES {
        let mine: Vec<&str> = ev
            .iter()
            .filter(|e| e.stage == s)
            .map(|e| e.state.as_str())
            .collect();
        assert_eq!(mine.first(), Some(&"pending"), "{s}");
        assert!(mine.contains(&"running"), "{s}");
        assert!(
            matches!(mine.last(), Some(&"ok") | Some(&"warn") | Some(&"bad")),
            "{s}:{mine:?}"
        );
    }
    let mic = ev.iter().rev().find(|e| e.stage == "mic").unwrap();
    assert_eq!(mic.level_dbfs, Some(-62.0), "① 显示真实底噪读数");
    let out = ev.iter().rev().find(|e| e.stage == "out").unwrap();
    let d = out.detail.as_ref().unwrap();
    assert_eq!(d.vmic.as_ref().unwrap().underruns, 0, "② 显示写端指标读数");
    assert_eq!(d.device.as_deref(), Some("MacBook Pro Speakers"));
    // ② 观察期间有"进行中"的实时读数（不是装饰进度）
    assert!(
        ev.iter()
            .filter(|e| e.stage == "out"
                && e.state == "running"
                && e.detail.as_ref().is_some_and(|d| d.vmic.is_some()))
            .count()
            >= 2
    );
}

#[tokio::test]
async fn overall_timeout_marks_remaining_stages_unverified() {
    let ev = Arc::new(Mutex::new(Vec::new()));
    let ev2 = Arc::clone(&ev);
    let emit = move |p: SelftestProgressData| ev2.lock().unwrap().push(p);
    let t = Thresholds {
        window_ms: 10,
        step_ms: 5,
        total_ms: 0,
    };
    tokio::time::sleep(std::time::Duration::from_millis(3)).await;
    let r = engine::run(
        Arc::new(Fake::healthy()),
        t,
        "r",
        "manual",
        1,
        &emit,
        &AtomicBool::new(false),
    )
    .await
    .unwrap();
    // 前面阶段耗时超过上限后，剩余阶段全部无法确认
    assert!(r.done.unverified.len() >= 3, "{:?}", r.done.unverified);
    assert_ne!(r.done.verdict, "fail");
}

#[tokio::test]
async fn cancel_produces_no_result() {
    let cancel = AtomicBool::new(true);
    let r = engine::run(
        Arc::new(Fake::healthy()),
        th(),
        "r",
        "wizard",
        1,
        &|_| {},
        &cancel,
    )
    .await;
    assert!(r.is_none());
}

#[test]
fn dto_shape_is_the_documented_contract() {
    let d = SelftestDoneData {
        run_id: "r".into(),
        verdict: "step".into(),
        fixes: vec![],
        issues: vec![SelftestIssue {
            id: "muted".into(),
            stage: "out".into(),
            title: "t".into(),
            where_: Some("w".into()),
            primary: SelftestAction {
                label: "l".into(),
                action: "unmute".into(),
            },
        }],
        unverified: vec!["out".into()],
        at: 5,
        partial: None,
        items: vec![],
    };
    let v = serde_json::to_value(SelfTestResult {
        done: d,
        total_ms: 7,
        trigger: "manual".into(),
    })
    .unwrap();
    assert_eq!(
        v["verdict"], "step",
        "SelfTestResult = selftest_done 载荷 + {{total_ms,trigger}}（flatten）"
    );
    assert_eq!(v["issues"][0]["where"], "w");
    assert_eq!(v["total_ms"], 7);
    let back: SelfTestResult = serde_json::from_value(v).unwrap();
    assert_eq!(back.trigger, "manual");
}

// ───────────── 服务：单例 / 取消 / 存盘 ─────────────

#[derive(Default)]
struct MemStore(Mutex<Option<SelfTestResult>>);
impl LastStore for MemStore {
    fn save(&self, r: &SelfTestResult) {
        *self.0.lock().unwrap() = Some(r.clone());
    }
    fn load(&self) -> Option<SelfTestResult> {
        self.0.lock().unwrap().clone()
    }
}

/// 翻译很慢的 env：让一次运行保持"进行中"，便于测单例。
struct Slow(Fake);
impl SelfTestEnv for Slow {
    fn perm_mic(&self) -> PermFact {
        self.0.perm_mic()
    }
    fn perm_system_audio(&self) -> PermFact {
        self.0.perm_system_audio()
    }
    fn perm_input_monitoring(&self) -> PermFact {
        self.0.perm_input_monitoring()
    }
    fn mic(&self) -> MicFact {
        self.0.mic()
    }
    fn driver(&self) -> DriverFact {
        self.0.driver()
    }
    fn output_device(&self) -> Option<OutputFact> {
        self.0.output_device()
    }
    fn vmic_stats(&self) -> Option<VmicStats> {
        self.0.vmic_stats()
    }
    fn listen(&self) -> ListenFact {
        self.0.listen()
    }
    fn models(&self) -> ModelsFact {
        self.0.models()
    }
    fn translate(&self) -> BoxFuture<TranslateFact> {
        Box::pin(async {
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            TranslateFact::Ok { ms: 150 }
        })
    }
    fn muted(&self) -> bool {
        false
    }
    fn stopped(&self) -> bool {
        false
    }
    fn bench_cached(&self) -> bool {
        true
    }
}

fn svc(
    env: Arc<dyn SelfTestEnv>,
) -> (Arc<SelfTestService>, Arc<Mutex<Vec<String>>>, Arc<MemStore>) {
    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    let l2 = Arc::clone(&log);
    let store = Arc::new(MemStore::default());
    let s = SelfTestService::new(
        env,
        th(),
        Arc::new(move |e| {
            l2.lock().unwrap().push(match e {
                SelftestEvent::Progress(p) => format!("p:{}:{}", p.stage, p.state),
                SelftestEvent::Fix(f) => format!("fix:{}:{}", f.id, f.done),
                SelftestEvent::Done(d) => format!("done:{}", d.verdict),
            })
        }),
        Arc::clone(&store) as Arc<dyn LastStore>,
        tokio::runtime::Handle::current(),
        || 42,
    );
    (s, log, store)
}

async fn wait_idle(s: &SelfTestService) {
    for _ in 0..200 {
        if s.running_id().is_none() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("自测没结束");
}

#[tokio::test]
async fn service_is_single_flight_joins_and_saves_before_done() {
    let (s, log, store) = svc(Arc::new(Slow(Fake::healthy())));
    let (id1, joined1) = s.start("manual");
    let (id2, joined2) = s.start("wizard");
    assert!(
        !joined1 && joined2 && id1 == id2,
        "运行中不并发：同一 run_id，joined=true"
    );
    wait_idle(&s).await;
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let l = log.lock().unwrap().clone();
    assert_eq!(l.iter().filter(|x| x.starts_with("done:")).count(), 1);
    assert_eq!(l.last().map(String::as_str), Some("done:ok"));
    let last = s.last().expect("selftest.last 已存");
    assert_eq!(last.done.run_id, id1);
    assert_eq!(last.trigger, "manual");
    assert!(store.load().is_some());
    // 结束后可再开一轮
    let (id3, joined3) = s.start("device");
    assert!(!joined3 && id3 != id1);
    wait_idle(&s).await;
}

#[tokio::test]
async fn service_cancel_emits_no_done_and_saves_nothing() {
    let (s, log, _store) = svc(Arc::new(Slow(Fake::healthy())));
    let (id, _) = s.start("wizard");
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    s.cancel("other-id"); // 不匹配：无事发生
    s.cancel(&id);
    wait_idle(&s).await;
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    assert!(
        !log.lock().unwrap().iter().any(|x| x.starts_with("done:")),
        "取消不发 selftest_done"
    );
    assert!(s.last().is_none(), "取消不存盘");
}

#[tokio::test]
async fn stage3_recognition_outcomes_are_honest() {
    // 通过
    let (r, ev) = run_fake(Fake::healthy()).await;
    assert_eq!(state_of(&ev, "listen"), "ok");
    assert!(r.done.issues.is_empty());
    // 识别结果与期望不符：如实 warn（还差一步），不当通过，也不判失败
    let mut f = Fake::healthy();
    f.recog = RecogFact::Mismatch { ms: 200 };
    let (r, ev) = run_fake(f).await;
    assert_eq!(
        (state_of(&ev, "listen").as_str(), r.done.verdict.as_str()),
        ("warn", "step")
    );
    // TTS 不可用：无法确认（不红）
    let mut f = Fake::healthy();
    f.recog = RecogFact::TtsUnavailable;
    let (r, ev) = run_fake(f).await;
    assert_eq!(state_of(&ev, "listen"), "unverified");
    assert!(r.done.unverified.contains(&"listen".to_string()) && r.done.issues.is_empty());
    // 引擎不可用：没通过（语音模型不可用）
    let mut f = Fake::healthy();
    f.recog = RecogFact::AsrUnavailable;
    let (r, ev) = run_fake(f).await;
    assert_eq!(state_of(&ev, "listen"), "bad");
    assert!(ids(&r).contains(&"models_broken"));
    assert_eq!(r.done.verdict, "fail");
    // 模型没就绪（下载中）：不跑识别验证，③ 无法确认，④ 报准备中
    let mut f = Fake::healthy();
    f.models = ModelsFact::Preparing;
    f.recog = RecogFact::AsrUnavailable; // 若误调用会变红
    let (_, ev) = run_fake(f).await;
    assert_eq!(state_of(&ev, "listen"), "unverified");
    assert_eq!(state_of(&ev, "asr_tr"), "warn");
    // 采集回调不来：不跑识别验证
    let mut f = Fake::healthy();
    f.listen.capture_alive = None;
    f.recog = RecogFact::AsrUnavailable;
    let (_, ev) = run_fake(f).await;
    assert_eq!(state_of(&ev, "listen"), "unverified");
}

// ───────── 系统声音采集的真实信号（放视频没字幕：全零静音帧不能算“采集通”）─────────

use crate::listen::signal::CaptureSignal;

#[tokio::test]
async fn listen_silent_frames_are_unverified_not_ok_even_when_permission_granted() {
    let mut f = Fake::healthy();
    f.signal = Some(CaptureSignal::SilentFrames);
    let (r, ev) = run_fake(f).await;
    assert_eq!(
        state_of(&ev, "listen"),
        "unverified",
        "全静音帧不能显示为通过"
    );
    assert!(
        ids(&r).is_empty(),
        "也不该判失败（可能只是没在播放）：{:?}",
        ids(&r)
    );
}

#[tokio::test]
async fn listen_unknown_permission_is_verified_by_real_heard_signal() {
    let mut f = Fake::healthy();
    f.perm_sys = PermFact::Unknown;
    f.signal = Some(CaptureSignal::Heard);
    let (_, ev) = run_fake(f).await;
    assert_eq!(
        state_of(&ev, "listen"),
        "ok",
        "已出现真实声音，权限显然有效，不应误报无法确认"
    );
}

#[tokio::test]
async fn listen_unknown_permission_without_real_signal_stays_unverified() {
    for sig in [
        None,
        Some(CaptureSignal::NoFrames),
        Some(CaptureSignal::SilentFrames),
    ] {
        let mut f = Fake::healthy();
        f.perm_sys = PermFact::Unknown;
        f.signal = sig;
        let (_, ev) = run_fake(f).await;
        assert_eq!(state_of(&ev, "listen"), "unverified", "{sig:?}");
    }
}

#[tokio::test]
async fn listen_heard_signal_with_granted_permission_is_ok() {
    let mut f = Fake::healthy();
    f.signal = Some(CaptureSignal::Heard);
    let (_, ev) = run_fake(f).await;
    assert_eq!(state_of(&ev, "listen"), "ok");
}

// ───────── 解释：测了什么 / 依据 / 原因 / 要不要你配合 ─────────

const VAGUE: [&str; 3] = ["需要留意", "已跳过", "还差一步"];

async fn explained(f: Fake) -> explain::SelftestExplain {
    let (r, _) = run_fake(f.clone()).await;
    explain::explain(&f, Some(&r))
}

#[tokio::test]
async fn explain_has_all_four_parts_for_every_stage_and_no_vague_words() {
    let mut cases = vec![Fake::healthy()];
    let mut a = Fake::healthy();
    a.perm_mic = PermFact::Denied;
    a.perm_sys = PermFact::Denied;
    cases.push(a);
    let mut b = Fake::healthy();
    b.mic = MicFact::NotOpen;
    b.perm_sys = PermFact::Unknown;
    b.signal = Some(CaptureSignal::SilentFrames);
    cases.push(b);
    let mut c = Fake::healthy();
    c.driver = DriverFact::Missing;
    c.models = ModelsFact::Broken;
    c.tr = TranslateFact::KeyInvalid;
    cases.push(c);
    for f in cases {
        let e = explained(f).await;
        assert_eq!(e.stages.len(), 5);
        for s in &e.stages {
            assert!(!s.tested.is_empty() && !s.evidence.is_empty(), "{s:?}");
            assert!(!s.reason.is_empty() && !s.need_user.is_empty(), "{s:?}");
            assert!(
                ["通过", "没通过", "没完成", "无法确认", "还没测"].contains(&s.verdict.as_str())
            );
        }
        let all = format!("{e:?}");
        for w in VAGUE {
            assert!(!all.contains(w), "含糊词 {w}：{all}");
        }
        assert!(
            !e.headline.what.is_empty()
                && !e.headline.why.is_empty()
                && !e.headline.todo.is_empty()
        );
    }
}

#[tokio::test]
async fn explain_real_user_case_mic_bad_listen_unverified_gives_actionable_steps() {
    // 用户真机：声音进入没通过（麦克风权限被拒），系统声音采集无法确认（只收到静音帧）。
    let mut f = Fake::healthy();
    f.perm_mic = PermFact::Denied;
    f.perm_sys = PermFact::Unknown;
    f.signal = Some(CaptureSignal::SilentFrames);
    let e = explained(f).await;
    let mic = &e.stages[0];
    assert_eq!(
        (mic.state.as_str(), mic.verdict.as_str()),
        ("bad", "没通过")
    );
    assert_eq!(
        mic.action.as_ref().map(|a| a.action.as_str()),
        Some("open_settings:microphone")
    );
    assert!(mic
        .evidence
        .iter()
        .any(|x| x.contains("麦克风权限") && x.contains("被拒绝")));
    let listen = &e.stages[2];
    assert_eq!(listen.state, "unverified");
    assert!(
        listen.evidence.iter().any(|x| x.contains("全是静音")),
        "{:?}",
        listen.evidence
    );
    assert!(listen.need_user.contains("播放"), "{}", listen.need_user);
    assert_eq!(
        listen.action.as_ref().map(|a| a.action.as_str()),
        Some("open_settings:screen_audio")
    );
    assert_eq!(e.headline.state, "bad");
    assert!(e.headline.what.contains("声音进入"));
}

#[tokio::test]
async fn explain_all_ok_says_nothing_to_do() {
    let mut f = Fake::healthy();
    f.signal = Some(CaptureSignal::Heard);
    let e = explained(f).await;
    assert_eq!(e.headline.state, "ok");
    assert!(e.headline.todo.contains("不用管"));
    assert!(e.stages.iter().all(|s| s.need_user.contains("不用管")));
}

#[test]
fn explain_without_any_run_says_not_tested() {
    let f = Fake::healthy();
    let e = explain::explain(&f, None);
    assert_eq!(e.headline.state, "not_run");
    assert!(e.stages.iter().all(|s| s.verdict == "还没测"));
}

#[test]
fn explain_never_contains_device_names() {
    let f = Fake::healthy(); // 输出设备名 "MacBook Pro Speakers"
    let e = explain::explain(&f, None);
    assert!(!format!("{e:?}").contains("MacBook"));
}

// ───────────── 权限三态（票 26 / WD-15 / BB-3） ─────────────

#[tokio::test]
async fn permission_items_cover_three_kinds_and_three_states() {
    // 允许：三项都 pass。
    let (r, _) = run_fake(Fake::healthy()).await;
    for id in [
        "auth.microphone",
        "auth.system_audio",
        "auth.input_monitoring",
    ] {
        let i = item_of(&r, id);
        assert_eq!(
            (i.state.as_str(), i.reason.as_str()),
            ("pass", "granted"),
            "{id}"
        );
    }

    // 读不到：麦克风/系统声音 need_you + not_determined（界面按「无法确认」降级全局结论）。
    // 输入监控不需要权限（热键走 Carbon），未授权一律 na + unused，不参与 verdict。
    let mut f = Fake::healthy();
    f.perm_mic = PermFact::Unknown;
    f.perm_sys = PermFact::Unknown;
    f.perm_im = PermFact::Unknown;
    let (r, _) = run_fake(f).await;
    for id in ["auth.microphone", "auth.system_audio"] {
        let i = item_of(&r, id);
        assert_eq!(
            (i.state.as_str(), i.reason.as_str()),
            ("need_you", "not_determined"),
            "{id}"
        );
    }
    let im = item_of(&r, "auth.input_monitoring");
    assert_eq!((im.state.as_str(), im.reason.as_str()), ("na", "unused"));
    assert!(im.message.contains("不需要"), "{}", im.message);
    assert!(im.fix.is_none());
    // `not_determined` 是 advisory（spec/ipc/18 叠加规则）：不改 verdict，由界面把全局结论降为「去确认权限」。
    assert_eq!(r.done.verdict, "ok");

    // 被拒：麦克风/系统声音 fail + 对应开设置动作；输入监控仍为不用（na/unused），无修复动作。
    let mut f = Fake::healthy();
    f.perm_mic = PermFact::Denied;
    f.perm_sys = PermFact::Denied;
    f.perm_im = PermFact::Unknown;
    let (r, _) = run_fake(f).await;
    assert_eq!(r.done.verdict, "fail"); // 由麦克风/系统声音的 fail 决定
    let im = item_of(&r, "auth.input_monitoring");
    assert_eq!((im.state.as_str(), im.reason.as_str()), ("na", "unused"));
    assert!(im.fix.is_none());
}

// ───────────── 主动探测（spec/ipc/18）：零用户动作地把“无法确认”变成真测结论 ─────────────

fn item_of<'a>(r: &'a SelfTestResult, id: &str) -> &'a items::CheckItem {
    r.done.items.iter().find(|i| i.id == id).unwrap()
}

/// 没开麦克风、没开旁听、写通道没在跑 = 以前三项都是“无法确认”；现在由三个探测真测。
fn idle_fake() -> Fake {
    let mut f = Fake::healthy();
    f.mic = MicFact::NotOpen;
    f.listen = ListenFact {
        running: false,
        paused_by_user: None,
        capture_alive: None,
    };
    f.stats = Some(VmicStats {
        running: false,
        ..healthy_stats()
    });
    f.pmic = Some(probes::MicProbe::Ok { floor_dbfs: -58.0 });
    f.pcap = Some(probes::CaptureProbe::Heard { band_dbfs: -30.0 });
    f.pvmic = Some(probes::VmicProbe::Level(-12.0));
    f
}

#[tokio::test]
async fn idle_machine_is_fully_verified_by_probes_without_any_user_action() {
    let (r, ev) = run_fake(idle_fake()).await;
    assert_eq!(r.done.verdict, "ok", "{:?}", r.done.issues);
    assert!(r.done.unverified.is_empty(), "{:?}", r.done.unverified);
    for s in ["mic", "out", "listen"] {
        assert_eq!(state_of(&ev, s), "ok", "{s}");
    }
    for id in ["env.mic_path", "env.capture_path", "env.vmic_path"] {
        let i = item_of(&r, id);
        assert_eq!(
            (i.state.as_str(), i.proof.as_str()),
            ("pass", "probe"),
            "{id}"
        );
    }
}

#[tokio::test]
async fn probe_failures_map_to_existing_issues_and_items() {
    let mut f = idle_fake();
    f.pmic = Some(probes::MicProbe::Silent);
    f.pvmic = Some(probes::VmicProbe::Silent);
    f.pcap = Some(probes::CaptureProbe::ToneNotHeard);
    let (r, _) = run_fake(f).await;
    assert_eq!(r.done.verdict, "fail");
    assert_eq!(
        ids(&r),
        vec!["need_restart_app", "loop_broken", "mic_silent"]
    );
    assert_eq!(item_of(&r, "env.capture_path").reason, "tone_not_heard");
    assert_eq!(item_of(&r, "auth.system_audio").reason, "not_effective");
    assert_eq!(item_of(&r, "env.vmic_path").reason, "silent_readback");
    assert_eq!(item_of(&r, "env.mic_path").reason, "all_zero");
}

#[tokio::test]
async fn skipped_probes_stay_unverified_and_never_pass() {
    let mut f = idle_fake();
    f.pmic = Some(probes::MicProbe::Skipped(probes::SkipWhy::Busy));
    f.pcap = Some(probes::CaptureProbe::Skipped(
        probes::SkipWhy::OutputIsVirtual,
    ));
    f.pvmic = Some(probes::VmicProbe::Skipped(probes::SkipWhy::InUse));
    let (r, _) = run_fake(f).await;
    assert_eq!(r.done.verdict, "ok", "跳过不是失败");
    for s in ["mic", "out", "listen"] {
        assert!(r.done.unverified.contains(&s.to_string()), "{s}");
    }
    for id in ["env.mic_path", "env.capture_path", "env.vmic_path"] {
        assert_eq!(item_of(&r, id).state, "na", "{id}");
    }
}

#[tokio::test]
async fn auto_trigger_yields_without_calling_any_probe_when_busy() {
    let mut f = idle_fake();
    f.busy = true;
    let calls = Arc::clone(&f.pcalls);
    let ev = Mutex::new(Vec::new());
    let emit = |p: SelftestProgressData| ev.lock().unwrap().push(p);
    let on_fix = |_: SelftestFixData| {};
    let r = engine::run_ex(
        Arc::new(f),
        th(),
        "r1",
        "device",
        1,
        &emit,
        &AtomicBool::new(false),
        &engine::RunCtx {
            on_fix: &on_fix,
            yield_if_busy: true,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "活动中让路：不打扰、不探测"
    );
    assert!(r.done.unverified.contains(&"mic".to_string()));
}

#[tokio::test]
async fn automatic_runs_stay_silent_no_test_tone_but_still_probe_mic_and_vmic() {
    let mut f = idle_fake();
    f.pcap = Some(probes::CaptureProbe::Heard { band_dbfs: -30.0 });
    let calls = Arc::clone(&f.pcalls);
    let ev = Mutex::new(Vec::new());
    let emit = |p: SelftestProgressData| ev.lock().unwrap().push(p);
    let on_fix = |_: SelftestFixData| {};
    let r = engine::run_ex(
        Arc::new(f),
        th(),
        "r1",
        "startup",
        1,
        &emit,
        &AtomicBool::new(false),
        &engine::RunCtx {
            on_fix: &on_fix,
            yield_if_busy: true,
        },
    )
    .await
    .unwrap();
    // 空闲的自动触发：麦克风底噪 + 虚拟麦回环（都无声）各探测一次，系统声音回环（会放测试音）不做。
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let c = item_of(&r, "env.capture_path");
    assert_eq!((c.state.as_str(), c.reason.as_str()), ("na", "auto_silent"));
    assert!(r.done.unverified.contains(&"listen".to_string()));
    assert_eq!(item_of(&r, "env.mic_path").proof, "probe");
}

#[tokio::test]
async fn running_listen_without_real_sound_never_asks_the_user_to_play_audio() {
    let f = Fake::healthy_with_silent_signal();
    let (r, _) = run_fake(f).await;
    assert!(r.done.unverified.contains(&"listen".to_string()));
    let c = item_of(&r, "env.capture_path");
    assert_eq!(
        (c.state.as_str(), c.reason.as_str()),
        ("na", "listening_quiet")
    );
    let e = explain::explain(&Fake::healthy_with_silent_signal(), Some(&r));
    for st in &e.stages {
        assert!(
            !st.need_user.contains("播放一段"),
            "{}: {}",
            st.stage,
            st.need_user
        );
    }
}

#[tokio::test]
async fn setup_items_cover_c_and_hint_does_not_break_the_pass() {
    let mut f = Fake::healthy();
    f.setup = Some(SetupFact {
        translate_set: true,
        translate_needed: true,
        lang_pair_ok: true,
        hotkey_conflicts: 0,
        speak_mode_chosen: true,
    });
    let (r, _) = run_fake(f.clone()).await;
    assert_eq!(
        r.done.verdict, "ok",
        "只剩软件测不了的 hint 项时仍是体检通过"
    );
    assert_eq!(item_of(&r, "setup.meeting_mic").proof, "hint");
    f.setup = Some(SetupFact {
        translate_set: false,
        translate_needed: true,
        lang_pair_ok: true,
        hotkey_conflicts: 1,
        speak_mode_chosen: true,
    });
    let (r, _) = run_fake(f).await;
    assert_eq!(r.done.verdict, "step");
    assert_eq!(
        item_of(&r, "setup.translate").fix.as_ref().unwrap().action,
        "open_route:settings/translate"
    );
    assert_eq!(
        item_of(&r, "setup.hotkeys").fix.as_ref().unwrap().action,
        "open_route:settings/hotkeys"
    );
}

#[test]
fn old_saved_result_without_items_still_loads() {
    let j = r#"{"run_id":"x","verdict":"ok","fixes":[],"issues":[],"unverified":[],"at":1,"total_ms":5,"trigger":"manual"}"#;
    let r: SelfTestResult = serde_json::from_str(j).unwrap();
    assert!(r.done.items.is_empty());
}
