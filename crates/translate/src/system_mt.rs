//! 系统翻译后端与路由兜底（spec/translation-system-mt.md）。
//!
//! - [`SystemMtTranslator`]：实现 [`Translator`]，把一句原文交给平台层的系统翻译（Apple Translation）；
//!   结果 `backend`/`model` 如实填 `system_mt`，并带 `engine="system_mt"`。
//! - [`SystemMtRoute`]：在既有 LLM 路由器（[`Translator`] 视图）外再包一层，实现第 4 节路由优先级：
//!   显式选系统翻译直走；否则先走 LLM，仅在「未配置 / 熔断」且开关开、语言包装好、语言对受支持时兜底；
//!   兜底失败按普通翻译失败处理，不升级成全局故障。恢复后下一句自然回主后端（本层无状态）。
//!
//! 纯逻辑：只依赖 `ptt_platform::SystemMt` 抽象（可注入 fake），业务 crate 不出现平台 API。

use std::sync::Arc;
use std::time::Duration;

use ptt_platform::{
    PlatformError, SystemMt, SystemMtPrepareOutcome, SystemMtState, SystemMtStatus,
};

use crate::{BoxFuture, TrKind, TranslateError, TranslateRequest, TranslateResponse, Translator};

/// 系统翻译单次调用（status/translate）的业务层上限（spec §7.1）。平台层另有 12 s 的 helper
/// 往返上限；这里是 helper 卡死、卡在协议层时的第二道保险。超时按 helper 不可用处理。
pub const CALL_TIMEOUT: Duration = Duration::from_secs(15);

fn timed_out(src: &str, dst: &str) -> TranslateError {
    TranslateError::new(TrKind::SystemMtUnavailable)
        .with_detail(format!("reason=timeout pair={src}>{dst}"))
}

/// 语言码 → Apple Translation 框架语言码。当前只承诺中英（契约 §10 非目标）。
pub fn system_lang(code: &str) -> Option<&'static str> {
    match code.to_ascii_lowercase().as_str() {
        "zh" | "zh-hans" | "zh-cn" | "zh-sg" | "zh-my" => Some("zh-Hans"),
        "en" | "en-us" | "en-gb" | "en-au" | "en-ca" => Some("en"),
        _ => None,
    }
}

/// 平台错误 → 翻译错误。`detail` 只记语言对与脱敏原因（spec/errors.md：pack/unsupported 记
/// `pair=<src>>dst`；unavailable 的 reason 收敛为 helper_missing / helper_crashed / timeout）。
fn map_platform_err(e: PlatformError, src: &str, dst: &str) -> TranslateError {
    let pair = format!("pair={src}>{dst}");
    let unavailable = |reason: &str| {
        TranslateError::new(TrKind::SystemMtUnavailable)
            .with_detail(format!("reason={reason} {pair}"))
    };
    let sanitize = |raw: &str| match raw {
        "helper_missing"
        | "helper_spawn_failed"
        | "helper_no_stdin"
        | "helper_no_stdout"
        | "spawn"
        | "encode" => "helper_missing",
        "timeout" | "timed_out" => "timeout",
        _ => "helper_crashed",
    };
    match e {
        PlatformError::SystemMtPack => TranslateError::new(TrKind::SystemMtPack)
            .with_detail(format!("reason=pack_missing {pair}")),
        PlatformError::SystemMtUnsupported | PlatformError::Unsupported => {
            TranslateError::new(TrKind::SystemMtUnsupported)
                .with_detail(format!("reason=pair_unsupported {pair}"))
        }
        PlatformError::SystemMtUnavailable(reason) => unavailable(sanitize(&reason)),
        PlatformError::Os(reason) => unavailable(sanitize(&reason)),
        other => {
            let raw = format!("{other}");
            unavailable(sanitize(&raw))
        }
    }
}

/// 语言对不受支持的错误（detail 记 `pair=<src>>dst`，spec/errors.md）。
fn pair_unsupported(src: &str, dst: &str) -> TranslateError {
    TranslateError::new(TrKind::SystemMtUnsupported)
        .with_detail(format!("reason=pair_unsupported pair={src}>{dst}"))
}

