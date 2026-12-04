//! 可热替换的翻译句柄：旁听/发言 actor 持有它，翻译 router（真实后端）就绪后 `set` 换入，无需重建 actor。
//!
//! 默认是“未配置”后端：每次翻译返回 `TrKind::Unconfigured`（状态机据此显示“翻译接口未设置，目前只显示原文”）。

use std::sync::{Arc, RwLock};

use ptt_core::{Chain, Config};
use ptt_translate::{
    BoxFuture, StreamOpts, StreamSink, TrKind, TranslateError, TranslateRequest, TranslateResponse,
    Translator,
};

/// 每方向的文字翻译路由（票 14）：`local` 只走纯本地配置（本机后端 / 系统翻译，绝不触达云端）；
/// `text` 走云端文字配置 `llm.tasks.translate`；`cloud` 是音频云腿（文字路由保持原行为）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteScheme {
    Local,
    Text,
    Cloud,
}

fn parse_scheme(raw: Option<&str>) -> RouteScheme {
    match raw {
        Some("text") => RouteScheme::Text,
        Some("cloud") => RouteScheme::Cloud,
        _ => RouteScheme::Local,
    }
}

/// 两个方向当前的 scheme 快照。`PipelineHandle::configure` 每次配置快照都会更新；翻译请求逐句读取，
/// 因此切换方式后**下一句**即按新路由，无需重建路由器（票 10 热切口径）。
pub struct SchemeState {
    schemes: RwLock<(RouteScheme, RouteScheme)>,
}

impl Default for SchemeState {
    fn default() -> Self {
        Self::new(&Config::default())
    }
}

impl SchemeState {
    pub fn new(cfg: &Config) -> Self {
        Self {
            schemes: RwLock::new(Self::from_config(cfg)),
        }
    }

    pub fn update(&self, cfg: &Config) {
        let next = Self::from_config(cfg);
        let mut g = self
            .schemes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *g = next;
    }

    fn from_config(cfg: &Config) -> (RouteScheme, RouteScheme) {
        (
            parse_scheme(cfg.get_str("link.listen.scheme")),
            parse_scheme(cfg.get_str("link.speak.scheme")),
        )
    }

    pub fn for_chain(&self, chain: Chain) -> RouteScheme {
        let g = self
            .schemes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match chain {
            Chain::Speak => g.1,
            Chain::Listen => g.0,
        }
    }

    /// 任一方向当前选择了该 scheme（预热用：只热当前会被用到的分支）。
    fn any(&self, scheme: RouteScheme) -> bool {
        let g = self
            .schemes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        g.0 == scheme || g.1 == scheme
    }
}

/// 按请求方向分派：`local` 方向只交给纯本地分支（其中不含任何云端后端），否则沿用云端文字路由。
/// 原始补全请求（纪要 / 背景，`src_lang=RAW_LANG`）不走 scheme 分派，保持既有任务路由。
pub struct SchemeTranslator {
    text: Arc<dyn Translator>,
    local: Arc<dyn Translator>,
    schemes: Arc<SchemeState>,
}

impl SchemeTranslator {
    pub fn new(
        text: Arc<dyn Translator>,
        local: Arc<dyn Translator>,
        schemes: Arc<SchemeState>,
    ) -> Self {
        Self {
            text,
            local,
            schemes,
        }
    }

    fn pick(&self, req: &TranslateRequest) -> &Arc<dyn Translator> {
        if !req.is_raw() && self.schemes.for_chain(req.chain) == RouteScheme::Local {
            &self.local
        } else {
            &self.text
        }
    }
}

impl Translator for SchemeTranslator {
    fn translate<'a>(
        &'a self,
        req: &'a TranslateRequest,
    ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
        let t = Arc::clone(self.pick(req));
        Box::pin(async move { t.translate(req).await })
    }

    fn translate_stream<'a>(
        &'a self,
        req: &'a TranslateRequest,
        sink: &'a dyn StreamSink,
        opts: StreamOpts,
    ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
        let t = Arc::clone(self.pick(req));
        Box::pin(async move { t.translate_stream(req, sink, opts).await })
    }

    /// 积压降级对两条文字分支都生效（调用方不区分 scheme）。
    fn set_fast_model(&self, active: bool) {
        self.text.set_fast_model(active);
        self.local.set_fast_model(active);
    }

    /// 只热当前 scheme 会用到的分支（评审 P2-9）：两个方向都选纯本地时绝不碰云端文字分支；
    /// 原始补全请求（纪要/背景）恒走 text 分支，故 text/cloud 任一方向在用就热 text。
    fn warm(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if self.schemes.any(RouteScheme::Text) || self.schemes.any(RouteScheme::Cloud) {
                self.text.warm().await;
            }
            if self.schemes.any(RouteScheme::Local) {
                self.local.warm().await;
            }
        })
    }
}

