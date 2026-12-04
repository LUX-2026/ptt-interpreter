//! 自动修复四项 + 活动中让路 + 静音仅手动报：引擎级单测（假环境，状态随修复变化）。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use ptt_platform::BoxFuture;

use crate::selftest::engine::*;
use crate::selftest::fix::*;
use crate::selftest::{SelfTestResult, SelftestFixData, SelftestProgressData};
use crate::speak::vmic::VmicStats;

/// 修复会改变的事实 + 调用计数（环境与修复执行方共用）。
struct Shared {
    /// `Some(false)` = 系统暂停，`Some(true)` = 用户暂停。
    paused: Mutex<Option<bool>>,
    models: Mutex<ModelsFact>,
    repair: RepairOutcome,
    /// 第几次 `translate_route_reset` 之后翻译恢复（`None` = 不恢复）。
    recover_after: Option<u32>,
    tr_first: TranslateFact,
    fallback: Option<DeviceFallbackFact>,
    muted: bool,
    busy: bool,
    resumes: AtomicU32,
    resets: AtomicU32,
    repairs: AtomicU32,
    recog_calls: AtomicU32,
    tr_calls: AtomicU32,
    reverted: AtomicBool,
}

impl Shared {
    fn healthy() -> Self {
        Self {
            paused: Mutex::new(None),
            models: Mutex::new(ModelsFact::Ready),
            repair: RepairOutcome::Started,
            recover_after: None,
            tr_first: TranslateFact::Ok { ms: 10 },
            fallback: None,
            muted: false,
            busy: false,
            resumes: AtomicU32::new(0),
            resets: AtomicU32::new(0),
            repairs: AtomicU32::new(0),
            recog_calls: AtomicU32::new(0),
            tr_calls: AtomicU32::new(0),
            reverted: AtomicBool::new(false),
        }
    }
}

struct Env(Arc<Shared>);
struct Fx(Arc<Shared>);

impl SelfTestFixer for Fx {
    fn listen_resume(&self) -> bool {
        self.0.resumes.fetch_add(1, Ordering::SeqCst);
        *self.0.paused.lock().unwrap() = None;
        true
    }
    fn models_repair(&self) -> BoxFuture<RepairOutcome> {
        self.0.repairs.fetch_add(1, Ordering::SeqCst);
        let s = Arc::clone(&self.0);
        Box::pin(async move {
            if s.repair == RepairOutcome::Started {
                *s.models.lock().unwrap() = ModelsFact::Preparing;
            }
            s.repair
        })
    }
    fn translate_route_reset(&self) {
        self.0.resets.fetch_add(1, Ordering::SeqCst);
    }
    fn net_backoff_ms(&self) -> u64 {
        1
    }
    fn device_fallback(&self) -> Option<DeviceFallbackFact> {
        self.0.fallback.clone()
    }
    fn device_revert(&self) -> bool {
        self.0.reverted.store(true, Ordering::SeqCst);
        true
    }
}

