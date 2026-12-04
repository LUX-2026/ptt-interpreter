//! 认证：ADC（本机 `gcloud auth application-default login`）与 API Key 双路径。
//!
//! 实测事实（git 历史）：该项目 API Key 不可用、
//! ADC 可用，因此 ADC 是默认；两种都必须支持。
//!
//! 安全：`Debug` 一律只输出形态，不输出任何凭据；错误只带 [`AuthReason`]，不拼接底层 `Display`。

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::error::{classify_reqwest, AuthReason, DropReason, LinkFailure, OfflineReason};
use crate::BoxFuture;

/// Google OAuth 刷新端点（研究记录 §3.2）。ADC 文件可带 `token_uri` 覆盖。
const DEFAULT_TOKEN_URI: &str = "https://oauth2.googleapis.com/token";
/// 提前多少秒刷新（研究记录：token 约 1 小时有效，App 须自行缓存并在过期前刷新）。
pub const REFRESH_SKEW: Duration = Duration::from_secs(60);

/// 取一个 Bearer token；实现负责缓存与刷新。
pub trait TokenProvider: Send + Sync {
    fn token(&self) -> BoxFuture<'_, Result<String, LinkFailure>>;
}

impl std::fmt::Debug for dyn TokenProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<token provider>")
    }
}

/// ADC 凭据文件（只保留刷新所需字段）。
#[derive(Deserialize)]
struct AdcFile {
    #[serde(rename = "type")]
    kind: String,
    client_id: String,
    client_secret: String,
    refresh_token: String,
    #[serde(default)]
    token_uri: Option<String>,
}

impl std::fmt::Debug for AdcFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdcFile")
            .field("kind", &self.kind)
            .field("client_id", &"<redacted>")
            .field("client_secret", &"<redacted>")
            .field("refresh_token", &"<redacted>")
            .finish()
    }
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    expires_in: u64,
}

struct CachedToken {
    token: String,
    expires_at: Instant,
}

/// ADC token 提供者：读 `authorized_user` 文件 → OAuth refresh → 缓存到过期前 60s。
pub struct AdcTokenProvider {
    path: PathBuf,
    http: reqwest::Client,
    cached: Mutex<Option<CachedToken>>,
}

impl std::fmt::Debug for AdcTokenProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdcTokenProvider")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl AdcTokenProvider {
    /// 默认路径：`~/.config/gcloud/application_default_credentials.json`。
    pub fn default_path() -> Option<PathBuf> {
        let home = std::env::var_os("HOME")?;
        Some(
            PathBuf::from(home)
                .join(".config")
                .join("gcloud")
                .join("application_default_credentials.json"),
        )
    }

    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            http: reqwest::Client::new(),
            cached: Mutex::new(None),
        }
    }

    /// 用系统默认路径；取不到 `$HOME` 时返回 `CredentialsMissing`。
    pub fn from_default_path() -> Result<Self, LinkFailure> {
        Self::default_path()
            .map(Self::new)
            .ok_or(LinkFailure::Auth(AuthReason::CredentialsMissing))
    }

    fn cached_valid(&self) -> Option<String> {
        let guard = self
            .cached
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .as_ref()
            .filter(|c| c.expires_at > Instant::now())
            .map(|c| c.token.clone())
    }

    fn read_credentials(&self) -> Result<AdcFile, LinkFailure> {
        let bytes = std::fs::read(&self.path)
            .map_err(|_| LinkFailure::Auth(AuthReason::CredentialsMissing))?;
        let file: AdcFile = serde_json::from_slice(&bytes)
            .map_err(|_| LinkFailure::Auth(AuthReason::CredentialsInvalid))?;
        if file.kind != "authorized_user"
            || file.client_id.is_empty()
            || file.client_secret.is_empty()
            || file.refresh_token.is_empty()
        {
            return Err(LinkFailure::Auth(AuthReason::CredentialsInvalid));
        }
        Ok(file)
    }

    async fn refresh(&self, creds: &AdcFile) -> Result<CachedToken, LinkFailure> {
        let uri = creds.token_uri.as_deref().unwrap_or(DEFAULT_TOKEN_URI);
        let resp = self
            .http
            .post(uri)
            .form(&[
                ("client_id", creds.client_id.as_str()),
                ("client_secret", creds.client_secret.as_str()),
                ("refresh_token", creds.refresh_token.as_str()),
                ("grant_type", "refresh_token"),
            ])
            .send()
            .await
            // 网络层失败（离线 / DNS / TLS / 代理 / 超时）不是“凭据无效”：归 E_LINK_OFFLINE，
            // 由运行时按重连阶梯退避重试，绝不降级成 E_LINK_AUTH 让用户重登（失败注入矩阵 2026-11-28）。
            .map_err(|e| LinkFailure::Offline(classify_reqwest(&e)))?;
        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(match status {
                // 凭据本身失效：只有这些才是鉴权失败（引导用户重新登录 / 换 Key）。
                400 | 401 | 403 => LinkFailure::Auth(AuthReason::RefreshRejected),
                // 代理要求认证（代理凭据缺失/错误）：链路问题，归 E_LINK_OFFLINE.proxy。
                407 => LinkFailure::Offline(OfflineReason::Proxy),
                429 => LinkFailure::Rate,
                // 服务端 5xx 是暂态（token 端点过载 / 升级中）：按可重试的断连处理，
                // 由运行时重连阶梯退避重试；不得直接降级为 `E_LINK_AUTH` 让用户重登。
                500..=599 => LinkFailure::Drop(DropReason::Closed),
                // 其余非 2xx（含意外 3xx）仍按刷新被拒；不猜成可重试。
                _ => LinkFailure::Auth(AuthReason::RefreshRejected),
            });
        }
        let body: TokenResponse = resp
            .json()
            .await
            .map_err(|_| LinkFailure::Auth(AuthReason::CredentialsInvalid))?;
        if body.access_token.is_empty() {
            return Err(LinkFailure::Auth(AuthReason::CredentialsInvalid));
        }
        let ttl = Duration::from_secs(body.expires_in);
        // 至少留 1 秒有效期，避免 expires_in=0 的夹具出现「刚缓存就过期」的负数。
        let valid_for = ttl.saturating_sub(REFRESH_SKEW).max(Duration::from_secs(1));
        Ok(CachedToken {
            token: body.access_token,
            expires_at: Instant::now() + valid_for,
        })
    }
}

