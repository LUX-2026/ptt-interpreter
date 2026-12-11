//! 组合根装配测试·同网络看字幕（ADR-0022，票 07 骨架 / 票 08 令牌与事件桥）：真实 `compose()` + 真实本地 HTTP。
//!
//! 能真失败的接线点：
//! - `compose()` 启动恢复（`enabled=true` 才起、失败如实上报）；
//! - `lan_captions_switch`（命令核心）写持久配置并立即启停；
//! - `lan_captions_apply` 的 `lan_captions_state` 事件与命令返回同形；
//! - **票 08**：访问链接带 ≥128 bit 随机令牌；缺/错令牌与未知路径同形 404；关闭/重开轮换令牌、旧链接失效；
//! - **票 08**：真实字幕链路的 `subtitle_final` / `subtitle_patch` 经 `compose()` 同一出口推到页面 SSE，
//!   数据与电脑字幕逐字段一致；
//! - `Root::shutdown` 停监听、释放端口。
//!
//! 环境差异：
//! - 无局域网网卡（CI）：开启会给 `failed/no_lan_address`，用例按契约断言失败态并跳过可达性断言；
//! - macOS「本地网络」隐私会拦下未签名测试二进制的入站 LAN 连接：此时退回 TCP 可达断言
//!   （端口在开/关状态上的差异仍可证伪）；HTTP 路由、令牌拒绝与 SSE 数据由 `lan_captions_svc`
//!   的 loopback 单测覆盖（票 08 验收允许的分层，不为绿灯放宽断言或改绑定范围）。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use common::*;

use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

use ptt_app::composition::lan_captions_svc::{detect_lan_ipv4, LanCaptionsState};
use ptt_app::ipc::Outbound;
use ptt_app::ipc_events::{LanCaptionsStateEvent, SubtitleFinalData, SubtitlePatchData, UiOut};
use ptt_app::ipc_lan_captions::lan_captions_switch;
use ptt_app::listen::fakes::wait_until;
use ptt_platform::{NetworkKind, NetworkPath};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

fn last_lan(r: &Rig) -> Option<LanCaptionsStateEvent> {
    r.events().into_iter().rev().find_map(|o| match o {
        Outbound::Ui(UiOut::LanCaptionsState(e)) => Some(e),
        _ => None,
    })
}

/// 访问链接 → `host:port`（去掉协议、路径与令牌查询串）。
fn host_port(address: &str) -> String {
    address
        .trim_start_matches("http://")
        .split(['/', '?'])
        .next()
        .unwrap_or_default()
        .to_string()
}

fn socket_addr(address: &str) -> SocketAddr {
    host_port(address).parse().unwrap()
}

/// 访问链接里的令牌（`?t=`）。
fn token_of(address: &str) -> String {
    address
        .split_once("?t=")
        .map(|(_, t)| t.to_string())
        .unwrap_or_default()
}

/// 有界的 TCP 可达探测：关闭后的 LAN 端口在 macOS 上可能被静默丢包，默认 connect 会等很久。
fn tcp_probe(address: &str) -> bool {
    TcpStream::connect_timeout(&socket_addr(address), Duration::from_millis(300)).is_ok()
}

fn try_http_get(address: &str, path: &str) -> Option<String> {
    try_http_request(address, &format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n"))
}

fn try_http_request(address: &str, raw: &str) -> Option<String> {
    let mut stream =
        TcpStream::connect_timeout(&socket_addr(address), Duration::from_millis(500)).ok()?;
    // 一次性路由都以 `Connection: close` 结束，读到 EOF 就是完整响应。读超时与
    // `lan_captions_svc` 的单测 helper 一致取 2s：CI 的 4 核 runner 并行跑 4 个装配
    // 测试进程时，500ms 会把“服务线程还没被调度”误判成不可达（run 47651459460，
    // `e2e_wiring_lan_captions` 在 `/health` 的 unwrap 处 None）。
    stream.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    stream.write_all(raw.as_bytes()).ok()?;
    let mut out: Vec<u8> = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => out.extend_from_slice(&buf[..n]),
            // 超时不丢弃已读内容：响应头与正文已经到达时照样能断言。
            Err(_) => break,
        }
    }
    (!out.is_empty()).then(|| String::from_utf8_lossy(&out).into_owned())
}