/// 解析语言对；不支持返回 `SystemMtUnsupported`。
fn pair(req: &TranslateRequest) -> Result<(&'static str, &'static str), TranslateError> {
    let src = system_lang(&req.src_lang.0)
        .ok_or_else(|| pair_unsupported(&req.src_lang.0, &req.dst_lang.0))?;
    let dst = system_lang(&req.dst_lang.0)
        .ok_or_else(|| pair_unsupported(&req.src_lang.0, &req.dst_lang.0))?;
    Ok((src, dst))
}

/// 查询当前语言对三态（供 IPC `system_mt_status`）；语言对不受支持时返回 `unsupported`。
pub async fn status(
    mt: &dyn SystemMt,
    src_lang: &str,
    dst_lang: &str,
) -> Result<SystemMtStatus, TranslateError> {
    let src = system_lang(src_lang);
    let dst = system_lang(dst_lang);
    match (src, dst) {
        (Some(s), Some(d)) => mt
            .status(s.to_string(), d.to_string())
            .await
            .map_err(|e| map_platform_err(e, s, d)),
        _ => Ok(SystemMtStatus {
            state: SystemMtState::Unsupported,
            src: src_lang.to_string(),
            dst: dst_lang.to_string(),
        }),
    }
}

/// 触发语言包下载确认（供 IPC `system_mt_prepare`）。
pub async fn prepare(
    mt: &dyn SystemMt,
    src_lang: &str,
    dst_lang: &str,
) -> Result<(SystemMtPrepareOutcome, SystemMtStatus), TranslateError> {
    let src = system_lang(src_lang).ok_or_else(|| pair_unsupported(src_lang, dst_lang))?;
    let dst = system_lang(dst_lang).ok_or_else(|| pair_unsupported(src_lang, dst_lang))?;
    let outcome = mt
        .prepare(src.to_string(), dst.to_string())
        .await
        .map_err(|e| map_platform_err(e, src, dst))?;
    let state = mt
        .status(src.to_string(), dst.to_string())
        .await
        .map_err(|e| map_platform_err(e, src, dst))?;
    Ok((outcome, state))
}

/// 系统翻译后端（实现 [`Translator`]）。
pub struct SystemMtTranslator {
    mt: Arc<dyn SystemMt>,
    timeout: Duration,
}

impl SystemMtTranslator {
    pub fn new(mt: Arc<dyn SystemMt>) -> Self {
        Self {
            mt,
            timeout: CALL_TIMEOUT,
        }
    }

    /// 测试/定制用：覆盖单次调用上限。
    pub fn with_timeout(mt: Arc<dyn SystemMt>, timeout: Duration) -> Self {
        Self { mt, timeout }
    }
}

impl Translator for SystemMtTranslator {
    fn translate<'a>(
        &'a self,
        req: &'a TranslateRequest,
    ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
        Box::pin(async move {
            let (src, dst) = pair(req)?;
            if src == dst {
                // 同语言不调系统翻译，原样返回（带 engine 以便如实标注）。
                return Ok(TranslateResponse {
                    text: req.text.clone(),
                    backend: "system_mt".to_string(),
                    model: "system_mt".to_string(),
                    engine: Some("system_mt".to_string()),
                    fixes: Vec::new(),
                });
            }
            let text = match tokio::time::timeout(
                self.timeout,
                self.mt
                    .translate(req.id.0, req.text.clone(), src.to_string(), dst.to_string()),
            )
            .await
            {
                Ok(r) => r.map_err(|e| map_platform_err(e, src, dst))?,
                Err(_) => return Err(timed_out(src, dst)),
            };
            Ok(TranslateResponse {
                text,
                backend: "system_mt".to_string(),
                model: "system_mt".to_string(),
                engine: Some("system_mt".to_string()),
                fixes: Vec::new(),
            })
        })
    }
}

