//! 自测服务：单例（运行中不并发，三处 UI 同步同一 `run_id`）、事件出口、`selftest.last` 存取。
//!
//! `start` 立即返回 `run_id`，真正的取证在 tokio 任务里跑；进度经 [`SelftestSink`] 发出，结束时先存 `selftest.last` 再发 `selftest_done`
//! （UI 收到 done 后读 `selftest_last_get` 一定是最新的）。取消（`selftest_cancel`，仅向导"以后再说"用）→ 不产出结果、不发 done、不存盘。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use super::engine::{self, SelfTestEnv, Thresholds};
use super::{SelfTestResult, SelftestDoneData, SelftestFixData, SelftestProgressData};

/// 合法的 `trigger`（07 §D3）。
pub const TRIGGERS: [&str; 8] = [
    "manual", "wizard", "device", "meeting", "resume", "wake", "error",
    // V2-8c 增：应用启动（上次没测过/没通过时自动测一次；静默，不弹窗）。
    "startup",
];

/// 手动/向导触发：全部阶段都执行（不让路）；其余为自动触发（后台低优先级，活动中让路，07 §D3/02 §4.3b）。
pub fn is_auto_trigger(trigger: &str) -> bool {
    !matches!(trigger, "manual" | "wizard")
}

pub enum SelftestEvent {
    Progress(SelftestProgressData),
    /// 自动修复进展（V2-8c）。
    Fix(SelftestFixData),
    Done(SelftestDoneData),
}

pub type SelftestSink = Arc<dyn Fn(SelftestEvent) + Send + Sync>;

/// `selftest.last` 的存取（生产 = `state.json`，测试 = 内存）。
pub trait LastStore: Send + Sync {
    fn save(&self, r: &SelfTestResult);
    fn load(&self) -> Option<SelfTestResult>;
}

struct Running {
    run_id: String,
    cancel: Arc<AtomicBool>,
}

pub struct SelfTestService {
    env: Arc<dyn SelfTestEnv>,
    th: Thresholds,
    sink: SelftestSink,
    store: Arc<dyn LastStore>,
    rt: tokio::runtime::Handle,
    cur: Mutex<Option<Running>>,
    seq: AtomicU64,
    now_unix_ms: fn() -> i64,
}

impl SelfTestService {
    pub fn new(
        env: Arc<dyn SelfTestEnv>,
        th: Thresholds,
        sink: SelftestSink,
        store: Arc<dyn LastStore>,
        rt: tokio::runtime::Handle,
        now_unix_ms: fn() -> i64,
    ) -> Arc<Self> {
        Arc::new(Self {
            env,
            th,
            sink,
            store,
            rt,
            cur: Mutex::new(None),
            seq: AtomicU64::new(0),
            now_unix_ms,
        })
    }

    /// 开始一次自测；已有运行中 → 返回其 `run_id`（`joined=true`）。**调用方须先过 `AppState::selftest_gate()`。**
    pub fn start(self: &Arc<Self>, trigger: &str) -> (String, bool) {
        let mut g = self.cur.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(r) = g.as_ref() {
            return (r.run_id.clone(), true);
        }
        let n = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        let run_id = format!("st-{}-{n}", (self.now_unix_ms)());
        let cancel = Arc::new(AtomicBool::new(false));
        *g = Some(Running {
            run_id: run_id.clone(),
            cancel: Arc::clone(&cancel),
        });
        drop(g);
        let (me, id, trig) = (Arc::clone(self), run_id.clone(), trigger.to_string());
        self.rt.spawn(async move {
            let sink = Arc::clone(&me.sink);
            let emit = move |p: SelftestProgressData| sink(SelftestEvent::Progress(p));
            let sink2 = Arc::clone(&me.sink);
            let on_fix = move |f: SelftestFixData| sink2(SelftestEvent::Fix(f));
            let ctx = engine::RunCtx {
                on_fix: &on_fix,
                // 自动触发：活动中让路（只跑权限/采集回调/写端指标，不跑识别验证与翻译往返）。
                yield_if_busy: is_auto_trigger(&trig),
            };
            let res = engine::run_ex(
                Arc::clone(&me.env),
                me.th,
                &id,
                &trig,
                (me.now_unix_ms)(),
                &emit,
                &cancel,
                &ctx,
            )
            .await;
            // 先释放单例槽再发 done：done 的接收方立刻再 start 不会被误判为"运行中"。
            {
                let mut g = me.cur.lock().unwrap_or_else(PoisonError::into_inner);
                if g.as_ref().is_some_and(|r| r.run_id == id) {
                    *g = None;
                }
            }
            if let Some(r) = res {
                me.store.save(&r);
                (me.sink)(SelftestEvent::Done(r.done));
            }
        });
        (run_id, false)
    }

    /// 取消指定运行；`run_id` 不匹配/没有运行中 = 无事发生。
    /// 每阶段的人话解释（测了什么/依据/原因/要不要你配合）：事实现读自同一个 `SelfTestEnv`，状态取自上次结果。
    pub fn explain(&self) -> super::explain::SelftestExplain {
        super::explain::explain(&*self.env, self.last().as_ref())
    }

    pub fn cancel(&self, run_id: &str) {
        let g = self.cur.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(r) = g.as_ref().filter(|r| r.run_id == run_id) {
            r.cancel.store(true, Ordering::Release);
        }
    }

    /// [改回]（用户点按钮才调；自动修复从不调）：把麦克风切回所选设备。
    pub fn device_revert(&self) -> bool {
        self.env.fixer().is_some_and(|f| f.device_revert())
    }

    pub fn last(&self) -> Option<SelfTestResult> {
        self.store.load()
    }

    pub fn running_id(&self) -> Option<String> {
        self.cur
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|r| r.run_id.clone())
    }
}