impl TokenProvider for AdcTokenProvider {
    fn token(&self) -> BoxFuture<'_, Result<String, LinkFailure>> {
        Box::pin(async move {
            if let Some(t) = self.cached_valid() {
                return Ok(t);
            }
            let creds = self.read_credentials()?;
            let fresh = self.refresh(&creds).await?;
            let token = fresh.token.clone();
            let mut guard = self
                .cached
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *guard = Some(fresh);
            Ok(token)
        })
    }
}

/// 静态 API Key（仅 `auth=api_key`；项目开放时使用）。
pub struct ApiKeyProvider {
    key: String,
}

impl std::fmt::Debug for ApiKeyProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiKeyProvider")
            .field("key", &"<redacted>")
            .finish()
    }
}

impl ApiKeyProvider {
    pub fn new(key: impl Into<String>) -> Self {
        Self { key: key.into() }
    }
}

impl TokenProvider for ApiKeyProvider {
    fn token(&self) -> BoxFuture<'_, Result<String, LinkFailure>> {
        let key = self.key.clone();
        Box::pin(async move {
            if key.is_empty() {
                Err(LinkFailure::Auth(AuthReason::Missing))
            } else {
                Ok(key)
            }
        })
    }
}

/// 判断 ADC 文件是否可读（不读内容、不产生日志）。设置页「未登录 ADC」提示用。
pub fn adc_available(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file())
}

