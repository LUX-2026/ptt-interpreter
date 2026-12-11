//! 同网络看字幕（局域网字幕页，ADR-0022；票 07 骨架 / 票 08 令牌与事件桥）。
//!
//! 范围：只在本机局域网 IPv4 上监听，随「开关 / 运行」启停，关闭即释放端口并断开页面；访问链接携带
//! 每次启动新生成的 ≥256 bit 随机令牌，缺令牌/错令牌/服务已关一律与未知路径同形的 404。
//! 页面事件流（SSE）只转发电脑字幕正在使用的同一份 `subtitle_final` / `subtitle_patch` 数据
//! （红线 12：第二个渲染端，不是第二条链路）；慢客户端与连接数上限不阻塞主链路。
//! 日志只记固定标签与原因码，不记令牌、访问链接、请求内容、识别/翻译文本或密钥。

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

/// 开启失败的固定原因（`spec/ipc/20-lan-captions.md`；与 `error.reason` 一一对应）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LanCaptionsFailure {
    PortInUse,
    NoLanAddress,
    BindDenied,
    BindFailed,
    /// 访问令牌生成失败（操作系统随机源不可用；重试即可）。
    TokenFailed,
}

impl LanCaptionsFailure {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PortInUse => "port_in_use",
            Self::NoLanAddress => "no_lan_address",
            Self::BindDenied => "bind_denied",
            Self::BindFailed => "bind_failed",
            Self::TokenFailed => "token_failed",
        }
    }
}

/// 三态：未开启 / 已开启 + 访问链接 / 启动失败 + 原因。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum LanCaptionsState {
    #[default]
    Off,
    On {
        /// 完整访问链接：`http://<ip>:<port>/?t=<令牌>`（spec/ipc/20）。
        address: String,
    },
    Failed {
        reason: LanCaptionsFailure,
    },
}

/// 令牌字节数：32 字节 = 256 bit（契约要求 ≥128 bit）。
const TOKEN_BYTES: usize = 32;
/// 事件流并发连接上限（超出返回 503；一次性页面/健康请求不计）。
const MAX_VIEWERS: usize = 8;
/// 每个页面连接的发送队列上限；满了说明客户端太慢，直接断开，绝不阻塞字幕链路。
const VIEWER_QUEUE: usize = 32;
/// SSE 心跳间隔。
const SSE_KEEPALIVE: Duration = Duration::from_secs(15);

/// 页面连接注册表：只做非阻塞入队；`stop` 时清空 == 断开所有页面。
struct Subscribers {
    next_id: AtomicU64,
    conns: Mutex<Vec<(u64, SyncSender<Arc<str>>)>>,
}

