//! 驱动安装包的获取面：清单 → 官方直链 + 大小 + sha256，下载到临时目录并逐块校验。
//!
//! - 只取清单 `driver.urls.official`（不做镜像回退：官方 pkg 是唯一可信来源）。
//! - 下载/校验在 `ptt_models::download::download_verified` 里完成：长度或 sha256 不符就中止并删除残片。
//! - [`DriverPkg`] 持有临时目录，drop 时整目录删除——安装成功、用户取消、失败都不留安装包。
//!
//! 真实网络只在 `fetch_async`/`fetch` 里发生；测试用 wiremock 本地服务或假 [`DriverPkgSource`]。

use std::path::{Path, PathBuf};

use ptt_models::download::{build_client, download_verified, DownloadConfig};
use ptt_models::manifest::Manifest;
use ptt_models::ModelError;

/// 清单里驱动的下载事实。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverSpec {
    pub url: String,
    pub size_bytes: u64,
    pub sha256: String,
}

/// 获取安装包失败的原因；上层据此选白话文案。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriverPkgError {
    /// 网络/写盘失败（可重试）。
    Download,
    /// 长度或 sha256 与清单不符（已删除安装包）。
    Verify,
    /// 清单没有可用的官方直链/大小/校验值，或平台不支持。
    Unsupported,
}

/// 从清单 JSON 读驱动下载事实。缺字段一律 `Unsupported`（不猜 URL、不跳过校验）。
pub fn spec_from_manifest(json: &str) -> Result<DriverSpec, DriverPkgError> {
    let manifest = Manifest::parse(json).map_err(|_| DriverPkgError::Unsupported)?;
    let entry = manifest
        .get("driver")
        .map_err(|_| DriverPkgError::Unsupported)?;
    let url = entry
        .urls
        .get("official")
        .cloned()
        .flatten()
        .ok_or(DriverPkgError::Unsupported)?;
    let size_bytes = entry.size_bytes.ok_or(DriverPkgError::Unsupported)?;
    let sha256 = entry.sha256.clone().ok_or(DriverPkgError::Unsupported)?;
    Ok(DriverSpec {
        url,
        size_bytes,
        sha256,
    })
}

/// 已下载且校验通过的安装包。drop 时删除整个临时目录。
pub struct DriverPkg {
    path: PathBuf,
    dir: PathBuf,
    /// 清单里的期望 sha256：提权安装前要在 root 侧再校验一遍（见 [`ptt_platform::DriverAdmin::install_pkg`]）。
    sha256: String,
}

impl DriverPkg {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    /// 测试/诊断用：直接持有一个已有的包路径与临时目录（drop 仍会删目录）。
    #[cfg(test)]
    pub(crate) fn for_test(path: PathBuf, dir: PathBuf, sha256: String) -> Self {
        Self { path, dir, sha256 }
    }
}

impl Drop for DriverPkg {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// 安装包来源（app 与测试的分界）。blocking：内部等下载完成。
pub trait DriverPkgSource: Send + Sync {
    fn fetch(&self) -> Result<DriverPkg, DriverPkgError>;
}

/// 清单驱动的真实来源：下载到 `std::env::temp_dir()/ptt-driver-<pid>-<n>/driver.pkg`。
pub struct ManifestDriverPkg {
    spec: Result<DriverSpec, DriverPkgError>,
    cfg: DownloadConfig,
    /// 下载目录的根：生产用系统临时目录；测试指到独立沙箱（并行测试互相看不见）。
    base: Option<PathBuf>,
}

impl ManifestDriverPkg {
    /// 解析失败不在构造时报错（状态查询不需要安装包）；真正 fetch 时才返回 `Unsupported`。
    pub fn from_manifest(json: &str) -> Self {
        Self {
            spec: spec_from_manifest(json),
            cfg: DownloadConfig::default(),
            base: None,
        }
    }

    /// 指名片构造并指定下载根目录（测试：断言“不留残片”时只看自己的沙箱，也不碰系统临时目录）。
    #[cfg(test)]
    pub(crate) fn with_spec_in(spec: DriverSpec, cfg: DownloadConfig, base: PathBuf) -> Self {
        Self {
            spec: Ok(spec),
            cfg,
            base: Some(base),
        }
    }

