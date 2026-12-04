//! HTTP 层适配（W6）：错误 → [`RawFailure`]、`Retry-After` 解析、本地后端真实探测 [`HttpLocalProbe`]。
//!
//! 安全约束（审计）：
//! - `reqwest::Error` 的 `Display` 含完整 URL（可能带 query/用户信息），**本模块不对其做 Display/Debug**，
//!   只读取 `is_timeout()/is_connect()` 与错误链文本做关键字归类，归类结果只是 [`RawFailure`] 枚举；
//! - 响应体只用于判断“是否额度不足”与解析模型列表，不保留、不进日志、不进错误；
//! - 探测只允许回环地址（沿用 [`is_loopback`]），且关闭系统代理与重定向，防止经代理/302 外联。

use std::error::Error as StdError;
use std::sync::Arc;
use std::time::Duration;

use reqwest::header::HeaderMap;

use crate::local::{is_loopback, LocalBackendProbe, LocalKind, LocalModel, ModelLoad, ProbeError};
use crate::resilience::{body_signals_quota, NetFault, RawFailure, TransportKind};
use crate::BoxFuture;

/// 提取重试等待毫秒：优先 `retry-after-ms`，其次 `retry-after`（整数秒或小数秒）。
/// HTTP-date 形式不解析（返回 None，交给退避）。
pub fn retry_after_ms(headers: &HeaderMap) -> Option<u64> {
    let get = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
    };
    if let Some(ms) = get("retry-after-ms").and_then(|s| s.parse::<f64>().ok()) {
        return to_ms(ms);
    }
    get("retry-after")
        .and_then(|s| s.parse::<f64>().ok())
        .and_then(|secs| to_ms(secs * 1000.0))
}

fn to_ms(v: f64) -> Option<u64> {
    (v.is_finite() && v >= 0.0).then(|| v.round() as u64)
}

/// HTTP 状态码 + 响应头 + 响应体 → 原始失败信号。`body` 只用于额度判断，不保留。
pub fn raw_from_status(status: u16, headers: Option<&HeaderMap>, body: &str) -> RawFailure {
    RawFailure::Http {
        status,
        quota: body_signals_quota(body),
        retry_after_ms: headers.and_then(retry_after_ms),
    }
}