impl Subscribers {
    fn new() -> Self {
        Self {
            next_id: AtomicU64::new(0),
            conns: Mutex::new(Vec::new()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Vec<(u64, SyncSender<Arc<str>>)>> {
        self.conns.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 新连接；超过并发上限返回 `None`（调用方回 503）。
    fn subscribe(&self) -> Option<(u64, Receiver<Arc<str>>)> {
        let mut conns = self.lock();
        if conns.len() >= MAX_VIEWERS {
            return None;
        }
        let (tx, rx) = sync_channel(VIEWER_QUEUE);
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        conns.push((id, tx));
        Some((id, rx))
    }

    fn unsubscribe(&self, id: u64) {
        self.lock().retain(|(i, _)| *i != id);
    }

    /// 广播一帧：`try_send` 非阻塞；队列满/已断开 = 丢弃该客户端。
    fn broadcast(&self, frame: &Arc<str>) {
        self.lock()
            .retain(|(_, tx)| match tx.try_send(Arc::clone(frame)) {
                Ok(()) => true,
                Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => false,
            });
    }

    /// 关闭服务：丢弃全部发送端，各连接线程随即退出。
    fn close_all(&self) {
        self.lock().clear();
    }
}

/// 一次运行的 HTTP 状态（令牌在运行期内不变；轮换 = 重启换新实例）。
struct HttpState {
    token: String,
    subs: Arc<Subscribers>,
    stop: Arc<AtomicBool>,
}

struct Running {
    /// 用户配置里要求的端口（0 = 自动）。用于判断“端口配置变了要重绑”。
    requested_port: u16,
    address: String,
    stop: Arc<AtomicBool>,
    subs: Arc<Subscribers>,
    join: Option<JoinHandle<()>>,
}

struct Inner {
    state: LanCaptionsState,
    running: Option<Running>,
    /// 已向页面事件流推送的 final/patch 条数（**不保留文本**；装配测试与诊断用）。
    published_final: u64,
    published_patch: u64,
}

/// 本地服务：可注入局域网地址解析器（单测用），默认真实网卡探测。
pub struct LanCaptionsService {
    inner: Mutex<Inner>,
    resolver: Box<dyn Fn() -> Option<Ipv4Addr> + Send + Sync>,
}

impl Default for LanCaptionsService {
    fn default() -> Self {
        Self::new()
    }
}

impl LanCaptionsService {
    pub fn new() -> Self {
        Self::with_resolver(Box::new(detect_lan_ipv4))
    }

    pub fn with_resolver(resolver: Box<dyn Fn() -> Option<Ipv4Addr> + Send + Sync>) -> Self {
        Self {
            inner: Mutex::new(Inner {
                state: LanCaptionsState::Off,
                running: None,
                published_final: 0,
                published_patch: 0,
            }),
            resolver,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn status(&self) -> LanCaptionsState {
        self.lock().state.clone()
    }

    /// 按配置应用：`enabled=false` 停服务；`true` 启动或按新端口重绑。
    /// 返回应用后的状态（调用方与旧状态比较，决定是否发事件）。
    pub fn apply(&self, enabled: bool, port: u16) -> LanCaptionsState {
        let mut inner = self.lock();
        let next = if enabled {
            start_locked(&self.resolver, &mut inner, port)
        } else {
            stop_locked(&mut inner);
            LanCaptionsState::Off
        };
        inner.state = next.clone();
        next
    }

    /// 应用退出：停监听、释放端口、断开页面（幂等）。
    pub fn stop(&self) {
        let mut inner = self.lock();
        stop_locked(&mut inner);
        inner.state = LanCaptionsState::Off;
    }

    /// 向页面事件流推送一帧：`event` 为事件名，`data` 序列化为与 IPC 事件 `data` 同形的 JSON。
    /// 服务未开启、序列化失败都静默丢弃；只做非阻塞入队，慢客户端直接断开。
    /// **不得在日志里输出 `data` 或序列化失败细节（可能含字幕文本）。**
    pub fn publish(&self, event: &str, data: &impl serde::Serialize) {
        let subs = {
            let mut inner = self.lock();
            let Some(running) = inner.running.as_ref() else {
                return;
            };
            let subs = Arc::clone(&running.subs);
            match event {
                "subtitle_final" => inner.published_final = inner.published_final.saturating_add(1),
                "subtitle_patch" => inner.published_patch = inner.published_patch.saturating_add(1),
                _ => {}
            }
            subs
        };
        let Ok(json) = serde_json::to_string(data) else {
            return;
        };
        let frame: Arc<str> = Arc::from(format!("event: {event}\ndata: {json}\n\n"));
        subs.broadcast(&frame);
    }

    /// 已推送到页面事件流的 `(subtitle_final, subtitle_patch)` 条数（装配断言/诊断用；不保留文本）。
    pub fn published_counts(&self) -> (u64, u64) {
        let inner = self.lock();
        (inner.published_final, inner.published_patch)
    }
}

fn start_locked(
    resolver: &(dyn Fn() -> Option<Ipv4Addr> + Send + Sync),
    inner: &mut Inner,
    port: u16,
) -> LanCaptionsState {
    if let Some(r) = &inner.running {
        if r.requested_port == port {
            return LanCaptionsState::On {
                address: r.address.clone(),
            };
        }
    }
    // 改端口/重开：先停旧服务；旧令牌随之作废（spec/ipc/20「轮换」）。
    stop_locked(inner);
    let Some(ip) = resolver() else {
        tracing::warn!(target: "ptt::app", reason = "no_lan_address", "lan captions: start failed");
        return LanCaptionsState::Failed {
            reason: LanCaptionsFailure::NoLanAddress,
        };
    };
    let token = match generate_token() {
        Ok(t) => t,
        Err(reason) => {
            tracing::warn!(target: "ptt::app", reason = reason.as_str(), "lan captions: start failed");
            return LanCaptionsState::Failed { reason };
        }
    };
    let listener = match TcpListener::bind(SocketAddr::new(IpAddr::V4(ip), port)) {
        Ok(l) => l,
        Err(e) => {
            let reason = match e.kind() {
                std::io::ErrorKind::AddrInUse => LanCaptionsFailure::PortInUse,
                std::io::ErrorKind::PermissionDenied => LanCaptionsFailure::BindDenied,
                _ => LanCaptionsFailure::BindFailed,
            };
            tracing::warn!(target: "ptt::app", reason = reason.as_str(), "lan captions: start failed");
            return LanCaptionsState::Failed { reason };
        }
    };
    let actual = match listener.local_addr() {
        Ok(a) => a,
        Err(_) => {
            tracing::warn!(target: "ptt::app", reason = "bind_failed", "lan captions: start failed");
            return LanCaptionsState::Failed {
                reason: LanCaptionsFailure::BindFailed,
            };
        }
    };
    let stop = Arc::new(AtomicBool::new(false));
    let subs = Arc::new(Subscribers::new());
    let http = Arc::new(HttpState {
        token: token.clone(),
        subs: Arc::clone(&subs),
        stop: Arc::clone(&stop),
    });
    let join = match std::thread::Builder::new()
        .name("ptt-lan-captions".into())
        .spawn(move || serve(listener, http))
    {
        Ok(j) => j,
        Err(_) => {
            tracing::warn!(target: "ptt::app", reason = "bind_failed", "lan captions: start failed");
            return LanCaptionsState::Failed {
                reason: LanCaptionsFailure::BindFailed,
            };
        }
    };
    tracing::info!(target: "ptt::app", "lan captions: start");
    let address = format!("http://{ip}:{}/?t={token}", actual.port());
    inner.running = Some(Running {
        requested_port: port,
        address: address.clone(),
        stop,
        subs,
        join: Some(join),
    });
    LanCaptionsState::On { address }
}

fn stop_locked(inner: &mut Inner) {
    let Some(mut running) = inner.running.take() else {
        return;
    };
    running.stop.store(true, Ordering::SeqCst);
    // 先断开页面连接（丢发送端），再等 accept 线程退出；旧令牌随本实例一起作废。
    running.subs.close_all();
    if let Some(join) = running.join.take() {
        let _ = join.join();
    }
    tracing::info!(target: "ptt::app", "lan captions: stop");
}

/// 生成访问令牌：操作系统随机源 32 字节 → 64 位小写十六进制（256 bit）。失败不 panic、不降级成弱随机。
fn generate_token() -> Result<String, LanCaptionsFailure> {
    let mut bytes = [0u8; TOKEN_BYTES];
    getrandom::getrandom(&mut bytes).map_err(|_| LanCaptionsFailure::TokenFailed)?;
    Ok(hex_lower(&bytes))
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(HEX[usize::from(b >> 4)] as char);
        s.push(HEX[usize::from(b & 0x0f)] as char);
    }
    s
}

fn serve(listener: TcpListener, http: Arc<HttpState>) {
    if listener.set_nonblocking(true).is_err() {
        return;
    }
    while !http.stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _peer)) => {
                // 连接处理独立成短命/长连接线程：accept 循环不被慢客户端卡住，停止时能立刻释放监听端口。
                let h = Arc::clone(&http);
                let _ = std::thread::Builder::new()
                    .name("ptt-lan-captions-conn".into())
                    .spawn(move || handle_conn(stream, &h));
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

/// 请求行 →（路径，查询串）。不解析请求体、不回显请求内容。
fn split_target(target: &str) -> (&str, &str) {
    match target.split_once('?') {
        Some((p, q)) => (p, q),
        None => (target, ""),
    }
}

/// 从查询串取令牌参数 `t`；没有则 `None`。令牌是十六进制，无需百分号解码。
fn query_token(query: &str) -> Option<&str> {
    query.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == "t" && !v.is_empty()).then_some(v)
    })
}

/// 常量时间比较（不因前缀匹配长度/位置提前返回）。
fn token_matches(provided: &str, expected: &str) -> bool {
    let (a, b) = (provided.as_bytes(), expected.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}

/// 与未知路径完全同形的 404：所有拒绝路径共用这一处，避免状态码/正文/头出现可枚举差异。
fn respond_not_found(stream: &mut TcpStream) {
    respond(
        stream,
        404,
        "Not Found",
        "text/plain; charset=utf-8",
        "not found",
    );
}

/// 只认 `GET /`（或 `/index.html`）、`GET /health`、`GET /events`；**所有路由都先校验令牌**，
/// 缺失/错误令牌与此后的一切未知路径返回完全相同的 404（不泄露可枚举细节）。非 GET 405。
fn handle_conn(mut stream: TcpStream, http: &HttpState) {
    // macOS 上 accept 可能继承监听端的 nonblocking；连接处理必须是阻塞 + 超时，否则读/写会立刻 WouldBlock。
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let req = read_request(&mut stream).unwrap_or_default();
    // 关闭瞬间已接受但尚未完成的连接同样失效：不再返回页面/健康内容（spec/ipc/20「退出/关闭」）。
    if http.stop.load(Ordering::SeqCst) {
        respond_not_found(&mut stream);
        return;
    }
    let first = req.lines().next().unwrap_or_default();
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or_default();
    let target = parts.next().unwrap_or_default();
    let (path, query) = split_target(target);
    let token_ok = query_token(query).is_some_and(|t| token_matches(t, &http.token));
    if !token_ok {
        // 与未知路径同形：同样的状态码、同样的正文；不出现「令牌 / unauthorized」等字样。
        respond_not_found(&mut stream);
        return;
    }
    match (method, path) {
        ("GET", "/") | ("GET", "/index.html") => respond_page(&mut stream),
        ("GET", "/health") => respond(&mut stream, 200, "OK", "text/plain; charset=utf-8", "ok"),
        ("GET", "/events") => stream_events(stream, http),
        ("GET", _) => respond_not_found(&mut stream),
        ("", _) => respond(
            &mut stream,
            400,
            "Bad Request",
            "text/plain; charset=utf-8",
            "bad request",
        ),
        _ => respond(
            &mut stream,
            405,
            "Method Not Allowed",
            "text/plain; charset=utf-8",
            "method not allowed",
        ),
    }
}

fn respond(stream: &mut TcpStream, code: u16, reason: &str, ctype: &str, body: &str) {
    let head = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body.as_bytes());
    let _ = stream.flush();
}

/// 手机页面响应：在公共一次性响应头上加页面专用 CSP 与 Referrer-Policy（spec/ipc/20）。
fn respond_page(stream: &mut TcpStream) {
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: {PAGE_CSP}\r\nReferrer-Policy: no-referrer\r\n\r\n",
        PAGE.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(PAGE.as_bytes());
    let _ = stream.flush();
}

/// 页面字幕事件流（SSE）：只转发同一份字幕事件数据；心跳 15s；队列满/写失败即断开。
fn stream_events(mut stream: TcpStream, http: &HttpState) {
    let Some((id, rx)) = http.subs.subscribe() else {
        respond(
            &mut stream,
            503,
            "Service Unavailable",
            "text/plain; charset=utf-8",
            "busy",
        );
        return;
    };
    struct Unsub<'a>(&'a Subscribers, u64);
    impl Drop for Unsub<'_> {
        fn drop(&mut self) {
            self.0.unsubscribe(self.1);
        }
    }
    let _unsub = Unsub(&http.subs, id);
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nCache-Control: no-store\r\nConnection: keep-alive\r\nX-Content-Type-Options: nosniff\r\n\r\n";
    if stream
        .write_all(head.as_bytes())
        .and_then(|()| stream.flush())
        .is_err()
    {
        return;
    }
    loop {
        if http.stop.load(Ordering::SeqCst) {
            return;
        }
        match rx.recv_timeout(SSE_KEEPALIVE) {
            Ok(frame) => {
                if stream
                    .write_all(frame.as_bytes())
                    .and_then(|()| stream.flush())
                    .is_err()
                {
                    return;
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                if stream
                    .write_all(b": keepalive\n\n")
                    .and_then(|()| stream.flush())
                    .is_err()
                {
                    return;
                }
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// 读请求头直到空行；上限 8KB、读超时由调用方设 2s（spec/ipc/20）。
fn read_request(stream: &mut TcpStream) -> Option<String> {
    const LIMIT: usize = 8 * 1024;
    let mut buf = Vec::with_capacity(512);
    let mut chunk = [0u8; 1024];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() >= LIMIT {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    if buf.is_empty() {
        None
    } else {
        Some(String::from_utf8_lossy(&buf).into_owned())
    }
}

/// 随包手机页面（票 09）：编译期嵌入二进制，运行时不取任何外部资源。
const PAGE: &str = include_str!("../../assets/lan-captions/index.html");

/// 页面响应 CSP（spec/ipc/20-lan-captions.md「手机页面」逐字一致）。
const PAGE_CSP: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// 探测本机局域网 IPv4：排除回环/链路本地/公网与常见虚拟网卡，优先私有网段，`en0` 优先；结果确定。
pub fn detect_lan_ipv4() -> Option<Ipv4Addr> {
    let networks = sysinfo::Networks::new_with_refreshed_list();
    let candidates = networks.iter().map(|(name, data)| {
        let addrs: Vec<IpAddr> = data.ip_networks().iter().map(|n| n.addr).collect();
        (name.clone(), addrs)
    });
    pick_lan_ipv4(candidates)
}

/// 纯选择逻辑（可单测）：输入 `(网卡名, 地址列表)`，输出唯一确定的局域网 IPv4。
fn pick_lan_ipv4(candidates: impl IntoIterator<Item = (String, Vec<IpAddr>)>) -> Option<Ipv4Addr> {
    let mut found: Vec<(u8, String, Ipv4Addr)> = Vec::new();
    for (name, addrs) in candidates {
        let lname = name.to_ascii_lowercase();
        if is_virtual_interface(&lname) {
            continue;
        }
        let priority = if lname == "en0" {
            0
        } else if lname.starts_with("en") {
            1
        } else {
            2
        };
        for addr in addrs {
            if let IpAddr::V4(v4) = addr {
                if is_lan_v4(&v4) {
                    found.push((priority, lname.clone(), v4));
                }
            }
        }
    }
    found.sort_by_key(|(p, name, ip)| (*p, name.clone(), ip.octets()));
    found.first().map(|(_, _, ip)| *ip)
}

fn is_virtual_interface(lname: &str) -> bool {
    const VIRTUAL: &[&str] = &[
        "lo", "utun", "gif", "stf", "awdl", "llw", "p2p", "anpi", "vmnet", "vmenet", "docker",
        "veth", "tap", "tun", "ipsec", "bridge",
    ];
    // 前缀匹配：utun0/utun3、en 以外的 lo0/awdl0/llw0/bridge100 等都要排除。
    VIRTUAL.iter().any(|p| lname.starts_with(p))
}

fn is_lan_v4(v4: &Ipv4Addr) -> bool {
    if v4.is_loopback()
        || v4.is_link_local()
        || v4.is_unspecified()
        || v4.is_multicast()
        || v4.is_broadcast()
    {
        return false;
    }
    // 只接受私有网段与运营商级 NAT（100.64/10）；公网地址不绑（ADR-0022「仅局域网」）。
    v4.is_private() || is_shared_v4(v4)
}

fn is_shared_v4(v4: &Ipv4Addr) -> bool {
    let [a, b, ..] = v4.octets();
    a == 100 && (64..=127).contains(&b)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::ipc_events::{SubtitleFinalData, SubtitlePatchData};
    use std::time::Instant;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn loopback_svc() -> LanCaptionsService {
        LanCaptionsService::with_resolver(Box::new(|| Some(Ipv4Addr::new(127, 0, 0, 1))))
    }

    /// 从访问链接拆出 `(host:port, token)`。
    fn split_address(address: &str) -> (String, String) {
        let rest = address.trim_start_matches("http://");
        let (host, query) = rest.split_once("/?").expect("address 应带 /?t=");
        let token = query
            .strip_prefix("t=")
            .expect("address 应带令牌参数")
            .to_string();
        (host.to_string(), token)
    }

    fn http_get(addr: &str, path: &str) -> String {
        http_request(addr, &format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n"))
    }

    /// 发一条原始 HTTP 请求并读完整响应（`Connection: close`，一次性路由都能读完）。
    fn http_request(addr: &str, raw: &str) -> String {
        let mut stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        stream.write_all(raw.as_bytes()).unwrap();
        let mut out = String::new();
        stream.read_to_string(&mut out).unwrap();
        out
    }

    fn body_of(resp: &str) -> &str {
        resp.split("\r\n\r\n").nth(1).unwrap_or_default()
    }

    /// 打开 SSE 连接，返回（连接，已读到的响应头）。
    fn open_events(addr: &str, token: &str) -> (TcpStream, String) {
        let mut stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        stream
            .write_all(format!("GET /events?t={token} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes())
            .unwrap();
        let head = read_until(&mut stream, "\r\n\r\n");
        (stream, head)
    }

    fn read_until(stream: &mut TcpStream, needle: &str) -> String {
        let mut out = String::new();
        let mut buf = [0u8; 512];
        loop {
            if out.contains(needle) {
                return out;
            }
            match stream.read(&mut buf) {
                Ok(0) => return out,
                Ok(n) => out.push_str(&String::from_utf8_lossy(&buf[..n])),
                Err(_) => return out,
            }
        }
    }

    /// 读一帧 SSE（到空行为止）。按字节累积后再整体解码：分块 `from_utf8_lossy` 会把跨块
    /// 的多字节汉字替换成 U+FFFD，污染超长/中文帧的逐字节比较。
    fn read_frame(stream: &mut TcpStream) -> String {
        let mut out: Vec<u8> = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            if let Some(end) = out.windows(2).position(|w| w == b"\n\n") {
                return String::from_utf8_lossy(&out[..end]).into_owned();
            }
            match stream.read(&mut buf) {
                Ok(0) => return String::from_utf8_lossy(&out).into_owned(),
                Ok(n) => out.extend_from_slice(&buf[..n]),
                Err(_) => return String::from_utf8_lossy(&out).into_owned(),
            }
        }
    }

    fn final_data(utt_id: u64, raw: &str, translated: Option<&str>) -> SubtitleFinalData {
        SubtitleFinalData {
            utt_id,
            chain: crate::ipc::ChainTag::Listen,
            speaker: String::new(),
            speaker_uncertain: false,
            raw: raw.into(),
            translated: translated.map(str::to_string),
            same_lang: false,
            engine: None,
            ts: 1_700_000_000_000,
            ended_ago_ms: 120,
            interrupted: false,
            late: false,
            translation_pending: false,
            scheme: None,
            origin: None,
            stable_len: None,
            heard: None,
            person: None,
        }
    }

    fn patch_data(utt_id: u64, text: &str) -> SubtitlePatchData {
        SubtitlePatchData {
            utt_id,
            field: "translated".into(),
            text: text.into(),
            status: "done".into(),
            speaker_uncertain: None,
            origin: None,
        }
    }

    #[test]
    fn picks_private_en0_and_skips_loopback_link_local_public_and_virtual() {
        let candidates = vec![
            ("lo0".into(), vec![ip("127.0.0.1")]),
            ("utun3".into(), vec![ip("10.8.0.2")]),
            ("en1".into(), vec![ip("169.254.10.1"), ip("8.8.8.8")]),
            ("en0".into(), vec![ip("192.168.1.7")]),
        ];
        assert_eq!(
            pick_lan_ipv4(candidates),
            Some(Ipv4Addr::new(192, 168, 1, 7))
        );
    }

    #[test]
    fn prefers_en0_over_other_private_lan_interfaces() {
        let candidates = vec![
            ("en5".into(), vec![ip("10.0.0.5")]),
            ("en0".into(), vec![ip("10.0.0.9")]),
        ];
        assert_eq!(pick_lan_ipv4(candidates), Some(Ipv4Addr::new(10, 0, 0, 9)));
    }

    #[test]
    fn vpn_utun_private_ip_is_not_mistaken_for_lan() {
        assert_eq!(
            pick_lan_ipv4(vec![("utun3".into(), vec![ip("10.8.0.2")])]),
            None
        );
    }

    #[test]
    fn accepts_shared_cgnat_but_not_public() {
        assert_eq!(
            pick_lan_ipv4(vec![("en0".into(), vec![ip("100.64.1.2")])]),
            Some(Ipv4Addr::new(100, 64, 1, 2))
        );
        assert_eq!(
            pick_lan_ipv4(vec![("en0".into(), vec![ip("1.1.1.1")])]),
            None
        );
    }

    #[test]
    fn no_lan_address_reports_reason_and_binds_nothing() {
        let svc = LanCaptionsService::with_resolver(Box::new(|| None));
        let state = svc.apply(true, 0);
        assert_eq!(
            state,
            LanCaptionsState::Failed {
                reason: LanCaptionsFailure::NoLanAddress
            }
        );
        assert_eq!(state, svc.status());
        svc.stop();
        assert_eq!(svc.status(), LanCaptionsState::Off);
    }

    #[test]
    fn token_is_at_least_128_bits_hex_and_in_address() {
        let svc = loopback_svc();
        let LanCaptionsState::On { address } = svc.apply(true, 0) else {
            panic!("enable should succeed on loopback fixture");
        };
        let (_, token) = split_address(&address);
        assert_eq!(token.len(), TOKEN_BYTES * 2, "32 字节 → 64 个十六进制字符");
        assert!(token.len() * 4 >= 128, "≥128 bit");
        assert!(token
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        svc.stop();
    }

    #[test]
    fn missing_wrong_and_unknown_token_are_indistinguishable_from_unknown_path() {
        let svc = loopback_svc();
        let LanCaptionsState::On { address } = svc.apply(true, 0) else {
            panic!("enable should succeed");
        };
        let (host, token) = split_address(&address);
        let page = http_get(&host, &format!("/?t={token}"));
        assert!(
            page.contains("200 OK") && page.contains("同网络看字幕"),
            "page: {page:?}"
        );
        let health = http_get(&host, &format!("/health?t={token}"));
        assert!(
            health.contains("200 OK") && health.ends_with("ok"),
            "health: {health:?}"
        );

        // 未知路径（带好令牌）作为同形基准。
        let baseline = http_get(&host, &format!("/nope?t={token}"));
        assert!(baseline.contains("404 Not Found"), "baseline: {baseline:?}");
        let baseline_body = baseline
            .split("\r\n\r\n")
            .nth(1)
            .unwrap_or_default()
            .to_string();

        for path in ["/", "/health", "/events", "/index.html"] {
            let missing = http_get(&host, path);
            assert!(
                missing.contains("404 Not Found"),
                "{path} 缺令牌必须 404: {missing:?}"
            );
            assert_eq!(
                missing.split("\r\n\r\n").nth(1).unwrap_or_default(),
                baseline_body,
                "{path} 缺令牌与未知路径必须同形"
            );
        }
        let wrong = "0".repeat(TOKEN_BYTES * 2);
        for path in [
            format!("/?t={wrong}"),
            format!("/health?t={wrong}"),
            format!("/events?t={wrong}"),
            format!("/nope?t={wrong}"),
        ] {
            let resp = {
                // `/events` 错令牌不能读整个响应体（若实现错误会挂起），用超时兜底。
                let mut stream = TcpStream::connect(&host).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                stream
                    .write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes())
                    .unwrap();
                let mut out = String::new();
                let _ = stream.read_to_string(&mut out);
                out
            };
            assert!(
                resp.contains("404 Not Found"),
                "{path} 错令牌必须 404: {resp:?}"
            );
            assert_eq!(
                resp.split("\r\n\r\n").nth(1).unwrap_or_default(),
                baseline_body,
                "{path} 错令牌与未知路径必须同形"
            );
            assert!(
                !resp.to_ascii_lowercase().contains("token"),
                "{path} 不得回显令牌字眼"
            );
        }
        svc.stop();
    }

    /// 票 10：令牌只认 `?t=<64 hex>` 的完整精确匹配；错位、错名、截断、追加、百分号编码
    /// 都与未知路径完全同形（防枚举/防回显）。
    #[test]
    fn malformed_or_misplaced_tokens_are_rejected_like_unknown_path() {
        let svc = loopback_svc();
        let LanCaptionsState::On { address } = svc.apply(true, 0) else {
            panic!("enable should succeed");
        };
        let (host, token) = split_address(&address);
        let baseline = http_get(&host, &format!("/nope?t={token}"));
        assert!(baseline.contains("404 Not Found"));
        let baseline_body = body_of(&baseline).to_string();
        let wrong = "0".repeat(TOKEN_BYTES * 2);
        let truncated = token[..token.len() - 1].to_string();
        let cases = [
            "/".to_string(),
            "/?t=".to_string(),
            "/?token={token}".to_string(),
            "/?T={token}".to_string(),
            format!("/?t={token}x"),
            format!("/?t={truncated}"),
            format!("/{token}"),
            format!("/?t={token}%00"),
            "/?t=%61".to_string(),
            format!("/?t={wrong}"),
            format!("/?t={wrong}&t={token}"),
            format!("/health?token={token}"),
            format!("/index.html?t={wrong}"),
            format!("/events?t={wrong}"),
        ];
        for path in cases {
            let resp = http_request(&host, &format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n"));
            assert!(resp.contains("404 Not Found"), "{path}: {resp:?}");
            assert_eq!(body_of(&resp), baseline_body, "{path} 必须与未知路径同形");
            let lower_body = body_of(&resp).to_ascii_lowercase();
            for word in ["token", "unauthorized", "forbidden", "t=", "events"] {
                assert!(
                    !lower_body.contains(word),
                    "{path} 不得出现可枚举字眼 {word:?}: {resp:?}"
                );
            }
            assert!(!resp.contains(&token), "{path} 不得回显令牌: {resp:?}");
        }
        svc.stop();
    }

    /// 票 10：先校验令牌，再判断方法与路径。带正确令牌的非 GET 一律 405；缺令牌的非 GET 仍是同形 404。
    #[test]
    fn non_get_requires_valid_token_and_then_reports_405() {
        let svc = loopback_svc();
        let LanCaptionsState::On { address } = svc.apply(true, 0) else {
            panic!("enable should succeed");
        };
        let (host, token) = split_address(&address);
        let baseline_body = body_of(&http_get(&host, &format!("/nope?t={token}"))).to_string();
        for method in ["POST", "HEAD", "PUT", "DELETE", "PATCH"] {
            for path in ["/", "/health", "/events", "/index.html"] {
                let resp = http_request(
                    &host,
                    &format!("{method} {path}?t={token} HTTP/1.1\r\nHost: x\r\n\r\n"),
                );
                assert!(
                    resp.contains("405 Method Not Allowed"),
                    "{method} {path}: {resp:?}"
                );
            }
            // 无令牌时不得因为方法不同而泄露路由存在性：与未知路径同形。
            let resp = http_request(&host, &format!("{method} / HTTP/1.1\r\nHost: x\r\n\r\n"));
            assert!(resp.contains("404 Not Found"), "{method} 无令牌: {resp:?}");
            assert_eq!(body_of(&resp), baseline_body, "{method} 无令牌必须同形");
        }
        svc.stop();
    }

    /// 票 10：字幕文本里的标签、引号、脚本、换行、控制字符与超长串都不能破坏 SSE 帧结构：
    /// 一帧仍是一行 `data:`，由 JSON 转义；解析回来逐字节等于原文（页面再用 textContent 显示）。
    #[test]
    fn sse_frames_stay_single_line_and_roundtrip_injection_payloads() {
        let svc = loopback_svc();
        let LanCaptionsState::On { address } = svc.apply(true, 0) else {
            panic!("enable should succeed");
        };
        let (host, token) = split_address(&address);
        let (mut stream, head) = open_events(&host, &token);
        assert!(head.contains("200 OK"), "head: {head:?}");
        let payloads = [
            "<script>window.__xss=1</script>",
            "\"><img src=x onerror=\"window.__xss=2\">",
            "' onmouseover='window.__xss=3",
            "<svg onload=window.__xss=4></svg>",
            "</p><iframe srcdoc=\"<script>window.__xss=5</script>\">",
            "javascript:alert(1)",
            "line1\nline2\r\nline3\rline4",
            "ctrl\u{0}\u{1}\u{7}\u{1b}\u{9}end",
            "unicode\u{2028}\u{2029}sep",
            "emoji 👩‍👩‍👧‍👦 🚀",
        ];
        for (i, payload) in payloads.iter().enumerate() {
            let dto = final_data(i as u64, payload, Some(payload));
            svc.publish("subtitle_final", &dto);
            let frame = read_frame(&mut stream);
            let data_line = frame
                .strip_prefix("event: subtitle_final\ndata: ")
                .unwrap_or_else(|| panic!("帧格式被破坏: {frame:?}"));
            assert!(
                !data_line.contains('\n') && !data_line.contains('\r'),
                "data 必须是单行（换行必须被 JSON 转义）: {data_line:?}"
            );
            assert!(
                !data_line.chars().any(|c| c.is_ascii_control()),
                "C0 控制字符必须被 JSON 转义: {data_line:?}"
            );
            let got: SubtitleFinalData = serde_json::from_str(data_line).unwrap();
            assert_eq!(got, dto, "注入字符必须逐字节保留为文本");
        }
        // 超长一句：不截断、不拆帧。
        let long = "长".repeat(64 * 1024);
        let dto = final_data(99, &long, Some(&long));
        svc.publish("subtitle_final", &dto);
        let frame = read_frame(&mut stream);
        let data_line = frame
            .strip_prefix("event: subtitle_final\ndata: ")
            .expect("超长帧格式被破坏");
        assert!(!data_line.contains('\n') && !data_line.contains('\r'));
        let got: SubtitleFinalData = serde_json::from_str(data_line).unwrap();
        assert_eq!(got.raw.len(), long.len(), "超长原文不得截断");
        assert_eq!(got, dto);
        svc.stop();
    }

    /// 票 10：启动/停止日志只有固定标签；令牌、访问链接、请求内容与字幕文本一律不进日志。
    #[test]
    fn token_address_and_subtitle_text_never_reach_logs() {
        #[derive(Clone, Default)]
        struct LogBuf(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for LogBuf {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogBuf {
            type Writer = LogBuf;
            fn make_writer(&'a self) -> Self::Writer {
                self.clone()
            }
        }

        let buf = LogBuf::default();
        let sub = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::INFO)
            .with_ansi(false)
            .with_writer(buf.clone())
            .finish();
        let svc = loopback_svc();
        let (address, token) = tracing::subscriber::with_default(sub, || {
            let LanCaptionsState::On { address } = svc.apply(true, 0) else {
                panic!("enable should succeed");
            };
            let (host, token) = split_address(&address);
            assert!(http_get(&host, &format!("/?t={token}")).contains("200 OK"));
            assert!(http_get(&host, "/").contains("404 Not Found"));
            assert!(http_get(&host, "/?t=deadbeef").contains("404 Not Found"));
            let dto = final_data(
                1,
                "LAN-SECRET-SENTINEL-原文",
                Some("LAN-SECRET-SENTINEL-译文"),
            );
            svc.publish("subtitle_final", &dto);
            svc.publish("subtitle_patch", &patch_data(1, "LAN-SECRET-SENTINEL-补译"));
            svc.apply(false, 0);
            (address, token)
        });
        let log = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
        assert!(
            log.contains("lan captions: start"),
            "抓取应覆盖启动日志: {log}"
        );
        assert!(
            log.contains("lan captions: stop"),
            "抓取应覆盖停止日志: {log}"
        );
        for secret in [
            token.as_str(),
            address.as_str(),
            "LAN-SECRET-SENTINEL",
            "127.0.0.1",
            "GET /",
        ] {
            assert!(
                !log.contains(secret),
                "日志不得出现 {:?}（令牌/链接/请求/字幕文本）: {log}",
                secret
            );
        }
        assert!(!log.to_ascii_lowercase().contains("token"), "{log}");
    }

    /// 票 10：关闭时已接受、尚未完成的连接也不得再拿到页面/健康内容（旧实现会返回 200）。
    #[test]
    fn closing_with_an_inflight_connection_never_serves_page_afterward() {
        let svc = loopback_svc();
        let LanCaptionsState::On { address } = svc.apply(true, 0) else {
            panic!("enable should succeed");
        };
        let (host, token) = split_address(&address);
        let mut stream = TcpStream::connect(&host).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        // 只发一半请求头：连接已被处理线程接受、正停在 read_request。
        stream
            .write_all(format!("GET /?t={token} HTTP/1.1\r\nHost: x\r\n").as_bytes())
            .unwrap();
        std::thread::sleep(Duration::from_millis(100));
        svc.apply(false, 0);
        // 关闭后补完请求：必须按失效处理，不能返回页面。
        let _ = stream.write_all(b"\r\n");
        let mut resp = String::new();
        let _ = stream.read_to_string(&mut resp);
        assert!(
            resp.contains("404 Not Found"),
            "关闭后已接受连接必须 404（不得返回页面）: {resp:?}"
        );
        assert!(!resp.contains("同网络看字幕"), "不得返回页面正文: {resp:?}");
    }

    #[test]
    fn sse_pushes_final_then_patch_with_same_payload() {
        let svc = loopback_svc();
        let LanCaptionsState::On { address } = svc.apply(true, 0) else {
            panic!("enable should succeed");
        };
        let (host, token) = split_address(&address);
        let (mut stream, head) = open_events(&host, &token);
        assert!(
            head.contains("200 OK") && head.contains("text/event-stream"),
            "head: {head:?}"
        );

        let final_dto = final_data(7, "原文一句", None);
        svc.publish("subtitle_final", &final_dto);
        let frame = read_frame(&mut stream);
        assert!(
            frame.starts_with("event: subtitle_final\ndata: "),
            "frame: {frame:?}"
        );
        let json = frame.strip_prefix("event: subtitle_final\ndata: ").unwrap();
        let got: SubtitleFinalData = serde_json::from_str(json).unwrap();
        assert_eq!(got, final_dto, "页面数据必须与电脑字幕同一份");

        let patch_dto = patch_data(7, "补译一句");
        svc.publish("subtitle_patch", &patch_dto);
        let frame = read_frame(&mut stream);
        assert!(
            frame.starts_with("event: subtitle_patch\ndata: "),
            "frame: {frame:?}"
        );
        let json = frame.strip_prefix("event: subtitle_patch\ndata: ").unwrap();
        let got: SubtitlePatchData = serde_json::from_str(json).unwrap();
        assert_eq!(got, patch_dto);
        assert_eq!(svc.published_counts(), (1, 1), "推送计数不保留文本");

        // 关闭：连接立即结束、端口释放；关闭期间不再计数。
        svc.apply(false, 0);
        svc.publish("subtitle_final", &final_dto);
        assert_eq!(svc.published_counts(), (1, 1), "关闭时推送丢弃");
        let mut rest = String::new();
        let _ = stream.read_to_string(&mut rest);
        assert!(TcpStream::connect(&host).is_err(), "关闭后端口必须已释放");
        svc.stop();
    }

    #[test]
    fn restart_rotates_token_and_old_link_is_rejected() {
        let svc = loopback_svc();
        let LanCaptionsState::On { address } = svc.apply(true, 0) else {
            panic!("enable should succeed");
        };
        let (host, old_token) = split_address(&address);
        let port = host.rsplit(':').next().unwrap().parse::<u16>().unwrap();

        // 关闭再开（同一端口）：令牌必须轮换、旧令牌立即失效。
        svc.apply(false, 0);
        let LanCaptionsState::On {
            address: new_address,
        } = svc.apply(true, port)
        else {
            panic!("re-enable on the same port should succeed");
        };
        let (new_host, new_token) = split_address(&new_address);
        assert_eq!(new_host, host, "同一端口重开");
        assert_ne!(new_token, old_token, "每次启动必须换新令牌");

        let old = http_get(&new_host, &format!("/?t={old_token}"));
        assert!(old.contains("404 Not Found"), "旧链接必须失效: {old:?}");
        let fresh = http_get(&new_host, &format!("/?t={new_token}"));
        assert!(fresh.contains("200 OK"), "新链接必须可用: {fresh:?}");

        // 运行中重复开启（同端口）复用同一令牌与链接。
        let LanCaptionsState::On { address: again } = svc.apply(true, port) else {
            panic!("re-apply on same port should stay on");
        };
        assert_eq!(again, new_address, "同一运行期复用同一链接");
        svc.stop();
    }

    #[test]
    fn port_rebind_rotates_token() {
        let svc = loopback_svc();
        let LanCaptionsState::On { address } = svc.apply(true, 0) else {
            panic!("enable should succeed");
        };
        let (_, first) = split_address(&address);
        let port = address
            .trim_start_matches("http://")
            .split('/')
            .next()
            .and_then(|h| h.rsplit(':').next())
            .and_then(|p| p.parse::<u16>().ok())
            .unwrap();
        // 传入实际端口 = 视为“端口配置变了要重绑”（requested 从 0 → port）。
        let LanCaptionsState::On { address: rebound } = svc.apply(true, port) else {
            panic!("rebind should succeed");
        };
        let (_, second) = split_address(&rebound);
        assert_ne!(first, second, "重绑即轮换令牌");
        svc.stop();
    }

    #[test]
    fn stop_closes_stream_and_rejects_old_token() {
        let svc = loopback_svc();
        let LanCaptionsState::On { address } = svc.apply(true, 0) else {
            panic!("enable should succeed");
        };
        let (host, token) = split_address(&address);
        let (mut stream, head) = open_events(&host, &token);
        assert!(head.contains("200 OK"));
        svc.stop();
        let mut rest = String::new();
        let _ = stream.read_to_string(&mut rest);
        assert_eq!(svc.status(), LanCaptionsState::Off);
        assert!(TcpStream::connect(&host).is_err(), "停止后端口必须已释放");
    }

    #[test]
    fn viewer_cap_rejects_extra_stream_without_blocking_publish() {
        let svc = loopback_svc();
        let LanCaptionsState::On { address } = svc.apply(true, 0) else {
            panic!("enable should succeed");
        };
        let (host, token) = split_address(&address);
        let mut streams = Vec::new();
        for _ in 0..MAX_VIEWERS {
            let (s, head) = open_events(&host, &token);
            assert!(head.contains("200 OK"), "head: {head:?}");
            streams.push(s);
        }
        // 503 带 `Connection: close`：头可能在一次读里先到，body 随后到；读到 EOF 再合并断言，避免把分包当失败。
        let (mut ninth, mut head) = open_events(&host, &token);
        assert!(head.contains("503"), "超过并发上限必须 503: {head:?}");
        let mut rest = String::new();
        let _ = ninth.read_to_string(&mut rest);
        head.push_str(&rest);
        assert!(head.contains("busy"), "body: {head:?}");

        // 8 个客户端都不读：推送只入队，主链路不得被拖住。
        let t0 = Instant::now();
        let dto = final_data(1, "x", None);
        for _ in 0..(VIEWER_QUEUE * 4) {
            svc.publish("subtitle_final", &dto);
        }
        assert!(
            t0.elapsed() < Duration::from_millis(500),
            "慢客户端不得阻塞推送: {:?}",
            t0.elapsed()
        );
        drop(streams);
        svc.stop();
    }

    #[test]
    fn enable_write_health_route_then_disable_releases_port() {
        let svc = loopback_svc();
        let LanCaptionsState::On { address } = svc.apply(true, 0) else {
            panic!("enable should succeed on loopback fixture");
        };
        let (host, token) = split_address(&address);
        assert!(http_get(&host, &format!("/health?t={token}")).contains("200 OK"));
        assert!(http_get(&host, &format!("/?t={token}")).contains("同网络看字幕"));
        assert!(http_get(&host, &format!("/nope?t={token}")).contains("404 Not Found"));

        svc.apply(false, 0);
        assert_eq!(svc.status(), LanCaptionsState::Off);
        assert!(TcpStream::connect(&host).is_err(), "关闭后端口必须已释放");
    }

    /// 票 09：页面是随包正式页（不是占位），响应带 CSP / Referrer-Policy，且自包含、只读。
    #[test]
    fn page_is_bundled_self_contained_and_marked() {
        let svc = loopback_svc();
        let LanCaptionsState::On { address } = svc.apply(true, 0) else {
            panic!("enable should succeed on loopback fixture");
        };
        let (host, token) = split_address(&address);
        for path in [format!("/?t={token}"), format!("/index.html?t={token}")] {
            let page = http_get(&host, &path);
            assert!(
                page.contains("200 OK") && page.contains("Content-Type: text/html; charset=utf-8"),
                "{path}: {page:?}"
            );
            assert!(
                page.contains(&format!("Content-Security-Policy: {PAGE_CSP}\r\n")),
                "{path} 缺 CSP: {page:?}"
            );
            assert!(
                page.contains("Referrer-Policy: no-referrer"),
                "{path} 缺 Referrer-Policy: {page:?}"
            );
            for marker in [
                "同网络看字幕",
                "字幕会显示在这里。",
                "正在连接…",
                "已连接",
                "连接已断开，正在重连…",
                "链接已失效，请让电脑上的人重新打开「同网络看字幕」。",
                "这句没翻成",
                "翻译中",
                "这句话和你说的是同一种语言，不需要翻译",
                "系统翻译",
                "subtitle_final",
                "subtitle_patch",
                "textContent",
            ] {
                assert!(page.contains(marker), "{path} 缺少页面标记 {marker:?}");
            }
            assert!(
                !page.contains("http://") && !page.contains("https://"),
                "{path} 页面不得引用外部资源"
            );
            assert!(!page.contains("innerHTML"), "{path} 页面不得拼接 HTML");
            assert!(!page.contains("subtitle_draft"), "{path} 页面不消费草稿");
        }
        svc.stop();
    }

    #[test]
    fn port_in_use_reports_reason() {
        let ip = Ipv4Addr::new(127, 0, 0, 1);
        let held = TcpListener::bind(SocketAddr::new(IpAddr::V4(ip), 0)).unwrap();
        let port = held.local_addr().unwrap().port();
        let svc = LanCaptionsService::with_resolver(Box::new(move || Some(ip)));
        assert_eq!(
            svc.apply(true, port),
            LanCaptionsState::Failed {
                reason: LanCaptionsFailure::PortInUse
            }
        );
    }

    #[test]
    fn stop_is_prompt() {
        let svc = loopback_svc();
        assert!(matches!(svc.apply(true, 0), LanCaptionsState::On { .. }));
        let t0 = Instant::now();
        svc.stop();
        assert!(t0.elapsed() < Duration::from_millis(500));
    }
}