    pub async fn fetch_async(&self) -> Result<DriverPkg, DriverPkgError> {
        let spec = self.spec.as_ref().map_err(|e| *e)?;
        let dir = match &self.base {
            Some(base) => base.join(random_name()?),
            None => std::env::temp_dir().join(format!("ptt-driver-{}", random_name()?)),
        };
        // `create_dir` 不是 `create_dir_all`：同名目录已存在就失败，不复用别人建好的路径。
        tokio::fs::create_dir(&dir)
            .await
            .map_err(|_| DriverPkgError::Download)?;
        let path = dir.join("driver.pkg");
        let client = build_client(&self.cfg).map_err(|_| DriverPkgError::Download)?;
        let res = download_verified(
            &client,
            &spec.url,
            &path,
            spec.size_bytes,
            &spec.sha256,
            &self.cfg,
        )
        .await;
        match res {
            Ok(()) => Ok(DriverPkg {
                path,
                dir,
                sha256: spec.sha256.clone(),
            }),
            Err(e) => {
                // download_verified 已删文件；这里清掉空目录（句柄已释放）。
                let _ = tokio::fs::remove_dir_all(&dir).await;
                Err(match e {
                    // 长度/完整性不符与 sha 不符同属校验失败：文案是「校验未通过」，不是「网络失败」。
                    ModelError::HashMismatch { .. } | ModelError::SizeMismatch { .. } => {
                        DriverPkgError::Verify
                    }
                    _ => DriverPkgError::Download,
                })
            }
        }
    }
}

impl DriverPkgSource for ManifestDriverPkg {
    fn fetch(&self) -> Result<DriverPkg, DriverPkgError> {
        // 由 `spawn_blocking` 线程调用；没有运行时时 tauri 会起一个。
        tauri::async_runtime::block_on(self.fetch_async())
    }
}

/// 每次下载独立目录，避免并发/残留互相影响。名字取系统随机源：
/// 放在共享临时目录里的、可预测的名字（pid + 序号）能被别的进程抢先建好。
fn random_name() -> Result<String, DriverPkgError> {
    let mut buf = [0u8; 16];
    getrandom::getrandom(&mut buf).map_err(|_| DriverPkgError::Download)?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// 固定测试数据，避免为测试给 app 增加 sha2 依赖（app 运行时不直接依赖它）。
    const PKG_SHA: &str = "fbb891f35429d2e1bf30e052d0f722cd52464bcf201f59bb83cab80d41c171e8"; // "fake pkg bytes"
    const EXPECTED_SHA: &str = "cea23dd4b87e8b00d19fb9ccaaef93e97353c7353e2070f3baf05aeb3995dff4"; // "expected"
    const SHORT_SHA: &str = "f9b0078b5df596d2ea19010c001bbd009e651de2c57e8fb7e355f31eb9d3f739"; // "short"
    const ABCD_SHA: &str = "88d4266fd4e6338d13b845fcf289579d209c897823b9217da3e161936f031589"; // "abcd"

    /// app 不直接依赖 sha2（models 已锁）；测试只用清单里的真实值做“能解析”断言。
    #[test]
    fn spec_comes_from_manifest_driver_entry() {
        let spec = spec_from_manifest(crate::ipc_models::MANIFEST_JSON).expect("driver 条目完整");
        assert_eq!(
            spec.url,
            "https://existential.audio/downloads/BlackHole2ch-0.7.1.pkg"
        );
        assert_eq!(spec.size_bytes, 103_021);
        assert_eq!(spec.sha256.len(), 64);
    }

    #[test]
    fn missing_or_broken_manifest_is_unsupported() {
        assert_eq!(
            spec_from_manifest("{not json"),
            Err(DriverPkgError::Unsupported)
        );
        assert_eq!(
            spec_from_manifest(r#"{"schema_version":1,"install_dir":"x","models":[]}"#),
            Err(DriverPkgError::Unsupported)
        );
        // 有 driver 但缺官方直链。
        let no_url = r#"{"schema_version":1,"install_dir":"x","models":[
            {"id":"driver","name":"d","size_bytes":10,"sha256":"aa","urls":{}}]}"#;
        assert_eq!(spec_from_manifest(no_url), Err(DriverPkgError::Unsupported));
    }

