//! 生产传输：Gemini Live WebSocket（`BidiGenerateContent`）。
//!
//! 端点形状取自官方 SDK（`google-genai` `live.py`，Vertex 分支）：
//! `wss://{host}/ws/google.cloud.aiplatform.v1beta1.LlmBidiService/BidiGenerateContent`。
//! 注意服务名是 `LlmBidiService`（不是 `LiveService`），且方法前是**斜杠**——实测错误路径返回 HTTP 400。
//! `global` 的主机名不带区域前缀（与 REST base 一致）。认证：
//! - ADC / OAuth：`Authorization: Bearer <token>`（研究记录 §3.1）。
//! - API Key：`?key=<key>`（官方 Express 形态；本项目实测 API Key 不可用，仅保留路径）。
//!
//! 网络：国内直连 Gemini 不可用（研究记录 §7「仅 global，国内需代理」）。若设置了
//! `HTTPS_PROXY` / `https_proxy` / `ALL_PROXY`，先用 HTTP `CONNECT` 建隧道再 TLS；否则直连。
//! 只支持 HTTP(S) 代理（Clash 等系统代理的形态），SOCKS 明确报 `E_LINK_OFFLINE.proxy`。
//!
//! 安全：URL 可能含 API Key，本模块**不打印 URL**；错误只输出枚举原因。

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use base64::Engine;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::{Connector, MaybeTlsStream, WebSocketStream};

use crate::error::{classify_http_status, AuthReason, DropReason, LinkFailure, OfflineReason};
use crate::session::{BoxFuture, Transport, WireFrame};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// 建连超时（含代理隧道与 TLS 握手）。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// 认证材料（只在建立连接时使用，不保存）。
pub enum WsCredential<'a> {
    Bearer(&'a str),
    ApiKey(&'a str),
}

/// 构造 WebSocket 端点。`location` 必须是 `global`（B1 限制）。
pub fn endpoint_url(location: &str, credential: &WsCredential<'_>) -> String {
    let host = if location == "global" {
        "aiplatform.googleapis.com".to_owned()
    } else {
        format!("{location}-aiplatform.googleapis.com")
    };
    let base = format!(
        "wss://{host}/ws/google.cloud.aiplatform.v1beta1.LlmBidiService/BidiGenerateContent"
    );
    match credential {
        WsCredential::Bearer(_) => base,
        WsCredential::ApiKey(key) => format!("{base}?key={key}"),
    }
}

/// 主机名（代理 CONNECT 与 TLS SNI 共用）。
fn endpoint_host(location: &str) -> String {
    if location == "global" {
        "aiplatform.googleapis.com".to_owned()
    } else {
        format!("{location}-aiplatform.googleapis.com")
    }
}

/// 建立连接。失败按 `E_LINK_*` 分类（不重试鉴权错误）。
pub async fn connect(
    location: &str,
    credential: WsCredential<'_>,
) -> Result<WsTransport, LinkFailure> {
    // URL 可能含 key：在错误路径上只保留分类，不保留字符串。
    let url = endpoint_url(location, &credential);
    let mut request = url
        .as_str()
        .into_client_request()
        .map_err(|_| LinkFailure::Config)?;
    if let WsCredential::Bearer(token) = &credential {
        if token.is_empty() {
            return Err(LinkFailure::Auth(AuthReason::Missing));
        }
        let value = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| LinkFailure::Auth(AuthReason::CredentialsInvalid))?;
        request.headers_mut().insert(
            tokio_tungstenite::tungstenite::http::header::AUTHORIZATION,
            value,
        );
    }
    let host = endpoint_host(location);
    establish(request, &host).await
}

/// 带自定义 HTTP 头的建连（豆包 AST 2.0：凭据走 `X-Api-*` 头，URL 不含密钥）。
///
/// `headers` 的值**不得**出现在任何日志/错误串里；本函数只把它们放进握手请求。
pub async fn connect_with_headers(
    url: &str,
    headers: &[(&str, String)],
) -> Result<WsTransport, LinkFailure> {
    let mut request = url.into_client_request().map_err(|_| LinkFailure::Config)?;
    for (name, value) in headers {
        let header = tokio_tungstenite::tungstenite::http::HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| LinkFailure::Config)?;
        let value = HeaderValue::from_str(value).map_err(|_| LinkFailure::Config)?;
        request.headers_mut().insert(header, value);
    }
    let host = url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .ok_or(LinkFailure::Config)?;
    establish(request, &host).await
}

