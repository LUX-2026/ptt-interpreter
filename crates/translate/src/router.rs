//! 任务级 LLM 路由（T-0029，ADR-0007）+ 主备切换/回切（T-0036）。纯逻辑，时钟/睡眠/随机数/后端均注入。
//!
//! - 模式：cloud / local / primary_fallback；翻译、纪要、背景三类任务各自路由与状态，互相隔离
//!   （熔断器按 (任务, 后端) 独立计数）。
//! - 主备：主后端连续失败 `failover_threshold`(3) 次或熔断打开 → 切备用（同一请求立即改走备用）；
//!   备用期间由 [`LlmRouter::probe_primary`] 周期探测主后端，连续成功 `failback_successes` 次回切；
//!   两个方向都受最短驻留 `min_dwell_ms`(60s) 约束，防抖。
//! - 严格本地（`never_cloud_fallback`）：本地主后端故障时不得切到云备用，直接返回 E_TR_LOCAL_DOWN。
//! - 本地翻译走普通请求；密钥由各后端自己持有，路由层不接触密钥。日志/事件不含文本与密钥。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use ptt_core::{Chain, Lang, UtteranceId};
use ptt_platform::{NetworkKind, NetworkPath};

use crate::breaker::{BreakerConfig, BreakerState, CircuitBreaker};
use crate::budget::{
    estimate_tokens, BudgetGuard, BudgetNotice, Scope as BudgetScope, Snapshot as BudgetSnapshot,
    UsageRecord, UsageSink,
};
use crate::local::{is_loopback, LocalKind};
use crate::resilience::{budget_cap_error, net_error, NetFault, PreflightItem};
use crate::retry::{run_with_retry, RetryPolicy};
use crate::{
    BoxFuture, Clock, Sleeper, StreamOpts, StreamSink, TrKind, TranslateError, TranslateRequest,
    TranslateResponse, Translator,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Task {
    Translate,
    Minutes,
    Background,
}

impl Task {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Translate => "translate",
            Self::Minutes => "minutes",
            Self::Background => "background",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Cloud,
    Local,
    PrimaryFallback,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskRoute {
    pub mode: Mode,
    pub primary: String,
    pub fallback: Option<String>,
}

/// `llm.backends.<name>`（不含密钥）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendSpec {
    pub name: String,
    pub kind: String,
    pub base_url: String,
    pub model: String,
}

impl BackendSpec {
    pub fn is_local(&self) -> bool {
        LocalKind::from_kind(&self.kind).is_some()
    }

    /// 系统翻译（Apple Translation）：无 Key、不联网、不受离线门禁与预算限制。
    pub fn is_system_mt(&self) -> bool {
        self.kind == "system_mt"
    }

    /// 真正依赖网络的远端云后端（系统翻译虽然 `kind` 不是本地，但完全离线可用）。
    pub fn is_cloud(&self) -> bool {
        !self.is_local() && !self.is_system_mt()
    }
}

#[derive(Debug, Clone)]
pub struct RouterConfig {
    pub tasks: Vec<(Task, TaskRoute)>,
    /// `llm.never_cloud_fallback`。
    pub never_cloud_fallback: bool,
    /// 主后端连续失败多少次切备用（spec core-api §4.5：3）。
    pub failover_threshold: u32,
    /// 最短驻留（60s）。
    pub min_dwell_ms: u64,
    /// 回切所需连续探测成功次数（T-0036 的“连续成功 N 次”，N 无 spec 取值，默认 3）。
    pub failback_successes: u32,
    /// 探测间隔。
    pub probe_interval_ms: u64,
    pub retry: RetryPolicy,
    pub breaker: BreakerConfig,
}

impl Default for RouterConfig {
    fn default() -> Self {
        Self {
            tasks: Vec::new(),
            never_cloud_fallback: false,
            failover_threshold: 3,
            min_dwell_ms: 60_000,
            failback_successes: 3,
            probe_interval_ms: 10_000,
            retry: RetryPolicy::default(),
            breaker: BreakerConfig::default(),
        }
    }
}

/// 仅含后端名/任务类型（配置元数据），不含请求文本与密钥。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RouterConfigError {
    #[error("unknown backend {0}")]
    UnknownBackend(String),
    /// 云模式选了本地后端、本地模式选了云后端、主备相同等。
    #[error("mode mismatch for task {0:?}")]
    ModeMismatch(Task),
    /// 本地后端 base_url 不是回环地址。
    #[error("local backend {0} is not loopback")]
    NonLoopbackLocal(String),
    /// 云后端 base_url 不是 https（回环地址除外，供本机代理/测试）：明文发 Key 与译文，拒绝装配（P3-v2-11-1）。
    #[error("cloud backend {0} base_url is not https")]
    InsecureCloud(String),
}