/// 按字节累积后再整体解码：分块 `from_utf8_lossy` 会把跨块的多字节汉字替换成 U+FFFD，
/// 导致 SSE 帧内容比较假红（票 10 顺带修正）。
fn read_until(stream: &mut TcpStream, needle: &str) -> String {
    let mut out: Vec<u8> = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        if out.windows(needle.len()).any(|w| w == needle.as_bytes()) {
            return String::from_utf8_lossy(&out).into_owned();
        }
        match stream.read(&mut buf) {
            Ok(0) => return String::from_utf8_lossy(&out).into_owned(),
            Ok(n) => out.extend_from_slice(&buf[..n]),
            Err(_) => return String::from_utf8_lossy(&out).into_owned(),
        }
    }
}

/// 打开页面事件流（macOS 隐私拦下入站连接时返回 `None`，调用方按环境项处理）。
fn try_open_events(address: &str) -> Option<TcpStream> {
    let token = token_of(address);
    let mut stream =
        TcpStream::connect_timeout(&socket_addr(address), Duration::from_millis(500)).ok()?;
    stream
        .set_read_timeout(Some(Duration::from_millis(1500)))
        .ok()?;
    stream
        .set_write_timeout(Some(Duration::from_millis(1500)))
        .ok()?;
    stream
        .write_all(format!("GET /events?t={token} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes())
        .ok()?;
    let head = read_until(&mut stream, "\r\n\r\n");
    head.contains("200 OK").then_some(stream)
}

/// 读下一帧指定事件（跳过心跳与其它事件）；超时/断开返回 `None`。
/// 按字节累积后再整体解码（跨块多字节字符不能被逐块 lossy 替换）。
fn read_event(stream: &mut TcpStream, name: &str) -> Option<String> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 1024];
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(end) = buf.windows(2).position(|w| w == b"\n\n") {
            let frame = String::from_utf8_lossy(&buf[..end]).into_owned();
            buf.drain(..end + 2);
            if frame.contains(&format!("event: {name}\n")) {
                return Some(frame);
            }
            continue;
        }
        if Instant::now() > deadline {
            return None;
        }
        match stream.read(&mut chunk) {
            Ok(0) => return None,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            // 帧之间可能间隔较久（补译要等联网事件）：超时继续等到截止时刻，不当断开。
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                if Instant::now() > deadline {
                    return None;
                }
            }
            Err(_) => return None,
        }
    }
}

fn json_of(frame: &str, name: &str) -> String {
    frame
        .split_once(&format!("event: {name}\ndata: "))
        .map(|(_, rest)| rest.trim_end_matches('\n').to_string())
        .unwrap_or_default()
}

fn assert_addr_reachable(address: &str) {
    assert!(tcp_probe(address), "访问地址应可连接：{address}");
}