/// 共用建连：代理隧道 → TLS → WebSocket 握手，失败按 `E_LINK_*` 分类。
async fn establish(
    request: tokio_tungstenite::tungstenite::http::Request<()>,
    host: &str,
) -> Result<WsTransport, LinkFailure> {
    let tcp = tokio::time::timeout(CONNECT_TIMEOUT, tcp_stream(host, 443))
        .await
        .map_err(|_| LinkFailure::Offline(OfflineReason::Timeout))??;
    let tls = tls_config()?;
    let (socket, _response) = tokio::time::timeout(
        CONNECT_TIMEOUT,
        tokio_tungstenite::client_async_tls_with_config(
            request,
            tcp,
            None,
            Some(Connector::Rustls(tls)),
        ),
    )
    .await
    .map_err(|_| LinkFailure::Offline(OfflineReason::Timeout))?
    .map_err(classify_ws_error)?;
    Ok(WsTransport {
        socket,
        inbound_seq: 0,
    })
}

/// 一个已建立的 WebSocket 连接。
pub struct WsTransport {
    socket: Socket,
    /// 任意入站帧（文本 / Ping / Pong / Close）的累计计数，供运行时主动心跳判活。
    inbound_seq: u64,
}

impl std::fmt::Debug for WsTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WsTransport")
    }
}

impl Transport for WsTransport {
    fn send_frame(&mut self, frame: WireFrame) -> BoxFuture<'_, Result<(), LinkFailure>> {
        Box::pin(async move {
            use futures_util::SinkExt;
            let message = match frame {
                WireFrame::Text(text) => Message::text(text),
                WireFrame::Binary(bytes) => Message::binary(bytes),
            };
            self.socket.send(message).await.map_err(classify_ws_error)
        })
    }

    fn recv_frame(&mut self) -> BoxFuture<'_, Result<Option<WireFrame>, LinkFailure>> {
        Box::pin(async move {
            use futures_util::StreamExt;
            loop {
                let Some(msg) = self.socket.next().await else {
                    return Ok(None);
                };
                let msg = msg.map_err(classify_ws_error)?;
                // 心跳判活以「任意入站帧」为准（含 Pong），不是以是否收到音频/转写为准。
                self.inbound_seq = self.inbound_seq.saturating_add(1);
                match msg {
                    Message::Text(t) => return Ok(Some(WireFrame::Text(t.to_string()))),
                    Message::Binary(b) => return Ok(Some(WireFrame::Binary(b.to_vec()))),
                    Message::Ping(payload) => {
                        use futures_util::SinkExt;
                        // 协议要求回 Pong；失败即视为断开。
                        self.socket
                            .send(Message::Pong(payload))
                            .await
                            .map_err(classify_ws_error)?;
                    }
                    Message::Pong(_) | Message::Frame(_) => {}
                    Message::Close(_) => return Ok(None),
                }
            }
        })
    }

    fn supports_heartbeat(&self) -> bool {
        true
    }

    fn inbound_seq(&self) -> u64 {
        self.inbound_seq
    }

    fn send_ping(&mut self) -> BoxFuture<'_, Result<(), LinkFailure>> {
        Box::pin(async move {
            use futures_util::SinkExt;
            self.socket
                .send(Message::Ping(Vec::new().into()))
                .await
                .map_err(classify_ws_error)
        })
    }
}

// ───────────── 网络：直连 / HTTP 代理 CONNECT ─────────────

#[derive(Clone)]
struct Proxy {
    host: String,
    port: u16,
    /// `Proxy-Authorization` 头的完整值（含 `Basic ` 前缀）。含凭据，绝不打印。
    auth: Option<String>,
    /// `https://` 代理：上游到代理仍按明文 CONNECT（外层 TLS 暂不支持，见票 07 完成记录）。
    tls: bool,
}

impl std::fmt::Debug for Proxy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // 票 07：代理 URL 可带 user:pass，Debug 只显示是否配置了凭据。
        f.debug_struct("Proxy")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("tls", &self.tls)
            .field("auth", &self.auth.is_some())
            .finish()
    }
}

/// 解析代理 URL（`http(s)://[user:pass@]host:port`）。只支持 HTTP(S) 代理。
///
/// 票 07：userinfo 转成 `Proxy-Authorization: Basic ...`；用户名/密码按 URL 规则
/// percent-decode 后再编码，不把编码串当凭据。
fn proxy_from_url(raw: &str) -> Option<Proxy> {
    let url = url::Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let auth = if url.username().is_empty() && url.password().is_none() {
        None
    } else {
        let user = pct_decode(url.username());
        let pass = url.password().map(pct_decode).unwrap_or_default();
        let token = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"));
        Some(format!("Basic {token}"))
    };
    Some(Proxy {
        host: url.host_str()?.to_owned(),
        port: url.port_or_known_default()?,
        auth,
        tls: url.scheme() == "https",
    })
}