/// `E_LINK_OFFLINE` 的兜底原因：调用方在非 reqwest 路径（如 WebSocket 握手）失败时使用。
pub const WS_HANDSHAKE_OFFLINE: LinkFailure = LinkFailure::Offline(OfflineReason::Other);

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn write_adc(dir: &Path, token_uri: &str) -> PathBuf {
        let file = dir.join("application_default_credentials.json");
        std::fs::write(
            &file,
            serde_json::to_vec(&json!({
                "type": "authorized_user",
                "client_id": "id.apps.googleusercontent.com",
                "client_secret": "secret-value",
                "refresh_token": "refresh-value",
                "token_uri": token_uri,
            }))
            .unwrap(),
        )
        .unwrap();
        file
    }

    #[tokio::test]
    async fn adc_refreshes_once_then_serves_from_cache() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "access_token": "tok-1",
                "expires_in": 3600,
                "token_type": "Bearer"
            })))
            .expect(1)
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let path = write_adc(dir.path(), &format!("{}/token", server.uri()));
        let p = AdcTokenProvider::new(path);
        assert_eq!(p.token().await.unwrap(), "tok-1");
        assert_eq!(p.token().await.unwrap(), "tok-1");
        server.verify().await;
    }

    #[tokio::test]
    async fn adc_refreshes_again_when_expired() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "access_token": "tok",
                "expires_in": 1
            })))
            .expect(2)
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let path = write_adc(dir.path(), &format!("{}/token", server.uri()));
        let p = AdcTokenProvider::new(path);
        assert_eq!(p.token().await.unwrap(), "tok");
        // expires_in=1 小于 60s skew，但有效期被夹到 1s；这里只验证能再次刷新。
        std::thread::sleep(Duration::from_millis(1100));
        assert_eq!(p.token().await.unwrap(), "tok");
        server.verify().await;
    }

    #[tokio::test]
    async fn rejected_refresh_maps_to_auth_without_leaking() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/token"))
            .respond_with(ResponseTemplate::new(400).set_body_string("invalid_grant"))
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let path = write_adc(dir.path(), &format!("{}/token", server.uri()));
        let p = AdcTokenProvider::new(path);
        let err = p.token().await.unwrap_err();
        assert_eq!(err, LinkFailure::Auth(AuthReason::RefreshRejected));
        assert!(!format!("{err:?}").contains("secret-value"));
        assert!(!format!("{err:?}").contains("refresh-value"));
    }

    #[tokio::test]
    async fn token_endpoint_5xx_is_retryable_drop_not_auth() {
        // 票 07：token 端点 5xx 是暂态，必须走重连阶梯（E_LINK_DROP），不得让用户重登。
        for status in [500_u16, 502, 503] {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/token"))
                .respond_with(ResponseTemplate::new(status).set_body_string("upstream"))
                .mount(&server)
                .await;
            let dir = tempfile::tempdir().unwrap();
            let path = write_adc(dir.path(), &format!("{}/token", server.uri()));
            let p = AdcTokenProvider::new(path);
            let err = p.token().await.unwrap_err();
            assert_eq!(
                err,
                LinkFailure::Drop(DropReason::Closed),
                "status={status}"
            );
            assert!(err.retryable(), "status={status} 必须可重试");
            assert_eq!(
                err.kind(),
                crate::error::LinkErrorKind::Drop,
                "status={status} 不得降级为 E_LINK_AUTH"
            );
        }
    }

    #[tokio::test]
    async fn token_endpoint_429_stays_rate_limited() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/token"))
            .respond_with(ResponseTemplate::new(429))
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let path = write_adc(dir.path(), &format!("{}/token", server.uri()));
        let err = AdcTokenProvider::new(path).token().await.unwrap_err();
        assert_eq!(err, LinkFailure::Rate);
    }

    /// 失败注入矩阵 2026-11-28（网络/建连失败）：刷新请求在连接层失败 ≠ 凭据无效。
    /// 用「本机明文端口上发了 https 请求」制造连接层错误（只连回环 mock，不访问真实网络）：
    /// 必须归可重试的 `Offline`（E_LINK_OFFLINE），绝不能降级成 `E_LINK_AUTH` 让用户重登。
    #[tokio::test]
    async fn token_endpoint_transport_failure_is_offline_not_auth() {
        let server = MockServer::start().await;
        let https_uri = server.uri().replace("http://", "https://");
        let dir = tempfile::tempdir().unwrap();
        let path = write_adc(dir.path(), &format!("{https_uri}/token"));
        let err = AdcTokenProvider::new(path).token().await.unwrap_err();
        assert!(
            matches!(err, LinkFailure::Offline(_)),
            "连接层失败必须归 E_LINK_OFFLINE，实际 {err:?}"
        );
        assert!(err.retryable());
        assert_eq!(err.kind(), crate::error::LinkErrorKind::Offline);
    }

    /// 失败注入矩阵 2026-11-28（代理 407）：token 端点前的代理要求认证 → `Offline(Proxy)`。
    #[tokio::test]
    async fn token_endpoint_407_is_proxy_offline_not_auth() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/token"))
            .respond_with(ResponseTemplate::new(407))
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let path = write_adc(dir.path(), &format!("{}/token", server.uri()));
        let err = AdcTokenProvider::new(path).token().await.unwrap_err();
        assert_eq!(err, LinkFailure::Offline(OfflineReason::Proxy));
        assert!(err.retryable());
    }

    #[tokio::test]
    async fn missing_or_invalid_file_maps_to_auth() {
        let dir = tempfile::tempdir().unwrap();
        let missing = AdcTokenProvider::new(dir.path().join("nope.json"));
        assert_eq!(
            missing.token().await.unwrap_err(),
            LinkFailure::Auth(AuthReason::CredentialsMissing)
        );

        let bad = dir.path().join("bad.json");
        std::fs::write(&bad, b"{\"type\":\"service_account\"}").unwrap();
        let p = AdcTokenProvider::new(bad);
        assert_eq!(
            p.token().await.unwrap_err(),
            LinkFailure::Auth(AuthReason::CredentialsInvalid)
        );
    }

    #[tokio::test]
    async fn api_key_provider_rejects_empty() {
        assert_eq!(
            ApiKeyProvider::new("").token().await.unwrap_err(),
            LinkFailure::Auth(AuthReason::Missing)
        );
        assert_eq!(ApiKeyProvider::new("k").token().await.unwrap(), "k");
    }

    #[test]
    fn debug_never_prints_credentials() {
        let p = AdcTokenProvider::new(PathBuf::from("/tmp/x.json"));
        assert!(!format!("{p:?}").contains("token"));
        let k = ApiKeyProvider::new("super-secret-key");
        assert!(!format!("{k:?}").contains("super-secret-key"));
    }
}
