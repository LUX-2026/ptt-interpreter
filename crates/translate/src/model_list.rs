//! OpenAI 兼容后端的模型列表（`llm_list_models` 的云端分支，2026-12-01 模型选择）。
//!
//! 安全约束：
//! - 结果只含状态与模型名；URL、Key、响应体不保留、不进错误、不进日志；
//! - 只由调用方传入**已保存**的地址与 Key；Key 为空时不发请求；
//! - 单次请求、不重试、不跟随重定向（防止把 `Authorization` 带到别的 host）；HTTP 代理沿用全局设置。

use std::time::Duration;

use serde_json::Value;

use crate::http::join;

/// 单次查询的总超时（spec/ipc/02a：8 秒）。
pub const MODEL_LIST_TIMEOUT: Duration = Duration::from_secs(8);

/// 模型名上限（spec/ipc/02a：300）。
pub const MAX_MODELS: usize = 300;

/// OpenAI 兼容 kind（支持 `GET {base_url}models`）；其它 kind 由调用方判 `unsupported`。
pub fn is_openai_compatible(kind: &str) -> bool {
    matches!(kind, "openai_compat" | "deepseek" | "bigmodel" | "aliyun")
}

/// 模型列表查询状态（IPC `llm_list_models.state` 的云端取值）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelListState {
    Ok,
    Empty,
    NoKey,
    Unauthorized,
    Unreachable,
    HttpError,
    BadResponse,
}

impl ModelListState {
    /// IPC 契约里的 stable 字符串。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Empty => "empty",
            Self::NoKey => "no_key",
            Self::Unauthorized => "unauthorized",
            Self::Unreachable => "unreachable",
            Self::HttpError => "http_error",
            Self::BadResponse => "bad_response",
        }
    }
}

/// 查询结果：状态 + 模型名（去空、去重、按名称排序、上限 [`MAX_MODELS`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelList {
    pub state: ModelListState,
    pub models: Vec<String>,
}

impl ModelList {
    fn of(state: ModelListState) -> Self {
        Self {
            state,
            models: Vec::new(),
        }
    }
}

/// 解析响应体：`data[].id` 与 `models[].id|name` 都接受；去空、去重、按名称排序、截断到 [`MAX_MODELS`]。
/// JSON 无效或两个列表都不存在/不是数组 → `None`（`bad_response`）；列表存在但没有可用模型 → `Some(空)`（`empty`）。
pub fn parse_models(body: &str) -> Option<Vec<String>> {
    let v: Value = serde_json::from_str(body).ok()?;
    let mut models: Vec<String> = Vec::new();
    let mut saw_list = false;
    for key in ["data", "models"] {
        let Some(entries) = v.get(key) else {
            continue;
        };
        let arr = entries.as_array()?;
        saw_list = true;
        for entry in arr {
            let id = entry
                .get("id")
                .and_then(Value::as_str)
                .or_else(|| entry.get("name").and_then(Value::as_str))
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if let Some(id) = id {
                models.push(id.to_string());
            }
        }
    }
    if !saw_list {
        return None;
    }
    models.sort();
    models.dedup();
    models.truncate(MAX_MODELS);
    Some(models)
}