impl SelfTestEnv for Env {
    fn perm_mic(&self) -> PermFact {
        PermFact::Granted
    }
    fn perm_system_audio(&self) -> PermFact {
        PermFact::Granted
    }
    fn mic(&self) -> MicFact {
        MicFact::Level(-60.0)
    }
    fn driver(&self) -> DriverFact {
        DriverFact::Present
    }
    fn output_device(&self) -> Option<OutputFact> {
        Some(OutputFact {
            name: "Speakers".into(),
            is_blackhole: false,
        })
    }
    fn vmic_stats(&self) -> Option<VmicStats> {
        Some(VmicStats {
            running: true,
            cb_age_ms: Some(4),
            callbacks: 10,
            underruns: 0,
            dropped: 0,
            is_alive: true,
            rate_hz: 48_000,
            channels: 2,
        })
    }
    fn listen(&self) -> ListenFact {
        let p = *self.0.paused.lock().unwrap();
        ListenFact {
            running: p.is_none(),
            paused_by_user: p,
            capture_alive: Some(true),
        }
    }
    fn models(&self) -> ModelsFact {
        *self.0.models.lock().unwrap()
    }
    fn translate(&self) -> BoxFuture<TranslateFact> {
        self.0.tr_calls.fetch_add(1, Ordering::SeqCst);
        let resets = self.0.resets.load(Ordering::SeqCst);
        let t = match self.0.recover_after {
            Some(n) if resets >= n => TranslateFact::Ok { ms: 20 },
            _ => self.0.tr_first,
        };
        Box::pin(async move { t })
    }
    fn muted(&self) -> bool {
        self.0.muted
    }
    fn stopped(&self) -> bool {
        false
    }
    fn bench_cached(&self) -> bool {
        true
    }
    fn recognition(&self) -> BoxFuture<RecogFact> {
        self.0.recog_calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { RecogFact::Ok { ms: 5 } })
    }
    fn fixer(&self) -> Option<Arc<dyn SelfTestFixer>> {
        Some(Arc::new(Fx(Arc::clone(&self.0))))
    }
    fn busy(&self) -> bool {
        self.0.busy
    }
}

struct Out {
    r: SelfTestResult,
    progress: Vec<SelftestProgressData>,
    fixes: Vec<SelftestFixData>,
}

async fn run(s: &Arc<Shared>, trigger: &str, yield_if_busy: bool) -> Out {
    let progress = Mutex::new(Vec::new());
    let fixes = Mutex::new(Vec::new());
    let emit = |p: SelftestProgressData| progress.lock().unwrap().push(p);
    let on_fix = |f: SelftestFixData| fixes.lock().unwrap().push(f);
    let th = Thresholds {
        window_ms: 10,
        step_ms: 5,
        total_ms: 30_000,
    };
    let r = run_ex(
        Arc::new(Env(Arc::clone(s))),
        th,
        "r",
        trigger,
        1,
        &emit,
        &AtomicBool::new(false),
        &RunCtx {
            on_fix: &on_fix,
            yield_if_busy,
        },
    )
    .await
    .unwrap();
    Out {
        r,
        progress: progress.into_inner().unwrap(),
        fixes: fixes.into_inner().unwrap(),
    }
}

fn ids(o: &Out) -> Vec<&str> {
    o.r.done.issues.iter().map(|i| i.id.as_str()).collect()
}

fn state_of(o: &Out, stage: &str) -> String {
    o.progress
        .iter()
        .rev()
        .find(|p| p.stage == stage)
        .unwrap()
        .state
        .clone()
}

// ───────────── listen_resume ─────────────

#[tokio::test]
async fn system_paused_listen_is_resumed_automatically() {
    let s = Arc::new(Shared::healthy());
    *s.paused.lock().unwrap() = Some(false);
    let o = run(&s, "manual", false).await;
    assert_eq!(s.resumes.load(Ordering::SeqCst), 1);
    assert!(ids(&o).is_empty(), "{:?}", ids(&o));
    assert_eq!(o.r.done.verdict, "ok");
    assert_eq!(
        o.r.done
            .fixes
            .iter()
            .map(|f| f.id.as_str())
            .collect::<Vec<_>>(),
        vec!["listen_resume"]
    );
    assert!(o.r.done.fixes[0].message.contains("旁听已自动继续"));
    assert_eq!(o.fixes.len(), 1);
    assert!(o.fixes[0].done && o.fixes[0].id == "listen_resume");
}

