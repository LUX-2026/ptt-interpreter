//! 翻译侧胶水（W7）：按配置构建全部真实后端 + 路由器，供旁听/发言 actor 共用。
//!
//! - **后端**：`tuning::backend_specs` 给出 `llm.backends`，每个后端一个 `GenaiTranslator`（云后端取 `api_key`，
//!   密钥只读本地配置、只以 `Secret` 进入内存，不进日志/事件；缺 Key 的后端换成“未配置”占位，翻译时得到
//!   `E_TR_UNCONFIGURED`，而不是让整个路由器构建失败）；
//! - **路由器**：`tuning::router_config`（任务路由、`never_cloud_fallback`、`translate.max_retries`）+ 预算守卫
//!   （按库里用量 seed）+ 用量落库（`StoreUsageSink`）；时钟/睡眠/抖动用真实实现（tokio 时间、`fastrand`）；
//! - **翻译句柄**：[`RoutedHub`] 实现 `Translator`，装进 `Services::translator`（`SwappableTranslator`）。每次翻译前读
//!   `shrink_context()`（预算降级阶梯 ≥2 时只带最近 1 句上下文），翻译后取出路由器事件交给 [`LlmEvents`]
//!   （`BackendSwitched`/`BudgetExceeded`→状态机，用量变化→`usage_update`）；
//! - **网络**：`PlatformEvent::NetworkChanged` → [`LlmHub::on_network_path`]；重建路由器后复用最近一次网络状态；
//! - **配置热更新**：[`LlmLifecycle`]（`PipelineHandle::configure`）比较 `llm.*`/`translate.max_retries` 子树，变了才重建；
//! - **纪要**：[`MinutesAdapter`] 把同一个路由器适配成 `ptt_minutes::MinutesLlm`。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use ptt_core::{Action, Chain, Config, ErrorCode};
use ptt_minutes::{
    BoxFuture as MinBoxFuture, LlmError, LlmErrorKind, LlmRequest, LlmTask, MinutesLlm,
};
use ptt_platform::NetworkPath;
use ptt_translate::budget::{BudgetGuard, Pricing};
use ptt_translate::completion::{CompletionFailure, RoutedCompleter};
use ptt_translate::genai_backend::GenaiTranslator;
use ptt_translate::local::{detect, LocalKind, LocalState, LocalStatus};
use ptt_translate::router::{
    BackendSpec, LlmRouter, Mode, RouterConfig, RouterConfigError, RouterEvent, Task, TaskRoute,
};
use ptt_translate::secret::Secret;
use ptt_translate::system_mt::{SystemMtRoute, SystemMtTranslator};
use ptt_translate::tuning;
use ptt_translate::{
    BoxFuture, Clock, Sleeper, TranslateError, TranslateRequest, TranslateResponse, Translator,
};

use super::pipeline::PipelineHandle;
use super::translator::{
    SchemeProbe, SchemeState, SchemeTranslator, SwappableTranslator, UnconfiguredTranslator,
};
use super::usage::{budget_config_of, local_tz_offset_min, usage_records, StoreUsageSink};
use super::SharedStore;

/// 路由器事件出口（`AppState` 建好后绑定；之前的事件静默丢弃——装配期不应有翻译）。
pub trait LlmEvents: Send + Sync {
    /// 路由器吐出的事件（`BackendSwitched`/`BudgetWarn`/`BudgetExceeded`）。
    fn router_event(&self, e: RouterEvent);
    /// 一次翻译完成（用量可能变化；实现方自行节流）。
    fn usage_changed(&self) {}
}

/// 后绑定的事件出口。
#[derive(Default)]
pub struct LlmEventsSlot(RwLock<Option<Arc<dyn LlmEvents>>>);

impl LlmEventsSlot {
    pub fn bind(&self, e: Arc<dyn LlmEvents>) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = Some(e);
    }
    fn get(&self) -> Option<Arc<dyn LlmEvents>> {
        self.0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// 真睡眠（路由器退避/探测间隔）。
#[derive(Debug, Default, Clone, Copy)]
pub struct TokioSleeper;

impl Sleeper for TokioSleeper {
    fn sleep(&self, ms: u64) -> BoxFuture<'_, ()> {
        Box::pin(tokio::time::sleep(std::time::Duration::from_millis(ms)))
    }
}

/// 预算降级阶梯 ≥2 时翻译只带最近 1 句上下文（路由层不替调用方改请求，见 `LlmRouter::shrink_context`）。
const SHRUNK_CONTEXT_TURNS: usize = 1;

/// 会后总结单次请求超时：整场转写 + 一整篇输出，远长于翻译一句（`llm.tasks.translate.timeout_s` 3–60 秒）。
/// 与翻译分开建路由器，避免把翻译的超时口径改大。
const SUMMARY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(180);

fn shrink(req: &TranslateRequest) -> TranslateRequest {
    let mut r = req.clone();
    let n = r.context.len();
    if n > SHRUNK_CONTEXT_TURNS {
        r.context.drain(..n - SHRUNK_CONTEXT_TURNS);
    }
    r
}

/// 绑定当前路由器的翻译句柄（任务 = Translate）。
pub struct RoutedHub {
    router: Arc<LlmRouter>,
    events: Arc<LlmEventsSlot>,
    /// `translate.backlog.fast_model` 的运行时闸（L4 切换/恢复）。
    fast: Arc<FastModelGate>,
}

/// 快速模型目标（配置元数据：后端名 + 模型名，不含任何文本）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct FastTarget {
    backend: String,
    model: String,
}

/// 积压降级的运行时开关：路由重建时更新目标，旁听 actor 按积压档位切 active。
/// 目标为空（未配置/后端缺失/模型名与后端不符）时不降级，沿用主模型。
#[derive(Default)]
pub struct FastModelGate {
    target: RwLock<Option<FastTarget>>,
    active: AtomicBool,
}

impl FastModelGate {
    /// `translate.backlog.fast_model` → 可用目标：后端必须在 `llm.backends` 里，且模型名与后端配置的
    /// `model` 一致（路由器按后端建 translator，无法按请求换模型）；不满足就视为不可用。
    fn target_of(cfg: &Config, specs: &[ptt_translate::router::BackendSpec]) -> Option<FastTarget> {
        let fm = cfg
            .get_str("translate.backlog.fast_model")
            .and_then(tuning::parse_fast_model)?;
        let Some(spec) = specs.iter().find(|s| s.name == fm.backend) else {
            tracing::warn!(
                target: "ptt::translate",
                stage = "fast_model",
                backend = %fm.backend,
                "fast_model backend not found in llm.backends; staying on primary"
            );
            return None;
        };
        if spec.model != fm.model {
            tracing::warn!(
                target: "ptt::translate",
                stage = "fast_model",
                backend = %fm.backend,
                "fast_model model does not match backend model; staying on primary"
            );
            return None;
        }
        Some(FastTarget {
            backend: fm.backend,
            model: fm.model,
        })
    }

    fn set_target(&self, target: Option<FastTarget>) {
        *self.target.write().unwrap_or_else(PoisonError::into_inner) = target;
    }

    fn active_backend(&self) -> Option<String> {
        if !self.active.load(Ordering::SeqCst) {
            return None;
        }
        self.target
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|t| t.backend.clone())
    }

    /// 档位变化时切/恢复；只在状态真的变化时写一条结构化日志（无识别/翻译文本）。
    fn set_active(&self, active: bool) {
        if self.active.swap(active, Ordering::SeqCst) == active {
            return;
        }
        let Some(t) = self
            .target
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        else {
            return;
        };
        if active {
            tracing::info!(
                target: "ptt::translate",
                stage = "fast_model",
                backend = %t.backend,
                model = %t.model,
                "backlog L4: switched to fast model"
            );
        } else {
            tracing::info!(
                target: "ptt::translate",
                stage = "fast_model",
                backend = %t.backend,
                model = %t.model,
                "backlog recovered: back to primary model"
            );
        }
    }
}

impl Translator for RoutedHub {
    fn translate<'a>(
        &'a self,
        req: &'a TranslateRequest,
    ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
        Box::pin(async move {
            let shrunk;
            let r = if self.router.shrink_context() && !req.is_raw() {
                shrunk = shrink(req);
                &shrunk
            } else {
                req
            };
            let res = match self.fast.active_backend() {
                Some(b) => self.router.route_backend(Task::Translate, &b, r).await,
                None => self.router.route(Task::Translate, r).await,
            };
            if let Some(ev) = self.events.get() {
                for e in self.router.drain_events() {
                    ev.router_event(e);
                }
                ev.usage_changed();
            }
            res
        })
    }

    fn set_fast_model(&self, active: bool) {
        self.fast.set_active(active);
    }

    /// 预热只作用于本任务当前主/备用后端（评审 P2-9：此前 RoutedHub 没转发，链路在这里断）。
    fn warm(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move { self.router.warm(Task::Translate).await })
    }
}

/// “测试连接”的结果（不含 URL、响应体与密钥）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendTest {
    pub ok: bool,
    pub ms: u64,
    pub code: Option<ErrorCode>,
    /// 首段译文增量的实测毫秒数（N-1119，供能力报告“翻译接口响应”）；失败/超时为 `None`。
    pub first_token_ms: Option<u64>,
}

impl BackendTest {
    fn failed(code: ErrorCode) -> Self {
        Self {
            ok: false,
            ms: 0,
            code: Some(code),
            first_token_ms: None,
        }
    }
}

/// `connection_test` 的日志出口：只写一行“后端=占位/ok/耗时/错误码”，不含测试文本、响应与密钥。
struct TraceSink;

impl ptt_translate::conn_test::LogSink for TraceSink {
    fn log(&self, line: &str) {
        tracing::info!(target: "ptt::app", "{line}");
    }
}

/// 构建结果（给日志/测试；不含密钥与文本）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Built {
    /// 路由器就绪。
    Ready,
    /// 配置不合法（模式与后端不符/本地后端非回环/未知后端）：翻译句柄退回“未配置”。
    Invalid,
    /// 构建期间有更新的配置意图已登记/提交：本次结果作废（以最新配置为准）。
    Superseded,
}

struct Current {
    router: Arc<LlmRouter>,
    /// 纪要专用路由器：同一批后端但用 `llm.tasks.minutes.timeout_s`（纪要输出较长）。
    minutes: Arc<LlmRouter>,
    /// 自动会议背景专用路由器：同一批后端但用 `llm.tasks.background.timeout_s`。
    background: Arc<LlmRouter>,
    /// 会后总结专用路由器：同一批后端但用更长的单次超时（整场文字 + 一整篇输出远超翻译一句）。
    summary: Arc<LlmRouter>,
    guard: Arc<BudgetGuard>,
}