impl RouterConfigError {
    /// 面向界面的固定原因标签（不含后端名/地址/密钥）；app 据此给白话提示。
    pub const fn reason(&self) -> &'static str {
        match self {
            Self::UnknownBackend(_) => "unknown_backend",
            Self::ModeMismatch(_) => "mode_mismatch",
            Self::NonLoopbackLocal(_) => "non_loopback_local",
            Self::InsecureCloud(_) => "insecure_cloud",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitchReason {
    Failures,
    BreakerOpen,
    Offline,
    Recovered,
}

impl SwitchReason {
    /// 界面/IPC 用的稳定标签。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Failures => "failures",
            Self::BreakerOpen => "breaker_open",
            Self::Offline => "offline",
            Self::Recovered => "recovered",
        }
    }
}

/// 最近一次主备切换（供 `translate_route_status` 显示“原因 / 最近一次回落”）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteSwitchInfo {
    pub from: String,
    pub to: String,
    pub reason: SwitchReason,
    pub at_ms: u64,
}

/// 某个任务此刻的实际路由（不是配置期望值）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteSnapshot {
    /// 此刻真正使用的后端名。
    pub active: String,
    pub primary: String,
    pub fallback: Option<String>,
    /// 是否正在使用备用后端。
    pub on_fallback: bool,
    /// 最近一次切换（从未切换为 `None`）。
    pub last_switch: Option<RouteSwitchInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouterEvent {
    BackendSwitched {
        task: Task,
        from: String,
        to: String,
        reason: SwitchReason,
    },
    /// 用量达到预警比例（每个周期只发一次）。
    BudgetWarn { scope: BudgetScope },
    /// 用量达到上限（每个周期只发一次）；上层转 `Event::BudgetExceeded`。
    BudgetExceeded { scope: BudgetScope },
    /// 翻译任务的熔断状态变化（任一翻译后端熔断器处于 Open = `open`）；上层转 `Event::BreakerChanged`（N-027）。
    BreakerChanged { open: bool },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Active {
    Primary,
    Fallback,
}

struct TaskState {
    active: Active,
    failures: u32,
    switched_at: Option<u64>,
    probe_ok: u32,
    last_probe_at: Option<u64>,
    last_switch: Option<RouteSwitchInfo>,
}

#[derive(Clone)]
struct SharedClock(Arc<dyn Clock>);
impl Clock for SharedClock {
    fn now_ms(&self) -> u64 {
        self.0.now_ms()
    }
}

struct Net {
    online: bool,
    generation: u64,
    /// 最近一次 `on_network_path` 报告的链路类型（用于识别 Wi-Fi↔有线 切换）。
    kind: Option<NetworkKind>,
}

pub struct LlmRouter {
    cfg: RouterConfig,
    routes: HashMap<Task, TaskRoute>,
    specs: HashMap<String, BackendSpec>,
    backends: HashMap<String, Arc<dyn Translator>>,
    clock: Arc<dyn Clock>,
    sleeper: Arc<dyn Sleeper>,
    rand: Arc<dyn Fn() -> f64 + Send + Sync>,
    breakers: Mutex<HashMap<(Task, String), CircuitBreaker<SharedClock>>>,
    states: Mutex<HashMap<Task, TaskState>>,
    events: Mutex<Vec<RouterEvent>>,
    /// 最近一次已上报的“翻译熔断是否打开”，只在变化时发 [`RouterEvent::BreakerChanged`]。
    breaker_open: Mutex<bool>,
    net: Mutex<Net>,
    budget: Option<Arc<BudgetGuard>>,
    usage: Option<Arc<dyn UsageSink>>,
}

fn lk<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl LlmRouter {
    pub fn new(
        cfg: RouterConfig,
        specs: Vec<BackendSpec>,
        backends: HashMap<String, Arc<dyn Translator>>,
        clock: Arc<dyn Clock>,
        sleeper: Arc<dyn Sleeper>,
        rand: Arc<dyn Fn() -> f64 + Send + Sync>,
    ) -> Result<Self, RouterConfigError> {
        let specs: HashMap<String, BackendSpec> =
            specs.into_iter().map(|s| (s.name.clone(), s)).collect();
        // R-B1：传输安全校验只管被任务引用的后端（主/备）；没被引用的后端（例如留着没用的 http:// 局域网地址）
        // 不能拖垮整条翻译链路，否则设置页只会显示“还没配置 AI 服务”而看不出原因。
        let referenced: std::collections::HashSet<&str> = cfg
            .tasks
            .iter()
            .flat_map(|(_, r)| std::iter::once(r.primary.as_str()).chain(r.fallback.as_deref()))
            .collect();
        for s in specs
            .values()
            .filter(|s| referenced.contains(s.name.as_str()))
        {
            if s.is_local() && !is_loopback(&s.base_url) {
                return Err(RouterConfigError::NonLoopbackLocal(s.name.clone()));
            }
            let url = s.base_url.trim();
            if !s.is_local()
                && !url.is_empty()
                && !url.to_ascii_lowercase().starts_with("https://")
                && !is_loopback(url)
            {
                return Err(RouterConfigError::InsecureCloud(s.name.clone()));
            }
        }
        let get = |n: &str| -> Result<&BackendSpec, RouterConfigError> {
            match (specs.get(n), backends.contains_key(n)) {
                (Some(s), true) => Ok(s),
                _ => Err(RouterConfigError::UnknownBackend(n.to_string())),
            }
        };
        let mut routes = HashMap::new();
        for (task, r) in &cfg.tasks {
            let p = get(&r.primary)?;
            let ok = match r.mode {
                Mode::Cloud => !p.is_local(),
                Mode::Local => p.is_local(),
                Mode::PrimaryFallback => match &r.fallback {
                    Some(f) => get(f)?.name != p.name,
                    None => false,
                },
            };
            if !ok {
                return Err(RouterConfigError::ModeMismatch(*task));
            }
            routes.insert(*task, r.clone());
        }
        Ok(Self {
            cfg,
            routes,
            specs,
            backends,
            clock,
            sleeper,
            rand,
            breakers: Mutex::new(HashMap::new()),
            states: Mutex::new(HashMap::new()),
            events: Mutex::new(Vec::new()),
            breaker_open: Mutex::new(false),
            net: Mutex::new(Net {
                online: true,
                generation: 0,
                kind: None,
            }),
            budget: None,
            usage: None,
        })
    }

    /// 接入预算：每次成功调用先记账再检查 `llm.budget`；到上限按 `on_cap` 与降级阶梯处理。
    pub fn with_budget(mut self, guard: Arc<BudgetGuard>) -> Self {
        self.budget = Some(guard);
        self
    }

    /// 接入 usage 落库（只含 task/backend/model/token 数，无文本）。
    pub fn with_usage_sink(mut self, sink: Arc<dyn UsageSink>) -> Self {
        self.usage = Some(sink);
        self
    }

    /// 预算降级：到上限后纪要/背景（及 on_cap≠continue 时的翻译）不再调用云后端；
    /// 阶梯 3 起优先用本地；到上限且链里无本地时，若有系统翻译备用则改走系统翻译（免费）。
    /// 返回 `Err` 表示拦截，`Ok(Some(b))` 表示改走后端 b。
    fn budget_gate(&self, task: Task, r: &TaskRoute) -> Result<Option<String>, TranslateError> {
        let Some(g) = &self.budget else {
            return Ok(None);
        };
        // 系统翻译完全免费、离线，不受预算上限影响。
        if self
            .specs
            .get(&r.primary)
            .is_some_and(BackendSpec::is_system_mt)
        {
            return Ok(None);
        }
        let blocked = g.blocks(task);
        if !blocked && !g.prefer_local() {
            return Ok(None);
        }
        let is_local = |n: &str| self.specs.get(n).is_some_and(BackendSpec::is_local);
        let chain = || std::iter::once(r.primary.as_str()).chain(r.fallback.as_deref());
        let local = chain().find(|n| is_local(n));
        match local {
            // 主后端本身是本地：走常规路径（本地不产生费用）。
            Some(n) if n == r.primary => Ok(None),
            Some(n) => Ok(Some(n.to_string())),
            // 本地不可用时按「本地备用 > 系统翻译 > 报错」继续降级；system_mt 不在链里才拦截。
            None if blocked => {
                match chain().find(|n| self.specs.get(*n).is_some_and(BackendSpec::is_system_mt)) {
                    Some(n) => Ok(Some(n.to_string())),
                    None => Err(budget_cap_error()),
                }
            }
            None => Ok(None),
        }
    }

    fn account(&self, task: Task, backend: &str, req: &TranslateRequest, out: &str) {
        let Some(spec) = self.specs.get(backend) else {
            return;
        };
        // 系统翻译不产生 token 费用，不写 usage、不计预算。
        if spec.is_system_mt() {
            return;
        }
        let in_tokens = estimate_tokens(&req.system)
            + estimate_tokens(&req.text)
            + req
                .context
                .iter()
                .map(|c| estimate_tokens(&c.src) + estimate_tokens(&c.dst))
                .sum::<i64>();
        let rec = UsageRecord {
            ts_ms: self.budget.as_ref().map_or_else(
                || i64::try_from(self.clock.now_ms()).unwrap_or(i64::MAX),
                |g| g.now_ms(),
            ),
            task,
            backend: backend.to_string(),
            model: spec.model.clone(),
            local: spec.is_local(),
            in_tokens,
            out_tokens: estimate_tokens(out),
        };
        if let Some(u) = &self.usage {
            u.record(&rec);
        }
        if let Some(g) = &self.budget {
            g.record(&rec);
            let mut ev = lk(&self.events);
            for n in g.drain_notices() {
                ev.push(match n {
                    BudgetNotice::Warn(scope) => RouterEvent::BudgetWarn { scope },
                    BudgetNotice::Exceeded(scope) => RouterEvent::BudgetExceeded { scope },
                });
            }
        }
    }

    // ---- 外部输入 ----

    /// NetworkPath 事件：离线时云后端不发请求（直接 E_TR_NET reason=offline），本地后端不受影响。
    /// 路径变化（含 Wi-Fi/VPN 切换）会让在途请求在失败后重发一次。
    pub fn set_online(&self, online: bool) {
        let mut n = lk(&self.net);
        if n.online != online {
            n.online = online;
            n.generation += 1;
        }
    }

    /// NetworkPath 事件喂入点：真实事件由 platform 提供（`PlatformEvent::NetworkChanged(path)`），
    /// app 层把每个事件原样转给这里；初始状态也可用 `Platform::network_path()` 喂一次。
    /// 在线状态变化 → 同 [`Self::set_online`]；仍在线但链路类型变化（Wi-Fi↔有线）→ 同 [`Self::network_path_changed`]。
    pub fn on_network_path(&self, path: &NetworkPath) {
        let mut n = lk(&self.net);
        if n.online != path.online {
            n.online = path.online;
            n.generation += 1;
        } else if path.online && n.kind.is_some_and(|k| k != path.kind) {
            n.generation += 1;
        }
        n.kind = Some(path.kind);
    }

    /// 预算降级阶梯 ≥2：翻译/纪要的调用方应缩短上下文并关闭背景注入（未接预算恒为 false）。
    /// 调用方在组装 prompt 前读取；路由层不替调用方改请求。
    pub fn shrink_context(&self) -> bool {
        self.budget.as_ref().is_some_and(|g| g.shrink_context())
    }

    /// 预算快照（对应 ipc `usage_update`；未接预算为 None）。
    pub fn budget_snapshot(&self) -> Option<BudgetSnapshot> {
        self.budget.as_ref().map(|g| g.snapshot())
    }

    /// 在线但网络路径变化（Wi-Fi↔有线、VPN 开关）。
    pub fn network_path_changed(&self) {
        lk(&self.net).generation += 1;
    }

    /// 配置变更/用户点“重试”：复位全部熔断器与失败计数。
    pub fn reset_breakers(&self) {
        lk(&self.breakers).clear();
        for s in lk(&self.states).values_mut() {
            s.failures = 0;
        }
        self.sync_breaker_flag(&mut lk(&self.breakers));
    }

    /// 定时复核熔断标志（R-B5）：`Open` 冷却结束进入半开后若没有新请求，标志不会自己变；
    /// app 周期性调用它，冷却结束时发出 `BreakerChanged{open:false}`，前端“熔断中”随之撤下。
    pub fn poll_breaker(&self) {
        self.sync_breaker_flag(&mut lk(&self.breakers));
    }

    /// 重算“翻译熔断是否打开”，变化时登记 [`RouterEvent::BreakerChanged`]（调用方持有 `breakers` 锁）。
    fn sync_breaker_flag(&self, map: &mut HashMap<(Task, String), CircuitBreaker<SharedClock>>) {
        let open = map
            .iter_mut()
            .any(|((t, _), b)| *t == Task::Translate && b.state() == BreakerState::Open);
        let mut last = lk(&self.breaker_open);
        if *last != open {
            *last = open;
            lk(&self.events).push(RouterEvent::BreakerChanged { open });
        }
    }

    /// 用户点“切回主后端”：复位全部熔断/失败计数，并把仍在备用后端的任务立即切回主后端
    /// （不等驻留时间与连续探测成功；发 `Recovered` 事件）。返回被切回的任务数。
    pub fn switch_to_primary(&self) -> usize {
        self.reset_breakers();
        let mut n = 0;
        for (task, r) in &self.routes {
            let on_fallback = lk(&self.states)
                .get(task)
                .is_some_and(|s| s.active == Active::Fallback);
            if on_fallback {
                self.set_active(*task, Active::Primary, SwitchReason::Recovered, r);
                n += 1;
            }
        }
        n
    }

    pub fn drain_events(&self) -> Vec<RouterEvent> {
        std::mem::take(&mut *lk(&self.events))
    }

    /// 当前该任务实际使用的后端名。
    pub fn active_backend(&self, task: Task) -> Option<String> {
        let r = self.routes.get(&task)?;
        let active = lk(&self.states)
            .get(&task)
            .map_or(Active::Primary, |s| s.active);
        Some(match (active, &r.fallback) {
            (Active::Fallback, Some(f)) => f.clone(),
            _ => r.primary.clone(),
        })
    }

    /// 当前该任务的实际路由快照（实际后端、主备、是否回落、最近一次切换）。
    pub fn route_snapshot(&self, task: Task) -> Option<RouteSnapshot> {
        let r = self.routes.get(&task)?;
        let st = lk(&self.states);
        let s = st.get(&task);
        let on_fallback = s.is_some_and(|s| s.active == Active::Fallback);
        let active = match (on_fallback, &r.fallback) {
            (true, Some(f)) => f.clone(),
            _ => r.primary.clone(),
        };
        Some(RouteSnapshot {
            active,
            primary: r.primary.clone(),
            fallback: r.fallback.clone(),
            on_fallback,
            last_switch: s.and_then(|s| s.last_switch.clone()),
        })
    }

    // ---- 路由 ----

    pub async fn route(
        &self,
        task: Task,
        req: &TranslateRequest,
    ) -> Result<TranslateResponse, TranslateError> {
        self.route_with(task, req, None).await
    }

    /// 流式路由：与 [`Self::route`] 同一套预算闸/主备/熔断，但每个后端只发**单次**流式尝试（不在内部重试：
    /// 重试与降级由上层 `stream::translate_speak` 统一做，预算才算得准）。
    pub async fn route_stream(
        &self,
        task: Task,
        req: &TranslateRequest,
        sink: &dyn StreamSink,
        opts: StreamOpts,
    ) -> Result<TranslateResponse, TranslateError> {
        self.route_with(task, req, Some((sink, opts))).await
    }

    /// 积压降级直连（`translate.backlog.fast_model`）：把这次翻译固定发到配置里的某个后端，
    /// 仍走与常规路由相同的离线门禁/熔断/重试/用量记账；预算闸命中时按 `budget_gate` 的结果改走本地/系统翻译或报错。
    pub async fn route_backend(
        &self,
        task: Task,
        backend: &str,
        req: &TranslateRequest,
    ) -> Result<TranslateResponse, TranslateError> {
        let Some(r) = self.routes.get(&task) else {
            return Err(TranslateError::new(TrKind::Unconfigured).with_detail("reason=no_route"));
        };
        if let Some(b) = self.budget_gate(task, r)? {
            return self.call(task, &b, req, None).await;
        }
        self.call(task, backend, req, None).await
    }

    /// 预热当前任务活跃后端的连接（不发任何文本；离线时云后端跳过）。
    pub async fn warm(&self, task: Task) {
        let Some(r) = self.routes.get(&task) else {
            return;
        };
        let name = match (&r.fallback, lk(&self.states).get(&task).map(|s| s.active)) {
            (Some(fb), Some(Active::Fallback)) => fb.clone(),
            _ => r.primary.clone(),
        };
        let is_cloud = self.specs.get(&name).is_some_and(BackendSpec::is_cloud);
        if is_cloud && !lk(&self.net).online {
            return;
        }
        if let Ok(t) = self.translator_of(&name) {
            t.warm().await;
        }
    }

    async fn route_with(
        &self,
        task: Task,
        req: &TranslateRequest,
        st: Stream<'_>,
    ) -> Result<TranslateResponse, TranslateError> {
        let Some(r) = self.routes.get(&task) else {
            return Err(TranslateError::new(TrKind::Unconfigured).with_detail("reason=no_route"));
        };
        if let Some(b) = self.budget_gate(task, r)? {
            return self.call(task, &b, req, st).await;
        }
        match r.mode {
            Mode::Cloud | Mode::Local => self.call(task, &r.primary, req, st).await,
            Mode::PrimaryFallback => self.route_pf(task, r, req, st).await,
        }
    }

    /// 绑定任务的 `Translator` 视图，供上层按 trait 使用。
    pub fn translator(self: &Arc<Self>, task: Task) -> RoutedTranslator {
        RoutedTranslator {
            router: Arc::clone(self),
            task,
        }
    }

    fn fallback_allowed(&self, primary: &str, fallback: &str) -> bool {
        let (Some(p), Some(f)) = (self.specs.get(primary), self.specs.get(fallback)) else {
            return false;
        };
        // 严格本地：本地主后端故障不得回落云。
        !(self.cfg.never_cloud_fallback && p.is_local() && !f.is_local())
    }

    fn set_active(&self, task: Task, to: Active, reason: SwitchReason, r: &TaskRoute) {
        let (Some(fb), now) = (r.fallback.as_ref(), self.clock.now_ms()) else {
            return;
        };
        let (from, to_name) = match to {
            Active::Fallback => (r.primary.clone(), fb.clone()),
            Active::Primary => (fb.clone(), r.primary.clone()),
        };
        {
            let mut st = lk(&self.states);
            let s = st.entry(task).or_insert_with(new_state);
            s.active = to;
            s.failures = 0;
            s.probe_ok = 0;
            s.switched_at = Some(now);
            s.last_switch = Some(RouteSwitchInfo {
                from: from.clone(),
                to: to_name.clone(),
                reason,
                at_ms: now,
            });
        }
        lk(&self.events).push(RouterEvent::BackendSwitched {
            task,
            from,
            to: to_name,
            reason,
        });
    }

    fn dwell_ok(&self, task: Task) -> bool {
        let now = self.clock.now_ms();
        lk(&self.states)
            .get(&task)
            .and_then(|s| s.switched_at)
            .is_none_or(|t| now.saturating_sub(t) >= self.cfg.min_dwell_ms)
    }

    async fn route_pf(
        &self,
        task: Task,
        r: &TaskRoute,
        req: &TranslateRequest,
        st: Stream<'_>,
    ) -> Result<TranslateResponse, TranslateError> {
        let Some(fb) = r.fallback.as_deref() else {
            return self.call(task, &r.primary, req, st).await;
        };
        let active = lk(&self.states)
            .get(&task)
            .map_or(Active::Primary, |s| s.active);
        if active == Active::Fallback {
            return self.call(task, fb, req, st).await;
        }
        let allowed = self.fallback_allowed(&r.primary, fb);
        let primary_is_cloud = self
            .specs
            .get(&r.primary)
            .is_some_and(BackendSpec::is_cloud);
        // 离线且主后端是云：确定不可用，立即改走备用（无需等 3 次失败）。
        if !lk(&self.net).online && primary_is_cloud && allowed && self.dwell_ok(task) {
            self.set_active(task, Active::Fallback, SwitchReason::Offline, r);
            return self.call(task, fb, req, st).await;
        }
        match self.call(task, &r.primary, req, st).await {
            Ok(resp) => {
                if let Some(s) = lk(&self.states).get_mut(&task) {
                    s.failures = 0;
                }
                Ok(resp)
            }
            Err(e) => {
                let breaker_open = e.kind == TrKind::BreakerOpen;
                let failures = {
                    let mut st = lk(&self.states);
                    let s = st.entry(task).or_insert_with(new_state);
                    if !breaker_open {
                        s.failures += 1;
                    }
                    s.failures
                };
                let should = breaker_open || failures >= self.cfg.failover_threshold;
                if should && allowed && self.dwell_ok(task) {
                    let why = if breaker_open {
                        SwitchReason::BreakerOpen
                    } else {
                        SwitchReason::Failures
                    };
                    self.set_active(task, Active::Fallback, why, r);
                    return self.call(task, fb, req, st).await;
                }
                // 严格本地：本地主后端持续故障且被禁止回落云 → E_TR_LOCAL_DOWN。
                if should && !allowed && self.cfg.never_cloud_fallback && !primary_is_cloud {
                    let mut le = TranslateError::new(TrKind::LocalDown);
                    le.detail = e.detail.clone();
                    return Err(le);
                }
                Err(e)
            }
        }
    }

    /// 备用期间探测主后端（由上层定时器调用）。到点才真正发探测；返回 Some(是否成功)，未到点/不适用返回 None。
    /// 探测用固定短文本，不带用户文本；单次不重试；成功连续达 N 次（且满足最短驻留）才回切。
    pub async fn probe_primary(&self, task: Task) -> Option<bool> {
        let r = self.routes.get(&task)?;
        if r.mode != Mode::PrimaryFallback {
            return None;
        }
        let now = self.clock.now_ms();
        {
            let st = lk(&self.states);
            let s = st.get(&task)?;
            if s.active != Active::Fallback {
                return None;
            }
            if s.last_probe_at
                .is_some_and(|t| now.saturating_sub(t) < self.cfg.probe_interval_ms)
            {
                return None;
            }
        }
        let primary = &r.primary;
        let is_cloud = self.specs.get(primary).is_some_and(BackendSpec::is_cloud);
        if is_cloud && !lk(&self.net).online {
            return None;
        }
        if !self.breaker_allow(task, primary) {
            return None;
        }
        if let Some(s) = lk(&self.states).get_mut(&task) {
            s.last_probe_at = Some(now);
        }
        // breaker_allow 已占用（半开）探测名额：这里直接发请求，不得再次 allow（否则自锁）。
        let ok = self
            .attempt_admitted(task, primary, &probe_request())
            .await
            .is_ok();
        let promote = {
            let mut st = lk(&self.states);
            let s = st.entry(task).or_insert_with(new_state);
            if ok {
                s.probe_ok += 1;
            } else {
                s.probe_ok = 0;
            }
            s.probe_ok >= self.cfg.failback_successes
        };
        if promote && self.dwell_ok(task) {
            self.set_active(task, Active::Primary, SwitchReason::Recovered, r);
        }
        Some(ok)
    }

    /// 会前预检：对任务涉及的每个后端各发一次小翻译请求（单次，不重试，不走熔断统计之外的状态）。
    pub async fn preflight(&self, task: Task) -> Vec<PreflightItem> {
        let Some(r) = self.routes.get(&task) else {
            return Vec::new();
        };
        let mut names = vec![r.primary.clone()];
        if r.mode == Mode::PrimaryFallback {
            names.extend(r.fallback.clone());
        }
        let mut out = Vec::new();
        for n in names {
            let is_cloud = self.specs.get(&n).is_some_and(BackendSpec::is_cloud);
            let res = if is_cloud && !lk(&self.net).online {
                Err(net_error(NetFault::Offline))
            } else {
                self.single_attempt(task, &n, &probe_request()).await
            };
            out.push(PreflightItem {
                backend: n,
                result: res.map(|_| ()).map_err(|e| e.code()),
            });
        }
        out
    }

    // ---- 单后端调用 ----

    fn breaker_allow(&self, task: Task, backend: &str) -> bool {
        let mut b = lk(&self.breakers);
        self.breaker_of(&mut b, task, backend).allow()
    }

    fn breaker_of<'a>(
        &self,
        map: &'a mut HashMap<(Task, String), CircuitBreaker<SharedClock>>,
        task: Task,
        backend: &str,
    ) -> &'a mut CircuitBreaker<SharedClock> {
        map.entry((task, backend.to_string())).or_insert_with(|| {
            CircuitBreaker::new(self.cfg.breaker, SharedClock(Arc::clone(&self.clock)))
        })
    }

    fn record(&self, task: Task, backend: &str, res: &Result<TranslateResponse, TranslateError>) {
        let mut b = lk(&self.breakers);
        let br = self.breaker_of(&mut b, task, backend);
        match res {
            Ok(_) => br.record_success(),
            Err(e) if e.counts_for_breaker() => br.record_failure(),
            // 配置/额度类错误不计失败，但已放行的半开探测名额要释放。
            Err(_) => br.cancel_probe(),
        }
        self.sync_breaker_flag(&mut b);
    }

    fn translator_of(&self, backend: &str) -> Result<&Arc<dyn Translator>, TranslateError> {
        self.backends
            .get(backend)
            .ok_or_else(|| TranslateError::new(TrKind::Unconfigured))
    }

    fn stamp(&self, backend: &str, mut resp: TranslateResponse) -> TranslateResponse {
        // 系统翻译后端名/模型如实写 `system_mt`，不被配置键名覆盖。
        if self
            .specs
            .get(backend)
            .is_some_and(BackendSpec::is_system_mt)
        {
            resp.backend = "system_mt".to_string();
            resp.model = "system_mt".to_string();
            return resp;
        }
        resp.backend = backend.to_string();
        if let Some(s) = self.specs.get(backend) {
            if !s.model.is_empty() {
                resp.model = s.model.clone();
            }
        }
        resp
    }

    /// 单次尝试（无重试），走熔断；用于探测与预检。
    async fn single_attempt(
        &self,
        task: Task,
        backend: &str,
        req: &TranslateRequest,
    ) -> Result<TranslateResponse, TranslateError> {
        if !self.breaker_allow(task, backend) {
            return Err(TranslateError::new(TrKind::BreakerOpen));
        }
        self.attempt_admitted(task, backend, req).await
    }

    /// 已通过 `breaker_allow` 的单次尝试（不再次占名额）。
    async fn attempt_admitted(
        &self,
        task: Task,
        backend: &str,
        req: &TranslateRequest,
    ) -> Result<TranslateResponse, TranslateError> {
        let t = match self.translator_of(backend) {
            Ok(t) => t,
            Err(e) => {
                let mut b = lk(&self.breakers);
                self.breaker_of(&mut b, task, backend).cancel_probe();
                return Err(e);
            }
        };
        let res = t.translate(req).await.map(|r| self.stamp(backend, r));
        self.record(task, backend, &res);
        res
    }

    /// 带重试 + 熔断的调用。离线时云后端不发请求。网络路径在请求期间变化且因网络/超时失败，则重发一次（不计失败）。
    async fn call(
        &self,
        task: Task,
        backend: &str,
        req: &TranslateRequest,
        st: Stream<'_>,
    ) -> Result<TranslateResponse, TranslateError> {
        let is_cloud = self.specs.get(backend).is_some_and(BackendSpec::is_cloud);
        if is_cloud && !lk(&self.net).online {
            return Err(net_error(NetFault::Offline));
        }
        if !self.breaker_allow(task, backend) {
            return Err(TranslateError::new(TrKind::BreakerOpen));
        }
        let t = self.translator_of(backend)?;
        let mut resent = false;
        loop {
            let gen_before = lk(&self.net).generation;
            // 流式：单次尝试（重试/降级由上层统一做）；非流式：沿用配置的重试策略。
            let policy = if st.is_some() {
                RetryPolicy {
                    max_retries: 0,
                    ..self.cfg.retry
                }
            } else {
                self.cfg.retry
            };
            let (res, _retries) = run_with_retry(
                &policy,
                self.sleeper.as_ref(),
                || (self.rand)(),
                |_| async move {
                    match st {
                        Some((sink, opts)) => t.translate_stream(req, sink, opts).await,
                        None => t.translate(req).await,
                    }
                },
            )
            .await;
            let path_changed = lk(&self.net).generation != gen_before;
            if let Err(e) = &res {
                if path_changed && !resent && matches!(e.kind, TrKind::Net | TrKind::Timeout) {
                    resent = true;
                    continue;
                }
            }
            let res = res.map(|r| self.stamp(backend, r));
            self.record(task, backend, &res);
            if let Ok(r) = &res {
                self.account(task, backend, req, &r.text);
            }
            return res;
        }
    }
}