/// 试听 / 自检联通探测的 scheme 视图（评审 P2-10）：按请求方向选**当前 scheme** 的直连分支，
/// 不经过系统翻译自动兜底。此前 probe 恒为主 `RoutedHub`（文字分支），纯本地方向没配云端
/// Key 时会把「本地可用」误报成未配置。原始补全请求（纪要/背景）仍走文字分支。
pub struct SchemeProbe {
    text: Arc<dyn Translator>,
    local: Arc<dyn Translator>,
    schemes: Arc<SchemeState>,
}

impl SchemeProbe {
    pub fn new(
        text: Arc<dyn Translator>,
        local: Arc<dyn Translator>,
        schemes: Arc<SchemeState>,
    ) -> Self {
        Self {
            text,
            local,
            schemes,
        }
    }

    fn pick(&self, req: &TranslateRequest) -> &Arc<dyn Translator> {
        if !req.is_raw() && self.schemes.for_chain(req.chain) == RouteScheme::Local {
            &self.local
        } else {
            &self.text
        }
    }
}

impl Translator for SchemeProbe {
    fn translate<'a>(
        &'a self,
        req: &'a TranslateRequest,
    ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
        let t = Arc::clone(self.pick(req));
        Box::pin(async move { t.translate(req).await })
    }

    fn translate_stream<'a>(
        &'a self,
        req: &'a TranslateRequest,
        sink: &'a dyn StreamSink,
        opts: StreamOpts,
    ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
        let t = Arc::clone(self.pick(req));
        Box::pin(async move { t.translate_stream(req, sink, opts).await })
    }
}

use super::outbound::OutboundLog;

/// 未配置翻译后端：恒返回 `Unconfigured`。
#[derive(Debug, Default, Clone, Copy)]
pub struct UnconfiguredTranslator;

impl Translator for UnconfiguredTranslator {
    fn translate<'a>(
        &'a self,
        _req: &'a TranslateRequest,
    ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
        Box::pin(async { Err(TranslateError::new(TrKind::Unconfigured)) })
    }
}

/// 转发给当前内层翻译后端；`set` 原子替换（在途请求继续用旧后端完成）。
///
/// `probe` 是给「试听 / 联通探测」用的**不兜底**视图：字幕路由会包一层系统翻译自动兜底，
/// 但测试连接必须只测用户所选的翻译方式，不能因兜底成功而误报可用。
pub struct SwappableTranslator {
    inner: RwLock<Arc<dyn Translator>>,
    probe: RwLock<Option<Arc<dyn Translator>>>,
    /// 最近发出内容（`get_outbound_log`，N-363）：只在本进程内存，按原文记录。
    outbound: Arc<OutboundLog>,
}

impl Default for SwappableTranslator {
    fn default() -> Self {
        Self::new(Arc::new(UnconfiguredTranslator))
    }
}

impl SwappableTranslator {
    pub fn new(initial: Arc<dyn Translator>) -> Self {
        Self {
            inner: RwLock::new(initial),
            probe: RwLock::new(None),
            outbound: Arc::new(OutboundLog::default()),
        }
    }

    /// 最近发出内容缓冲（`get_outbound_log` / `clear_outbound_log` 读它）。
    pub fn outbound(&self) -> Arc<OutboundLog> {
        Arc::clone(&self.outbound)
    }

    /// 翻译请求出站前记一条原文；原始补全请求（纪要/背景）不计入。
    fn note_outbound(&self, req: &TranslateRequest) {
        if req.is_raw() {
            return;
        }
        let dir = match req.chain {
            Chain::Listen => "peer_to_me",
            Chain::Speak => "me_to_peer",
        };
        self.outbound.record(now_ms(), dir, &req.text);
    }

    /// 换入新的翻译后端（如配置变化后重建的 router）。
    pub fn set(&self, t: Arc<dyn Translator>) {
        if let Ok(mut g) = self.inner.write() {
            *g = t;
        }
    }