/// `GET {base_url}models`（OpenAI 列表协议），带 `Authorization: Bearer <api_key>` 与 `Accept: application/json`。
///
/// `api_key` 为空（或只有空白）时**不发请求**，直接返回 [`ModelListState::NoKey`]。
/// 8 秒超时、单次、不重试、不跟随重定向；代理沿用全局设置（云端端点允许，本地探测不走这里）。
pub async fn fetch_openai_models(base_url: &str, api_key: &str) -> ModelList {
    let key = api_key.trim();
    if key.is_empty() {
        return ModelList::of(ModelListState::NoKey);
    }
    let Some(url) = join(base_url, "models") else {
        // 地址缺失/解析不了：没有可连接的目标，归入 unreachable（不是 HTTP 响应）。
        return ModelList::of(ModelListState::Unreachable);
    };
    match reqwest::Client::builder()
        .timeout(MODEL_LIST_TIMEOUT)
        .connect_timeout(MODEL_LIST_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
    {
        Ok(client) => fetch_with(&client, &url, key).await,
        // 客户端初始化失败（TLS 后端等）：没有发出请求，同样按连不上处理。
        Err(_) => ModelList::of(ModelListState::Unreachable),
    }
}

/// 实际发送与状态映射。生产用带全局代理的默认客户端；测试可注入关闭代理的客户端来验证传输错误。
async fn fetch_with(client: &reqwest::Client, url: &str, key: &str) -> ModelList {
    let resp = match client
        .get(url)
        .header(reqwest::header::ACCEPT, "application/json")
        .bearer_auth(key)
        .send()
        .await
    {
        Ok(r) => r,
        Err(_) => return ModelList::of(ModelListState::Unreachable),
    };
    let status = resp.status().as_u16();
    if status == 401 || status == 403 {
        return ModelList::of(ModelListState::Unauthorized);
    }
    if !(200..300).contains(&status) {
        return ModelList::of(ModelListState::HttpError);
    }
    let body = match resp.text().await {
        Ok(t) => t,
        Err(_) => return ModelList::of(ModelListState::Unreachable),
    };
    match parse_models(&body) {
        Some(models) if models.is_empty() => ModelList::of(ModelListState::Empty),
        Some(models) => ModelList {
            state: ModelListState::Ok,
            models,
        },
        None => ModelList::of(ModelListState::BadResponse),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const KEY: &str = "sk-test-not-real";

    fn base(srv: &MockServer) -> String {
        format!("{}/v1/", srv.uri())
    }

    #[test]
    fn kind_classification() {
        for kind in ["openai_compat", "deepseek", "bigmodel", "aliyun"] {
            assert!(is_openai_compatible(kind), "{kind}");
        }
        for kind in [
            "anthropic",
            "gemini",
            "cohere",
            "system_mt",
            "ollama",
            "lmstudio",
            "",
            "unknown",
        ] {
            assert!(!is_openai_compatible(kind), "{kind}");
        }
    }

    #[test]
    fn parse_accepts_data_and_models_shapes() {
        let m = parse_models(
            r#"{"data":[{"id":"zeta"},{"id":"alpha"},{"id":"alpha"},{"id":""},{"id":"  "}],
                "models":[{"id":"alpha"},{"name":"beta"},{"name":""}]}"#,
        )
        .expect("两种列表都能解析");
        assert_eq!(m, vec!["alpha", "beta", "zeta"], "去空、去重、按名称排序");

        assert_eq!(
            parse_models(r#"{"data":[]}"#),
            Some(Vec::new()),
            "2xx 空列表"
        );
        assert_eq!(
            parse_models(r#"{"models":[{"name":"only"}]}"#),
            Some(vec!["only".to_string()])
        );
    }

    #[test]
    fn parse_rejects_unusable_json_shapes() {
        for body in [
            "",
            "<html>not json</html>",
            "null",
            "{}",
            r#"{"data":{}}"#,
            r#"{"models":"x"}"#,
            r#"{"data":[],"models":{}}"#,
        ] {
            assert_eq!(parse_models(body), None, "{body}");
        }
    }

    #[test]
    fn parse_dedupes_sorts_and_caps_at_300() {
        let entries: Vec<String> = (0..320)
            .rev()
            .map(|i| format!(r#"{{"id":"m{i:03}"}}"#))
            .collect();
        let body = format!(r#"{{"data":[{}]}}"#, entries.join(","));
        let m = parse_models(&body).expect("合法 JSON");
        assert_eq!(m.len(), MAX_MODELS);
        assert_eq!(m.first().map(String::as_str), Some("m000"));
        assert_eq!(m.last().map(String::as_str), Some("m299"));
        assert!(m.windows(2).all(|w| w[0] < w[1]), "按名称升序且无重复");
    }

    #[tokio::test]
    async fn lists_data_ids_with_bearer_and_accept_headers() {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .and(header("authorization", format!("Bearer {KEY}")))
            .and(header("accept", "application/json"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_string(r#"{"data":[{"id":"zeta"},{"id":"alpha"},{"id":"alpha"}]}"#),
            )
            .expect(1)
            .mount(&srv)
            .await;
        let out = fetch_openai_models(&base(&srv), KEY).await;
        assert_eq!(out.state, ModelListState::Ok);
        assert_eq!(out.models, vec!["alpha", "zeta"]);
        // 结果与 Debug 不含 Key / URL / 响应体。
        let shown = format!("{out:?}");
        assert!(!shown.contains(KEY));
        assert!(!shown.contains(&srv.uri()));
    }

    #[tokio::test]
    async fn empty_list_is_empty() {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"data":[]}"#))
            .mount(&srv)
            .await;
        let out = fetch_openai_models(&base(&srv), KEY).await;
        assert_eq!(out.state, ModelListState::Empty);
        assert!(out.models.is_empty());
    }

    #[tokio::test]
    async fn unauthorized_for_401_and_403() {
        for status in [401u16, 403] {
            let srv = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/v1/models"))
                .respond_with(ResponseTemplate::new(status).set_body_string("denied"))
                .mount(&srv)
                .await;
            let out = fetch_openai_models(&base(&srv), KEY).await;
            assert_eq!(out.state, ModelListState::Unauthorized, "{status}");
            assert!(out.models.is_empty());
        }
    }

    #[tokio::test]
    async fn other_non_success_is_http_error() {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
            .mount(&srv)
            .await;
        let out = fetch_openai_models(&base(&srv), KEY).await;
        assert_eq!(out.state, ModelListState::HttpError);
    }

    #[tokio::test]
    async fn bad_json_is_bad_response() {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(200).set_body_string("<html>"))
            .mount(&srv)
            .await;
        let out = fetch_openai_models(&base(&srv), KEY).await;
        assert_eq!(out.state, ModelListState::BadResponse);
    }

    #[tokio::test]
    async fn missing_key_sends_no_request() {
        let srv = MockServer::start().await;
        for key in ["", "   "] {
            let out = fetch_openai_models(&base(&srv), key).await;
            assert_eq!(out.state, ModelListState::NoKey, "{key:?}");
        }
        assert_eq!(
            srv.received_requests().await.unwrap().len(),
            0,
            "没有已保存 Key 时不得发请求"
        );
    }

    #[tokio::test]
    async fn redirect_is_not_followed() {
        let target = MockServer::start().await;
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(
                ResponseTemplate::new(302)
                    .insert_header("location", format!("{}/v1/models", target.uri())),
            )
            .expect(1)
            .mount(&srv)
            .await;
        let out = fetch_openai_models(&base(&srv), KEY).await;
        assert_eq!(out.state, ModelListState::HttpError, "302 不跟随，按非 2xx");
        assert_eq!(
            target.received_requests().await.unwrap().len(),
            0,
            "Authorization 不得被带到重定向目标"
        );
    }

    #[tokio::test]
    async fn unreachable_port_maps_transport_errors_and_invalid_base_url_makes_no_request() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        // 本机可能配置了系统代理（生产语义就是沿用全局代理）；闭端口的请求会被代理回 5xx。
        // 传输错误映射用关闭代理的客户端验证，避免依赖本机代理设置。
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap();
        let url = join(&format!("http://127.0.0.1:{port}/v1/"), "models").unwrap();
        let out = fetch_with(&client, &url, KEY).await;
        assert_eq!(out.state, ModelListState::Unreachable);
        // 地址缺失/解析不了：不发请求，直接 unreachable。
        for bad in ["", "not a url"] {
            let out = fetch_openai_models(bad, KEY).await;
            assert_eq!(out.state, ModelListState::Unreachable, "{bad:?}");
        }
    }
}