impl LlmRouter {
    /// 设置页“测试连接”：对**指定后端**（不必是当前路由的后端）单次真翻；不重试、不走熔断与预算闸、不改变主备状态
    /// （测试失败不应把会议路由推向备用）。云后端离线时不发请求（`E_TR_NET reason=offline`）。
    /// 成功才按任务 `Translate` 记 usage（走同一落库与预算记账，见 [`Self::account`]）。
    /// 测试连接的这一句（固定样例句，极少 token）**计入**预算累计：口径待产品确认（P3-v2-11-4，已核对并记录；
    /// 影响很小——样例句只有几个 token，且用户主动点才发生）。若以后要不计入，把这里的 `account` 去掉即可。
    pub async fn test_backend(
        &self,
        backend: &str,
        req: &TranslateRequest,
    ) -> Result<TranslateResponse, TranslateError> {
        let Some(spec) = self.specs.get(backend) else {
            return Err(TranslateError::new(TrKind::Unconfigured).with_detail("reason=no_backend"));
        };
        if spec.is_cloud() && !lk(&self.net).online {
            return Err(net_error(NetFault::Offline));
        }
        let t = self.translator_of(backend)?;
        let resp = t.translate(req).await.map(|r| self.stamp(backend, r))?;
        self.account(Task::Translate, backend, req, &resp.text);
        Ok(resp)
    }

