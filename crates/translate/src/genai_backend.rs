//! 基于 genai 0.7.1 的真实后端（W6 联网启用并以 wiremock 本地 mock 验证）。
//!
//! - 一个后端 = 一个 `genai::Client`：`with_adapter_kind` 绑定协议适配器，`ServiceTargetResolver` 把
//!   endpoint 改成用户配置的 `base_url`（多厂商 + 本地 OpenAI 兼容端点），鉴权取内存里的 Key；
//! - 超时用 `tokio::time::timeout`；重试/熔断由 `retry`/`breaker`/`router` 包裹，本层只做单次调用与错误分类；
//! - **绝不 Display/Debug genai 错误**：其 Display 含完整请求体、响应体、URL（`ChatResponseGeneration`/
//!   `WebModelCall`/`HttpError`…），统一按结构分类成 [`RawFailure`] 后经 [`classify`] 映射；
//! - 日志/错误不含文本与密钥；Key 只以 `Secret` 进入，Debug 为 `***`。

use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use genai::adapter::AdapterKind;
use genai::chat::{ChatMessage as GMsg, ChatOptions, ChatRequest, ChatStreamEvent};
use genai::resolver::{AuthData, Endpoint};
use genai::{webc, Client, ServiceTarget};

use crate::clean::clean_output;
use crate::http::{raw_from_reqwest, raw_from_status};
use crate::prompt::{to_messages, Role};
use crate::providers::normalize_base_url;
use crate::resilience::{classify, RawFailure, TransportKind};
use crate::router::BackendSpec;
use crate::secret::Secret;
use crate::{
    BoxFuture, StreamOpts, StreamSink, TrKind, TranslateError, TranslateRequest, TranslateResponse,
    Translator,
};

/// `llm.backends.*.kind` → genai 适配器。`lmstudio`/`openai_compat` 走 OpenAI 兼容协议（自定义 base_url）。
pub fn adapter_kind_of(kind: &str) -> Option<AdapterKind> {
    Some(match kind {
        "openai_compat" | "lmstudio" => AdapterKind::OpenAI,
        "anthropic" => AdapterKind::Anthropic,
        "gemini" => AdapterKind::Gemini,
        "deepseek" => AdapterKind::DeepSeek,
        "bigmodel" => AdapterKind::BigModel,
        "aliyun" => AdapterKind::Aliyun,
        "cohere" => AdapterKind::Cohere,
        "ollama" => AdapterKind::Ollama,
        _ => return None,
    })
}

/// 本地后端无需 Key，但 OpenAI 适配器要求非空鉴权串：给固定占位（只发往回环地址）。
const LOCAL_PLACEHOLDER_KEY: &str = "local";

/// 云后端允许跟随的同源重定向跳数上限。
const CLOUD_MAX_SAME_HOST_REDIRECTS: usize = 3;