/// 翻译侧装配产物。
pub struct LlmHub {
    translator: Arc<SwappableTranslator>,
    store: Arc<SharedStore>,
    session_marker: Arc<AtomicU64>,
    clock: Arc<dyn Clock>,
    /// 系统翻译平台入口（由组合根注入；测试可换 mock）。
    system_mt: Arc<dyn ptt_platform::SystemMt>,
    events: Arc<LlmEventsSlot>,
    current: RwLock<Option<Current>>,
    last_net: Mutex<Option<NetworkPath>>,
    /// 最近一次重建所依据的配置片段（`configure` 比较用）。
    applied: Mutex<Option<serde_json::Value>>,
    /// 重建意图的代号发号器与已提交代号（并发重建以代号大者为准）。
    claim_gen: AtomicU64,
    committed_gen: Mutex<u64>,
    /// 最近一次后台重建线程（测试用 `wait_rebuild` 确定性等待，取代固定时长轮询，B486/B492）。
    rebuild_thread: Mutex<Option<std::thread::JoinHandle<()>>>,
    /// 最近一次路由器装配失败的固定原因标签（`RouterConfigError::reason`）；装配成功时清空。
    /// 设置页/托盘横幅据此把“还没配置 AI 服务”细化成“地址需用 https”等白话（R-B1）。
    config_problem: Mutex<Option<&'static str>>,
    /// `translate.backlog.fast_model` 的运行时闸：重建时更新目标，积压档位驱动 active（跨重建保留）。
    fast: Arc<FastModelGate>,
    /// 每方向文字翻译路由（票 14）：每次配置快照更新，翻译请求逐句读取（切 scheme 下一句生效）。
    schemes: Arc<SchemeState>,
}

/// 与路由器相关的配置片段：变了才重建。
fn llm_fingerprint(cfg: &Config) -> serde_json::Value {
    serde_json::json!({
        "llm": cfg.get("llm").cloned().unwrap_or_default(),
        "max_retries": cfg.get_i64("translate.max_retries"),
        "fast_model": cfg.get_str("translate.backlog.fast_model"),
    })
}

fn api_key_of(cfg: &Config, backend: &str) -> Option<Secret> {
    cfg.get("llm.backends")
        .and_then(|b| b.get(backend))
        .and_then(|b| b.get("api_key"))
        .and_then(|k| k.as_str())
        .filter(|k| !k.is_empty())
        .map(Secret::new)
}

impl LlmHub {
    pub fn new(
        translator: Arc<SwappableTranslator>,
        store: Arc<SharedStore>,
        session_marker: Arc<AtomicU64>,
        clock: Arc<dyn Clock>,
        system_mt: Arc<dyn ptt_platform::SystemMt>,
    ) -> Arc<Self> {
        Arc::new(Self {
            translator,
            store,
            session_marker,
            clock,
            system_mt,
            events: Arc::new(LlmEventsSlot::default()),
            current: RwLock::new(None),
            last_net: Mutex::new(None),
            applied: Mutex::new(None),
            claim_gen: AtomicU64::new(0),
            committed_gen: Mutex::new(0),
            rebuild_thread: Mutex::new(None),
            config_problem: Mutex::new(None),
            fast: Arc::new(FastModelGate::default()),
            schemes: Arc::new(SchemeState::default()),
        })
    }

    pub fn events(&self) -> Arc<LlmEventsSlot> {
        Arc::clone(&self.events)
    }