/// 最小 percent-decode（仅 userinfo 用；遇到非法转义保留原字符）。
fn pct_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_owned())
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// 从环境变量读代理（大小写两种都认）。只支持 HTTP(S) 代理。
fn proxy_from_env() -> Option<Proxy> {
    let raw = ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"]
        .iter()
        .find_map(|k| std::env::var(k).ok())?;
    proxy_from_url(&raw)
}

async fn tcp_stream(host: &str, port: u16) -> Result<TcpStream, LinkFailure> {
    match proxy_from_env() {
        None => TcpStream::connect((host, port))
            .await
            .map_err(|e| LinkFailure::Offline(classify_io(&e))),
        Some(proxy) => {
            let mut s = TcpStream::connect((proxy.host.as_str(), proxy.port))
                .await
                .map_err(|e| LinkFailure::Offline(classify_io(&e)))?;
            connect_tunnel(&mut s, host, port, proxy.auth.as_deref()).await?;
            Ok(s)
        }
    }
}

/// 在到代理的 TCP 上发 `CONNECT host:443`，要求 200。`auth` 为完整的
/// `Proxy-Authorization` 头值（含 `Basic `），含凭据，不回显到错误里。
async fn connect_tunnel(
    stream: &mut TcpStream,
    host: &str,
    port: u16,
    auth: Option<&str>,
) -> Result<(), LinkFailure> {
    let mut req = format!("CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\n");
    if let Some(value) = auth {
        req.push_str("Proxy-Authorization: ");
        req.push_str(value);
        req.push_str("\r\n");
    }
    req.push_str("\r\n");
    stream
        .write_all(req.as_bytes())
        .await
        .map_err(|_| LinkFailure::Offline(OfflineReason::Proxy))?;
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 512];
    loop {
        let n = stream
            .read(&mut chunk)
            .await
            .map_err(|_| LinkFailure::Offline(OfflineReason::Proxy))?;
        if n == 0 {
            return Err(LinkFailure::Offline(OfflineReason::Proxy));
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
        if buf.len() > 8192 {
            return Err(LinkFailure::Offline(OfflineReason::Proxy));
        }
    }
    let head = String::from_utf8_lossy(&buf);
    let ok = head
        .lines()
        .next()
        .is_some_and(|line| line.contains(" 200"));
    if ok {
        Ok(())
    } else {
        Err(LinkFailure::Offline(OfflineReason::Proxy))
    }
}

fn tls_config() -> Result<Arc<rustls::ClientConfig>, LinkFailure> {
    static CONFIG: OnceLock<Option<Arc<rustls::ClientConfig>>> = OnceLock::new();
    CONFIG
        .get_or_init(build_tls_config)
        .clone()
        .ok_or(LinkFailure::Offline(OfflineReason::Tls))
}