#[tokio::test]
async fn user_paused_listen_is_never_resumed_d55() {
    let s = Arc::new(Shared::healthy());
    *s.paused.lock().unwrap() = Some(true);
    let o = run(&s, "manual", false).await;
    assert_eq!(
        s.resumes.load(Ordering::SeqCst),
        0,
        "用户自己点的暂停不自动恢复"
    );
    assert_eq!(ids(&o), vec!["listen_paused"]);
    assert_eq!(o.r.done.verdict, "step");
    assert!(o.r.done.fixes.is_empty() && o.fixes.is_empty());
    // 自动触发同理
    let o = run(&s, "device", true).await;
    assert_eq!(s.resumes.load(Ordering::SeqCst), 0);
    assert_eq!(ids(&o), vec!["listen_paused"]);
}

// ───────────── models_repair ─────────────

#[tokio::test]
async fn broken_models_start_a_background_repair_and_report_preparing() {
    let s = Arc::new(Shared::healthy());
    *s.models.lock().unwrap() = ModelsFact::Broken;
    let o = run(&s, "manual", false).await;
    assert_eq!(s.repairs.load(Ordering::SeqCst), 1);
    assert!(
        !ids(&o).contains(&"models_broken"),
        "已开始修复：不再报不可用"
    );
    assert_eq!(state_of(&o, "asr_tr"), "warn", "如实 准备中（还差一步）");
    assert_eq!(o.r.done.verdict, "step");
    // 下载没完成：事件 done=false，不计入 fixes（done 列表）
    assert_eq!(o.fixes.len(), 1);
    assert!(!o.fixes[0].done && o.fixes[0].id == "models_repair");
    assert!(o.r.done.fixes.is_empty());
}

#[tokio::test]
async fn failed_model_repair_leaves_models_broken_issue() {
    let mut sh = Shared::healthy();
    sh.repair = RepairOutcome::Failed;
    let s = Arc::new(sh);
    *s.models.lock().unwrap() = ModelsFact::Broken;
    let o = run(&s, "manual", false).await;
    assert_eq!(ids(&o), vec!["models_broken"]);
    assert_eq!(o.r.done.verdict, "fail");
    assert!(o.fixes.is_empty());
}

// ───────────── net_retry ─────────────

#[tokio::test]
async fn translate_down_is_retried_and_reconnect_is_announced() {
    let mut sh = Shared::healthy();
    sh.tr_first = TranslateFact::Down;
    sh.recover_after = Some(2);
    let s = Arc::new(sh);
    let o = run(&s, "manual", false).await;
    assert_eq!(s.resets.load(Ordering::SeqCst), 2, "第 2 次重试成功即停");
    assert!(ids(&o).is_empty());
    assert_eq!(o.r.done.verdict, "ok");
    assert_eq!(o.r.done.fixes[0].id, "net_retry");
    assert!(o.r.done.fixes[0].message.contains("网络已自动重连"));
}

#[tokio::test]
async fn translate_down_gives_up_after_three_retries() {
    let mut sh = Shared::healthy();
    sh.tr_first = TranslateFact::Down;
    let s = Arc::new(sh);
    let o = run(&s, "manual", false).await;
    assert_eq!(s.resets.load(Ordering::SeqCst), 3, "最多 3 次");
    assert_eq!(s.tr_calls.load(Ordering::SeqCst), 4, "首测 + 3 次重试");
    assert_eq!(ids(&o), vec!["net_down"]);
    assert!(o.r.done.fixes.is_empty());
}

#[tokio::test]
async fn auth_and_quota_errors_are_not_network_retried() {
    for f in [TranslateFact::KeyInvalid, TranslateFact::Quota] {
        let mut sh = Shared::healthy();
        sh.tr_first = f;
        let s = Arc::new(sh);
        let o = run(&s, "manual", false).await;
        assert_eq!(
            s.resets.load(Ordering::SeqCst),
            0,
            "{f:?} 不是网络问题，重试没用"
        );
        assert_eq!(o.r.done.verdict, "fail");
    }
}

// ───────────── device_fallback_notice ─────────────