    /// 当前路由器（未构建/配置不合法时 None）。
    /// 路由器装配失败的原因标签（`insecure_cloud` / `non_loopback_local` / …）；没问题为 `None`。
    pub fn config_problem(&self) -> Option<&'static str> {
        *self
            .config_problem
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub fn router(&self) -> Option<Arc<LlmRouter>> {
        self.current
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|c| Arc::clone(&c.router))
    }

    /// 用户点“切回主后端”：复位熔断并立即切回主后端，路由事件照常转给前端（`llm_status`）。
    /// 路由器未就绪（没配置/配置不合法）返回 `None`，否则返回被切回的任务数。
    pub fn switch_to_primary(&self) -> Option<usize> {
        let router = self.router()?;
        let n = router.switch_to_primary();
        if let Some(ev) = self.events.get() {
            for e in router.drain_events() {
                ev.router_event(e);
            }
        }
        Some(n)
    }

    /// 翻译任务此刻的实际路由（`translate_route_status`，N-360 A1d）；路由器未就绪返回 `None`。
    pub fn route_status(&self) -> Option<ptt_translate::router::RouteSnapshot> {
        self.router()?.route_snapshot(Task::Translate)
    }

    /// 按配置重建全部后端与路由器，并把翻译句柄换成它。**不碰日志文本与密钥。**
    pub fn rebuild(&self, cfg: &Config) -> Built {
        let gen = self.claim(&llm_fingerprint(cfg));
        self.build(cfg, gen)
    }

    /// 登记一次“要按这份配置重建”的意图，返回单调递增的代号（并发重建时代号大者为准）。
    fn claim(&self, fp: &serde_json::Value) -> u64 {
        let mut applied = self.applied.lock().unwrap_or_else(PoisonError::into_inner);
        *applied = Some(fp.clone());
        self.claim_gen.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// 指纹没变返回 None；变了登记意图并返回代号（指纹比较与登记在同一把锁内，避免重复触发）。
    fn claim_if_changed(&self, cfg: &Config) -> Option<u64> {
        // scheme 不属于 llm.* 指纹：即使不重建路由器，也要让下一句按新方向路由（票 10 / 14）。
        self.schemes.update(cfg);
        let fp = llm_fingerprint(cfg);
        let mut applied = self.applied.lock().unwrap_or_else(PoisonError::into_inner);
        if applied.as_ref() == Some(&fp) {
            return None;
        }
        *applied = Some(fp);
        Some(self.claim_gen.fetch_add(1, Ordering::SeqCst) + 1)
    }

    /// 按指定单次超时构建一整批后端（每个后端一个 `GenaiTranslator`）。
    /// 缺 Key/类型不支持时用 `UnconfiguredTranslator` 占位，保证路由器仍可构建。
    fn backends_with(
        &self,
        cfg: &Config,
        specs: &[BackendSpec],
        timeout: std::time::Duration,
    ) -> HashMap<String, Arc<dyn Translator>> {
        let system_mt = Arc::clone(&self.system_mt);
        let mut map: HashMap<String, Arc<dyn Translator>> = HashMap::new();
        for spec in specs {
            if spec.kind == "system_mt" {
                map.insert(
                    spec.name.clone(),
                    Arc::new(SystemMtTranslator::new(Arc::clone(&system_mt))),
                );
                continue;
            }
            let key = api_key_of(cfg, &spec.name);
            let t: Arc<dyn Translator> = match GenaiTranslator::new(spec, key.as_ref(), timeout) {
                Ok(t) => Arc::new(t),
                Err(_) => Arc::new(UnconfiguredTranslator),
            };
            map.insert(spec.name.clone(), t);
        }
        map
    }

    fn make_router(
        &self,
        cfg: &RouterConfig,
        specs: &[BackendSpec],
        backends: HashMap<String, Arc<dyn Translator>>,
    ) -> Result<LlmRouter, RouterConfigError> {
        LlmRouter::new(
            cfg.clone(),
            specs.to_vec(),
            backends,
            Arc::clone(&self.clock),
            Arc::new(TokioSleeper),
            Arc::new(fastrand::f64),
        )
    }

    /// 纯本地文字分支（票 14）：只从 `llm.backends` 里挑本机后端（ollama / lmstudio / system_mt），
    /// 主后端 = `llm.local.primary`（空 = 系统翻译），失败按 `llm.local.system_mt_fallback` 交系统翻译。
    /// 该分支的 `specs` / `backends` 结构上不含任何云端后端，**不可能触达云端 transport**。
    fn local_translator(
        &self,
        cfg: &Config,
        specs: &[BackendSpec],
        guard: Arc<BudgetGuard>,
        usage: Arc<dyn ptt_translate::budget::UsageSink>,
    ) -> (Arc<dyn Translator>, Arc<dyn Translator>) {
        let system_mt = Arc::clone(&self.system_mt);
        let fallback = cfg.get_bool("llm.local.system_mt_fallback").unwrap_or(true);
        let mut local_specs: Vec<BackendSpec> = specs
            .iter()
            .filter(|s| s.is_local() || s.is_system_mt())
            .cloned()
            .collect();
        let configured = cfg.get_str("llm.local.primary").unwrap_or("").trim();
        let primary = if configured.is_empty() {
            "system_mt".to_string()
        } else {
            configured.to_string()
        };
        // 系统翻译是平台注入的后端：即使 llm.backends 里没有条目也能作为空配置的默认主后端。
        if !local_specs.iter().any(|s| s.name == "system_mt") {
            local_specs.push(BackendSpec {
                name: "system_mt".to_string(),
                kind: "system_mt".to_string(),
                base_url: String::new(),
                model: String::new(),
            });
        }
        if local_specs
            .iter()
            .any(|s| s.name == primary && s.is_system_mt())
        {
            // 用户显式选了系统翻译（或空配置用了默认）：直接走平台系统翻译，不建 LLM 路由。
            // 探测视图就是它本身（不兜底，探测的就是所选方式）。
            let t: Arc<dyn Translator> = Arc::new(SystemMtTranslator::new(system_mt));
            return (Arc::clone(&t), t);
        }
        // 积压快速模型闸必须按本分支自己的后端集合校验：`translate.backlog.fast_model` 可能指向
        // 云端后端，而纯本地分支结构上没有云端 transport，共享全局闸会把本地请求按云端后端名
        // 路由成「未配置」/静默系统翻译兜底。这里只认本机后端；不命中就保持主模型。
        let local_fast = Arc::new(FastModelGate::default());
        local_fast.set_target(FastModelGate::target_of(cfg, &local_specs));
        let backends = self.backends_with(cfg, &local_specs, tuning::translate_timeout(cfg));
        let rc = RouterConfig {
            tasks: vec![(
                Task::Translate,
                TaskRoute {
                    mode: Mode::Local,
                    primary: primary.clone(),
                    fallback: None,
                },
            )],
            never_cloud_fallback: true,
            ..tuning::router_config(cfg)
        };
        match self.make_router(&rc, &local_specs, backends) {
            Ok(r) => {
                let r = Arc::new(r.with_budget(guard).with_usage_sink(usage));
                if let Some(p) = *self.last_net.lock().unwrap_or_else(PoisonError::into_inner) {
                    r.on_network_path(&p);
                }
                let hub: Arc<dyn Translator> = Arc::new(RoutedHub {
                    router: r,
                    events: Arc::clone(&self.events),
                    fast: local_fast,
                });
                // 探测视图 = 直连 hub（不带系统翻译兜底）：试听要测「所选本机后端」本身。
                (
                    Arc::new(SystemMtRoute::new(
                        Arc::clone(&hub),
                        system_mt,
                        fallback,
                        false,
                    )),
                    hub,
                )
            }
            // 配置指向未知 / 云端后端：纯本地分支拒绝它，按「未配置」处理，兜底与否仍由本地开关决定。
            Err(_) => {
                let probe: Arc<dyn Translator> = Arc::new(UnconfiguredTranslator);
                (
                    Arc::new(SystemMtRoute::new(
                        Arc::clone(&probe),
                        system_mt,
                        fallback,
                        false,
                    )),
                    probe,
                )
            }
        }
    }

    fn build(&self, cfg: &Config, gen: u64) -> Built {
        self.schemes.update(cfg);
        let specs = tuning::backend_specs(cfg);
        // 积压降级目标随配置更新；active 保留（重建期间仍处于 L4 时继续走快速模型）。
        self.fast.set_target(FastModelGate::target_of(cfg, &specs));
        // 三档超时分开：翻译（短）、纪要、自动背景；会后总结再用更长的固定值（整场一篇输出）。
        let translate_backends = self.backends_with(cfg, &specs, tuning::translate_timeout(cfg));
        let minutes_backends = self.backends_with(cfg, &specs, tuning::minutes_timeout(cfg));
        let background_backends = self.backends_with(cfg, &specs, tuning::background_timeout(cfg));
        let summary_backends = self.backends_with(cfg, &specs, SUMMARY_TIMEOUT);
        let now = i64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis()),
        )
        .unwrap_or(0);
        let guard = Arc::new(BudgetGuard::new(
            budget_config_of(cfg),
            Pricing::default(),
            local_tz_offset_min(),
            Arc::new(move || {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()
                    .and_then(|d| i64::try_from(d.as_millis()).ok())
                    .unwrap_or(now)
            }),
        ));
        {
            let s = self.store.lock().unwrap_or_else(PoisonError::into_inner);
            guard.seed(&usage_records(&**s, cfg));
        }
        let translate_primary = cfg
            .get_str("llm.tasks.translate.primary")
            .unwrap_or_default()
            .to_string();
        let primary_is_system = specs
            .iter()
            .any(|s| s.name == translate_primary && s.kind == "system_mt");
        let auto_fallback = cfg.get_bool("llm.fallback.system_mt").unwrap_or(true);
        // 系统翻译（Apple Translation）由组合根注入；业务 crate 只经平台抽象使用。
        let system_mt = Arc::clone(&self.system_mt);
        let rc = tuning::router_config(cfg);
        let router = self.make_router(&rc, &specs, translate_backends);
        let minutes_router = self.make_router(&rc, &specs, minutes_backends);
        let background_router = self.make_router(&rc, &specs, background_backends);
        let summary_router = self.make_router(&rc, &specs, summary_backends);
        // 提交：旧代号（更早登记的意图）晚完成时不得覆盖已提交的新配置结果。
        let mut committed = self
            .committed_gen
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if gen < *committed {
            return Built::Superseded;
        }
        *committed = gen;
        let usage: Arc<dyn ptt_translate::budget::UsageSink> = Arc::new(StoreUsageSink::new(
            Arc::clone(&self.store),
            Arc::clone(&self.session_marker),
        ));
        // 纯本地分支独立于云端文字路由构建：云端文字配置非法时，纯本地方向仍要可用。
        let (local, local_probe) =
            self.local_translator(cfg, &specs, Arc::clone(&guard), Arc::clone(&usage));
        match router {
            Ok(r) => {
                let r = Arc::new(
                    r.with_budget(Arc::clone(&guard))
                        .with_usage_sink(Arc::clone(&usage)),
                );
                // 总结路由器与主路由器共用预算守卫与用量落库；配置相同则同时成功/同时失败。
                let summary = Arc::new(
                    match summary_router {
                        Ok(sr) => sr,
                        Err(_) => return Built::Invalid,
                    }
                    .with_budget(Arc::clone(&guard))
                    .with_usage_sink(Arc::clone(&usage)),
                );
                // 纪要/背景路由器同样共用预算与用量；构建失败与主路由器同因，按配置非法处理。
                let (minutes, background) = match (minutes_router, background_router) {
                    (Ok(mr), Ok(br)) => (
                        Arc::new(
                            mr.with_budget(Arc::clone(&guard))
                                .with_usage_sink(Arc::clone(&usage)),
                        ),
                        Arc::new(br.with_budget(Arc::clone(&guard)).with_usage_sink(usage)),
                    ),
                    _ => return Built::Invalid,
                };
                if let Some(p) = *self.last_net.lock().unwrap_or_else(PoisonError::into_inner) {
                    r.on_network_path(&p);
                    summary.on_network_path(&p);
                    minutes.on_network_path(&p);
                    background.on_network_path(&p);
                }
                let primary: Arc<dyn Translator> = Arc::new(RoutedHub {
                    router: Arc::clone(&r),
                    events: Arc::clone(&self.events),
                    fast: Arc::clone(&self.fast),
                });
                let text: Arc<dyn Translator> = Arc::new(SystemMtRoute::new(
                    Arc::clone(&primary),
                    Arc::clone(&system_mt),
                    auto_fallback,
                    primary_is_system,
                ));
                // 票 14：按本方向 scheme 分派；local 分支不含云端后端。
                self.translator.set(Arc::new(SchemeTranslator::new(
                    Arc::clone(&text),
                    Arc::clone(&local),
                    Arc::clone(&self.schemes),
                )));
                // 试听/自检联通只测所选后端，不经过系统翻译兜底；按方向 scheme 选分支（评审 P2-10）。
                self.translator.set_probe(Some(Arc::new(SchemeProbe::new(
                    primary,
                    local_probe,
                    Arc::clone(&self.schemes),
                ))));
                *self.current.write().unwrap_or_else(PoisonError::into_inner) = Some(Current {
                    router: r,
                    minutes,
                    background,
                    summary,
                    guard,
                });
                *self
                    .config_problem
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = None;
                Built::Ready
            }
            Err(e) => {
                let reason = e.reason();
                *self
                    .config_problem
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = Some(reason);
                // `reason` 只含固定标签（unknown_backend 等），不含后端名/地址/密钥；
                // 便于从 app.log 直接判断是路由配置哪一类非法。
                tracing::warn!(target: "ptt::app", reason, "llm router config invalid, translation unconfigured");
                // 路由配置非法（base_url/模型写错）不等于「不要兜底」：把未配置后端当作主服务，
                // 仍交给 SystemMtRoute，这样 `llm.fallback.system_mt=true` 时按契约改走系统翻译。
                let text: Arc<dyn Translator> = Arc::new(SystemMtRoute::new(
                    Arc::new(UnconfiguredTranslator),
                    Arc::clone(&system_mt),
                    auto_fallback,
                    primary_is_system,
                ));
                // 云端文字路由非法不影响纯本地方向：仍按 scheme 分派，local 分支照常可用。
                self.translator.set(Arc::new(SchemeTranslator::new(
                    text,
                    Arc::clone(&local),
                    Arc::clone(&self.schemes),
                )));
                // 云端文字路由非法不影响纯本地方向的探测：local 仍可测；text 探测按未配置报。
                self.translator.set_probe(Some(Arc::new(SchemeProbe::new(
                    Arc::new(UnconfiguredTranslator),
                    local_probe,
                    Arc::clone(&self.schemes),
                ))));
                *self.current.write().unwrap_or_else(PoisonError::into_inner) = None;
                Built::Invalid
            }
        }
    }

    /// `PlatformEvent::NetworkChanged` / 启动时的初始网络状态。
    pub fn on_network_path(&self, p: &NetworkPath) {
        *self.last_net.lock().unwrap_or_else(PoisonError::into_inner) = Some(*p);
        if let Some(r) = self.router() {
            r.on_network_path(p);
        }
    }

    /// 预算降级阶梯 ≥2（调用方缩短上下文）。
    /// spec 阶梯 2 另有“关闭背景注入”（P3-v2-11-3，已核对）：该项是建议；翻译路径目前根本不往提示词里注入会议背景
    /// （`PromptOptions.background` 只在纪要/背景任务自身使用），所以这里只需要缩上下文，没有可关的东西。
    pub fn shrink_context(&self) -> bool {
        self.router().is_some_and(|r| r.shrink_context())
    }

    /// 新会话：预算守卫的本场计数清零。
    pub fn begin_session(&self) {
        if let Some(c) = self
            .current
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            c.guard.begin_session();
        }
    }

    /// 配置快照到达：路由器相关片段变了才重建（返回是否重建）。
    pub fn configure(&self, cfg: &Config) -> bool {
        match self.claim_if_changed(cfg) {
            Some(gen) => {
                self.build(cfg, gen);
                true
            }
            None => false,
        }
    }

    /// 同 [`Self::configure`]，但重建放到后台线程做（重建含会话库全表扫描，不得拖慢调用方：
    /// 调用方是状态机分发线程，全停路径也要经过它）。返回是否已触发重建。
    pub fn configure_in_background(self: &Arc<Self>, cfg: &Config) -> bool {
        let Some(gen) = self.claim_if_changed(cfg) else {
            return false;
        };
        let (hub, cfg) = (Arc::clone(self), cfg.clone());
        let spawned = std::thread::Builder::new()
            .name("llm-rebuild".into())
            .spawn(move || {
                hub.build(&cfg, gen);
            });
        match spawned {
            Ok(h) => {
                *self
                    .rebuild_thread
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = Some(h);
                true
            }
            Err(_) => {
                // P3-v2-11-7：线程没起来就没有重建在进行；撤回刚登记的指纹，让下一份配置快照还能再触发，并如实返回 false。
                tracing::warn!(target: "ptt::app", "llm rebuild thread spawn failed");
                *self.applied.lock().unwrap_or_else(PoisonError::into_inner) = None;
                false
            }
        }
    }

    /// 等最近一次后台重建线程结束。没有在途重建时立即返回。
    ///
    /// `set_config` 先在 `configure_in_background` 里登记指纹、再起线程重建；此时同指纹的
    /// `configure` 会返回 `None`（指纹已登记）。设置页“刚保存完立刻测试连接”必须先等这条在途
    /// 线程真正构建完，否则 `llm_test` 会探测到旧路由器（旧 Key/旧地址），出现“假失败”。
    fn wait_in_flight_rebuild(&self) {
        let h = self
            .rebuild_thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(h) = h {
            // 允许丢弃：等待后台任务/线程结束，结果不参与断言
            let _ = h.join();
        }
    }

    /// [测试] 等最近一次后台重建线程结束（确定性，不靠轮询超时）。
    #[cfg(test)]
    fn wait_rebuild(&self) {
        self.wait_in_flight_rebuild();
    }

    /// 设置页“测试连接”（`llm_test`）：用指定后端真翻一句固定样例句（不含用户内容）。
    /// 先把路由器同步到传入的最新配置（刚保存的 Key/地址立即生效，不等后台重建），再经路由器的单后端测试通道
    /// 发请求：不重试、不走熔断与主备状态、成功才写 usage。结果只含 ok/耗时/错误码，不带 URL、响应体与 Key。
    pub async fn test_backend(self: &Arc<Self>, cfg: &Config, backend: &str) -> BackendTest {
        let timeout_ms = u64::try_from(tuning::translate_timeout(cfg).as_millis()).unwrap_or(8_000);
        self.test_backend_within(cfg, backend, timeout_ms).await
    }

    async fn test_backend_within(
        self: &Arc<Self>,
        cfg: &Config,
        backend: &str,
        timeout_ms: u64,
    ) -> BackendTest {
        let (hub, snapshot) = (Arc::clone(self), cfg.clone());
        // 重建含会话库全表扫描：放阻塞线程，不占 async 工作线程。
        let _ = tauri::async_runtime::spawn_blocking(move || {
            let rebuilt = hub.configure(&snapshot);
            // 指纹没变不代表路由器已是最新：`set_config` 可能刚登记了后台重建、线程还在跑。
            // 测试连接必须等它完成，否则探测打到旧路由器（票 03）。
            if !rebuilt {
                hub.wait_in_flight_rebuild();
            }
        })
        .await;
        let Some(router) = self.router() else {
            return BackendTest::failed(ErrorCode::TrUnconfigured);
        };
        let r = ptt_translate::conn_test::connection_test(
            "backend",
            &router.backend_probe(backend),
            &TokioSleeper,
            &*self.clock,
            timeout_ms,
            &TraceSink,
        )
        .await;
        BackendTest {
            ok: r.ok,
            ms: r.elapsed_ms,
            code: r.code,
            first_token_ms: r.first_token_ms,
        }
    }

    /// 定时复核熔断标志（R-B5，随平台泵的 tick 调用）：冷却结束就把 `BreakerChanged{open:false}` 发出去。
    pub fn poll_breaker(&self) {
        if let Some(r) = self.router() {
            r.poll_breaker();
            if self.events.get().is_some() {
                self.drain_router_events(&r);
            }
        }
    }

    /// 取走路由器累积的事件并交给出口（翻译路径、纪要/背景路径、手动切回共用）。
    fn drain_router_events(&self, router: &LlmRouter) {
        if let Some(ev) = self.events.get() {
            for e in router.drain_events() {
                ev.router_event(e);
            }
            ev.usage_changed();
        }
    }

    /// 纪要/背景用的 LLM 端口。
    pub fn minutes_llm(self: &Arc<Self>) -> MinutesAdapter {
        MinutesAdapter(Arc::clone(self))
    }

    /// 会后总结（整场一篇）：原始补全，不走翻译包装；任务走 `Translate`，与界面告知的“发给 {服务商}”一致。
    /// 失败只返回不含文本的 [`LlmError`]。
    pub async fn complete_raw(
        self: &Arc<Self>,
        system: String,
        user: String,
        max_tokens: u32,
    ) -> Result<String, LlmError> {
        let Some(router) = self
            .current
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|c| Arc::clone(&c.summary))
        else {
            return Err(LlmError::new(LlmErrorKind::Auth));
        };
        let res = RoutedCompleter::new(Arc::clone(&router))
            .complete(Task::Translate, system, user, max_tokens)
            .await;
        self.drain_router_events(&router);
        res.map_err(|e| LlmError::new(completion_kind(&e)))
    }
}