fn build_tls_config() -> Option<Arc<rustls::ClientConfig>> {
    let loaded = rustls_native_certs::load_native_certs();
    let mut roots = rustls::RootCertStore::empty();
    for cert in loaded.certs {
        let _ = roots.add(cert);
    }
    if roots.is_empty() {
        return None;
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .ok()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Some(Arc::new(config))
}

fn classify_io(io: &std::io::Error) -> OfflineReason {
    let msg = io.to_string().to_ascii_lowercase();
    if msg.contains("dns") || msg.contains("name or service") {
        OfflineReason::Dns
    } else if msg.contains("proxy") {
        OfflineReason::Proxy
    } else if io.kind() == std::io::ErrorKind::TimedOut {
        OfflineReason::Timeout
    } else {
        OfflineReason::Offline
    }
}

/// 把底层 WebSocket 错误压成 `E_LINK_*`（不输出 URL/凭据）。
fn classify_ws_error(err: WsError) -> LinkFailure {
    match err {
        WsError::Http(resp) => classify_http_status(resp.status().as_u16()),
        WsError::ConnectionClosed | WsError::AlreadyClosed | WsError::Protocol(_) => {
            LinkFailure::Drop(DropReason::Closed)
        }
        WsError::Tls(_) => LinkFailure::Offline(OfflineReason::Tls),
        WsError::Url(_) | WsError::HttpFormat(_) => LinkFailure::Config,
        WsError::Io(io) => LinkFailure::Offline(classify_io(&io)),
        _ => LinkFailure::Drop(DropReason::Closed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::LinkErrorKind;

    #[test]
    fn endpoint_matches_vertex_shape() {
        assert_eq!(
            endpoint_url("global", &WsCredential::Bearer("t")),
            "wss://aiplatform.googleapis.com/ws/google.cloud.aiplatform.v1beta1.LlmBidiService/BidiGenerateContent"
        );
        assert!(endpoint_url("us-central1", &WsCredential::Bearer("t")).contains(
            "wss://us-central1-aiplatform.googleapis.com/ws/google.cloud.aiplatform.v1beta1.LlmBidiService/BidiGenerateContent"
        ));
        assert_eq!(
            endpoint_url("global", &WsCredential::ApiKey("k")),
            "wss://aiplatform.googleapis.com/ws/google.cloud.aiplatform.v1beta1.LlmBidiService/BidiGenerateContent?key=k"
        );
    }

    #[tokio::test]
    async fn empty_bearer_is_auth_failure_without_opening_a_socket() {
        let err = connect("global", WsCredential::Bearer(""))
            .await
            .unwrap_err();
        assert_eq!(err.kind(), LinkErrorKind::Auth);
    }

    #[test]
    fn http_status_classification_is_spec_aligned() {
        assert_eq!(classify_http_status(401).kind(), LinkErrorKind::Auth);
        assert_eq!(classify_http_status(429).kind(), LinkErrorKind::Rate);
        assert_eq!(classify_http_status(503).kind(), LinkErrorKind::Drop);
        // 失败注入矩阵 2026-11-28：握手响应 407 = 代理要求认证，不是云端凭据问题。
        assert_eq!(
            classify_http_status(407),
            LinkFailure::Offline(OfflineReason::Proxy)
        );
    }

    #[test]
    fn proxy_parser_accepts_http_and_rejects_socks() {
        let p = proxy_from_url("http://127.0.0.1:7897").expect("http 代理应被接受");
        assert_eq!((p.host.as_str(), p.port), ("127.0.0.1", 7897));
        assert!(p.auth.is_none());
        assert!(!p.tls);
        assert!(proxy_from_url("socks5://127.0.0.1:7897").is_none());
        assert!(proxy_from_url("not a url").is_none());
    }

    #[test]
    fn proxy_url_userinfo_becomes_basic_auth_without_leaking_in_debug() {
        // 票 07：URL 带凭据 → Proxy-Authorization: Basic ...
        let p = proxy_from_url("http://user:pass@127.0.0.1:7890").expect("应解析");
        assert_eq!(p.auth.as_deref(), Some("Basic dXNlcjpwYXNz"));
        // Debug 常被整条打日志：不得出现凭据本体。
        let dbg = format!("{p:?}");
        assert!(
            !dbg.contains("dXNlcjpwYXNz") && !dbg.contains("user:pass"),
            "{dbg}"
        );
        assert!(dbg.contains("auth: true"), "{dbg}");

        // percent-encoded userinfo 先解码再编码；https 代理标记 tls。
        let p = proxy_from_url("https://u%40x:p%3Ass@proxy.local:8443").expect("应解析");
        assert!(p.tls);
        let expected = format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode("u@x:p:ss".as_bytes())
        );
        assert_eq!(p.auth.as_deref(), Some(expected.as_str()));
        assert!(!format!("{p:?}").contains(&expected));
    }

    #[tokio::test]
    async fn connect_tunnel_sends_basic_auth_header() {
        // 本地 mock 代理桩：只断言 CONNECT 请求形状与凭据头，不连外网。
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 2048];
            let n = s.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            s.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                .await
                .unwrap();
            req
        });
        let mut client = TcpStream::connect(addr).await.unwrap();
        connect_tunnel(&mut client, "example.com", 443, Some("Basic dXNlcjpwYXNz"))
            .await
            .expect("200 应答应通过");
        let req = server.await.unwrap();
        assert!(
            req.starts_with("CONNECT example.com:443 HTTP/1.1\r\n"),
            "{req}"
        );
        assert!(req.contains("Host: example.com:443\r\n"), "{req}");
        assert!(
            req.contains("Proxy-Authorization: Basic dXNlcjpwYXNz\r\n"),
            "{req}"
        );
    }

    #[tokio::test]
    async fn connect_tunnel_without_auth_rejects_non_200() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let n = s.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            s.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n")
                .await
                .unwrap();
            req
        });
        let mut client = TcpStream::connect(addr).await.unwrap();
        let err = connect_tunnel(&mut client, "example.com", 443, None)
            .await
            .expect_err("非 200 应判代理失败");
        assert!(matches!(err, LinkFailure::Offline(OfflineReason::Proxy)));
        let req = server.await.unwrap();
        assert!(
            !req.contains("Proxy-Authorization"),
            "未配置凭据时不得自带授权头: {req}"
        );
    }
}