/// 自动兜底只对「后端不可用」的既有口径生效：未配置、熔断打开。
fn should_fallback(e: &TranslateError) -> bool {
    matches!(e.kind, TrKind::Unconfigured | TrKind::BreakerOpen)
}

/// 在 LLM 路由外再包一层系统翻译兜底（无状态，恢复后下一句自然回主后端）。
pub struct SystemMtRoute {
    primary: Arc<dyn Translator>,
    mt: Arc<dyn SystemMt>,
    auto_fallback: bool,
    /// 用户显式选中系统翻译：直走，不回落 LLM。
    primary_is_system: bool,
    timeout: Duration,
}

impl SystemMtRoute {
    pub fn new(
        primary: Arc<dyn Translator>,
        mt: Arc<dyn SystemMt>,
        auto_fallback: bool,
        primary_is_system: bool,
    ) -> Self {
        Self {
            primary,
            mt,
            auto_fallback,
            primary_is_system,
            timeout: CALL_TIMEOUT,
        }
    }

    /// 测试/定制用：覆盖单次系统翻译调用上限。
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// 兜底路径的单次尝试：先确认语言包 `installed`，再翻译；每一步都有超时。
    async fn try_system_once(
        &self,
        req: &TranslateRequest,
    ) -> Result<TranslateResponse, TranslateError> {
        let (src, dst) = pair(req)?;
        let st = match tokio::time::timeout(
            self.timeout,
            self.mt.status(src.to_string(), dst.to_string()),
        )
        .await
        {
            Ok(r) => r.map_err(|e| map_platform_err(e, src, dst))?,
            Err(_) => return Err(timed_out(src, dst)),
        };
        match st.state {
            SystemMtState::Installed => {
                let text = match tokio::time::timeout(
                    self.timeout,
                    self.mt
                        .translate(req.id.0, req.text.clone(), src.to_string(), dst.to_string()),
                )
                .await
                {
                    Ok(r) => r.map_err(|e| map_platform_err(e, src, dst))?,
                    Err(_) => return Err(timed_out(src, dst)),
                };
                Ok(TranslateResponse {
                    text,
                    backend: "system_mt".to_string(),
                    model: "system_mt".to_string(),
                    engine: Some("system_mt".to_string()),
                    fixes: Vec::new(),
                })
            }
            SystemMtState::Supported => Err(TranslateError::new(TrKind::SystemMtPack)
                .with_detail(format!("reason=pack_missing pair={src}>{dst}"))),
            SystemMtState::Unsupported => Err(pair_unsupported(src, dst)),
        }
    }

    /// 兜底路径单次尝试。「helper 不可用自动重试 1 次」由上层统一负责（监听实时链路按
    /// `kind_retry_cap`、发言链路按同一上限），此处不得再自行重试，否则整链会叠加成多次
    /// helper 调用（评审 P2-7）。
    async fn try_system(
        &self,
        req: &TranslateRequest,
    ) -> Result<TranslateResponse, TranslateError> {
        self.try_system_once(req).await
    }
}