    /// 设置「不兜底」探测视图（试听 / 自检联通）；`None` 时退回当前内层。
    pub fn set_probe(&self, t: Option<Arc<dyn Translator>>) {
        if let Ok(mut g) = self.probe.write() {
            *g = t;
        }
    }

    /// 供试听 / 自检联通使用：不经过系统翻译自动兜底，只测所选后端。
    pub fn probe(&self) -> Arc<dyn Translator> {
        self.probe
            .read()
            .ok()
            .and_then(|g| g.as_ref().map(Arc::clone))
            .unwrap_or_else(|| self.current())
    }

    fn current(&self) -> Arc<dyn Translator> {
        self.inner
            .read()
            .map(|g| Arc::clone(&g))
            .unwrap_or_else(|e| Arc::clone(&e.into_inner()))
    }
}

impl Translator for SwappableTranslator {
    fn translate<'a>(
        &'a self,
        req: &'a TranslateRequest,
    ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
        // e2e 钩子 H4：桩翻译（缺省构建恒为 None，走真实后端）。
        if let Some(stub) = crate::e2e_hooks::stub_translate(req) {
            return Box::pin(async move {
                if stub.delay_ms > 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(stub.delay_ms)).await;
                }
                stub.result
            });
        }
        let t = self.current();
        self.note_outbound(req);
        Box::pin(async move { t.translate(req).await })
    }

    fn translate_stream<'a>(
        &'a self,
        req: &'a TranslateRequest,
        sink: &'a dyn StreamSink,
        opts: StreamOpts,
    ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
        // e2e 钩子 H4：桩翻译没有真实增量，整句当一次回调（首 token = 返回时刻）。
        if let Some(stub) = crate::e2e_hooks::stub_translate(req) {
            return Box::pin(async move {
                if stub.delay_ms > 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(stub.delay_ms)).await;
                }
                if let Ok(r) = &stub.result {
                    sink.delta(&r.text);
                }
                stub.result
            });
        }
        let t = self.current();
        self.note_outbound(req);
        Box::pin(async move { t.translate_stream(req, sink, opts).await })
    }

    /// 积压降级开关：转发给当前内层（真实路由 `RoutedHub` 消费；未配置/测试后端忽略）。
    fn set_fast_model(&self, active: bool) {
        self.current().set_fast_model(active);
    }

    /// 预热转发给当前内层（评审 P2-9：此前在这里断链，真实路由器永远收不到预热）。
    fn warm(&self) -> BoxFuture<'_, ()> {
        let t = self.current();
        Box::pin(async move { t.warm().await })
    }
}

/// 当前毫秒时间戳（墙钟；失败回 0，仅用于列表排序/近期活动判定）。
fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ptt_core::{Chain, Lang, UtteranceId};
    use ptt_translate::fake::{FakeTranslator, Step};

    fn req() -> TranslateRequest {
        TranslateRequest {
            id: UtteranceId(1),
            chain: Chain::Listen,
            src_lang: Lang::new("en"),
            dst_lang: Lang::new("zh"),
            text: "hi".into(),
            speaker: None,
            context: Vec::new(),
            system: String::new(),
            max_tokens: 16,
            fixes: false,
        }
    }

    #[tokio::test]
    async fn default_is_unconfigured_then_set_swaps_backend() {
        let s = SwappableTranslator::default();
        let e = s.translate(&req()).await.unwrap_err();
        assert_eq!(e.kind, TrKind::Unconfigured);
        s.set(Arc::new(FakeTranslator::new(vec![Step::ok("你好")])));
        assert_eq!(s.translate(&req()).await.unwrap().text, "你好");
    }

    #[tokio::test]
    async fn probe_uses_unwrapped_view_when_set() {
        let s = SwappableTranslator::default();
        let fallback = FakeTranslator::new(vec![Step::ok("兜底"), Step::ok("兜底")]);
        let primary =
            FakeTranslator::new(vec![Step::err(TranslateError::new(TrKind::Unconfigured))]);
        s.set(Arc::new(fallback));
        // 未设 probe：退回内层（有兜底）。
        assert_eq!(s.probe().translate(&req()).await.unwrap().text, "兜底");
        // 设了 probe：只测所选后端，错误如实返回。
        s.set_probe(Some(Arc::new(primary)));
        assert_eq!(
            s.probe().translate(&req()).await.unwrap_err().kind,
            TrKind::Unconfigured
        );
        // 字幕路径仍走内层。
        assert_eq!(s.translate(&req()).await.unwrap().text, "兜底");
    }
}