    fn fast_cfg() -> DownloadConfig {
        DownloadConfig {
            connect_timeout: std::time::Duration::from_millis(300),
            stall_timeout: std::time::Duration::from_secs(2),
        }
    }

    /// 每个测试自己的下载根：并行跑时唯一，「不留残片」只看这一个目录。
    fn sandbox() -> tempfile::TempDir {
        tempfile::tempdir().expect("建测试沙箱")
    }

    fn is_empty(dir: &std::path::Path) -> bool {
        std::fs::read_dir(dir)
            .map(|it| it.count() == 0)
            .unwrap_or(true)
    }

    #[tokio::test]
    async fn fetch_writes_verified_pkg_and_removes_it_on_drop() {
        let body = b"fake pkg bytes".to_vec();
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body.clone()))
            .mount(&server)
            .await;
        let spec = DriverSpec {
            url: format!("{}/BlackHole.pkg", server.uri()),
            size_bytes: body.len() as u64,
            sha256: PKG_SHA.to_string(),
        };
        let sb = sandbox();
        let src = ManifestDriverPkg::with_spec_in(spec, fast_cfg(), sb.path().to_path_buf());
        let pkg = src.fetch_async().await.expect("下载并校验通过");
        assert_eq!(std::fs::read(pkg.path()).unwrap(), body);
        // 提权安装前要在 root 侧按这个值再校验，所以必须一路带下去。
        assert_eq!(pkg.sha256(), PKG_SHA);
        let dir = pkg.path().parent().unwrap().to_path_buf();
        // 目录名是 16 字节随机数（32 个十六进制字符），不能由 pid/序号推出来。
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(name.len(), 32, "随机目录名：{name}");
        assert!(name.chars().all(|c| c.is_ascii_hexdigit()), "{name}");
        assert!(dir.exists());
        drop(pkg);
        assert!(!dir.exists(), "安装包用完即删");
        assert!(is_empty(sb.path()));
    }

    #[tokio::test]
    async fn fetch_hash_mismatch_is_verify_and_leaves_nothing() {
        let body = b"tampered".to_vec();
        // body 与期望值不同。
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body.clone()))
            .mount(&server)
            .await;
        let spec = DriverSpec {
            url: format!("{}/x.pkg", server.uri()),
            size_bytes: body.len() as u64,
            sha256: EXPECTED_SHA.to_string(),
        };
        let sb = sandbox();
        let src = ManifestDriverPkg::with_spec_in(spec, fast_cfg(), sb.path().to_path_buf());
        assert_eq!(src.fetch_async().await.err(), Some(DriverPkgError::Verify));
        assert!(is_empty(sb.path()), "校验失败不留残片");
    }

    /// 长度不符与 sha 不符同属「校验未通过」，不是网络失败。
    #[tokio::test]
    async fn fetch_length_mismatch_is_verify_and_leaves_nothing() {
        let body = b"short".to_vec();
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body.clone()))
            .mount(&server)
            .await;
        let spec = DriverSpec {
            url: format!("{}/x.pkg", server.uri()),
            size_bytes: body.len() as u64 + 10,
            sha256: SHORT_SHA.to_string(),
        };
        let sb = sandbox();
        let src = ManifestDriverPkg::with_spec_in(spec, fast_cfg(), sb.path().to_path_buf());
        assert_eq!(src.fetch_async().await.err(), Some(DriverPkgError::Verify));
        assert!(is_empty(sb.path()), "长度不符不留残片");
    }

    #[tokio::test]
    async fn fetch_offline_is_download_and_leaves_nothing() {
        // 绑定后立刻释放端口：连接被拒（不碰真实网络）。
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let spec = DriverSpec {
            url: format!("http://127.0.0.1:{port}/x.pkg"),
            size_bytes: 4,
            sha256: ABCD_SHA.to_string(),
        };
        let sb = sandbox();
        let src = ManifestDriverPkg::with_spec_in(spec, fast_cfg(), sb.path().to_path_buf());
        assert_eq!(
            src.fetch_async().await.err(),
            Some(DriverPkgError::Download)
        );
        assert!(is_empty(sb.path()), "下载失败不留残片");
    }
}