#[tokio::test]
async fn mic_fallback_is_only_announced_never_switched_by_selftest() {
    let mut sh = Shared::healthy();
    sh.fallback = Some(DeviceFallbackFact {
        now_using: Some("MacBook 麦克风".into()),
        original: Some("AirPods".into()),
        original_back: true,
    });
    let s = Arc::new(sh);
    let o = run(&s, "device", true).await;
    assert!(!s.reverted.load(Ordering::SeqCst), "自测从不自动改回");
    let f = &o.r.done.fixes[0];
    assert_eq!(f.id, "device_fallback_notice");
    assert!(f.message.contains("MacBook 麦克风") && f.message.contains("AirPods"));
    assert_eq!(f.can_revert, Some(true), "原设备回来了：给 [改回]");
    assert_eq!(o.fixes[0].can_revert, Some(true));
    // 原设备还没回来：只通知，没有 [改回]
    let mut sh = Shared::healthy();
    sh.fallback = Some(DeviceFallbackFact {
        now_using: Some("MacBook 麦克风".into()),
        original: None,
        original_back: false,
    });
    let o = run(&Arc::new(sh), "manual", false).await;
    assert_eq!(o.r.done.fixes[0].can_revert, None);
    assert!(o.r.done.fixes[0].message.contains("MacBook 麦克风"));
}

// ───────────── 活动中让路 / 静音仅手动 ─────────────

#[tokio::test]
async fn auto_trigger_yields_to_activity_and_marks_partial() {
    let mut sh = Shared::healthy();
    sh.busy = true;
    let s = Arc::new(sh);
    let o = run(&s, "device", true).await;
    assert_eq!(
        s.recog_calls.load(Ordering::SeqCst),
        0,
        "活动中不跑短语识别"
    );
    assert_eq!(s.tr_calls.load(Ordering::SeqCst), 0, "活动中不做翻译往返");
    assert_eq!(o.r.done.partial, Some(true));
    assert_eq!(state_of(&o, "asr_tr"), "skipped", "不当通过");
    assert_eq!(state_of(&o, "bench"), "ok", "基准只读缓存，从不自动重跑");
    // 写端指标（②）活动中也做
    assert!(o
        .progress
        .iter()
        .any(|p| p.stage == "out" && p.detail.as_ref().is_some_and(|d| d.vmic.is_some())));
}

#[tokio::test]
async fn manual_and_wizard_never_yield_and_idle_auto_runs_fully() {
    let mut sh = Shared::healthy();
    sh.busy = true;
    let s = Arc::new(sh);
    for t in ["manual", "wizard"] {
        let o = run(&s, t, false).await;
        assert_eq!(o.r.done.partial, None, "{t}");
    }
    assert_eq!(s.recog_calls.load(Ordering::SeqCst), 2);
    assert_eq!(s.tr_calls.load(Ordering::SeqCst), 2);
    // 空闲时自动触发也完整跑
    let s2 = Arc::new(Shared::healthy());
    let o = run(&s2, "wake", true).await;
    assert_eq!(o.r.done.partial, None);
    assert_eq!(s2.recog_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn mute_is_reported_for_manual_runs_only() {
    let mut sh = Shared::healthy();
    sh.muted = true;
    let s = Arc::new(sh);
    let m = run(&s, "manual", false).await;
    assert!(ids(&m).contains(&"muted"));
    for t in ["device", "meeting", "resume", "wake", "error", "startup"] {
        let a = run(&s, t, true).await;
        assert!(
            !ids(&a).contains(&"muted"),
            "{t}：自动触发不替用户操心他自己的静音"
        );
        assert_eq!(a.r.done.verdict, "ok", "{t}");
    }
}

#[test]
fn only_the_four_documented_fixes_exist() {
    assert_eq!(
        FIX_IDS,
        [
            "listen_resume",
            "models_repair",
            "net_retry",
            "device_fallback_notice"
        ]
    );
    for id in FIX_IDS {
        assert!(!message_of(id, true, None).is_empty(), "{id} 要有文案");
    }
}