    /// 测试连接（流式）：与 [`Self::test_backend`] 同一豁免路径，只是经后端流式接口发出，
    /// 让调用方能在首段增量回调处量首 token（N-1119）。
    pub async fn test_backend_stream(
        &self,
        backend: &str,
        req: &TranslateRequest,
        sink: &dyn StreamSink,
        opts: StreamOpts,
    ) -> Result<TranslateResponse, TranslateError> {
        let Some(spec) = self.specs.get(backend) else {
            return Err(TranslateError::new(TrKind::Unconfigured).with_detail("reason=no_backend"));
        };
        if spec.is_cloud() && !lk(&self.net).online {
            return Err(net_error(NetFault::Offline));
        }
        let t = self.translator_of(backend)?;
        let resp = t
            .translate_stream(req, sink, opts)
            .await
            .map(|r| self.stamp(backend, r))?;
        self.account(Task::Translate, backend, req, &resp.text);
        Ok(resp)
    }

    /// 绑定到某个后端的“测试连接”视图，供 `conn_test::connection_test` 按 trait 使用。
    pub fn backend_probe(self: &Arc<Self>, backend: &str) -> BackendProbe {
        BackendProbe {
            router: Arc::clone(self),
            backend: backend.to_string(),
        }
    }
}

/// [`LlmRouter::test_backend`] 的 `Translator` 视图。
pub struct BackendProbe {
    router: Arc<LlmRouter>,
    backend: String,
}