/// `TranslateError` → 纪要侧失败类别（不带文本，供总结失败只显示一句白话）。
fn completion_kind(e: &TranslateError) -> LlmErrorKind {
    match CompletionFailure::of(e) {
        CompletionFailure::Timeout => LlmErrorKind::Timeout,
        CompletionFailure::RateLimited => LlmErrorKind::RateLimited,
        CompletionFailure::Unavailable => LlmErrorKind::Unavailable,
        CompletionFailure::Auth => LlmErrorKind::Auth,
        CompletionFailure::Quota => LlmErrorKind::Quota,
        CompletionFailure::Other => LlmErrorKind::Other,
    }
}

/// `PipelineHandle` 视图：会话开始清零本场预算计数，配置变化时重建路由器。
pub struct LlmLifecycle(pub Arc<LlmHub>);

impl PipelineHandle for LlmLifecycle {
    fn run_actions(&self, _chain: Chain, _actions: &[Action]) {}
    fn panic_stop(&self) {}
    fn session_started(&self, _session_id: u64) {
        self.0.begin_session();
    }
    fn session_ended(&self, _session_id: u64) {}
    fn configure(&self, cfg: &Config) {
        self.0.configure_in_background(cfg);
    }
}

/// 纪要/背景 LLM 适配（`complete` 走同一个路由器：任务级路由、主备、重试、熔断、预算与 usage 记账全部生效）。
pub struct MinutesAdapter(Arc<LlmHub>);

impl MinutesLlm for MinutesAdapter {
    fn complete<'a>(&'a self, req: &'a LlmRequest) -> MinBoxFuture<'a, Result<String, LlmError>> {
        let task = match req.task {
            LlmTask::Minutes => Task::Minutes,
            LlmTask::Background => Task::Background,
        };
        Box::pin(async move {
            // 没有路由器 = 翻译未配置/配置不合法。纪要侧只有 6 类失败，“未配置”按 `Auth`（需要用户去设置里处理、不重试）归类
            // （P3-v2-11-6，已核对）：面向用户的文案由设置页/横幅（`ai_unconfigured`）给“还没配置 AI 服务”，不会显示成“密钥错误”。
            // 纪要/背景各用自己超时的路由器（`llm.tasks.minutes|background.timeout_s`），不再沿用翻译超时。
            let router = self
                .0
                .current
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
                .map(|c| match task {
                    Task::Minutes => Arc::clone(&c.minutes),
                    _ => Arc::clone(&c.background),
                });
            let Some(router) = router else {
                return Err(LlmError::new(LlmErrorKind::Auth));
            };
            let res = RoutedCompleter::new(Arc::clone(&router))
                .complete(task, req.system.clone(), req.user.clone(), req.max_tokens)
                .await;
            // V2-12：纪要/背景任务产生的路由事件（预算、切换、熔断）同样转给状态机与前端，不留在队列里。
            self.0.drain_router_events(&router);
            res.map_err(|e| {
                LlmError::new(match CompletionFailure::of(&e) {
                    CompletionFailure::Timeout => LlmErrorKind::Timeout,
                    CompletionFailure::RateLimited => LlmErrorKind::RateLimited,
                    CompletionFailure::Unavailable => LlmErrorKind::Unavailable,
                    CompletionFailure::Auth => LlmErrorKind::Auth,
                    CompletionFailure::Quota => LlmErrorKind::Quota,
                    CompletionFailure::Other => LlmErrorKind::Other,
                })
            })
        })
    }
}

// ───────────── 本地后端探测（`local_llm_probe`） ─────────────

/// 本地后端的默认地址（用户没填 `base_url` 时）。
pub const fn default_local_url(kind: LocalKind) -> &'static str {
    match kind {
        LocalKind::Ollama => "http://127.0.0.1:11434",
        LocalKind::LmStudio => "http://127.0.0.1:1234/v1",
    }
}

/// 状态的 stable 字符串（IPC `state`）。
pub const fn local_state_str(s: LocalState) -> &'static str {
    match s {
        LocalState::NotInstalled => "not_installed",
        LocalState::NotRunning => "not_running",
        LocalState::NoModel => "no_model",
        LocalState::Loading => "loading",
        LocalState::Ready => "ready",
    }
}

/// 白话引导（只检测与引导，不下载模型）。
pub fn local_hint(kind: LocalKind, st: &LocalStatus) -> &'static str {
    if st.remote_blocked {
        return "本地后端只允许连接本机地址（127.0.0.1 / localhost）";
    }
    match st.state {
        LocalState::NotInstalled => match kind {
            LocalKind::Ollama => "还没有安装 Ollama，请先到官网安装",
            LocalKind::LmStudio => "还没有安装 LM Studio，请先到官网安装",
        },
        LocalState::NotRunning => match kind {
            LocalKind::Ollama => "Ollama 没有运行，请先打开它",
            LocalKind::LmStudio => "LM Studio 没有运行本地服务，请先打开并启动服务",
        },
        LocalState::NoModel => match kind {
            LocalKind::Ollama => "Ollama 里还没有模型，请先用它下载一个",
            LocalKind::LmStudio => "LM Studio 里还没有模型，请先用它下载一个",
        },
        LocalState::Loading => "模型正在加载，稍等片刻",
        LocalState::Ready if st.needs_warmup => "模型已下载但未常驻，第一句会偏慢，会前会自动预热",
        LocalState::Ready => "本地模型已就绪",
    }
}