impl Translator for SystemMtRoute {
    fn translate<'a>(
        &'a self,
        req: &'a TranslateRequest,
    ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
        Box::pin(async move {
            if self.primary_is_system {
                return self.primary.translate(req).await;
            }
            match self.primary.translate(req).await {
                Ok(r) => Ok(r),
                Err(primary_err) => {
                    if !self.auto_fallback || !should_fallback(&primary_err) {
                        return Err(primary_err);
                    }
                    // 兜底失败按普通翻译失败处理：返回主后端错误，不升级全局故障。
                    self.try_system(req).await.or(Err(primary_err))
                }
            }
        })
    }

    /// 积压降级只作用于主路线；系统翻译兜底不参与模型切换。
    fn set_fast_model(&self, active: bool) {
        self.primary.set_fast_model(active);
    }

    /// 预热主路线（评审 P2-9：此前本层没转发，真实路由器永远收不到）。兜底的系统翻译是
    /// 平台内进程调用，没有可预热的网络连接，不预热。
    fn warm(&self) -> BoxFuture<'_, ()> {
        self.primary.warm()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ptt_core::{Chain, Lang, UtteranceId};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// 可注入的 fake 系统翻译（不依赖真实框架）。
    struct FakeMt {
        state: SystemMtState,
        prepare: SystemMtPrepareOutcome,
    }
    impl FakeMt {
        fn installed() -> Arc<Self> {
            Arc::new(Self {
                state: SystemMtState::Installed,
                prepare: SystemMtPrepareOutcome::Installed,
            })
        }
    }
    impl SystemMt for FakeMt {
        fn status(
            &self,
            src: String,
            dst: String,
        ) -> ptt_platform::BoxFuture<Result<SystemMtStatus, PlatformError>> {
            let state = self.state;
            Box::pin(async move { Ok(SystemMtStatus { state, src, dst }) })
        }
        fn prepare(
            &self,
            _: String,
            _: String,
        ) -> ptt_platform::BoxFuture<Result<SystemMtPrepareOutcome, PlatformError>> {
            let o = self.prepare;
            Box::pin(async move { Ok(o) })
        }
        fn translate(
            &self,
            _: u64,
            text: String,
            _: String,
            _: String,
        ) -> ptt_platform::BoxFuture<Result<String, PlatformError>> {
            Box::pin(async move { Ok(format!("[sys] {text}")) })
        }
    }

    fn req(text: &str) -> TranslateRequest {
        TranslateRequest {
            id: UtteranceId(7),
            chain: Chain::Listen,
            src_lang: Lang::new("en"),
            dst_lang: Lang::new("zh"),
            text: text.into(),
            speaker: None,
            context: vec![],
            system: "sys".into(),
            max_tokens: 64,
            fixes: false,
        }
    }

    /// 用 Tokio 当前线程运行时推进：系统翻译现在带 `tokio::time::timeout`，需要 timer reactor。
    fn block_on<F: std::future::Future>(fut: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("tokio runtime")
            .block_on(fut)
    }

    struct Primary {
        result: Result<&'static str, TrKind>,
        calls: AtomicUsize,
    }

    impl Primary {
        fn ok(t: &'static str) -> Arc<Self> {
            Arc::new(Self {
                result: Ok(t),
                calls: AtomicUsize::new(0),
            })
        }
        fn err(k: TrKind) -> Arc<Self> {
            Arc::new(Self {
                result: Err(k),
                calls: AtomicUsize::new(0),
            })
        }
    }

    impl Translator for Primary {
        fn translate<'a>(
            &'a self,
            _: &'a TranslateRequest,
        ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let r = self.result;
            Box::pin(async move {
                match r {
                    Ok(t) => Ok(TranslateResponse {
                        text: t.into(),
                        backend: "llm".into(),
                        model: "llm".into(),
                        engine: None,
                        fixes: Vec::new(),
                    }),
                    Err(k) => Err(TranslateError::new(k)),
                }
            })
        }
    }

    #[test]
    fn lang_mapping_only_zh_en() {
        assert_eq!(system_lang("zh"), Some("zh-Hans"));
        assert_eq!(system_lang("EN"), Some("en"));
        assert_eq!(system_lang("ja"), None);
    }

    #[test]
    fn system_translator_marks_engine() {
        let mt: Arc<dyn SystemMt> = FakeMt::installed();
        let t = SystemMtTranslator::new(mt);
        let r = block_on(t.translate(&req("hello"))).unwrap();
        assert_eq!(r.backend, "system_mt");
        assert_eq!(r.model, "system_mt");
        assert_eq!(r.engine.as_deref(), Some("system_mt"));
    }

    #[test]
    fn primary_ok_returns_llm_without_engine() {
        let mt: Arc<dyn SystemMt> = FakeMt::installed();
        let p = Primary::ok("你好");
        let r = SystemMtRoute::new(p.clone(), mt, true, false);
        let out = block_on(r.translate(&req("hi"))).unwrap();
        assert_eq!(out.text, "你好");
        assert_eq!(out.engine, None);
        assert_eq!(p.calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn unconfigured_primary_falls_back_to_system() {
        let mt: Arc<dyn SystemMt> = FakeMt::installed();
        let p = Primary::err(TrKind::Unconfigured);
        let r = SystemMtRoute::new(p, mt, true, false);
        let out = block_on(r.translate(&req("hi"))).unwrap();
        assert_eq!(out.engine.as_deref(), Some("system_mt"));
        assert_eq!(out.text, "[sys] hi");
    }

    #[test]
    fn breaker_primary_falls_back_to_system() {
        let mt: Arc<dyn SystemMt> = FakeMt::installed();
        let p = Primary::err(TrKind::BreakerOpen);
        let r = SystemMtRoute::new(p, mt, true, false);
        let out = block_on(r.translate(&req("hi"))).unwrap();
        assert_eq!(out.engine.as_deref(), Some("system_mt"));
    }

    #[test]
    fn fallback_off_keeps_primary_error() {
        let mt: Arc<dyn SystemMt> = FakeMt::installed();
        let p = Primary::err(TrKind::Unconfigured);
        let r = SystemMtRoute::new(p, mt, false, false);
        let e = block_on(r.translate(&req("hi"))).unwrap_err();
        assert_eq!(e.kind, TrKind::Unconfigured);
    }

    #[test]
    fn non_unavailable_error_is_not_fallen_back() {
        let mt: Arc<dyn SystemMt> = FakeMt::installed();
        let p = Primary::err(TrKind::Auth);
        let r = SystemMtRoute::new(p, mt, true, false);
        let e = block_on(r.translate(&req("hi"))).unwrap_err();
        assert_eq!(e.kind, TrKind::Auth);
    }

    #[test]
    fn pack_missing_does_not_mask_primary_error() {
        let mt: Arc<dyn SystemMt> = Arc::new(FakeMt {
            state: SystemMtState::Supported,
            prepare: SystemMtPrepareOutcome::Installed,
        });
        let p = Primary::err(TrKind::Unconfigured);
        let r = SystemMtRoute::new(p, mt, true, false);
        let e = block_on(r.translate(&req("hi"))).unwrap_err();
        // 兜底失败按主后端错误处理，不升级为 E_TR_SYSMT_PACK。
        assert_eq!(e.kind, TrKind::Unconfigured);
    }

    #[test]
    fn explicit_system_does_not_fall_back_to_llm() {
        let mt: Arc<dyn SystemMt> = FakeMt::installed();
        let system = Arc::new(SystemMtTranslator::new(Arc::clone(&mt)));
        let r = SystemMtRoute::new(system, mt, true, true);
        let out = block_on(r.translate(&req("hi"))).unwrap();
        assert_eq!(out.engine.as_deref(), Some("system_mt"));
    }

    /// 固定失败的 fake。
    struct ErrFake(PlatformError);
    impl SystemMt for ErrFake {
        fn status(
            &self,
            _: String,
            _: String,
        ) -> ptt_platform::BoxFuture<Result<SystemMtStatus, PlatformError>> {
            let e = self.0.clone();
            Box::pin(async move { Err(e) })
        }
        fn prepare(
            &self,
            _: String,
            _: String,
        ) -> ptt_platform::BoxFuture<Result<SystemMtPrepareOutcome, PlatformError>> {
            let e = self.0.clone();
            Box::pin(async move { Err(e) })
        }
        fn translate(
            &self,
            _: u64,
            _: String,
            _: String,
            _: String,
        ) -> ptt_platform::BoxFuture<Result<String, PlatformError>> {
            let e = self.0.clone();
            Box::pin(async move { Err(e) })
        }
    }

    #[test]
    fn status_maps_unsupported_pair_without_calling_platform() {
        // ja 不在中英范围内：直接 unsupported，不碰平台。
        let mt: Arc<dyn SystemMt> =
            Arc::new(ErrFake(PlatformError::SystemMtUnavailable("boom".into())));
        let st = block_on(status(mt.as_ref(), "ja", "en")).unwrap();
        assert_eq!(st.state, SystemMtState::Unsupported);
        assert_eq!(st.src, "ja");
    }

    #[test]
    fn pack_error_detail_has_pair_and_reason() {
        let mt: &dyn SystemMt = &ErrFake(PlatformError::SystemMtPack);
        let e = block_on(status(mt, "zh", "en")).unwrap_err();
        assert_eq!(e.kind, TrKind::SystemMtPack);
        assert_eq!(e.code(), ptt_core::ErrorCode::TrSysmtPack);
        let d = e.detail.unwrap();
        assert!(d.contains("reason=pack_missing"), "{d}");
        assert!(d.contains("pair=zh-Hans>en"), "{d}");
    }

    #[test]
    fn unsupported_error_maps_to_code_and_pair() {
        let mt: &dyn SystemMt = &ErrFake(PlatformError::SystemMtUnsupported);
        let e = block_on(status(mt, "en", "zh")).unwrap_err();
        assert_eq!(e.kind, TrKind::SystemMtUnsupported);
        assert_eq!(e.code(), ptt_core::ErrorCode::TrSysmtUnsupported);
        let d = e.detail.unwrap();
        assert!(d.contains("reason=pair_unsupported"), "{d}");
        assert!(d.contains("pair=en>zh-Hans"), "{d}");
    }

    #[test]
    fn unavailable_reason_is_sanitized() {
        for (raw, want) in [
            ("helper_missing", "helper_missing"),
            ("helper_spawn_failed", "helper_missing"),
            ("helper_crashed", "helper_crashed"),
            ("read_failed", "helper_crashed"),
            ("timeout", "timeout"),
            ("weird /Users/secret/path", "helper_crashed"),
        ] {
            let mt: &dyn SystemMt = &ErrFake(PlatformError::SystemMtUnavailable(raw.into()));
            let e = block_on(status(mt, "zh", "en")).unwrap_err();
            assert_eq!(e.kind, TrKind::SystemMtUnavailable);
            assert_eq!(e.code(), ptt_core::ErrorCode::TrSysmtUnavailable);
            let d = e.detail.unwrap();
            assert!(d.contains(&format!("reason={want}")), "raw={raw} d={d}");
            assert!(!d.contains("secret"), "不得回显原始字符串：{d}");
            assert!(d.contains("pair=zh-Hans>en"), "{d}");
        }
    }

    #[test]
    fn prepare_unsupported_pair_reports_error() {
        let mt: &dyn SystemMt = &ErrFake(PlatformError::SystemMtPack);
        let e = block_on(prepare(mt, "ja", "en")).unwrap_err();
        assert_eq!(e.kind, TrKind::SystemMtUnsupported);
    }

    #[test]
    fn explicit_system_unavailable_is_not_replaced_by_llm() {
        let mt: Arc<dyn SystemMt> = Arc::new(ErrFake(PlatformError::SystemMtUnavailable(
            "helper_missing".into(),
        )));
        let system = Arc::new(SystemMtTranslator::new(Arc::clone(&mt)));
        let r = SystemMtRoute::new(system, mt, true, true);
        let e = block_on(r.translate(&req("hi"))).unwrap_err();
        assert_eq!(e.kind, TrKind::SystemMtUnavailable);
    }

    #[test]
    fn unavailable_retries_once_only() {
        assert_eq!(
            TranslateError::new(TrKind::SystemMtUnavailable).kind_retry_cap(),
            Some(1)
        );
        assert!(TranslateError::new(TrKind::SystemMtUnavailable).is_retryable());
    }

    /// 永不返回的 fake：验证业务层超时会自己结束，而不是等平台。
    struct HangMt {
        status_calls: AtomicUsize,
        translate_calls: AtomicUsize,
    }
    impl HangMt {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                status_calls: AtomicUsize::new(0),
                translate_calls: AtomicUsize::new(0),
            })
        }
    }
    impl SystemMt for HangMt {
        fn status(
            &self,
            _: String,
            _: String,
        ) -> ptt_platform::BoxFuture<Result<SystemMtStatus, PlatformError>> {
            self.status_calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(std::future::pending())
        }
        fn prepare(
            &self,
            _: String,
            _: String,
        ) -> ptt_platform::BoxFuture<Result<SystemMtPrepareOutcome, PlatformError>> {
            Box::pin(std::future::pending())
        }
        fn translate(
            &self,
            _: u64,
            _: String,
            _: String,
            _: String,
        ) -> ptt_platform::BoxFuture<Result<String, PlatformError>> {
            self.translate_calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(std::future::pending())
        }
    }

    #[tokio::test(start_paused = true)]
    async fn fallback_timeout_maps_to_unavailable_without_internal_retry() {
        let mt = HangMt::new();
        let p = Primary::err(TrKind::Unconfigured);
        let r =
            SystemMtRoute::new(p, mt.clone(), true, false).with_timeout(Duration::from_millis(50));
        // 兜底失败对调用方仍返回主后端错误；这里直接验兜底路径本身的超时映射。
        // 重试归上层（监听 actor / 发言链路按 `kind_retry_cap` 统一负责），本层只调 1 次。
        let e = r.try_system(&req("hi")).await.unwrap_err();
        assert_eq!(e.kind, TrKind::SystemMtUnavailable);
        assert_eq!(e.code(), ptt_core::ErrorCode::TrSysmtUnavailable);
        let d = e.detail.unwrap_or_default();
        assert!(d.contains("reason=timeout"), "{d}");
        assert!(d.contains("pair=en>zh-Hans"), "{d}");
        assert_eq!(
            mt.status_calls.load(Ordering::SeqCst),
            1,
            "本层不再自行重试（避免与上层叠加）"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn explicit_system_translator_timeout_maps_to_unavailable() {
        let mt = HangMt::new();
        let t = SystemMtTranslator::with_timeout(mt.clone(), Duration::from_millis(50));
        let e = t.translate(&req("hi")).await.unwrap_err();
        assert_eq!(e.kind, TrKind::SystemMtUnavailable);
        assert!(e.detail.unwrap_or_default().contains("reason=timeout"));
        assert_eq!(mt.translate_calls.load(Ordering::SeqCst), 1);
    }

    /// helper 崩溃一次：兜底路径本层不重试，把「是否重试」交给上层统一决定（评审 P2-7）。
    struct FlakyMt {
        calls: AtomicUsize,
    }
    impl SystemMt for FlakyMt {
        fn status(
            &self,
            src: String,
            dst: String,
        ) -> ptt_platform::BoxFuture<Result<SystemMtStatus, PlatformError>> {
            Box::pin(async move {
                Ok(SystemMtStatus {
                    state: SystemMtState::Installed,
                    src,
                    dst,
                })
            })
        }
        fn prepare(
            &self,
            _: String,
            _: String,
        ) -> ptt_platform::BoxFuture<Result<SystemMtPrepareOutcome, PlatformError>> {
            Box::pin(async move { Ok(SystemMtPrepareOutcome::Installed) })
        }
        fn translate(
            &self,
            _: u64,
            text: String,
            _: String,
            _: String,
        ) -> ptt_platform::BoxFuture<Result<String, PlatformError>> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                if n == 0 {
                    Err(PlatformError::SystemMtUnavailable("helper_crashed".into()))
                } else {
                    Ok(format!("[sys] {text}"))
                }
            })
        }
    }

    #[tokio::test]
    async fn fallback_does_not_retry_after_helper_crash() {
        let mt = Arc::new(FlakyMt {
            calls: AtomicUsize::new(0),
        });
        let p = Primary::err(TrKind::Unconfigured);
        let r = SystemMtRoute::new(p, mt.clone(), true, false);
        // 兜底失败对调用方仍返回主后端错误（不升级全局故障）。
        let e = r.translate(&req("hi")).await.unwrap_err();
        assert_eq!(e.kind, TrKind::Unconfigured);
        assert_eq!(
            mt.calls.load(Ordering::SeqCst),
            1,
            "本层只尝试 1 次；重试由上层按 kind_retry_cap 统一负责"
        );
    }
}
