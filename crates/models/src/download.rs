//! 可续传下载（思路移植自 Handy download.rs：Range 续传、200 回退重下、
//! Content-Range 校验、停滞超时、取消保留 partial）。

use crate::error::ModelError;
use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use std::path::Path;
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
pub struct DownloadConfig {
    pub connect_timeout: Duration,
    /// 连续这么久没有新数据视为停滞。
    pub stall_timeout: Duration,
}

impl Default for DownloadConfig {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(5),
            stall_timeout: Duration::from_secs(60),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DownloadProgress {
    pub downloaded: u64,
    pub total: Option<u64>,
    pub bytes_per_sec: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadOutcome {
    Completed,
    Cancelled,
}

pub type ProgressFn<'a> = &'a (dyn Fn(DownloadProgress) + Send + Sync);

/// 解析 `Content-Range: bytes START-END/TOTAL` 的 START。
pub fn content_range_start(v: &str) -> Option<u64> {
    let rest = v.trim().strip_prefix("bytes")?.trim();
    rest.split(['-', '/']).next()?.trim().parse().ok()
}

fn dl_err(e: impl std::fmt::Display) -> ModelError {
    ModelError::Download(e.to_string())
}

pub fn build_client(cfg: &DownloadConfig) -> Result<reqwest::Client, ModelError> {
    reqwest::Client::builder()
        .connect_timeout(cfg.connect_timeout)
        .build()
        .map_err(dl_err)
}

/// 下载到 `partial`（已有部分则续传）。完成后由调用方校验 sha256。
/// 服务器回 416 时清除 partial 并从头重试一次。
pub async fn download_to(
    client: &reqwest::Client,
    url: &str,
    partial: &Path,
    expected_size: Option<u64>,
    cfg: &DownloadConfig,
    cancel: &CancellationToken,
    on_progress: ProgressFn<'_>,
) -> Result<DownloadOutcome, ModelError> {
    for _ in 0..2 {
        if let Some(o) = download_once(
            client,
            url,
            partial,
            expected_size,
            cfg,
            cancel,
            on_progress,
        )
        .await?
        {
            return Ok(o);
        }
    }
    Err(dl_err("服务器反复拒绝续传范围(416)"))
}

/// `Ok(None)` 表示遇到 416，partial 已清除，调用方应重试。
async fn download_once(
    client: &reqwest::Client,
    url: &str,
    partial: &Path,
    expected_size: Option<u64>,
    cfg: &DownloadConfig,
    cancel: &CancellationToken,
    on_progress: ProgressFn<'_>,
) -> Result<Option<DownloadOutcome>, ModelError> {
    if let Some(dir) = partial.parent() {
        tokio::fs::create_dir_all(dir).await?;
    }
    let mut existing = tokio::fs::metadata(partial)
        .await
        .map(|m| m.len())
        .unwrap_or(0);
    if let Some(exp) = expected_size {
        if existing > exp {
            let _ = tokio::fs::remove_file(partial).await;
            existing = 0;
        } else if existing == exp && exp > 0 {
            return Ok(Some(DownloadOutcome::Completed));
        }
    }

    let mut req = client.get(url);
    if existing > 0 {
        req = req.header(reqwest::header::RANGE, format!("bytes={existing}-"));
    }
    let resp = tokio::select! {
        r = req.send() => r.map_err(dl_err)?,
        _ = cancel.cancelled() => return Ok(Some(DownloadOutcome::Cancelled)),
    };
    let status = resp.status();
    let mut append = false;
    if status.as_u16() == 416 {
        let _ = tokio::fs::remove_file(partial).await;
        return Ok(None);
    } else if status.as_u16() == 206 {
        let start = resp
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(content_range_start);
        if start != Some(existing) {
            let _ = tokio::fs::remove_file(partial).await;
            return Err(dl_err("Content-Range 起点与本地偏移不符"));
        }
        append = true;
    } else if status.is_success() {
        existing = 0; // 对 Range 回 200：从头重下
    } else {
        return Err(dl_err(format!("HTTP {status}")));
    }

    let body_len = resp.content_length();
    if let (Some(exp), Some(bl)) = (expected_size, body_len) {
        if existing + bl != exp {
            return Err(dl_err(format!(
                "内容长度 {} 与清单 {exp} 不符",
                existing + bl
            )));
        }
    }
    let total = expected_size.or_else(|| body_len.map(|b| b + existing));

    let mut file = if append {
        tokio::fs::OpenOptions::new()
            .append(true)
            .open(partial)
            .await?
    } else {
        tokio::fs::File::create(partial).await?
    };
    let mut downloaded = existing;
    let started = Instant::now();
    let mut session_bytes = 0u64;
    let mut stream = resp.bytes_stream();
    loop {
        let next = tokio::select! {
            n = tokio::time::timeout(cfg.stall_timeout, stream.next()) => n,
            _ = cancel.cancelled() => {
                file.flush().await?;
                return Ok(Some(DownloadOutcome::Cancelled));
            }
        };
        let chunk = match next {
            Err(_) => {
                file.flush().await?;
                return Err(dl_err("下载停滞超时"));
            }
            Ok(None) => break,
            Ok(Some(Err(e))) => {
                file.flush().await?;
                return Err(dl_err(e));
            }
            Ok(Some(Ok(c))) => c,
        };
        let mut chunk = &chunk[..];
        if let Some(exp) = expected_size {
            let room = exp.saturating_sub(downloaded) as usize;
            if chunk.len() > room {
                chunk = &chunk[..room];
            }
        }
        if chunk.is_empty() {
            continue;
        }
        file.write_all(chunk).await?;
        downloaded += chunk.len() as u64;
        session_bytes += chunk.len() as u64;
        let el = started.elapsed().as_secs_f64().max(0.001);
        on_progress(DownloadProgress {
            downloaded,
            total,
            bytes_per_sec: session_bytes as f64 / el,
        });
    }
    file.flush().await?;
    drop(file);
    if let Some(t) = total {
        if downloaded != t {
            return Err(dl_err(format!("下载不完整: {downloaded}/{t}")));
        }
    }
    Ok(Some(DownloadOutcome::Completed))
}

/// 下载到 `dest`，边写边算 sha256；`Content-Length`、最终字节数与 sha256 任一不符即删除 `dest` 并报错。
/// 任何错误（网络、I/O、校验）都不留残片：调用方拿到 `Err` 时 `dest` 已不存在。
pub async fn download_verified(
    client: &reqwest::Client,
    url: &str,
    dest: &Path,
    expected_size: u64,
    expected_sha256: &str,
    cfg: &DownloadConfig,
) -> Result<(), ModelError> {
    let res = download_verified_inner(client, url, dest, expected_size, expected_sha256, cfg).await;
    if res.is_err() {
        // 校验/网络/写盘任一失败都不留残片（调用方可以直接重试）。
        let _ = tokio::fs::remove_file(dest).await;
    }
    res
}

async fn download_verified_inner(
    client: &reqwest::Client,
    url: &str,
    dest: &Path,
    expected_size: u64,
    expected_sha256: &str,
    cfg: &DownloadConfig,
) -> Result<(), ModelError> {
    if let Some(dir) = dest.parent() {
        tokio::fs::create_dir_all(dir).await?;
    }
    // 服务器接了连接却不回响应头时，`send()` 本身没有超时：首包也按 stall 计时。
    let resp = tokio::time::timeout(cfg.stall_timeout, client.get(url).send())
        .await
        .map_err(|_| dl_err("等待响应超时"))?
        .map_err(dl_err)?;
    if !resp.status().is_success() {
        return Err(dl_err(format!("HTTP {}", resp.status())));
    }
    // `Content-Length` 与清单不一致：在写盘前中止。
    if let Some(len) = resp.content_length() {
        if len != expected_size {
            return Err(ModelError::SizeMismatch {
                expected: expected_size,
                actual: len,
            });
        }
    }
    let mut file = tokio::fs::File::create(dest).await?;
    let mut hasher = Sha256::new();
    let mut downloaded = 0u64;
    let mut stream = resp.bytes_stream();
    loop {
        let next = tokio::time::timeout(cfg.stall_timeout, stream.next()).await;
        let chunk = match next {
            Err(_) => return Err(dl_err("下载停滞超时")),
            Ok(None) => break,
            Ok(Some(Err(e))) => return Err(dl_err(e)),
            Ok(Some(Ok(c))) => c,
        };
        downloaded = downloaded.saturating_add(chunk.len() as u64);
        if downloaded > expected_size {
            return Err(ModelError::SizeMismatch {
                expected: expected_size,
                actual: downloaded,
            });
        }
        hasher.update(&chunk);
        file.write_all(&chunk).await?;
    }
    file.flush().await?;
    drop(file);
    if downloaded != expected_size {
        // 流提前结束是网络问题，不是「文件不对」：仍按下载失败报，提示用户重试。
        return Err(dl_err(format!("下载不完整：{downloaded}/{expected_size}")));
    }
    let actual = format!("{:x}", hasher.finalize());
    if !actual.eq_ignore_ascii_case(expected_sha256) {
        return Err(ModelError::HashMismatch {
            model_id: "driver".to_string(),
            expected: expected_sha256.to_string(),
            actual,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::test_server::{Route, TestServer};
    use std::sync::atomic::{AtomicU64, Ordering};

    fn body(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i % 251) as u8).collect()
    }

    async fn run(
        url: &str,
        p: &Path,
        size: Option<u64>,
        cancel: &CancellationToken,
    ) -> Result<DownloadOutcome, ModelError> {
        let cfg = DownloadConfig {
            stall_timeout: Duration::from_secs(2),
            ..Default::default()
        };
        let c = build_client(&cfg).unwrap();
        download_to(&c, url, p, size, &cfg, cancel, &|_| {}).await
    }

    #[test]
    fn parses_content_range() {
        assert_eq!(content_range_start("bytes 100-999/1000"), Some(100));
        assert_eq!(content_range_start("bytes */1000"), None);
        assert_eq!(content_range_start("junk"), None);
    }

    #[tokio::test]
    async fn full_download_and_progress() {
        let b = body(100_000);
        let s = TestServer::start(vec![("/f", Route::Body(b.clone()))]).await;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("f.part");
        let last = AtomicU64::new(0);
        let cfg = DownloadConfig::default();
        let c = build_client(&cfg).unwrap();
        let out = download_to(
            &c,
            &s.url("/f"),
            &p,
            Some(b.len() as u64),
            &cfg,
            &CancellationToken::new(),
            &|pr| {
                last.store(pr.downloaded, Ordering::SeqCst);
            },
        )
        .await
        .unwrap();
        assert_eq!(out, DownloadOutcome::Completed);
        assert_eq!(std::fs::read(&p).unwrap(), b);
        assert_eq!(last.load(Ordering::SeqCst), 100_000);
    }

    #[tokio::test]
    async fn resumes_from_partial() {
        let b = body(50_000);
        let s = TestServer::start(vec![("/f", Route::Body(b.clone()))]).await;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("f.part");
        std::fs::write(&p, &b[..20_000]).unwrap();
        run(&s.url("/f"), &p, Some(50_000), &CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b);
        assert!(s.range_requests() >= 1);
    }

    #[tokio::test]
    async fn server_ignoring_range_restarts_from_zero() {
        let b = body(30_000);
        let s = TestServer::start(vec![("/f", Route::IgnoreRange(b.clone()))]).await;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("f.part");
        std::fs::write(&p, &b[..10_000]).unwrap();
        run(&s.url("/f"), &p, Some(30_000), &CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b);
    }

    #[tokio::test]
    async fn oversize_partial_is_discarded() {
        let b = body(1000);
        let s = TestServer::start(vec![("/f", Route::Body(b.clone()))]).await;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("f.part");
        std::fs::write(&p, body(5000)).unwrap();
        run(&s.url("/f"), &p, Some(1000), &CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b);
    }

    #[tokio::test]
    async fn http_error_and_size_mismatch() {
        let s = TestServer::start(vec![("/f", Route::Body(body(100)))]).await;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("f.part");
        assert!(run(&s.url("/missing"), &p, None, &CancellationToken::new())
            .await
            .is_err());
        // 清单声明 200 但服务器只有 100
        assert!(run(&s.url("/f"), &p, Some(200), &CancellationToken::new())
            .await
            .is_err());
    }

    #[tokio::test]
    async fn truncated_body_is_error_but_partial_kept() {
        let s = TestServer::start(vec![("/f", Route::Truncate(body(10_000), 4000))]).await;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("f.part");
        assert!(
            run(&s.url("/f"), &p, Some(10_000), &CancellationToken::new())
                .await
                .is_err()
        );
        assert_eq!(std::fs::metadata(&p).unwrap().len(), 4000);
    }

    #[tokio::test]
    async fn cancel_returns_cancelled() {
        let s = TestServer::start(vec![("/f", Route::Body(body(1000)))]).await;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("f.part");
        let t = CancellationToken::new();
        t.cancel();
        let out = run(&s.url("/f"), &p, Some(1000), &t).await.unwrap();
        assert_eq!(out, DownloadOutcome::Cancelled);
    }

    #[tokio::test]
    async fn range_416_clears_partial_and_retries_from_scratch() {
        let b = body(10_000);
        let s = TestServer::start(vec![("/f", Route::Reject416(b.clone()))]).await;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("f.part");
        std::fs::write(&p, &b[..3000]).unwrap();
        let out = run(&s.url("/f"), &p, Some(10_000), &CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(out, DownloadOutcome::Completed);
        assert_eq!(std::fs::read(&p).unwrap(), b);
        assert_eq!(s.hits(), 2);
    }

    #[tokio::test]
    async fn content_range_start_mismatch_is_error_and_clears_partial() {
        let b = body(10_000);
        let s = TestServer::start(vec![("/f", Route::BadContentRange(b.clone()))]).await;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("f.part");
        std::fs::write(&p, &b[..3000]).unwrap();
        let e = run(&s.url("/f"), &p, Some(10_000), &CancellationToken::new())
            .await
            .unwrap_err();
        assert!(e.to_string().contains("Content-Range"), "{e}");
        assert!(!p.exists());
    }

    #[tokio::test]
    async fn stall_times_out_and_keeps_partial() {
        let s = TestServer::start(vec![("/f", Route::Stall(body(10_000), 2000))]).await;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("f.part");
        let cfg = DownloadConfig {
            stall_timeout: Duration::from_millis(300),
            ..Default::default()
        };
        let c = build_client(&cfg).unwrap();
        let e = download_to(
            &c,
            &s.url("/f"),
            &p,
            Some(10_000),
            &cfg,
            &CancellationToken::new(),
            &|_| {},
        )
        .await
        .unwrap_err();
        assert!(e.to_string().contains("停滞"), "{e}");
        assert_eq!(std::fs::metadata(&p).unwrap().len(), 2000);
    }

    #[tokio::test]
    async fn cancel_mid_download_keeps_partial() {
        let s = TestServer::start(vec![("/f", Route::Stall(body(10_000), 2000))]).await;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("f.part");
        let t = CancellationToken::new();
        let t2 = t.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            t2.cancel();
        });
        let out = run(&s.url("/f"), &p, Some(10_000), &t).await.unwrap();
        assert_eq!(out, DownloadOutcome::Cancelled);
        assert_eq!(std::fs::metadata(&p).unwrap().len(), 2000);
    }

    // ── 驱动安装包式「校验后落盘」下载：成功才留文件，任何失败都不留残片 ──

    fn short_cfg() -> DownloadConfig {
        DownloadConfig {
            connect_timeout: Duration::from_millis(200),
            stall_timeout: Duration::from_secs(2),
        }
    }

    #[tokio::test]
    async fn verified_download_writes_matching_file() {
        let b = body(4096);
        let s = TestServer::start(vec![("/driver.pkg", Route::Body(b.clone()))]).await;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("driver.pkg");
        let cfg = short_cfg();
        let c = build_client(&cfg).unwrap();
        download_verified(
            &c,
            &s.url("/driver.pkg"),
            &p,
            b.len() as u64,
            &crate::common::sha(&b),
            &cfg,
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b);
    }

    #[tokio::test]
    async fn verified_download_content_length_mismatch_removes_file() {
        let b = body(1000);
        let s = TestServer::start(vec![("/driver.pkg", Route::Body(b.clone()))]).await;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("driver.pkg");
        let cfg = short_cfg();
        let c = build_client(&cfg).unwrap();
        // 清单声明 1001 字节，服务器 Content-Length 是 1000：还没写盘就中止。
        let e = download_verified(
            &c,
            &s.url("/driver.pkg"),
            &p,
            b.len() as u64 + 1,
            &crate::common::sha(&b),
            &cfg,
        )
        .await
        .unwrap_err();
        assert!(
            matches!(e, ModelError::SizeMismatch { .. }),
            "长度不符要归到校验，不是下载失败: {e}"
        );
        assert!(!p.exists(), "长度不符必须删除临时文件");
    }

    #[tokio::test]
    async fn verified_download_hash_mismatch_removes_file() {
        let b = body(2000);
        let s = TestServer::start(vec![("/driver.pkg", Route::Body(b.clone()))]).await;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("driver.pkg");
        let cfg = short_cfg();
        let c = build_client(&cfg).unwrap();
        let e = download_verified(
            &c,
            &s.url("/driver.pkg"),
            &p,
            b.len() as u64,
            &"00".repeat(32),
            &cfg,
        )
        .await
        .unwrap_err();
        assert_eq!(e.code(), "E_MODEL_HASH");
        assert!(!p.exists(), "sha256 不符必须删除临时文件");
    }

    /// 服务器接了连接却不回响应头：首包也要受 stall 计时约束，不能一直等下去。
    #[tokio::test]
    async fn verified_download_gives_up_when_headers_never_come() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let hold = tokio::spawn(async move {
            let mut socks = Vec::new();
            for _ in 0..4 {
                if let Ok((s, _)) = l.accept().await {
                    socks.push(s);
                }
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
            drop(socks);
        });
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("x.pkg");
        let cfg = DownloadConfig {
            connect_timeout: Duration::from_millis(200),
            stall_timeout: Duration::from_millis(100),
        };
        let c = build_client(&cfg).unwrap();
        let e = tokio::time::timeout(
            Duration::from_secs(2),
            download_verified(
                &c,
                &format!("http://{addr}/x.pkg"),
                &p,
                10,
                &"00".repeat(32),
                &cfg,
            ),
        )
        .await
        .expect("首包超时要自己返回，不能靠外面掐")
        .unwrap_err();
        assert!(matches!(e, ModelError::Download(_)), "{e}");
        assert!(!p.exists());
        hold.abort();
    }

    #[tokio::test]
    async fn verified_download_offline_removes_file() {
        // 先占一个端口再释放：连过去会被拒绝（离线）。
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("driver.pkg");
        let cfg = short_cfg();
        let c = build_client(&cfg).unwrap();
        let e = download_verified(
            &c,
            &format!("http://127.0.0.1:{port}/driver.pkg"),
            &p,
            10,
            &"00".repeat(32),
            &cfg,
        )
        .await
        .unwrap_err();
        assert!(e.to_string().contains("下载失败"), "{e}");
        assert!(!p.exists(), "下载失败也要删除临时文件");
    }
}