impl Translator for BackendProbe {
    fn translate<'a>(
        &'a self,
        req: &'a TranslateRequest,
    ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
        Box::pin(async move { self.router.test_backend(&self.backend, req).await })
    }

    fn translate_stream<'a>(
        &'a self,
        req: &'a TranslateRequest,
        sink: &'a dyn StreamSink,
        opts: StreamOpts,
    ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
        Box::pin(async move {
            self.router
                .test_backend_stream(&self.backend, req, sink, opts)
                .await
        })
    }
}

fn new_state() -> TaskState {
    TaskState {
        active: Active::Primary,
        failures: 0,
        switched_at: None,
        probe_ok: 0,
        last_probe_at: None,
        last_switch: None,
    }
}

/// 探测/预检用的固定短请求（不含用户文本）。
fn probe_request() -> TranslateRequest {
    TranslateRequest {
        id: UtteranceId(0),
        chain: Chain::Speak,
        src_lang: Lang::new("en"),
        dst_lang: Lang::new("zh"),
        text: crate::conn_test::TEST_TEXT.to_string(),
        speaker: None,
        context: Vec::new(),
        system: "Translate the user text. Output only the translation.".to_string(),
        max_tokens: 64,
        fixes: false,
    }
}

/// 绑定到某个任务的路由视图。
pub struct RoutedTranslator {
    router: Arc<LlmRouter>,
    task: Task,
}

impl Translator for RoutedTranslator {
    fn translate<'a>(
        &'a self,
        req: &'a TranslateRequest,
    ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
        Box::pin(async move { self.router.route(self.task, req).await })
    }

    fn translate_stream<'a>(
        &'a self,
        req: &'a TranslateRequest,
        sink: &'a dyn StreamSink,
        opts: StreamOpts,
    ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
        Box::pin(async move { self.router.route_stream(self.task, req, sink, opts).await })
    }

    fn warm(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move { self.router.warm(self.task).await })
    }
}

/// 流式调用上下文（`None` = 普通非流式）。
type Stream<'a> = Option<(&'a dyn StreamSink, StreamOpts)>;

#[cfg(test)]
mod tests;
