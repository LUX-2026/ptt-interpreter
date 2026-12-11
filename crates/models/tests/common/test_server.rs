//! 测试用最小 HTTP 服务器（支持 Range）。

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Clone)]
pub enum Route {
    Body(Vec<u8>),
    /// 忽略 Range，总是 200 全量。
    IgnoreRange(Vec<u8>),
    /// 声明完整长度，但只发送前 n 字节就断开。
    Truncate(Vec<u8>, usize),
    /// 发送前 n 字节后保持连接不再发送（模拟停滞）。
    Stall(Vec<u8>, usize),
    /// 带 Range 请求回 416；无 Range 回 200 全量。
    Reject416(Vec<u8>),
    /// 带 Range 请求回 206，但 Content-Range 起点恒为 0（与请求不符）。
    BadContentRange(Vec<u8>),
}

pub struct TestServer {
    addr: std::net::SocketAddr,
    ranges: Arc<AtomicUsize>,
    hits: Arc<AtomicUsize>,
}

impl TestServer {
    pub async fn start(routes: Vec<(&str, Route)>) -> Self {
        let map: Arc<HashMap<String, Route>> = Arc::new(
            routes
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
        );
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let ranges = Arc::new(AtomicUsize::new(0));
        let hits = Arc::new(AtomicUsize::new(0));
        let (r2, h2) = (ranges.clone(), hits.clone());
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = l.accept().await else {
                    break;
                };
                let (map, r2, h2) = (map.clone(), r2.clone(), h2.clone());
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 2048];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match sock.read(&mut tmp).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&tmp[..n]),
                        }
                    }
                    h2.fetch_add(1, Ordering::SeqCst);
                    let head = String::from_utf8_lossy(&buf).to_string();
                    let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let range = head.lines().find_map(|l| {
                        let l = l.to_ascii_lowercase();
                        l.strip_prefix("range: bytes=")
                            .and_then(|v| v.trim_end_matches('-').parse::<usize>().ok())
                    });
                    let Some(route) = map.get(&path) else {
                        // 允许丢弃：测试装配返回值不参与断言
                        let _ = sock
                            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                        return;
                    };
                    if let (Route::Reject416(_), Some(_)) = (route, range) {
                        // 允许丢弃：测试装配返回值不参与断言
                        let _ = sock
                            .write_all(b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                        return;
                    }
                    let mut stall = false;
                    let mut bad_cr = false;
                    let (data, honor, cut) = match route {
                        Route::Body(b) | Route::Reject416(b) => (b, true, None),
                        Route::IgnoreRange(b) => (b, false, None),
                        Route::Truncate(b, n) => (b, true, Some(*n)),
                        Route::Stall(b, n) => {
                            stall = true;
                            (b, true, Some(*n))
                        }
                        Route::BadContentRange(b) => {
                            bad_cr = true;
                            (b, true, None)
                        }
                    };
                    let (status, start) = match range {
                        Some(s) if honor => {
                            r2.fetch_add(1, Ordering::SeqCst);
                            ("206 Partial Content", s.min(data.len()))
                        }
                        _ => ("200 OK", 0),
                    };
                    let part = &data[start..];
                    let mut h = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n",
                        part.len()
                    );
                    if status.starts_with("206") {
                        h.push_str(&format!(
                            "Content-Range: bytes {}-{}/{}\r\n",
                            if bad_cr { 0 } else { start },
                            data.len() - 1,
                            data.len()
                        ));
                    }
                    h.push_str("\r\n");
                    // 允许丢弃：测试内假 socket 读写，连接状态由后续断言检查
                    let _ = sock.write_all(h.as_bytes()).await;
                    let send = cut.map(|c| c.min(part.len())).unwrap_or(part.len());
                    // 允许丢弃：测试内假 socket 读写，连接状态由后续断言检查
                    let _ = sock.write_all(&part[..send]).await;
                    if stall {
                        // 允许丢弃：测试内假 socket 读写，连接状态由后续断言检查
                        let _ = sock.flush().await;
                        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                        return;
                    }
                    // 允许丢弃：等待后台任务/线程结束，结果不参与断言
                    let _ = sock.shutdown().await;
                });
            }
        });
        Self { addr, ranges, hits }
    }

    /// `127.0.0.1:端口`（与 URL 里的主机段一致）。
    pub fn host(&self) -> String {
        self.addr.to_string()
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://{}{}", self.addr, path)
    }

    pub fn range_requests(&self) -> usize {
        self.ranges.load(Ordering::SeqCst)
    }

    pub fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }
}