/// 真实 HTTP 断言（环境拦下入站 LAN 时退回 TCP 可达）。
fn assert_page(address: &str) {
    assert_addr_reachable(address);
    let token = token_of(address);
    assert_eq!(token.len(), 64, "令牌应为 64 位十六进制（256 bit）");
    let Some(page) = try_http_get(address, &format!("/?t={token}")) else {
        return;
    };
    assert!(page.contains("同网络看字幕"), "page: {page:?}");
    assert!(page.contains("字幕会显示在这里。"), "page: {page:?}");
    assert!(page.contains("Connection: close"), "page: {page:?}");
    // 票 09：随包正式页 + 页面专用安全头；自包含、只消费 final/patch。
    assert!(
        page.contains("Content-Security-Policy: default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"),
        "page CSP: {page:?}"
    );
    assert!(
        page.contains("Referrer-Policy: no-referrer"),
        "page: {page:?}"
    );
    assert!(
        page.contains("subtitle_final") && page.contains("subtitle_patch"),
        "page must consume the two real event kinds: {page:?}"
    );
    assert!(
        !page.contains("http://") && !page.contains("https://"),
        "页面不得引用外部资源: {page:?}"
    );
    assert!(!page.contains("innerHTML"), "页面不得拼接 HTML: {page:?}");
    let health = try_http_get(address, &format!("/health?t={token}")).unwrap();
    assert!(health.contains("200 OK"), "health: {health:?}");
    let missing = try_http_get(address, &format!("/nope?t={token}")).unwrap();
    assert!(missing.contains("404 Not Found"), "missing: {missing:?}");

    // 票 08：缺令牌 / 错令牌与未知路径完全同形，不泄露任何可枚举细节。
    let baseline = missing
        .split("\r\n\r\n")
        .nth(1)
        .unwrap_or_default()
        .to_string();
    let no_token = try_http_get(address, "/").unwrap();
    assert!(no_token.contains("404 Not Found"), "no token: {no_token:?}");
    assert_eq!(
        no_token.split("\r\n\r\n").nth(1).unwrap_or_default(),
        baseline
    );
    let wrong = "0".repeat(64);
    let wrong_resp = try_http_get(address, &format!("/?t={wrong}")).unwrap();
    assert!(
        wrong_resp.contains("404 Not Found"),
        "wrong: {wrong_resp:?}"
    );
    assert_eq!(
        wrong_resp.split("\r\n\r\n").nth(1).unwrap_or_default(),
        baseline
    );

    // 票 10：错名 / 截断 / 空令牌 / 令牌放错位置，一律与未知路径同形，不回显令牌。
    let truncated = &token[..token.len() - 1];
    for path in [
        format!("/?token={token}"),
        format!("/?t={truncated}"),
        "/?t=".to_string(),
        format!("/{token}?t={token}"),
    ] {
        let resp = try_http_get(address, &path).unwrap();
        assert!(resp.contains("404 Not Found"), "{path}: {resp:?}");
        assert_eq!(
            resp.split("\r\n\r\n").nth(1).unwrap_or_default(),
            baseline,
            "{path} 必须与未知路径同形"
        );
        assert!(!resp.contains(&token), "{path} 不得回显令牌: {resp:?}");
    }

    // 票 10：先令牌后方法——带正确令牌的非 GET 是 405；无令牌的 POST 仍是同形 404。
    let post = try_http_request(
        address,
        &format!("POST /?t={token} HTTP/1.1\r\nHost: x\r\n\r\n"),
    )
    .unwrap();
    assert!(post.contains("405 Method Not Allowed"), "post: {post:?}");
    let post_missing = try_http_request(address, "POST / HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
    assert!(
        post_missing.contains("404 Not Found"),
        "post missing token: {post_missing:?}"
    );
    assert_eq!(
        post_missing.split("\r\n\r\n").nth(1).unwrap_or_default(),
        baseline
    );
}

fn wait_port_closed(address: &str) {
    let t0 = Instant::now();
    while tcp_probe(address) {
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "关闭/退出后页面必须不可达：{address}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[tokio::test]
async fn e2e_wiring_lan_captions_default_off_then_switch_starts_and_stops_real_http() {
    let r = rig(Opts::default()).await;
    let svc = r.root.state.services();
    // 默认关：不绑端口、无状态事件。
    assert_eq!(svc.lan_captions.status(), LanCaptionsState::Off);
    assert_eq!(r.root.state.lan_captions_status_dto().state, "off");
    assert!(!r
        .events()
        .iter()
        .any(|e| matches!(e, Outbound::Ui(UiOut::LanCaptionsState(_)))));

    // 用户打开（命令核心）：持久配置 + 起服务。
    let (dto, applied, keys) = lan_captions_switch(&r.root.state, true).unwrap();
    r.emit_applied(&applied);
    assert_eq!(keys, vec!["lan_captions.enabled".to_string()]);
    assert!(svc.config.get().get_bool("lan_captions.enabled").unwrap());
    let address = match dto.state.as_str() {
        "on" => dto.address.clone().unwrap(),
        // CI/无局域网网卡：契约要求 failed/no_lan_address，且事件同形；没有页面可达性可断言。
        "failed" => {
            let err = dto.error.clone().unwrap();
            assert_eq!(err.code, "E_LAN_CAPTIONS_FAIL");
            assert_eq!(err.reason, "no_lan_address");
            assert_eq!(last_lan(&r).unwrap().data, dto);
            let (off, applied, _) = lan_captions_switch(&r.root.state, false).unwrap();
            r.emit_applied(&applied);
            assert_eq!(off.state, "off");
            r.shutdown();
            return;
        }
        other => panic!("unexpected state {other}: {dto:?}"),
    };
    // 事件与命令返回同形。
    assert_eq!(last_lan(&r).unwrap().data, dto);
    // 同一 Wi-Fi 手机打开访问链接能看到正式手机页面；令牌缺失/错误一律 404；/health = ok；其它路径 404。
    assert_page(&address);

    // 用户关闭：状态 off、事件同形、页面立即不可达。
    let (off, applied, _) = lan_captions_switch(&r.root.state, false).unwrap();
    r.emit_applied(&applied);
    assert_eq!(off.state, "off");
    assert!(off.address.is_none() && off.error.is_none());
    assert!(!svc.config.get().get_bool("lan_captions.enabled").unwrap());
    assert_eq!(last_lan(&r).unwrap().data, off);
    wait_port_closed(&address);

    // 再打开后退出：Root::shutdown 也必须停监听、释放端口（第二条“关闭即停”）。
    let (on, applied, _) = lan_captions_switch(&r.root.state, true).unwrap();
    r.emit_applied(&applied);
    let address = on.address.expect("重新开启应给访问地址");
    assert_page(&address);
    r.shutdown();
    wait_port_closed(&address);
}

#[tokio::test]
async fn e2e_wiring_lan_captions_occupied_port_reports_and_retries_after_free() {
    let Some(ip) = detect_lan_ipv4() else {
        return; // 无局域网网卡：no_lan_address 由单测/上一用例覆盖
    };
    let held = TcpListener::bind(SocketAddr::new(IpAddr::V4(ip), 0)).unwrap();
    let port = held.local_addr().unwrap().port();
    let r = rig(Opts {
        patch: json!({"lan_captions": {"port": port}}),
        ..Opts::default()
    })
    .await;
    let svc = r.root.state.services();
    assert_eq!(svc.lan_captions.status(), LanCaptionsState::Off);

    // 指定端口被占用 → failed/port_in_use，配置仍保留用户意愿 true。
    let (dto, applied, _) = lan_captions_switch(&r.root.state, true).unwrap();
    r.emit_applied(&applied);
    assert_eq!(dto.state, "failed");
    let err = dto.error.clone().unwrap();
    assert_eq!(err.code, "E_LAN_CAPTIONS_FAIL");
    assert_eq!(err.reason, "port_in_use");
    assert!(svc.config.get().get_bool("lan_captions.enabled").unwrap());
    assert_eq!(last_lan(&r).unwrap().data, dto);

    // 释放端口后同 true 再点一次 = 重试成功。
    drop(held);
    let (on, applied, _) = lan_captions_switch(&r.root.state, true).unwrap();
    r.emit_applied(&applied);
    assert_eq!(on.state, "on");
    assert_eq!(last_lan(&r).unwrap().data, on);
    let address = on.address.unwrap();
    assert_page(&address);

    lan_captions_switch(&r.root.state, false).unwrap();
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_lan_captions_boot_restores_enabled_and_emits_state() {
    let r = rig(Opts {
        patch: json!({"lan_captions": {"enabled": true}}),
        ..Opts::default()
    })
    .await;
    let status = r.root.state.services().lan_captions.status();
    let boot_event = last_lan(&r).expect("enabled=true 启动后必须发一次 lan_captions_state");
    match status {
        LanCaptionsState::On { address } => {
            assert_eq!(boot_event.data.state, "on");
            assert_eq!(boot_event.data.address.as_deref(), Some(address.as_str()));
            assert_page(&address);
            r.shutdown();
            wait_port_closed(&address);
        }
        LanCaptionsState::Failed { reason } => {
            // 无局域网网卡环境：如实失败、事件同形。
            assert_eq!(reason.as_str(), "no_lan_address");
            assert_eq!(boot_event.data.state, "failed");
            assert_eq!(
                boot_event.data.error.as_ref().unwrap().reason,
                "no_lan_address"
            );
            r.shutdown();
        }
        LanCaptionsState::Off => panic!("enabled=true 启动恢复后不得为 off"),
    }
}

/// 票 08：真实字幕链路的 final/patch 经 compose 的唯一事件出口到页面 SSE，数据逐字段一致。
#[tokio::test]
async fn e2e_wiring_lan_captions_sse_bridges_real_final_and_patch() {
    let r = rig(Opts {
        patch: json!({
            "listen": {"enabled": true},
            "lan_captions": {"enabled": true},
            "translate": {"max_retries": 0}
        }),
        ..Opts::default()
    })
    .await;
    let LanCaptionsState::On { address } = r.root.state.services().lan_captions.status() else {
        return; // 无局域网网卡环境：失败路径由 07 用例与 loopback 单测覆盖
    };
    assert_eq!(token_of(&address).len(), 64, "≥128 bit 令牌");
    assert_addr_reachable(&address);
    // macOS 本地网络隐私可能拦下未签名测试二进制的入站连接：此时 TCP 可达已断言，
    // 逐字段内容一致性由 `lan_captions_svc` 的 loopback SSE 单测覆盖（票内允许的分层）；
    // 装配本身仍由下面的 `published_counts` 断言（真实 compose，事件经唯一出口到达服务）。
    let mut events = try_open_events(&address);
    let svc = &r.root.state.services().lan_captions;

    // 第一句：翻译成功 → 页面应收到与电脑字幕完全相同的 subtitle_final。
    r.start_meeting().await;
    r.peer_says_one_sentence().await;
    assert!(wait_until(10, || !r.listen_finals().is_empty()).await);
    let want_final: SubtitleFinalData = r.listen_finals().last().unwrap().clone();
    assert!(
        wait_until(5, || svc.published_counts().0 == 1).await,
        "真实 compose 的 final 必须到达页面事件流"
    );
    if let Some(stream) = events.as_mut() {
        let frame = read_event(stream, "subtitle_final").expect("页面必须收到 subtitle_final");
        let got: SubtitleFinalData =
            serde_json::from_str(&json_of(&frame, "subtitle_final")).unwrap();
        assert_eq!(got, want_final, "页面数据必须与电脑字幕同一份");
    }

    // 第二句：翻译失败（只出原文）→ 联网恢复后后台补译 → 页面收到同一条 subtitle_patch。
    r.srv.reset().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&r.srv)
        .await;
    r.peer_says_one_sentence().await;
    assert!(
        wait_until(10, || r.listen_finals().len() == 2).await,
        "第二句应定稿"
    );
    let second: SubtitleFinalData = r.listen_finals().last().unwrap().clone();
    assert!(second.translated.is_none(), "失败句只出原文");
    assert!(
        wait_until(5, || svc.published_counts().0 == 2).await,
        "译文待补的 final 同样要到达页面事件流"
    );
    if let Some(stream) = events.as_mut() {
        let frame = read_event(stream, "subtitle_final").expect("页面必须收到第二句 final");
        let got: SubtitleFinalData =
            serde_json::from_str(&json_of(&frame, "subtitle_final")).unwrap();
        assert_eq!(got, second, "译文待补的语义也要与电脑一致");
    }

    // 接口恢复 + 联网事件 → 补译，页面收到 patch（字段/文本与电脑一致）。
    r.srv.reset().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ok_json_reply("Translated text"))
        .mount(&r.srv)
        .await;
    r.mock.power.set_network(NetworkPath {
        online: false,
        kind: NetworkKind::Wifi,
    });
    r.mock.power.set_network(NetworkPath {
        online: true,
        kind: NetworkKind::Wifi,
    });
    assert!(
        wait_until(15, || !r.patches().is_empty()).await,
        "补译应成功"
    );
    let want_patch: SubtitlePatchData = r.patches().last().unwrap().clone();
    assert!(
        wait_until(5, || svc.published_counts().1 == 1).await,
        "patch 必须到达页面事件流"
    );
    if let Some(stream) = events.as_mut() {
        let frame = read_event(stream, "subtitle_patch").expect("页面必须收到 subtitle_patch");
        let got: SubtitlePatchData =
            serde_json::from_str(&json_of(&frame, "subtitle_patch")).unwrap();
        assert_eq!(got, want_patch, "补译回填必须与电脑字幕同源");
    }

    // 关闭：页面连接断开、旧链接不可达。
    let (off, applied, _) = lan_captions_switch(&r.root.state, false).unwrap();
    r.emit_applied(&applied);
    assert_eq!(off.state, "off");
    if let Some(mut stream) = events {
        let mut rest = String::new();
        // 允许丢弃：关闭后把残余帧读到 EOF 只为确认连接断开；连接重置属预期，不参与断言。
        let _ = stream.read_to_string(&mut rest);
    }
    wait_port_closed(&address);
    r.shutdown();
}

/// 票 08：关闭再开后令牌轮换，旧链接立即失效；同一运行期复用同一链接。
#[tokio::test]
async fn e2e_wiring_lan_captions_restart_rotates_token_and_old_link_is_rejected() {
    let Some(ip) = detect_lan_ipv4() else {
        return;
    };
    // 固定端口（先占后放，避免与其它进程抢）：让关闭再开落在同一 host:port 上，才能验证旧令牌被拒。
    let held = TcpListener::bind(SocketAddr::new(IpAddr::V4(ip), 0)).unwrap();
    let port = held.local_addr().unwrap().port();
    drop(held);
    let r = rig(Opts {
        patch: json!({"lan_captions": {"enabled": true, "port": port}}),
        ..Opts::default()
    })
    .await;
    let LanCaptionsState::On { address: first } = r.root.state.services().lan_captions.status()
    else {
        return;
    };
    let first_token = token_of(&first);
    assert_eq!(token_of(&first).len(), 64);

    // 关闭 → 重新开启（同一端口）：令牌必须轮换。
    let (off, applied, _) = lan_captions_switch(&r.root.state, false).unwrap();
    r.emit_applied(&applied);
    assert_eq!(off.state, "off");
    wait_port_closed(&first);
    let (on, applied, _) = lan_captions_switch(&r.root.state, true).unwrap();
    r.emit_applied(&applied);
    let second = on.address.expect("重开应给访问链接");
    assert_eq!(host_port(&second), host_port(&first), "同一端口重开");
    let second_token = token_of(&second);
    assert_ne!(second_token, first_token, "每次启动必须换新令牌");

    if let Some(old_resp) = try_http_get(&second, &format!("/?t={first_token}")) {
        assert!(
            old_resp.contains("404 Not Found"),
            "旧链接必须失效：{old_resp:?}"
        );
        let fresh = try_http_get(&second, &format!("/?t={second_token}")).unwrap();
        assert!(fresh.contains("200 OK"), "新链接必须可用：{fresh:?}");
    }

    // 同一运行期再点开（已是 on）：复用同一链接。
    let (again, applied, _) = lan_captions_switch(&r.root.state, true).unwrap();
    r.emit_applied(&applied);
    assert_eq!(again.address.as_deref(), Some(second.as_str()));

    lan_captions_switch(&r.root.state, false).unwrap();
    r.shutdown();
}

/// 票 10：无互联网、只有局域网时，页面与字幕链路仍工作——服务不依赖外网，
/// 断网期间翻译失败的 final 仍经同一出口到达页面；恢复联网由票 08 用例覆盖补译 patch。
#[tokio::test]
async fn e2e_wiring_lan_captions_serves_page_and_final_without_internet() {
    let r = rig(Opts {
        patch: json!({
            "listen": {"enabled": true},
            "translate": {"max_retries": 0}
        }),
        ..Opts::default()
    })
    .await;
    // 先断网（无互联网），再开「同网络看字幕」：服务只绑局域网，不依赖外网。
    r.mock.power.set_network(NetworkPath {
        online: false,
        kind: NetworkKind::Wifi,
    });
    assert!(
        wait_until(5, || r.root.state.tray_state().offline).await,
        "断网应体现在状态里"
    );
    let (dto, applied, _) = lan_captions_switch(&r.root.state, true).unwrap();
    r.emit_applied(&applied);
    let LanCaptionsState::On { address } = r.root.state.services().lan_captions.status() else {
        return; // 无局域网网卡环境：no_lan_address 由 loopback 单测覆盖
    };
    assert_eq!(dto.state, "on");
    assert_addr_reachable(&address);
    if let Some(page) = try_http_get(&address, &format!("/?t={}", token_of(&address))) {
        assert!(
            page.contains("同网络看字幕"),
            "断网时页面仍应可取: {page:?}"
        );
    }
    let mut events = try_open_events(&address);
    let svc = &r.root.state.services().lan_captions;

    r.start_meeting().await;
    r.peer_says_one_sentence().await;
    assert!(wait_until(10, || r.listen_finals().len() == 1).await);
    let want: SubtitleFinalData = r.listen_finals().last().unwrap().clone();
    assert!(want.translated.is_none(), "断网时只出原文");
    assert!(
        wait_until(5, || svc.published_counts().0 == 1).await,
        "断网期间 final 仍必须到达页面事件流"
    );
    if let Some(stream) = events.as_mut() {
        let frame = read_event(stream, "subtitle_final").expect("页面必须收到 subtitle_final");
        let got: SubtitleFinalData =
            serde_json::from_str(&json_of(&frame, "subtitle_final")).unwrap();
        assert_eq!(got, want, "断网时页面数据仍与电脑字幕同一份");
    }
    assert_eq!(
        r.srv.received_requests().await.unwrap().len(),
        0,
        "断网时不得尝试外网翻译"
    );

    lan_captions_switch(&r.root.state, false).unwrap();
    r.shutdown();
}