/// 真实探测：返回 (状态, 模型表)。`installed` 由平台层注入（`platform::local_llm_installed`）。
pub async fn probe_local(
    kind: LocalKind,
    base_url: &str,
    installed: ptt_translate::http::InstalledCheck,
) -> Option<LocalStatus> {
    let probe =
        ptt_translate::http::HttpLocalProbe::new(std::time::Duration::from_secs(2), installed)?;
    Some(detect(&probe, kind, base_url, None).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ptt_core::{Lang, UtteranceId};
    use ptt_platform::NetworkKind;
    use ptt_store::MemoryStore;
    use ptt_translate::TrKind;
    use serde_json::json;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn mock_mt() -> Arc<dyn ptt_platform::SystemMt> {
        Arc::new(ptt_platform::mock::MockSystemMt::default())
    }

    fn hub() -> (Arc<LlmHub>, Arc<SwappableTranslator>) {
        let tr = Arc::new(SwappableTranslator::default());
        let h = LlmHub::new(
            Arc::clone(&tr),
            Arc::new(Mutex::new(Box::new(MemoryStore::new()))),
            Arc::new(AtomicU64::new(0)),
            Arc::new(crate::speak::MonotonicClock::new()),
            mock_mt(),
        );
        (h, tr)
    }

    fn cfg_for(url: &str, key: &str) -> Config {
        let mut v = Config::default().as_value().clone();
        v["llm"]["backends"] = json!({
            "mock": {"kind": "openai_compat", "base_url": url, "model": "m-1", "api_key": key}
        });
        v["llm"]["tasks"]["translate"]["primary"] = json!("mock");
        v["llm"]["tasks"]["translate"]["mode"] = json!("cloud");
        v["llm"]["tasks"]["translate"]["fallback"] = json!(null);
        // 这些用例验证路由器自身的「未配置/失败」语义；关掉系统翻译自动兜底，避免本机语言包可用时
        // 兜底成功、把预期的错误变成译文（兜底逻辑由 ptt-translate::system_mt 的单元测试覆盖）。
        v["llm"]["fallback"]["system_mt"] = json!(false);
        // 默认配置里纪要/背景任务指向 deepseek；本测试只留 mock 后端，关掉它们（未启用的任务没有路由）。
        v["llm"]["tasks"]["minutes"]["enabled"] = json!(false);
        v["llm"]["tasks"]["background"]["enabled"] = json!(false);
        // 这些用例针对云端文字路由（llm.tasks.translate）本身；scheme 固定为 text，
        // 避免默认 local 把请求分派到纯本地分支（票 14）。
        v["link"]["listen"]["scheme"] = json!("text");
        v["link"]["speak"]["scheme"] = json!("text");
        Config::from_value(v).unwrap()
    }

    fn req() -> TranslateRequest {
        TranslateRequest {
            id: UtteranceId(1),
            chain: Chain::Listen,
            src_lang: Lang::new("en"),
            dst_lang: Lang::new("zh"),
            text: "Hello everyone".into(),
            speaker: None,
            context: vec![],
            system: "SYS".into(),
            max_tokens: 64,
            fixes: false,
        }
    }

    fn ok_body(text: &str) -> String {
        json!({
            "id": "x", "object": "chat.completion", "model": "m-1",
            "choices": [{"index": 0, "finish_reason": "stop",
                "message": {"role": "assistant", "content": text}}],
            "usage": {"prompt_tokens": 5, "completion_tokens": 3, "total_tokens": 8}
        })
        .to_string()
    }

    /// 流式测试连接的 SSE 响应（测试连接现在走流式以量首 token，N-1119）。
    fn ok_sse(text: &str) -> String {
        format!(
            "data: {}\n\ndata: [DONE]\n\n",
            json!({
                "id": "x", "object": "chat.completion.chunk", "model": "m-1",
                "choices": [{"index": 0, "delta": {"role": "assistant", "content": text},
                    "finish_reason": "stop"}]
            })
        )
    }

    #[tokio::test]
    async fn rebuild_wires_real_backend_with_key_from_config_only() {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(header("authorization", "Bearer sk-test-config-key"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_raw(ok_body("大家好").into_bytes(), "application/json"),
            )
            .expect(1)
            .mount(&srv)
            .await;
        let (h, tr) = hub();
        let built = h.rebuild(&cfg_for(
            &format!("{}/v1/", srv.uri()),
            "sk-test-config-key",
        ));
        assert_eq!(built, Built::Ready);
        let r = tr.translate(&req()).await.unwrap();
        assert_eq!(r.text, "大家好");
        assert_eq!(r.backend, "mock");
    }

    #[tokio::test]
    async fn missing_key_gives_unconfigured_not_a_build_failure() {
        let (h, tr) = hub();
        assert_eq!(
            h.rebuild(&cfg_for("http://127.0.0.1:9/v1/", "")),
            Built::Ready
        );
        let e = tr.translate(&req()).await.unwrap_err();
        assert_eq!(e.kind, TrKind::Unconfigured);
    }

    #[tokio::test]
    async fn unconfigured_primary_falls_back_to_injected_system_mt() {
        let tr = Arc::new(SwappableTranslator::default());
        let mt = Arc::new(ptt_platform::mock::MockSystemMt::default());
        let h = LlmHub::new(
            Arc::clone(&tr),
            Arc::new(Mutex::new(Box::new(MemoryStore::new()))),
            Arc::new(AtomicU64::new(0)),
            Arc::new(crate::speak::MonotonicClock::new()),
            mt.clone() as Arc<dyn ptt_platform::SystemMt>,
        );
        let mut v = cfg_for("http://127.0.0.1:9/v1/", "").as_value().clone();
        // 打开自动兜底（cfg_for 默认关掉，便于测路由器自身语义）。
        v["llm"]["fallback"]["system_mt"] = json!(true);
        assert_eq!(h.rebuild(&Config::from_value(v).unwrap()), Built::Ready);
        let r = tr.translate(&req()).await.unwrap();
        assert_eq!(r.backend, "system_mt");
        assert_eq!(r.engine.as_deref(), Some("system_mt"));
        assert_eq!(mt.calls(), 1, "兜底应实际调用一次系统翻译");
    }

    #[tokio::test]
    async fn invalid_router_config_still_falls_back_to_system_mt() {
        let tr = Arc::new(SwappableTranslator::default());
        let mt = Arc::new(ptt_platform::mock::MockSystemMt::default());
        let h = LlmHub::new(
            Arc::clone(&tr),
            Arc::new(Mutex::new(Box::new(MemoryStore::new()))),
            Arc::new(AtomicU64::new(0)),
            Arc::new(crate::speak::MonotonicClock::new()),
            mt.clone() as Arc<dyn ptt_platform::SystemMt>,
        );
        let mut v = cfg_for("http://127.0.0.1:9/v1/", "").as_value().clone();
        // 路由配置非法（主后端指向不存在的后端）：仍应按「未配置」走系统翻译兜底，而不是直接放弃。
        v["llm"]["tasks"]["translate"]["primary"] = json!("ghost");
        v["llm"]["fallback"]["system_mt"] = json!(true);
        assert_eq!(h.rebuild(&Config::from_value(v).unwrap()), Built::Invalid);
        let r = tr.translate(&req()).await.unwrap();
        assert_eq!(r.backend, "system_mt");
        assert_eq!(r.engine.as_deref(), Some("system_mt"));
        assert_eq!(mt.calls(), 1, "配置非法时也应实际尝试兜底");
    }

    #[tokio::test]
    async fn fallback_is_skipped_when_system_mt_unsupported() {
        let tr = Arc::new(SwappableTranslator::default());
        let mt = Arc::new(ptt_platform::mock::MockSystemMt::default());
        mt.set_state(ptt_platform::SystemMtState::Unsupported);
        let h = LlmHub::new(
            Arc::clone(&tr),
            Arc::new(Mutex::new(Box::new(MemoryStore::new()))),
            Arc::new(AtomicU64::new(0)),
            Arc::new(crate::speak::MonotonicClock::new()),
            mt as Arc<dyn ptt_platform::SystemMt>,
        );
        let mut v = cfg_for("http://127.0.0.1:9/v1/", "").as_value().clone();
        v["llm"]["fallback"]["system_mt"] = json!(true);
        assert_eq!(h.rebuild(&Config::from_value(v).unwrap()), Built::Ready);
        // 兜底失败按普通翻译失败处理：仍返回主后端的“未配置”，不升级成系统翻译错误。
        assert_eq!(
            tr.translate(&req()).await.unwrap_err().kind,
            TrKind::Unconfigured
        );
    }

    /// R-B1：被引用的云后端写成 http:// → Invalid 且带出固定原因；没被引用的 http 后端不拖垮翻译。
    #[tokio::test]
    async fn insecure_cloud_url_reports_a_reason_and_unreferenced_backends_are_ignored() {
        let (h, _tr) = hub();
        assert_eq!(
            h.rebuild(&cfg_for("http://lan-gw.example/v1/", "k")),
            Built::Invalid
        );
        assert_eq!(h.config_problem(), Some("insecure_cloud"));
        // 改回 https 后原因清空。
        assert_eq!(
            h.rebuild(&cfg_for("https://api.example.com/v1/", "k")),
            Built::Ready
        );
        assert_eq!(h.config_problem(), None);
        // 另有一个没被任何任务引用的 http 后端：不影响。
        let mut v = cfg_for("https://api.example.com/v1/", "k")
            .as_value()
            .clone();
        v["llm"]["backends"]["unused"] = json!({
            "kind": "openai_compat", "base_url": "http://192.168.1.5/v1/", "model": "m", "api_key": "k"
        });
        assert_eq!(h.rebuild(&Config::from_value(v).unwrap()), Built::Ready);
        assert_eq!(h.config_problem(), None);
    }

    #[tokio::test]
    async fn invalid_router_config_falls_back_to_unconfigured_translator() {
        let (h, tr) = hub();
        let mut v = cfg_for("http://x/v1/", "k").as_value().clone();
        // 路由指向不存在的后端
        v["llm"]["tasks"]["translate"]["primary"] = json!("ghost");
        assert_eq!(h.rebuild(&Config::from_value(v).unwrap()), Built::Invalid);
        assert!(h.router().is_none());
        assert_eq!(
            tr.translate(&req()).await.unwrap_err().kind,
            TrKind::Unconfigured
        );
    }

    #[tokio::test]
    async fn configure_rebuilds_only_when_llm_subtree_changes() {
        let (h, _) = hub();
        let c = cfg_for("http://127.0.0.1:9/v1/", "k");
        assert!(h.configure(&c), "首次必须构建");
        assert!(!h.configure(&c), "同一份配置不重建");
        let mut v = c.as_value().clone();
        v["subtitle"]["font_size"] = json!(30);
        assert!(
            !h.configure(&Config::from_value(v).unwrap()),
            "无关键不重建"
        );
        assert!(
            h.configure(&cfg_for("http://127.0.0.1:9/v1/", "k2")),
            "Key 变了要重建"
        );
    }

    /// 评审 P2 #8：清除设置（API Key 清空）后，经 `configure` 重建，路由器不再持旧 Key。
    #[tokio::test]
    async fn clearing_api_key_rebuilds_router_without_old_key() {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_raw(ok_body("x").into_bytes(), "application/json"),
            )
            .mount(&srv)
            .await;
        let (h, tr) = hub();
        let url = format!("{}/v1/", srv.uri());
        assert!(h.configure(&cfg_for(&url, "sk-old")));
        assert!(tr.translate(&req()).await.is_ok());
        // 清除设置 → Key 为空 → 后台重建 → 翻译回到“未配置”。
        LlmLifecycle(Arc::clone(&h)).configure(&cfg_for(&url, ""));
        let mut kind = None;
        for _ in 0..200 {
            if let Err(e) = tr.translate(&req()).await {
                kind = Some(e.kind);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(kind, Some(TrKind::Unconfigured));
    }

    /// 评审 P2 #9：较早登记的重建晚完成，不得覆盖较新配置的结果。
    #[tokio::test]
    async fn stale_rebuild_never_overwrites_newer_config() {
        let (h, tr) = hub();
        let old = cfg_for("http://127.0.0.1:9/v1/", "k-old");
        let mut bad = cfg_for("http://x/v1/", "k-new").as_value().clone();
        bad["llm"]["tasks"]["translate"]["primary"] = json!("ghost");
        let newer = Config::from_value(bad).unwrap();
        let g_old = h.claim_if_changed(&old).unwrap();
        let g_new = h.claim_if_changed(&newer).unwrap();
        assert!(g_new > g_old);
        // 新的先提交（Invalid：翻译退回未配置），旧的后完成：必须作废。
        assert_eq!(h.build(&newer, g_new), Built::Invalid);
        assert_eq!(h.build(&old, g_old), Built::Superseded);
        assert!(h.router().is_none());
        assert_eq!(
            tr.translate(&req()).await.unwrap_err().kind,
            TrKind::Unconfigured
        );
    }

    /// 评审 P2 #9：`PipelineHandle::configure` 不在调用线程重建（不拖慢全停路径），后台完成后生效。
    #[tokio::test]
    async fn lifecycle_configure_rebuilds_in_background() {
        let (h, _) = hub();
        let life = LlmLifecycle(Arc::clone(&h));
        let c = cfg_for("http://127.0.0.1:9/v1/", "k");
        life.configure(&c);
        // B486/B492：不再按固定时长轮询（并行全量时首次构建 genai 客户端会很慢），直接 join 后台重建线程。
        let hh = Arc::clone(&h);
        tokio::task::spawn_blocking(move || hh.wait_rebuild())
            .await
            .unwrap();
        assert!(h.router().is_some(), "后台重建应完成");
        assert!(!h.configure(&c), "同一份配置不再重建");
    }

    #[tokio::test]
    async fn offline_path_stops_cloud_requests_and_survives_rebuild() {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_raw(ok_body("x").into_bytes(), "application/json"),
            )
            .expect(0)
            .mount(&srv)
            .await;
        let (h, tr) = hub();
        let c = cfg_for(&format!("{}/v1/", srv.uri()), "k");
        h.rebuild(&c);
        h.on_network_path(&NetworkPath {
            online: false,
            kind: NetworkKind::Wifi,
        });
        let e = tr.translate(&req()).await.unwrap_err();
        assert_eq!(e.kind, TrKind::Net, "离线时云后端不发请求");
        // 重建后沿用最近的网络状态
        h.rebuild(&c);
        assert_eq!(tr.translate(&req()).await.unwrap_err().kind, TrKind::Net);
    }

    #[test]
    fn switch_to_primary_needs_a_router_and_is_noop_on_primary() {
        let (h, _tr) = hub();
        assert_eq!(
            h.switch_to_primary(),
            None,
            "没配置好翻译时没有可切换的路由器"
        );
        h.rebuild(&cfg_for("http://127.0.0.1:9/v1/", "k"));
        assert_eq!(h.switch_to_primary(), Some(0), "本来就在主后端");
    }

    fn hub_with_store() -> (Arc<LlmHub>, Arc<SharedStore>) {
        let store: Arc<SharedStore> = Arc::new(Mutex::new(Box::new(MemoryStore::new())));
        let h = LlmHub::new(
            Arc::new(SwappableTranslator::default()),
            Arc::clone(&store),
            Arc::new(AtomicU64::new(0)),
            Arc::new(crate::speak::MonotonicClock::new()),
            mock_mt(),
        );
        (h, store)
    }

    fn usage_rows(store: &SharedStore) -> usize {
        store
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .list_usage()
            .len()
    }

    #[tokio::test]
    async fn test_backend_success_reports_elapsed_and_writes_usage() {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(header("authorization", "Bearer sk-test-config-key"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(
                ok_sse("你好，这是连接测试。").into_bytes(),
                "text/event-stream",
            ))
            .expect(1)
            .mount(&srv)
            .await;
        let (h, store) = hub_with_store();
        // 此前没有任何构建：测试连接会先让路由器与最新配置一致（刚保存的 Key 立即可测）。
        let cfg = cfg_for(&format!("{}/v1/", srv.uri()), "sk-test-config-key");
        let r = h.test_backend_within(&cfg, "mock", 5_000).await;
        assert!(r.ok && r.code.is_none(), "{r:?}");
        assert!(r.first_token_ms.is_some(), "成功测试要带首 token 实测值");
        assert_eq!(usage_rows(&store), 1, "测试连接要写 usage");
    }

    /// 票 03：刚保存后立刻点“测试连接”——同一份配置的后台重建还在途时，必须先等它完成，
    /// 否则探测打到旧路由器（旧 Key/旧地址），出现“测试连接假失败”。
    #[tokio::test]
    async fn test_backend_waits_for_in_flight_background_rebuild() {
        let old_srv = MockServer::start().await;
        // 旧路由器（旧 Key）绝不能被探测到；被探测到就会在测试结束时因 expect(0) 判红。
        Mock::given(method("POST"))
            .and(header("authorization", "Bearer sk-old"))
            .respond_with(ResponseTemplate::new(401))
            .expect(0)
            .mount(&old_srv)
            .await;
        let new_srv = MockServer::start().await;
        Mock::given(method("POST"))
            .and(header("authorization", "Bearer sk-new"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_raw(ok_sse("你好。").into_bytes(), "text/event-stream"),
            )
            .expect(1)
            .mount(&new_srv)
            .await;

        let (h, _) = hub_with_store();
        let old = cfg_for(&format!("{}/v1/", old_srv.uri()), "sk-old");
        assert_eq!(h.rebuild(&old), Built::Ready, "先建好旧路由器");

        // 模拟 `set_config` 的后台重建：指纹已登记，线程稍后才真正构建（在途窗口 120ms）。
        let new = cfg_for(&format!("{}/v1/", new_srv.uri()), "sk-new");
        let gen = h.claim_if_changed(&new).expect("新配置应登记重建意图");
        let hub = Arc::clone(&h);
        let new_for_thread = new.clone();
        let handle = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(120));
            hub.build(&new_for_thread, gen);
        });
        *h.rebuild_thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(handle);

        // 修复前：不等在途重建，直接探测旧路由器 → 401；修复后：先等重建 → 新路由器成功。
        let r = h.test_backend_within(&new, "mock", 5_000).await;
        assert!(r.ok, "测试连接必须命中刚保存的新后端：{r:?}");
    }

    #[tokio::test]
    async fn test_backend_401_maps_to_auth_and_never_leaks_key_or_body() {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(401).set_body_raw(
                br#"{"error":{"message":"bad key sk-LEAKED-123"}}"#.to_vec(),
                "application/json",
            ))
            .mount(&srv)
            .await;
        let (h, store) = hub_with_store();
        let cfg = cfg_for(&format!("{}/v1/", srv.uri()), "sk-LEAKED-123");
        let r = h.test_backend_within(&cfg, "mock", 5_000).await;
        assert!(!r.ok);
        assert_eq!(r.code, Some(ptt_core::ErrorCode::TrAuth));
        let dump = format!("{r:?}");
        assert!(
            !dump.contains("LEAKED") && !dump.contains(&srv.uri()),
            "{dump}"
        );
        assert_eq!(usage_rows(&store), 0, "失败不记 usage");
        // 失败的测试不得影响会议路由：同一路由器仍可用（不被熔断）。
        assert!(h.router().is_some());
    }

    #[tokio::test]
    async fn test_backend_timeout_is_timeout_code() {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_raw(ok_body("x").into_bytes(), "application/json")
                    .set_delay(std::time::Duration::from_millis(1_500)),
            )
            .mount(&srv)
            .await;
        let (h, _) = hub_with_store();
        let cfg = cfg_for(&format!("{}/v1/", srv.uri()), "k");
        let r = h.test_backend_within(&cfg, "mock", 200).await;
        assert!(!r.ok);
        assert_eq!(r.code, Some(ptt_core::ErrorCode::TrTimeout));
        assert!(r.ms >= 150, "{r:?}");
    }

    #[tokio::test]
    async fn test_backend_without_key_is_unconfigured_and_unknown_backend_too() {
        let (h, _) = hub_with_store();
        let cfg = cfg_for("http://127.0.0.1:9/v1/", "");
        let r = h.test_backend_within(&cfg, "mock", 1_000).await;
        assert_eq!(r.code, Some(ptt_core::ErrorCode::TrUnconfigured));
        let r = h.test_backend_within(&cfg, "ghost", 1_000).await;
        assert_eq!(r.code, Some(ptt_core::ErrorCode::TrUnconfigured));
        // 路由配置不合法（路由器构建失败）也只是“未配置”，不 panic。
        let mut v = cfg.as_value().clone();
        v["llm"]["tasks"]["translate"]["primary"] = json!("ghost");
        let r = h
            .test_backend_within(&Config::from_value(v).unwrap(), "mock", 1_000)
            .await;
        assert_eq!(r.code, Some(ptt_core::ErrorCode::TrUnconfigured));
    }

    #[test]
    fn shrink_keeps_only_latest_turn() {
        let mut r = req();
        r.context = (0..4)
            .map(|i| ptt_translate::ContextTurn {
                speaker: None,
                src: format!("s{i}"),
                dst: format!("d{i}"),
            })
            .collect();
        let s = shrink(&r);
        assert_eq!(s.context.len(), 1);
        assert_eq!(s.context[0].src, "s3");
    }

    /// bl-05：纪要/背景各有自己的路由器（各自超时），与翻译路由器分开。
    #[tokio::test]
    async fn minutes_and_background_have_separate_timeout_routers() {
        let (h, _) = hub();
        let mut v = cfg_for("http://127.0.0.1:9/v1/", "k").as_value().clone();
        v["llm"]["tasks"]["minutes"]["timeout_s"] = json!(60);
        v["llm"]["tasks"]["background"]["timeout_s"] = json!(45);
        assert_eq!(h.rebuild(&Config::from_value(v).unwrap()), Built::Ready);
        let cur = h.current.read().unwrap();
        let c = cur.as_ref().expect("router built");
        assert!(
            !Arc::ptr_eq(&c.router, &c.minutes),
            "纪要不能复用翻译路由器（超时不同）"
        );
        assert!(
            !Arc::ptr_eq(&c.router, &c.background),
            "背景不能复用翻译路由器（超时不同）"
        );
        assert!(!Arc::ptr_eq(&c.minutes, &c.background));
    }

    #[tokio::test]
    async fn minutes_adapter_maps_failures_and_uses_router() {
        let (h, _) = hub();
        let a = h.minutes_llm();
        let r = LlmRequest {
            task: LlmTask::Minutes,
            system: "s".into(),
            user: "u".into(),
            max_tokens: 16,
        };
        // 未构建路由器：Auth（去设置）
        assert_eq!(a.complete(&r).await.unwrap_err().kind, LlmErrorKind::Auth);
        // 已构建但 minutes 任务未启用（无路由）：同为 Auth/未配置
        h.rebuild(&cfg_for("http://127.0.0.1:9/v1/", "k"));
        assert_eq!(a.complete(&r).await.unwrap_err().kind, LlmErrorKind::Auth);
    }

    #[test]
    fn local_state_strings_and_hints_cover_every_state() {
        for (s, w) in [
            (LocalState::NotInstalled, "not_installed"),
            (LocalState::NotRunning, "not_running"),
            (LocalState::NoModel, "no_model"),
            (LocalState::Loading, "loading"),
            (LocalState::Ready, "ready"),
        ] {
            assert_eq!(local_state_str(s), w);
            let st = LocalStatus {
                state: s,
                models: vec![],
                needs_warmup: false,
                remote_blocked: false,
            };
            assert!(!local_hint(LocalKind::Ollama, &st).is_empty());
            assert!(!local_hint(LocalKind::LmStudio, &st).is_empty());
        }
        let blocked = LocalStatus {
            state: LocalState::NotRunning,
            models: vec![],
            needs_warmup: false,
            remote_blocked: true,
        };
        assert!(local_hint(LocalKind::Ollama, &blocked).contains("本机"));
    }

    #[test]
    fn fast_model_gate_targets_matching_backend_and_toggles() {
        let cfg = Config::from_value(json!({
            "llm": {"backends": {"ollama": {
                "kind": "ollama", "base_url": "http://127.0.0.1:11434/", "model": "qwen3:4b"
            }}},
            "translate": {"backlog": {"fast_model": "ollama:qwen3:4b"}}
        }))
        .unwrap();
        let g = FastModelGate::default();
        g.set_target(FastModelGate::target_of(&cfg, &tuning::backend_specs(&cfg)));
        assert_eq!(g.active_backend(), None, "未到 L4 不切换");
        g.set_active(true);
        assert_eq!(g.active_backend().as_deref(), Some("ollama"));
        g.set_active(false);
        assert_eq!(g.active_backend(), None, "档位回落回主模型");

        // 模型名与后端配置不符：路由器无法按该模型发请求 → 视为不可用，不切换。
        let bad = Config::from_value(json!({
            "llm": {"backends": {"ollama": {
                "kind": "ollama", "base_url": "http://127.0.0.1:11434/", "model": "qwen3:4b"
            }}},
            "translate": {"backlog": {"fast_model": "ollama:other"}}
        }))
        .unwrap();
        let g2 = FastModelGate::default();
        g2.set_target(FastModelGate::target_of(&bad, &tuning::backend_specs(&bad)));
        g2.set_active(true);
        assert_eq!(g2.active_backend(), None);

        // 后端不存在：同样不切换。
        let missing = Config::from_value(json!({
            "translate": {"backlog": {"fast_model": "nope:model"}}
        }))
        .unwrap();
        let g3 = FastModelGate::default();
        g3.set_target(FastModelGate::target_of(
            &missing,
            &tuning::backend_specs(&missing),
        ));
        g3.set_active(true);
        assert_eq!(g3.active_backend(), None);
    }

    // ───── 票 14：纯本地 / 云端文字按方向 scheme 选路 ─────

    fn req_for(chain: Chain) -> TranslateRequest {
        let mut r = req();
        r.chain = chain;
        r
    }

    /// 两份文字配置（云端文字 primary=cloud；纯本地 primary 由参数决定）+ 每方向 scheme。
    fn cfg_routes(
        cloud_url: &str,
        local_url: &str,
        local_primary: &str,
        local_fallback: bool,
        listen: &str,
        speak: &str,
    ) -> Config {
        let mut v = Config::default().as_value().clone();
        v["llm"]["backends"] = json!({
            "cloud": {
                "kind": "openai_compat",
                "base_url": cloud_url,
                "model": "m-1",
                "api_key": "sk-test-not-a-real-key"
            },
            "local": {
                "kind": "ollama",
                "base_url": local_url,
                "model": "qwen3:4b"
            }
        });
        v["llm"]["tasks"]["translate"] =
            json!({"mode": "cloud", "primary": "cloud", "fallback": null});
        v["llm"]["local"] = json!({"primary": local_primary, "system_mt_fallback": local_fallback});
        v["llm"]["fallback"]["system_mt"] = json!(false);
        v["llm"]["tasks"]["minutes"]["enabled"] = json!(false);
        v["llm"]["tasks"]["background"]["enabled"] = json!(false);
        v["link"]["listen"]["scheme"] = json!(listen);
        v["link"]["speak"]["scheme"] = json!(speak);
        Config::from_value(v).unwrap()
    }

    fn ollama_ok(text: &str) -> String {
        json!({
            "model": "qwen3:4b",
            "created_at": "2026-01-01T00:00:00Z",
            "message": {"role": "assistant", "content": text},
            "done": true,
            "done_reason": "stop",
            "prompt_eval_count": 3,
            "eval_count": 2
        })
        .to_string()
    }

    async fn count_requests(server: &MockServer) -> usize {
        server
            .received_requests()
            .await
            .map(|r| r.len())
            .unwrap_or(0)
    }

    #[tokio::test]
    async fn local_scheme_never_calls_cloud_and_directions_route_independently() {
        let cloud = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_raw(ok_body("云端译文").into_bytes(), "application/json"),
            )
            .mount(&cloud)
            .await;
        let local = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/chat"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_raw(ollama_ok("本地译文").into_bytes(), "application/json"),
            )
            .mount(&local)
            .await;

        let tr = Arc::new(SwappableTranslator::default());
        let mt = Arc::new(ptt_platform::mock::MockSystemMt::default());
        let h = LlmHub::new(
            Arc::clone(&tr),
            Arc::new(Mutex::new(Box::new(MemoryStore::new()))),
            Arc::new(AtomicU64::new(0)),
            Arc::new(crate::speak::MonotonicClock::new()),
            mt.clone() as Arc<dyn ptt_platform::SystemMt>,
        );
        let cfg = cfg_routes(
            &format!("{}/v1/", cloud.uri()),
            &format!("{}/", local.uri()),
            "local",
            false,
            "local",
            "text",
        );
        assert_eq!(h.rebuild(&cfg), Built::Ready);

        // 听=纯本地：只打本机后端，云端 transport 一次都不碰。
        let listen = tr.translate(&req_for(Chain::Listen)).await.unwrap();
        assert_eq!(listen.text, "本地译文");
        assert_eq!(listen.backend, "local");
        assert_eq!(
            count_requests(&cloud).await,
            0,
            "纯本地方向不得触达云端 transport"
        );
        assert_eq!(mt.calls(), 0, "本机后端成功时不应调用系统翻译兜底");

        // 说=云端文字：同一时刻走云端路由。
        let speak = tr.translate(&req_for(Chain::Speak)).await.unwrap();
        assert_eq!(speak.text, "云端译文");
        assert_eq!(speak.backend, "cloud");
        assert_eq!(count_requests(&cloud).await, 1);
        assert_eq!(
            count_requests(&local).await,
            1,
            "云端文字方向不得误用本机后端"
        );
    }

    /// 评审 P2-6：L4 快速模型目标若指向云端后端，纯本地方向不得被它带偏——本地分支只认本机
    /// 后端；云端 transport 零请求、也不得误判成「未配置」去兜底系统翻译。
    #[tokio::test]
    async fn local_scheme_ignores_cloud_fast_model_target() {
        let cloud = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_raw(ok_body("云端译文").into_bytes(), "application/json"),
            )
            .mount(&cloud)
            .await;
        let local = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/chat"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_raw(ollama_ok("本地译文").into_bytes(), "application/json"),
            )
            .mount(&local)
            .await;

        let tr = Arc::new(SwappableTranslator::default());
        let mt = Arc::new(ptt_platform::mock::MockSystemMt::default());
        let h = LlmHub::new(
            Arc::clone(&tr),
            Arc::new(Mutex::new(Box::new(MemoryStore::new()))),
            Arc::new(AtomicU64::new(0)),
            Arc::new(crate::speak::MonotonicClock::new()),
            mt.clone() as Arc<dyn ptt_platform::SystemMt>,
        );
        let mut v = cfg_routes(
            &format!("{}/v1/", cloud.uri()),
            &format!("{}/", local.uri()),
            "local",
            false,
            "local",
            "local",
        )
        .as_value()
        .clone();
        // 快速模型指向云端后端（模型名与后端配置一致，全局闸会接受它）。
        v["translate"]["backlog"]["fast_model"] = json!("cloud:m-1");
        assert_eq!(h.rebuild(&Config::from_value(v).unwrap()), Built::Ready);

        // 旁听进入积压 L4：切快速模型（同一时刻两个方向都会收到开关）。
        tr.set_fast_model(true);
        let r = tr.translate(&req_for(Chain::Listen)).await.unwrap();
        assert_eq!(r.text, "本地译文");
        assert_eq!(r.backend, "local");
        assert_eq!(
            count_requests(&cloud).await,
            0,
            "纯本地方向不得因云快速模型触达云端 transport"
        );
        assert_eq!(
            mt.calls(),
            0,
            "不得把云端快速模型名当成本地未配置而兜底系统翻译"
        );
        assert_eq!(count_requests(&local).await, 1);
    }

    /// 评审 P2-9：预热必须穿透 Swappable → Scheme → SystemMtRoute → RoutedHub → Router。
    /// 纯本地配置只热本机后端（HEAD 建连、不带 Key/正文），云端 transport 一次都不碰。
    #[tokio::test]
    async fn warm_reaches_local_backend_and_never_touches_cloud_for_local_scheme() {
        let cloud = MockServer::start().await;
        Mock::given(method("HEAD"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&cloud)
            .await;
        let local = MockServer::start().await;
        Mock::given(method("HEAD"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&local)
            .await;

        let tr = Arc::new(SwappableTranslator::default());
        let mt = Arc::new(ptt_platform::mock::MockSystemMt::default());
        let h = LlmHub::new(
            Arc::clone(&tr),
            Arc::new(Mutex::new(Box::new(MemoryStore::new()))),
            Arc::new(AtomicU64::new(0)),
            Arc::new(crate::speak::MonotonicClock::new()),
            mt as Arc<dyn ptt_platform::SystemMt>,
        );
        let cfg = cfg_routes(
            &format!("{}/v1/", cloud.uri()),
            &format!("{}/", local.uri()),
            "local",
            false,
            "local",
            "local",
        );
        assert_eq!(h.rebuild(&cfg), Built::Ready);

        tr.warm().await;
        assert_eq!(
            count_requests(&cloud).await,
            0,
            "两个方向都是纯本地时，预热不得触碰云端文字分支"
        );
        let local_reqs = local.received_requests().await.unwrap_or_default();
        assert_eq!(local_reqs.len(), 1, "预热应到达本机后端的建连请求（HEAD）");
        assert_eq!(local_reqs[0].method.as_str(), "HEAD");
        assert!(
            local_reqs[0].headers.get("authorization").is_none(),
            "预热不带 Key"
        );
        assert!(local_reqs[0].body.is_empty(), "预热不带用户文本");
    }

    /// 评审 P2-10：试听/自检探测必须按方向 scheme 选分支。纯本地方向没配云端 Key 时，
    /// 不得把「本地/系统翻译可用」误报成 `E_TR_UNCONFIGURED`。
    #[tokio::test]
    async fn probe_follows_local_scheme_without_cloud_key() {
        let cloud = MockServer::start().await;
        let tr = Arc::new(SwappableTranslator::default());
        let mt = Arc::new(ptt_platform::mock::MockSystemMt::default());
        let h = LlmHub::new(
            Arc::clone(&tr),
            Arc::new(Mutex::new(Box::new(MemoryStore::new()))),
            Arc::new(AtomicU64::new(0)),
            Arc::new(crate::speak::MonotonicClock::new()),
            mt.clone() as Arc<dyn ptt_platform::SystemMt>,
        );
        let mut v = cfg_routes(
            &format!("{}/v1/", cloud.uri()),
            "http://127.0.0.1:9/",
            "",
            true,
            "local",
            "text",
        )
        .as_value()
        .clone();
        // 云端文字后端没配 Key（运行时“未配置”，不是配置非法）；纯本地留空 = 系统翻译。
        v["llm"]["backends"]["cloud"]["api_key"] = json!("");
        assert_eq!(h.rebuild(&Config::from_value(v).unwrap()), Built::Ready);

        let probe = tr.probe();
        let r = probe.translate(&req_for(Chain::Listen)).await.unwrap();
        assert_eq!(r.engine.as_deref(), Some("system_mt"));
        assert!(mt.calls() >= 1, "纯本地留空时探测应真正调用系统翻译");
    }

    /// 评审 P2-10：纯本地方向即使云端 Key 已配，探测也不得触达云端 transport。
    #[tokio::test]
    async fn probe_in_local_scheme_never_calls_cloud_even_with_key() {
        let cloud = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_raw(ok_body("云端译文").into_bytes(), "application/json"),
            )
            .mount(&cloud)
            .await;
        let local = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/chat"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_raw(ollama_ok("本地译文").into_bytes(), "application/json"),
            )
            .mount(&local)
            .await;

        let tr = Arc::new(SwappableTranslator::default());
        let mt = Arc::new(ptt_platform::mock::MockSystemMt::default());
        let h = LlmHub::new(
            Arc::clone(&tr),
            Arc::new(Mutex::new(Box::new(MemoryStore::new()))),
            Arc::new(AtomicU64::new(0)),
            Arc::new(crate::speak::MonotonicClock::new()),
            mt as Arc<dyn ptt_platform::SystemMt>,
        );
        let cfg = cfg_routes(
            &format!("{}/v1/", cloud.uri()),
            &format!("{}/", local.uri()),
            "local",
            false,
            "local",
            "local",
        );
        assert_eq!(h.rebuild(&cfg), Built::Ready);

        let probe = tr.probe();
        let r = probe.translate(&req_for(Chain::Listen)).await.unwrap();
        assert_eq!(r.text, "本地译文");
        assert_eq!(r.backend, "local");
        assert_eq!(
            count_requests(&cloud).await,
            0,
            "纯本地方向探测不得触达云端"
        );
        assert_eq!(count_requests(&local).await, 1);
    }

    #[tokio::test]
    async fn switching_scheme_routes_the_next_request_without_rebuild() {
        let cloud = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_raw(ok_body("云端译文").into_bytes(), "application/json"),
            )
            .mount(&cloud)
            .await;
        let local = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/chat"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_raw(ollama_ok("本地译文").into_bytes(), "application/json"),
            )
            .mount(&local)
            .await;
        let (h, tr) = hub();
        let before = cfg_routes(
            &format!("{}/v1/", cloud.uri()),
            &format!("{}/", local.uri()),
            "local",
            false,
            "local",
            "local",
        );
        assert_eq!(h.rebuild(&before), Built::Ready);
        assert_eq!(
            tr.translate(&req_for(Chain::Listen)).await.unwrap().text,
            "本地译文"
        );

        // 只改 link.listen.scheme：不属于 llm.* 指纹（不重建路由器），但下一句必须改走云端文字。
        let mut v = before.as_value().clone();
        v["link"]["listen"]["scheme"] = json!("text");
        let after = Config::from_value(v).unwrap();
        assert!(!h.configure(&after), "scheme 变化不需要重建路由器");
        assert_eq!(
            tr.translate(&req_for(Chain::Listen)).await.unwrap().text,
            "云端译文",
            "切 scheme 后下一句按新路由"
        );
        assert_eq!(count_requests(&cloud).await, 1);
    }

    #[tokio::test]
    async fn empty_local_primary_uses_system_mt_and_never_cloud() {
        let cloud = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_raw(ok_body("云端译文").into_bytes(), "application/json"),
            )
            .mount(&cloud)
            .await;
        let tr = Arc::new(SwappableTranslator::default());
        let mt = Arc::new(ptt_platform::mock::MockSystemMt::default());
        let h = LlmHub::new(
            Arc::clone(&tr),
            Arc::new(Mutex::new(Box::new(MemoryStore::new()))),
            Arc::new(AtomicU64::new(0)),
            Arc::new(crate::speak::MonotonicClock::new()),
            mt.clone() as Arc<dyn ptt_platform::SystemMt>,
        );
        // 纯本地留空 = 系统翻译；云端文字配置仍然指向云端。
        let cfg = cfg_routes(
            &format!("{}/v1/", cloud.uri()),
            "http://127.0.0.1:9/",
            "",
            true,
            "local",
            "text",
        );
        assert_eq!(h.rebuild(&cfg), Built::Ready);
        let r = tr.translate(&req_for(Chain::Listen)).await.unwrap();
        assert_eq!(r.text, "[sys] Hello everyone");
        assert_eq!(r.engine.as_deref(), Some("system_mt"));
        assert_eq!(mt.calls(), 1);
        assert_eq!(count_requests(&cloud).await, 0, "空配置的纯本地也不得出网");
    }

    #[tokio::test]
    async fn local_fallback_flag_controls_system_mt_on_unconfigured_local_backend() {
        let cloud = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_raw(ok_body("云端译文").into_bytes(), "application/json"),
            )
            .mount(&cloud)
            .await;
        let tr = Arc::new(SwappableTranslator::default());
        let mt = Arc::new(ptt_platform::mock::MockSystemMt::default());
        let h = LlmHub::new(
            Arc::clone(&tr),
            Arc::new(Mutex::new(Box::new(MemoryStore::new()))),
            Arc::new(AtomicU64::new(0)),
            Arc::new(crate::speak::MonotonicClock::new()),
            mt.clone() as Arc<dyn ptt_platform::SystemMt>,
        );
        // 主后端指向云端后端（纯本地只接受本机后端）= 纯本地视为未配置；不触达云端。
        let with_fallback = cfg_routes(
            &format!("{}/v1/", cloud.uri()),
            "http://127.0.0.1:9/",
            "cloud",
            true,
            "local",
            "local",
        );
        assert_eq!(h.rebuild(&with_fallback), Built::Ready);
        let r = tr.translate(&req_for(Chain::Listen)).await.unwrap();
        assert_eq!(r.engine.as_deref(), Some("system_mt"));
        assert_eq!(mt.calls(), 1);

        // 关掉纯本地兜底：同样的配置返回「未配置」，仍不出网。
        let no_fallback = cfg_routes(
            &format!("{}/v1/", cloud.uri()),
            "http://127.0.0.1:9/",
            "cloud",
            false,
            "local",
            "local",
        );
        assert_eq!(h.rebuild(&no_fallback), Built::Ready);
        assert_eq!(
            tr.translate(&req_for(Chain::Listen))
                .await
                .unwrap_err()
                .kind,
            TrKind::Unconfigured
        );
        assert_eq!(mt.calls(), 1, "关掉兜底后不再调用系统翻译");
        assert_eq!(
            count_requests(&cloud).await,
            0,
            "任何情况下纯本地都不触达云端"
        );
    }
}