/// 错误链文本小写拼接，仅供关键字匹配，**不对外输出**。
fn chain_lower(e: &(dyn StdError + 'static)) -> String {
    let mut out = String::new();
    let mut cur: Option<&(dyn StdError + 'static)> = Some(e);
    while let Some(c) = cur {
        out.push_str(&c.to_string().to_ascii_lowercase());
        out.push('\n');
        cur = c.source();
    }
    out
}

/// `reqwest::Error` → 原始失败信号。只看类型判定与**底层错误链（不含 reqwest 自身带 URL 的那一层）**的关键字。
pub fn raw_from_reqwest(e: &reqwest::Error) -> RawFailure {
    if let Some(s) = e.status() {
        return RawFailure::Http {
            status: s.as_u16(),
            quota: false,
            retry_after_ms: None,
        };
    }
    if e.is_timeout() {
        return RawFailure::Transport(TransportKind::Timeout);
    }
    // 从 source() 起：reqwest::Error 自身的 Display 含完整 URL（host 里的 "proxy"/"dns" 字样会误判），不读。
    let chain = e.source().map(chain_lower).unwrap_or_default();
    let has = |ks: &[&str]| ks.iter().any(|k| chain.contains(k));
    if has(&["proxy"]) {
        return RawFailure::Transport(TransportKind::Net(NetFault::Proxy));
    }
    if has(&[
        "certificate",
        "tls",
        "ssl",
        "handshake",
        "invalid peer",
        "unknownissuer",
    ]) {
        return RawFailure::Transport(TransportKind::Net(NetFault::Tls));
    }
    if has(&[
        "dns",
        "failed to lookup",
        "name or service not known",
        "nodename nor servname",
        "no such host",
        "resolve",
    ]) {
        return RawFailure::Transport(TransportKind::Net(NetFault::Dns));
    }
    if e.is_connect() {
        if has(&["refused"]) {
            return RawFailure::Transport(TransportKind::ConnectRefused);
        }
        if has(&["unreachable", "no route", "network is down", "offline"]) {
            return RawFailure::Transport(TransportKind::Net(NetFault::Offline));
        }
        return RawFailure::Transport(TransportKind::Other);
    }
    if has(&["reset", "broken pipe", "closed", "incomplete", "eof"]) {
        return RawFailure::Transport(TransportKind::Reset);
    }
    if e.is_decode() || e.is_body() {
        return RawFailure::BadBody;
    }
    RawFailure::Transport(TransportKind::Other)
}

// ---------------------------------------------------------------------------------------------
// 本地后端探测
// ---------------------------------------------------------------------------------------------

/// “应用是否已安装”检查（平台相关，由 app 层注入；business crate 不碰路径/平台 API）。
pub type InstalledCheck = Arc<dyn Fn(LocalKind) -> bool + Send + Sync>;

/// 真实 HTTP 探测：Ollama `GET api/tags` + `api/ps`；LM Studio `GET api/v0/models`（含加载状态），
/// 不支持时退回 OpenAI 兼容 `GET models`（无法区分加载状态，一律视为已加载）。
pub struct HttpLocalProbe {
    client: reqwest::Client,
    installed: InstalledCheck,
}

impl HttpLocalProbe {
    /// `timeout`：单次请求总超时（建议 2s）。构造失败（TLS 后端初始化等）返回 None。
    pub fn new(timeout: Duration, installed: InstalledCheck) -> Option<Self> {
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .connect_timeout(timeout)
            // 只连回环：不走系统代理、不跟随重定向（避免被 302 带到非回环主机）。
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .ok()?;
        Some(Self { client, installed })
    }

    async fn get_json(&self, url: &str) -> Result<serde_json::Value, ProbeError> {
        let resp = self.client.get(url).send().await.map_err(map_probe_err)?;
        if !resp.status().is_success() {
            return Err(ProbeError::Other);
        }
        let text = resp.text().await.map_err(map_probe_err)?;
        serde_json::from_str(&text).map_err(|_| ProbeError::Other)
    }
}

fn map_probe_err(e: reqwest::Error) -> ProbeError {
    match raw_from_reqwest(&e) {
        RawFailure::Transport(TransportKind::ConnectRefused) => ProbeError::Refused,
        RawFailure::Transport(TransportKind::Timeout) => ProbeError::Timeout,
        _ => ProbeError::Other,
    }
}

/// 在 `base` 的路径下追加相对路径（`base` 末尾有无 `/` 都行；丢弃 base 的 query/fragment）。解析失败返回 None。
pub(crate) fn join(base: &str, path: &str) -> Option<String> {
    let mut u = url::Url::parse(base).ok()?;
    u.set_query(None);
    u.set_fragment(None);
    if !u.path().ends_with('/') {
        let p = format!("{}/", u.path());
        u.set_path(&p);
    }
    u.join(path).ok().map(String::from)
}

/// 协议根（`scheme://host:port/`），用于 LM Studio 原生 `/api/v0/...`。解析失败返回 None。
fn origin(base: &str) -> Option<String> {
    let u = url::Url::parse(base).ok()?;
    let o = u.origin();
    o.is_tuple()
        .then(|| format!("{}/", o.ascii_serialization()))
}

/// `"7.6B"` / `"270M"` / `"1.2T"` → 十亿参数。
fn parse_size_b(s: &str) -> Option<f32> {
    let s = s.trim();
    let (num, unit) = s.split_at(s.len().checked_sub(1)?);
    let n: f32 = num.trim().parse().ok()?;
    match unit.to_ascii_uppercase().as_str() {
        "B" => Some(n),
        "M" => Some(n / 1000.0),
        "T" => Some(n * 1000.0),
        _ => None,
    }
}

fn ollama_models(tags: &serde_json::Value, ps: Option<&serde_json::Value>) -> Vec<LocalModel> {
    let loaded: Vec<&str> = ps
        .and_then(|v| v.get("models"))
        .and_then(|m| m.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|m| m.get("name").and_then(|n| n.as_str()))
                .collect()
        })
        .unwrap_or_default();
    tags.get("models")
        .and_then(|m| m.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|m| {
                    let name = m.get("name").and_then(|n| n.as_str())?;
                    let size_b = m
                        .pointer("/details/parameter_size")
                        .and_then(|s| s.as_str())
                        .and_then(parse_size_b);
                    let load = if loaded.contains(&name) {
                        ModelLoad::Loaded
                    } else {
                        ModelLoad::Unloaded
                    };
                    Some(LocalModel {
                        name: name.to_string(),
                        size_b,
                        load,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// LM Studio 原生列表（含 `state`）与 OpenAI 兼容列表（只有 `id`）共用：取 `data[]`。
fn lmstudio_models(v: &serde_json::Value) -> Vec<LocalModel> {
    v.get("data")
        .and_then(|d| d.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|m| {
                    let name = m.get("id").and_then(|n| n.as_str())?;
                    // 嵌入模型不是翻译候选。
                    if m.get("type").and_then(|t| t.as_str()) == Some("embeddings") {
                        return None;
                    }
                    let load = match m.get("state").and_then(|s| s.as_str()) {
                        Some("not-loaded") => ModelLoad::Unloaded,
                        Some("loading") => ModelLoad::Loading,
                        _ => ModelLoad::Loaded,
                    };
                    Some(LocalModel {
                        name: name.to_string(),
                        size_b: None,
                        load,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

impl LocalBackendProbe for HttpLocalProbe {
    fn installed(&self, kind: LocalKind) -> bool {
        (self.installed)(kind)
    }

    fn list_models<'a>(
        &'a self,
        kind: LocalKind,
        base_url: &'a str,
    ) -> BoxFuture<'a, Result<Vec<LocalModel>, ProbeError>> {
        Box::pin(async move {
            // 纵深防御：调用方（detect）已校验，这里再校验一次，绝不对非回环地址发请求。
            if !is_loopback(base_url) {
                return Err(ProbeError::Other);
            }
            let url = |p: &str| join(base_url, p).ok_or(ProbeError::Other);
            match kind {
                LocalKind::Ollama => {
                    let tags = self.get_json(&url("api/tags")?).await?;
                    // api/ps 失败不致命：退化为“全部未常驻”。
                    let ps = self.get_json(&url("api/ps")?).await.ok();
                    Ok(ollama_models(&tags, ps.as_ref()))
                }
                LocalKind::LmStudio => {
                    let native = origin(base_url)
                        .and_then(|o| join(&o, "api/v0/models"))
                        .ok_or(ProbeError::Other)?;
                    match self.get_json(&native).await {
                        Ok(v) => Ok(lmstudio_models(&v)),
                        // 连接类错误直接返回；否则（旧版本无原生接口）退回 OpenAI 兼容列表。
                        Err(ProbeError::Other) => {
                            let v = self.get_json(&url("models")?).await?;
                            Ok(lmstudio_models(&v))
                        }
                        Err(e) => Err(e),
                    }
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::{detect, LocalState};
    use reqwest::header::HeaderValue;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn probe() -> HttpLocalProbe {
        HttpLocalProbe::new(Duration::from_secs(2), Arc::new(|_| true)).unwrap()
    }

    #[test]
    fn join_and_origin_use_url_parsing() {
        assert_eq!(
            join("http://127.0.0.1:1234/v1/", "models").as_deref(),
            Some("http://127.0.0.1:1234/v1/models")
        );
        assert_eq!(
            join("http://127.0.0.1:1234/v1", "models").as_deref(),
            Some("http://127.0.0.1:1234/v1/models"),
            "末尾没有 / 也不丢 v1"
        );
        assert_eq!(
            join("http://localhost:11434", "api/tags").as_deref(),
            Some("http://localhost:11434/api/tags")
        );
        assert_eq!(
            join("http://localhost:11434/?k=v#f", "api/ps").as_deref(),
            Some("http://localhost:11434/api/ps"),
            "丢弃 query/fragment"
        );
        assert_eq!(join("not a url", "x"), None);
        assert_eq!(
            origin("http://127.0.0.1:1234/v1/").as_deref(),
            Some("http://127.0.0.1:1234/")
        );
        assert_eq!(origin("garbage"), None);
        assert_eq!(
            origin("http://localhost:11434")
                .and_then(|o| join(&o, "api/v0/models"))
                .as_deref(),
            Some("http://localhost:11434/api/v0/models")
        );
    }

    #[test]
    fn retry_after_parsing() {
        let mut h = HeaderMap::new();
        assert_eq!(retry_after_ms(&h), None);
        h.insert("retry-after", HeaderValue::from_static("3"));
        assert_eq!(retry_after_ms(&h), Some(3000));
        h.insert("retry-after", HeaderValue::from_static("1.5"));
        assert_eq!(retry_after_ms(&h), Some(1500));
        h.insert("retry-after-ms", HeaderValue::from_static("250"));
        assert_eq!(retry_after_ms(&h), Some(250), "ms 头优先");
        let mut h = HeaderMap::new();
        h.insert(
            "retry-after",
            HeaderValue::from_static("Wed, 21 Oct 2026 07:28:00 GMT"),
        );
        assert_eq!(retry_after_ms(&h), None, "HTTP-date 不解析");
        h.insert("retry-after", HeaderValue::from_static("-1"));
        assert_eq!(retry_after_ms(&h), None);
    }

    #[test]
    fn status_to_raw_failure() {
        let r = raw_from_status(429, None, r#"{"error":{"code":"insufficient_quota"}}"#);
        assert_eq!(
            r,
            RawFailure::Http {
                status: 429,
                quota: true,
                retry_after_ms: None
            }
        );
        let mut h = HeaderMap::new();
        h.insert("retry-after", HeaderValue::from_static("2"));
        let r = raw_from_status(429, Some(&h), "slow down");
        assert_eq!(
            r,
            RawFailure::Http {
                status: 429,
                quota: false,
                retry_after_ms: Some(2000)
            }
        );
    }

    #[test]
    fn size_parse() {
        assert_eq!(parse_size_b("7.6B"), Some(7.6));
        assert_eq!(parse_size_b("270M"), Some(0.27));
        assert_eq!(parse_size_b("x"), None);
        assert_eq!(parse_size_b(""), None);
    }

    #[tokio::test]
    async fn ollama_probe_lists_models_and_load_state() {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/tags"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"{"models":[{"name":"qwen3:4b","details":{"parameter_size":"4.0B"}},{"name":"llama3:8b","details":{"parameter_size":"8B"}}]}"#,
            ))
            .mount(&srv)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/ps"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(r#"{"models":[{"name":"qwen3:4b"}]}"#),
            )
            .mount(&srv)
            .await;
        let base = format!("{}/", srv.uri());
        let st = detect(&probe(), LocalKind::Ollama, &base, Some("qwen3:4b")).await;
        assert_eq!(st.state, LocalState::Ready);
        assert!(!st.needs_warmup);
        assert_eq!(st.models.len(), 2);
        assert_eq!(st.models[0].size_b, Some(4.0));
        let st = detect(&probe(), LocalKind::Ollama, &base, Some("llama3:8b")).await;
        assert_eq!(st.state, LocalState::Ready);
        assert!(st.needs_warmup, "已下载未常驻应预热");
        let st = detect(&probe(), LocalKind::Ollama, &base, Some("nope")).await;
        assert_eq!(st.state, LocalState::NoModel);
    }

    #[tokio::test]
    async fn lmstudio_probe_native_and_fallback() {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v0/models"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"{"data":[{"id":"qwen2.5-7b","state":"loaded"},{"id":"emb","type":"embeddings","state":"loaded"},{"id":"gemma","state":"not-loaded"}]}"#,
            ))
            .mount(&srv)
            .await;
        let base = format!("{}/v1/", srv.uri());
        let m = probe()
            .list_models(LocalKind::LmStudio, &base)
            .await
            .unwrap();
        assert_eq!(m.len(), 2, "嵌入模型被过滤");
        assert_eq!(m[0].load, ModelLoad::Loaded);
        assert_eq!(m[1].load, ModelLoad::Unloaded);

        // 旧版本：无原生接口（404）→ 退回 /v1/models。
        let srv2 = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"data":[{"id":"only"}]}"#))
            .mount(&srv2)
            .await;
        let m = probe()
            .list_models(LocalKind::LmStudio, &format!("{}/v1/", srv2.uri()))
            .await
            .unwrap();
        assert_eq!(m.len(), 1);
    }

    #[tokio::test]
    async fn refused_and_non_loopback_and_bad_status() {
        // 端口无人监听 → Refused。
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        let e = probe()
            .list_models(LocalKind::Ollama, &format!("http://127.0.0.1:{port}/"))
            .await
            .unwrap_err();
        assert_eq!(e, ProbeError::Refused);
        // 非回环：不发请求，直接 Other。
        let e = probe()
            .list_models(LocalKind::Ollama, "http://example.invalid/")
            .await
            .unwrap_err();
        assert_eq!(e, ProbeError::Other);
        // 500 → Other；乱码 → Other。
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/tags"))
            .respond_with(ResponseTemplate::new(200).set_body_string("<html>"))
            .mount(&srv)
            .await;
        let e = probe()
            .list_models(LocalKind::Ollama, &format!("{}/", srv.uri()))
            .await
            .unwrap_err();
        assert_eq!(e, ProbeError::Other);
    }

    #[tokio::test]
    async fn redirect_is_not_followed() {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/tags"))
            .respond_with(
                ResponseTemplate::new(302).insert_header("location", "http://example.invalid/x"),
            )
            .mount(&srv)
            .await;
        let e = probe()
            .list_models(LocalKind::Ollama, &format!("{}/", srv.uri()))
            .await
            .unwrap_err();
        assert_eq!(e, ProbeError::Other);
    }

    #[tokio::test]
    async fn reqwest_error_maps_without_url_and_never_displays_it() {
        // 超时：服务端延迟大于客户端超时。
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/slow"))
            .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_millis(500)))
            .mount(&srv)
            .await;
        // 显式 no_proxy：本机代理会把回环请求转发出去，令“连接被拒/超时”变成代理回包（N-1052）。
        let c = reqwest::Client::builder()
            .timeout(Duration::from_millis(50))
            .no_proxy()
            .build()
            .unwrap();
        let e = c
            .get(format!("{}/slow?token=QUERY-SENTINEL", srv.uri()))
            .send()
            .await
            .unwrap_err();
        // 原始 Display 确实含 URL（审计所指）；映射结果是不含任何文本的枚举。
        assert!(e.to_string().contains("QUERY-SENTINEL"));
        let raw = raw_from_reqwest(&e);
        assert_eq!(raw, RawFailure::Transport(TransportKind::Timeout));
        let te = crate::resilience::classify(false, &raw);
        let shown = format!("{te} {te:?} {:?}", te.to_app_error());
        assert!(!shown.contains("QUERY-SENTINEL") && !shown.contains("127.0.0.1"));
        // 连接被拒。同样明示 no_proxy，避免经代理得到 502/超时而误判（N-1052）。
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        let c = reqwest::Client::builder().no_proxy().build().unwrap();
        let e = c
            .get(format!("http://127.0.0.1:{port}/a?k=QUERY-SENTINEL"))
            .send()
            .await
            .unwrap_err();
        assert_eq!(
            raw_from_reqwest(&e),
            RawFailure::Transport(TransportKind::ConnectRefused)
        );
    }
}