/// genai 内部用的 reqwest 客户端（评审 P2 #6）。genai 0.7.1 默认的客户端 = reqwest 默认配置：
/// 走系统/环境代理、跟随最多 10 次重定向（读 genai 源码 `client/builder.rs` + `web_config.rs` 确认，`WebConfig`
/// 只能配超时/头/代理，没有重定向开关，所以改用 `ClientBuilder::with_reqwest` 传入自己的客户端）。
///
/// - **本地后端**（Ollama/LM Studio，只允许回环地址）：不走任何代理（会议文本不得经系统代理外发）、完全不跟随重定向
///   （不能被 302 带去别的主机）；
/// - **云后端**：保留系统代理（用户可能必须经代理上网），重定向只允许**同源**（同协议+主机+端口）且不超过
///   [`CLOUD_MAX_SAME_HOST_REDIRECTS`] 跳——跨主机一律不跟（停在 3xx 响应上，按失败处理）。reqwest 默认只会在跨主机时剥掉
///   `Authorization`，Anthropic 的 `x-api-key`、Gemini 的 `x-goog-api-key` 等自定义密钥头不在其列，307/308 还会把整段请求体
///   （会议文本）一并重发，所以不能依赖默认行为。
fn http_client(local: bool) -> Result<reqwest::Client, TranslateError> {
    let builder = reqwest::Client::builder().tcp_nodelay(true);
    let builder = if local {
        builder
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
    } else {
        builder.redirect(reqwest::redirect::Policy::custom(|attempt| {
            let same_origin = attempt.previous().first().is_some_and(|first| {
                first.scheme() == attempt.url().scheme()
                    && first.host_str() == attempt.url().host_str()
                    && first.port_or_known_default() == attempt.url().port_or_known_default()
            });
            if same_origin && attempt.previous().len() <= CLOUD_MAX_SAME_HOST_REDIRECTS {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
    };
    builder
        .build()
        .map_err(|_| TranslateError::new(TrKind::Unconfigured).with_detail("reason=client_build"))
}

/// 构造绑定到单个后端的 genai 客户端。`key`：云后端必填（缺失 → `E_TR_UNCONFIGURED reason=key_missing`）。
pub fn build_client(spec: &BackendSpec, key: Option<&Secret>) -> Result<Client, TranslateError> {
    build_client_with(spec, key, http_client(spec.is_local())?)
}

/// 同 [`build_client`]，但由调用方提供 reqwest 客户端（同一个连接池可再用于预热，见 [`GenaiTranslator::warm`]）。
fn build_client_with(
    spec: &BackendSpec,
    key: Option<&Secret>,
    http: reqwest::Client,
) -> Result<Client, TranslateError> {
    let adapter = adapter_kind_of(&spec.kind)
        .ok_or_else(|| TranslateError::new(TrKind::Unconfigured).with_detail("reason=bad_kind"))?;
    let base: Arc<str> = Arc::from(normalize_base_url(&spec.kind, &spec.base_url));
    let auth: Arc<str> = match key.filter(|k| !k.is_empty()) {
        Some(k) => Arc::from(k.expose()),
        None if spec.is_local() => Arc::from(LOCAL_PLACEHOLDER_KEY),
        None => {
            return Err(TranslateError::new(TrKind::Unconfigured).with_detail("reason=key_missing"))
        }
    };
    Client::builder()
        .with_reqwest(http)
        .with_adapter_kind(adapter)
        .with_service_target_resolver_fn(move |mut t: ServiceTarget| {
            t.endpoint = Endpoint::from_owned(base.clone());
            t.auth = AuthData::from_single(auth.to_string());
            Ok(t)
        })
        .build()
        .map_err(|_| TranslateError::new(TrKind::Unconfigured).with_detail("reason=client_build"))
}

pub struct GenaiTranslator {
    client: Client,
    /// 发给厂商的模型名（本地模型可含冒号，如 `qwen3:4b`）。
    model: String,
    backend: String,
    local: bool,
    timeout: Duration,
    /// 与 genai 客户端共用的 reqwest 客户端（同一连接池）：预热用。
    http: reqwest::Client,
    /// 规范化后的 base_url，仅用于预热的 `HEAD`（不带密钥与正文）。
    warm_url: String,
}

impl GenaiTranslator {
    /// `timeout` 取 `llm.tasks.<task>.timeout_s`。
    pub fn new(
        spec: &BackendSpec,
        key: Option<&Secret>,
        timeout: Duration,
    ) -> Result<Self, TranslateError> {
        Self::with_http(spec, key, timeout, http_client(spec.is_local())?)
    }

    /// 同 [`Self::new`]，但由调用方提供 reqwest 客户端。测试用它显式 `no_proxy()`，使回环用例不受本机
    /// 代理环境变量影响（N-1052）。
    fn with_http(
        spec: &BackendSpec,
        key: Option<&Secret>,
        timeout: Duration,
        http: reqwest::Client,
    ) -> Result<Self, TranslateError> {
        Ok(Self {
            client: build_client_with(spec, key, http.clone())?,
            model: spec.model.clone(),
            backend: spec.name.clone(),
            local: spec.is_local(),
            timeout,
            http,
            warm_url: normalize_base_url(&spec.kind, &spec.base_url),
        })
    }
}

impl GenaiTranslator {
    fn messages(&self, req: &TranslateRequest) -> Vec<GMsg> {
        if req.is_raw() {
            vec![
                GMsg::system(req.system.clone()),
                GMsg::user(req.text.clone()),
            ]
        } else {
            to_messages(req)
                .into_iter()
                .map(|m| match m.role {
                    Role::System => GMsg::system(m.content),
                    Role::User => GMsg::user(m.content),
                    Role::Assistant => GMsg::assistant(m.content),
                })
                .collect()
        }
    }

    /// 整句清洗（流式与非流式共用）：原始补全只 trim；翻译走 `clean_output`。
    ///
    /// `req.fixes` 时先按 `{translation, fixes}` 解析（票 10）：解析成功用 translation 清洗、
    /// 本地裁决 fixes。解析失败时：能抢救出内层 `translation` 就用它；回复明显是 JSON/围栏/分析
    /// 文本（[`crate::fixes::looks_like_markup`]）则判坏句——**绝不把半截 JSON 当字幕**；
    /// 纯文本回复才按普通译文清洗（不整句失败）。
    fn finish_text(
        &self,
        req: &TranslateRequest,
        raw: &str,
    ) -> Result<(String, Vec<crate::SourceFix>), TranslateError> {
        if req.is_raw() {
            let t = raw.trim();
            if t.is_empty() {
                return Err(TranslateError::new(TrKind::Bad).with_detail("empty"));
            }
            return Ok((t.to_string(), Vec::new()));
        }
        if req.fixes {
            if let Some(p) = crate::fixes::parse_reply(raw, &req.text) {
                if let Ok(text) = clean_output(&p.translation, &req.text) {
                    return Ok((text, crate::fixes::decide_all(&p.edits)));
                }
            }
            if let Some(t) = crate::fixes::salvage_translation(raw) {
                if let Ok(text) = clean_output(&t, &req.text) {
                    return Ok((text, Vec::new()));
                }
            }
            if crate::fixes::looks_like_markup(raw) {
                return Err(TranslateError::new(TrKind::Bad).with_detail("reason=fixes_markup"));
            }
        }
        Ok((clean_output(raw, &req.text)?, Vec::new()))
    }
}

/// genai 错误 → 原始失败信号。**只按结构匹配，不使用其 Display/Debug**。
pub fn raw_from_genai(e: &genai::Error) -> RawFailure {
    use genai::Error as E;
    match e {
        E::HttpError {
            status,
            body,
            headers,
            ..
        } => raw_from_status(status.as_u16(), Some(headers), body),
        E::WebModelCall { webc_error, .. } | E::WebAdapterCall { webc_error, .. } => {
            match webc_error {
                webc::Error::ResponseFailedStatus {
                    status,
                    body,
                    headers,
                } => raw_from_status(status.as_u16(), Some(headers), body),
                webc::Error::Reqwest(re) => raw_from_reqwest(re),
                webc::Error::ResponseFailedNotJson { .. }
                | webc::Error::ResponseFailedInvalidJson { .. }
                | webc::Error::JsonValueExt(_) => RawFailure::BadBody,
            }
        }
        E::NoChatResponse { .. }
        | E::ChatResponseGeneration { .. }
        | E::InvalidJsonResponseElement { .. }
        | E::SerdeJson(_)
        | E::JsonValueExt(_) => RawFailure::BadBody,
        // 流式错误把传输层错误装在 `error` 里；401/429 等状态在首帧前就能拿到，必须按状态分类，
        // 否则测试连接/流式调用会把鉴权失败误报成网络错误（N-1119）。
        E::WebStream { error, .. } => match error.downcast_ref::<genai::Error>() {
            // 流式适配器把 HTTP 非 2xx 包成 `GenaiError::HttpError` 再塞进 WebStream（N-1119）。
            Some(E::HttpError {
                status,
                body,
                headers,
                ..
            }) => raw_from_status(status.as_u16(), Some(headers), body),
            _ => match error.downcast_ref::<webc::Error>() {
                Some(webc::Error::ResponseFailedStatus {
                    status,
                    body,
                    headers,
                }) => raw_from_status(status.as_u16(), Some(headers), body),
                Some(webc::Error::Reqwest(re)) => raw_from_reqwest(re),
                _ => e
                    .status()
                    .map_or(RawFailure::Transport(TransportKind::Reset), |status| {
                        raw_from_status(status.as_u16(), None, "")
                    }),
            },
        },
        E::StreamParse { .. } => RawFailure::BadBody,
        // 其余变体若带 HTTP 状态（流式错误常把状态埋在包装层里），按状态分类；没有才当传输错误。
        _ => e
            .status()
            .map_or(RawFailure::Transport(TransportKind::Other), |status| {
                raw_from_status(status.as_u16(), None, "")
            }),
    }
}

/// 缺密钥类错误 → 未配置；其余经 [`classify`]。
pub fn classify_genai(e: &genai::Error, local: bool) -> TranslateError {
    use genai::Error as E;
    if matches!(
        e,
        E::RequiresApiKey { .. } | E::NoAuthResolver { .. } | E::NoAuthData { .. }
    ) {
        return TranslateError::new(TrKind::Unconfigured).with_detail("reason=key_missing");
    }
    classify(local, &raw_from_genai(e))
}

impl Translator for GenaiTranslator {
    fn translate<'a>(
        &'a self,
        req: &'a TranslateRequest,
    ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
        Box::pin(async move {
            let msgs = self.messages(req);
            let opts = ChatOptions::default()
                .with_temperature(0.2)
                .with_max_tokens(req.max_tokens);
            let call = self
                .client
                .exec_chat(&self.model, ChatRequest::new(msgs), Some(&opts));
            let resp = tokio::time::timeout(self.timeout, call)
                .await
                .map_err(|_| TranslateError::new(TrKind::Timeout))?
                .map_err(|e| classify_genai(&e, self.local))?;
            let raw = resp
                .first_text()
                .ok_or_else(|| TranslateError::new(TrKind::Bad).with_detail("empty"))?;
            let (text, fixes) = self.finish_text(req, raw)?;
            Ok(TranslateResponse {
                text,
                backend: self.backend.clone(),
                model: self.model.clone(),
                engine: None,
                fixes,
            })
        })
    }

    /// 流式翻译（`exec_chat_stream`）：响应头、后续事件各有独立超时（`phase=header|read`），
    /// 整次请求仍受 `timeout`（`llm.tasks.<task>.timeout_s`）封顶。增量原样送 `sink`（未清洗，只用于显示）；
    /// 流结束后对整句做与非流式相同的清洗/空判断。
    ///
    /// `req.fixes` 时退化为**非流式**（票 10）：JSON 的 `{"translation": …}` 标记若逐 token 上屏
    /// 会被观众看到，因此等整段 JSON 回来解析后再一次性送 `sink`（Cicada 同样用非流式 JSON 回复）。
    fn translate_stream<'a>(
        &'a self,
        req: &'a TranslateRequest,
        sink: &'a dyn StreamSink,
        opts: StreamOpts,
    ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
        if req.fixes {
            return Box::pin(async move {
                let r = self.translate(req).await?;
                sink.delta(&r.text);
                Ok(r)
            });
        }
        Box::pin(async move {
            let msgs = self.messages(req);
            let chat_opts = ChatOptions::default()
                .with_temperature(0.2)
                .with_max_tokens(req.max_tokens);
            let whole = async {
                let call = self.client.exec_chat_stream(
                    &self.model,
                    ChatRequest::new(msgs),
                    Some(&chat_opts),
                );
                let resp = tokio::time::timeout(Duration::from_millis(opts.header_ms.max(1)), call)
                    .await
                    .map_err(|_| TranslateError::new(TrKind::Timeout).with_detail("phase=header"))?
                    .map_err(|e| classify_genai(&e, self.local))?;
                let mut stream = resp.stream;
                let mut acc = String::new();
                loop {
                    let next = tokio::time::timeout(
                        Duration::from_millis(opts.read_ms.max(1)),
                        stream.next(),
                    )
                    .await
                    .map_err(|_| TranslateError::new(TrKind::Timeout).with_detail("phase=read"))?;
                    match next {
                        None => break,
                        Some(Err(e)) => return Err(classify_genai(&e, self.local)),
                        Some(Ok(ChatStreamEvent::Chunk(c))) => {
                            if !c.content.is_empty() {
                                acc.push_str(&c.content);
                                sink.delta(&c.content);
                            }
                        }
                        Some(Ok(ChatStreamEvent::End(_))) => break,
                        Some(Ok(_)) => {}
                    }
                }
                Ok::<String, TranslateError>(acc)
            };
            let raw = tokio::time::timeout(self.timeout, whole)
                .await
                .map_err(|_| TranslateError::new(TrKind::Timeout).with_detail("phase=total"))??;
            let (text, fixes) = self.finish_text(req, &raw)?;
            Ok(TranslateResponse {
                text,
                backend: self.backend.clone(),
                model: self.model.clone(),
                engine: None,
                fixes,
            })
        })
    }

    /// 预热：对 base_url 发一次不带密钥、不带正文的 `HEAD`，让 DNS/TLS/连接池就绪；结果丢弃。
    fn warm(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if self.warm_url.is_empty() {
                return;
            }
            let _ = tokio::time::timeout(
                Duration::from_secs(3),
                self.http.head(&self.warm_url).send(),
            )
            .await;
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ptt_core::{Chain, Lang, UtteranceId};
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const KEY: &str = "sk-test-KEY-SENTINEL";
    const BODY_SENTINEL: &str = "BODY-SENTINEL";

    fn spec(kind: &str, url: &str) -> BackendSpec {
        BackendSpec {
            name: "b".into(),
            kind: kind.into(),
            base_url: url.into(),
            model: "m-1".into(),
        }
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
        serde_json::json!({
            "id": "x", "object": "chat.completion", "model": "m-1",
            "choices": [{"index": 0, "finish_reason": "stop",
                "message": {"role": "assistant", "content": text}}],
            "usage": {"prompt_tokens": 5, "completion_tokens": 3, "total_tokens": 8}
        })
        .to_string()
    }

    fn tr(url: &str, secs: u64) -> GenaiTranslator {
        GenaiTranslator::new(
            &spec("openai_compat", url),
            Some(&Secret::new(KEY)),
            Duration::from_secs(secs),
        )
        .unwrap()
    }

    async fn mount(srv: &MockServer, t: ResponseTemplate) {
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(t)
            .mount(srv)
            .await;
    }

    fn json_ok(body: &str) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_raw(body.as_bytes().to_vec(), "application/json")
    }

    fn shown(e: &TranslateError) -> String {
        format!(
            "{e} | {e:?} | {} | {:?}",
            e.to_app_error(),
            e.to_app_error()
        )
    }

    struct VecSink(std::sync::Mutex<Vec<String>>);
    impl StreamSink for VecSink {
        fn delta(&self, t: &str) {
            self.0.lock().unwrap().push(t.to_string());
        }
        fn reset(&self) {}
    }

    /// 流式：SSE 增量逐段送 sink，整句清洗后返回；预热 HEAD 不带密钥。
    #[tokio::test]
    async fn stream_sends_deltas_and_returns_full_text() {
        let srv = MockServer::start().await;
        let sse = "data: {\"id\":\"x\",\"object\":\"chat.completion.chunk\",\"model\":\"m-1\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"大家\"}}]}\n\n\
data: {\"id\":\"x\",\"object\":\"chat.completion.chunk\",\"model\":\"m-1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"好\"},\"finish_reason\":\"stop\"}]}\n\n\
data: [DONE]\n\n";
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_raw(sse.as_bytes().to_vec(), "text/event-stream"),
            )
            .mount(&srv)
            .await;
        let t = tr(&format!("{}/v1", srv.uri()), 5);
        let sink = VecSink(Default::default());
        let r = t
            .translate_stream(
                &req(),
                &sink,
                StreamOpts {
                    header_ms: 3000,
                    read_ms: 3000,
                },
            )
            .await
            .unwrap();
        assert_eq!(r.text, "大家好");
        assert_eq!(sink.0.lock().unwrap().concat(), "大家好");
        assert!(sink.0.lock().unwrap().len() >= 2);
    }

    #[tokio::test]
    async fn warm_sends_head_without_auth_or_body() {
        let srv = MockServer::start().await;
        Mock::given(method("HEAD"))
            .respond_with(ResponseTemplate::new(404))
            .expect(1)
            .mount(&srv)
            .await;
        let t = tr(&format!("{}/v1", srv.uri()), 5);
        t.warm().await;
        let reqs = srv.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 1);
        assert!(reqs[0].headers.get("authorization").is_none());
        assert!(reqs[0].body.is_empty());
    }

    #[tokio::test]
    async fn openai_compat_success_sends_key_and_custom_endpoint() {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(header("authorization", format!("Bearer {KEY}").as_str()))
            .respond_with(json_ok(&ok_body("大家好")))
            .expect(1)
            .mount(&srv)
            .await;
        // 用户填不带尾斜杠的地址：经 normalize 后仍命中 /v1/chat/completions。
        let t = tr(&format!("{}/v1", srv.uri()), 5);
        let r = t.translate(&req()).await.unwrap();
        assert_eq!(r.text, "大家好");
        assert_eq!(r.backend, "b");
        assert_eq!(r.model, "m-1");
    }

    /// 评审 P2 #6：云后端遇到跨主机 302/307 不得跟随（否则自定义密钥头与整段请求体会被带到别的主机）。
    #[tokio::test]
    async fn cloud_backend_never_follows_cross_host_redirect() {
        let evil = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(json_ok(&ok_body("pwned")))
            .expect(0)
            .mount(&evil)
            .await;
        let origin = MockServer::start().await;
        mount(
            &origin,
            ResponseTemplate::new(307).insert_header(
                "location",
                format!("{}/v1/chat/completions", evil.uri()).as_str(),
            ),
        )
        .await;
        let t = tr(&format!("{}/v1/", origin.uri()), 5);
        assert!(t.translate(&req()).await.is_err());
        assert!(evil.received_requests().await.unwrap().is_empty());
    }

    /// 同源重定向（同协议/主机/端口）云后端仍可跟随（API 网关偶尔会 307 到同一主机的别的路径）。
    #[tokio::test]
    async fn cloud_backend_follows_same_origin_redirect() {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(307).insert_header("location", "/v1/moved"))
            .mount(&srv)
            .await;
        Mock::given(method("POST"))
            .and(path("/v1/moved"))
            .respond_with(json_ok(&ok_body("好的")))
            .expect(1)
            .mount(&srv)
            .await;
        let t = tr(&format!("{}/v1/", srv.uri()), 5);
        assert_eq!(t.translate(&req()).await.unwrap().text, "好的");
    }

    /// 本地后端（回环）完全不跟随重定向，哪怕同源。
    #[tokio::test]
    async fn local_backend_never_follows_any_redirect() {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(307).insert_header("location", "/v1/moved"))
            .mount(&srv)
            .await;
        Mock::given(method("POST"))
            .and(path("/v1/moved"))
            .respond_with(json_ok(&ok_body("x")))
            .expect(0)
            .mount(&srv)
            .await;
        let t = GenaiTranslator::new(
            &spec("lmstudio", &format!("{}/v1/", srv.uri())),
            None,
            Duration::from_secs(5),
        )
        .unwrap();
        assert!(t.translate(&req()).await.is_err());
    }

    #[tokio::test]
    async fn raw_completion_is_not_wrapped_nor_cleaned() {
        let srv = MockServer::start().await;
        // 返回 JSON 代码围栏之外的原文：翻译清洗会处理引号/前缀，raw 不得改动。
        mount(&srv, json_ok(&ok_body("译文：{\"ops\":[]}"))).await;
        let t = tr(&format!("{}/v1/", srv.uri()), 5);
        let r = TranslateRequest::raw_completion("SYS-RAW".into(), "USER-RAW".into(), 128);
        assert!(r.is_raw());
        let out = t.translate(&r).await.unwrap();
        assert_eq!(out.text, "译文：{\"ops\":[]}");
        let got = srv.received_requests().await.unwrap();
        let v: serde_json::Value = serde_json::from_slice(&got[0].body).unwrap();
        let msgs = v["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0]["content"], "SYS-RAW");
        assert_eq!(msgs[1]["content"], "USER-RAW", "不得套 <src> 包装");
    }

    #[tokio::test]
    async fn http_errors_map_to_kinds_and_never_leak() {
        let cases: Vec<(ResponseTemplate, TrKind, Option<u64>)> = vec![
            (
                ResponseTemplate::new(429)
                    .insert_header("retry-after", "3")
                    .set_body_string(BODY_SENTINEL),
                TrKind::RateLimited,
                Some(3000),
            ),
            (
                ResponseTemplate::new(429)
                    .set_body_string(format!("{BODY_SENTINEL} insufficient_quota")),
                TrKind::Quota,
                None,
            ),
            (
                ResponseTemplate::new(401).set_body_string(BODY_SENTINEL),
                TrKind::Auth,
                None,
            ),
            (
                ResponseTemplate::new(402).set_body_string(BODY_SENTINEL),
                TrKind::Quota,
                None,
            ),
            (
                ResponseTemplate::new(503).set_body_string(BODY_SENTINEL),
                TrKind::Server,
                None,
            ),
            (
                ResponseTemplate::new(200).set_body_string(format!("not json {BODY_SENTINEL}")),
                TrKind::Bad,
                None,
            ),
            (json_ok(&ok_body("")), TrKind::Bad, None),
        ];
        for (tpl, kind, ra) in cases {
            let srv = MockServer::start().await;
            mount(&srv, tpl).await;
            let t = tr(&format!("{}/v1/?q=QUERY-SENTINEL", srv.uri()), 5);
            let e = t.translate(&req()).await.unwrap_err();
            assert_eq!(e.kind, kind, "{e:?}");
            assert_eq!(e.retry_after_ms, ra);
            let s = shown(&e);
            for bad in [
                BODY_SENTINEL,
                KEY,
                "QUERY-SENTINEL",
                "127.0.0.1",
                "Hello everyone",
            ] {
                assert!(!s.contains(bad), "错误展示不得含 {bad}：{s}");
            }
        }
    }

    #[tokio::test]
    async fn timeout_maps_to_timeout() {
        let srv = MockServer::start().await;
        mount(
            &srv,
            json_ok(&ok_body("late")).set_delay(Duration::from_millis(1500)),
        )
        .await;
        let t = GenaiTranslator::new(
            &spec("openai_compat", &format!("{}/v1/", srv.uri())),
            Some(&Secret::new(KEY)),
            Duration::from_millis(100),
        )
        .unwrap();
        let e = t.translate(&req()).await.unwrap_err();
        assert_eq!(e.kind, TrKind::Timeout);
    }

    #[tokio::test]
    async fn connect_refused_cloud_vs_local() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        let url = format!("http://127.0.0.1:{port}/v1/");
        // 云：E_TR_NET。显式 no_proxy 的客户端：本机代理会把回环请求转成 502/超时（N-1052）。
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let t = GenaiTranslator::with_http(
            &spec("openai_compat", &url),
            Some(&Secret::new(KEY)),
            Duration::from_secs(3),
            http,
        )
        .unwrap();
        let e = t.translate(&req()).await.unwrap_err();
        assert_eq!(e.kind, TrKind::Net, "{e:?}");
        assert!(!shown(&e).contains(&port.to_string()));
        // 本地（lmstudio）：连接被拒 = 本地后端没运行。
        let t =
            GenaiTranslator::new(&spec("lmstudio", &url), None, Duration::from_secs(3)).unwrap();
        let e = t.translate(&req()).await.unwrap_err();
        assert_eq!(e.kind, TrKind::LocalDown, "{e:?}");
    }

    #[test]
    fn cloud_without_key_is_unconfigured_and_local_needs_none() {
        let e = build_client(&spec("deepseek", "https://api.deepseek.com/v1/"), None)
            .err()
            .unwrap();
        assert_eq!(e.kind, TrKind::Unconfigured);
        assert!(build_client(
            &spec("deepseek", "https://api.deepseek.com/v1/"),
            Some(&Secret::new(""))
        )
        .is_err());
        assert!(build_client(&spec("ollama", "http://127.0.0.1:11434/"), None).is_ok());
        assert!(build_client(&spec("nope", "http://x/"), None).is_err());
    }

    #[test]
    fn adapter_table_covers_schema_kinds() {
        let schema: serde_json::Value =
            serde_json::from_str(include_str!("../../../spec/config.schema.json")).unwrap();
        let kinds = schema["properties"]["llm"]["properties"]["backends"]["additionalProperties"]
            ["properties"]["kind"]["enum"]
            .as_array()
            .unwrap();
        for k in kinds {
            let kind = k.as_str().unwrap();
            // system_mt 是 macOS 系统翻译（Apple Translation），不经 genai 协议适配。
            if kind == "system_mt" {
                continue;
            }
            assert!(
                adapter_kind_of(kind).is_some(),
                "schema kind {k} 缺适配器映射"
            );
        }
    }

    #[tokio::test]
    async fn ollama_native_protocol_via_custom_endpoint() {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/chat"))
            .respond_with(json_ok(
                r#"{"model":"qwen3:4b","created_at":"2026-01-01T00:00:00Z","message":{"role":"assistant","content":"你好"},"done":true,"done_reason":"stop","prompt_eval_count":3,"eval_count":2}"#,
            ))
            .mount(&srv)
            .await;
        let mut sp = spec("ollama", &format!("{}/", srv.uri()));
        sp.model = "qwen3:4b".into();
        let t = GenaiTranslator::new(&sp, None, Duration::from_secs(5)).unwrap();
        let r = t.translate(&req()).await.unwrap();
        assert_eq!(r.text, "你好");
    }

    #[test]
    fn debug_of_translator_inputs_hide_key() {
        let s = format!("{:?}", Secret::new(KEY));
        assert!(!s.contains(KEY));
    }

    // ───── 票 10：译中纠错（真实 prompt 构造 + 真实后端 + 真实解析/裁决，不 mock 裁决） ─────

    /// 用生产 `build_request` 组装 fixes 请求（不是手写 system），保证全链路与接线一致。
    fn fix_req(text: &str) -> TranslateRequest {
        crate::prompt::build_request(
            UtteranceId(1),
            Chain::Listen,
            Lang::new("zh"),
            Lang::new("en"),
            text,
            None,
            &[],
            &crate::prompt::PromptOptions {
                topic: Some("季度复盘"),
                summary: Some("讨论了质押与 Nova 的接入"),
                hotwords: &[crate::prompt::Hotword {
                    term: "莫拉".into(),
                    target: "Nova".into(),
                }],
                fixes: true,
                ..Default::default()
            },
        )
    }

    #[tokio::test]
    async fn fixes_reply_parsed_and_adjudicated_without_mocking_decide() {
        let srv = MockServer::start().await;
        let reply = r#"{"translation": "我们用质押换 Nova", "fixes": [
            {"from":"质压","to":"质押","confidence":0.9},
            {"from":"莫拉","to":"Nova","confidence":0.9},
            {"from":"苍蝇","to":"方向","confidence":0.9}
        ]}"#;
        mount(&srv, json_ok(&ok_body(reply))).await;
        let t = tr(&format!("{}/v1", srv.uri()), 5);
        let req = fix_req("质压 莫拉 苍蝇");
        assert!(req.fixes && req.system.contains("\"translation\""));
        let r = t.translate(&req).await.unwrap();
        assert_eq!(r.text, "我们用质押换 Nova");
        assert_eq!(r.fixes.len(), 2, "低置信/非同音项被裁决丢弃");
        assert_eq!(r.fixes[0].action, crate::FixAction::Apply);
        assert_eq!(r.fixes[0].from, "质压");
        assert_eq!(
            r.fixes[1].action,
            crate::FixAction::Ask,
            "中文听成拉丁名只报告"
        );
    }

    #[tokio::test]
    async fn fixes_stream_degrades_to_non_stream_and_hides_json_markup() {
        let srv = MockServer::start().await;
        mount(
            &srv,
            json_ok(&ok_body(
                r#"{"translation": "我们用质押", "fixes": [{"from":"质压","to":"质押","confidence":0.9}]}"#,
            )),
        )
        .await;
        let t = tr(&format!("{}/v1", srv.uri()), 5);
        let sink = VecSink(Default::default());
        let r = t
            .translate_stream(
                &fix_req("质压"),
                &sink,
                StreamOpts {
                    header_ms: 3000,
                    read_ms: 3000,
                },
            )
            .await
            .unwrap();
        let deltas = sink.0.lock().unwrap().clone();
        assert_eq!(deltas.len(), 1, "JSON 整段解析后一次性上屏");
        assert_eq!(deltas[0], r.text);
        assert!(!deltas[0].contains('{'), "不得把 JSON 标记当译文显示");
        assert_eq!(r.fixes.len(), 1);
    }

    #[tokio::test]
    async fn fixes_parse_failure_falls_back_to_plain_text_not_sentence_failure() {
        let srv = MockServer::start().await;
        mount(&srv, json_ok(&ok_body("Translated text"))).await;
        let t = tr(&format!("{}/v1", srv.uri()), 5);
        let r = t.translate(&fix_req("hello")).await.unwrap();
        assert_eq!(r.text, "Translated text");
        assert!(r.fixes.is_empty());
    }

    /// P1：截断/半截 JSON 绝不原样上屏——能抽出 translation 就用它，否则判坏句。
    #[tokio::test]
    async fn fixes_broken_json_never_leaks_markup_to_subtitle() {
        let srv = MockServer::start().await;
        mount(
            &srv,
            json_ok(&ok_body(
                r#"Let me analyze. {"translation": "我们用质押", "fixes": [{"from":"质压","to":"质"#,
            )),
        )
        .await;
        let t = tr(&format!("{}/v1", srv.uri()), 5);
        let r = t.translate(&fix_req("质压")).await.unwrap();
        assert_eq!(r.text, "我们用质押", "抢救出内层 translation");
        assert!(r.fixes.is_empty());
        assert!(!r.text.contains('{') && !r.text.contains("translation"));
    }

    #[tokio::test]
    async fn fixes_analysis_prefix_truncated_json_is_bad_sentence() {
        let srv = MockServer::start().await;
        // 键还没出现就被截断，抢救不到 translation；含 `{` 仍必须判坏句而非上屏。
        mount(&srv, json_ok(&ok_body("Let me analyze.\n{\"transla"))).await;
        let t = tr(&format!("{}/v1", srv.uri()), 5);
        let err = t.translate(&fix_req("质压")).await.unwrap_err();
        assert_eq!(err.kind, TrKind::Bad);
    }

    #[tokio::test]
    async fn fixes_markup_only_reply_is_bad_sentence_not_subtitle() {
        let srv = MockServer::start().await;
        mount(&srv, json_ok(&ok_body(r#"{"fixes": []}"#))).await;
        let t = tr(&format!("{}/v1", srv.uri()), 5);
        let err = t.translate(&fix_req("质压")).await.unwrap_err();
        assert_eq!(err.kind, TrKind::Bad);
    }
}
