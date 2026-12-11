//! 系统翻译 helper 进程客户端（spec/translation-system-mt.md）。
//!
//! Apple `Translation` 是 Swift-only 框架、无 ObjC 头，且 macOS 15–25 只能借隐藏 SwiftUI 宿主拿 session；
//! 因此把框架调用放进一个独立的小 helper 可执行（`system-mt-helper`），本模块只负责进程管理与逐行 JSON 协议。
//! helper 崩溃/缺失/超时一律 `SystemMtUnavailable`；业务 crate 看不到这里。
//!
//! 协议（stdin/stdout，一行一个 JSON）：
//! - `{"op":"status","src":"zh-Hans","dst":"en"}` → `{"ok":true,"state":"installed|supported|unsupported"}`
//! - `{"op":"prepare","src":..,"dst":..}` → `{"ok":true,"outcome":"installed|cancelled|unsupported|failed"}`
//! - `{"op":"translate","id":N,"text":..,"src":..,"dst":..}` → `{"id":N,"ok":true,"text":..}`
//! - 失败统一 `{"ok":false,"code":"not_installed|unsupported|unavailable"}`。
//!
//! 同一时刻只处理一个请求（单 session 本就串行）；worker 线程阻塞读写，helper 自身对系统调用设超时。

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use ptt_platform::{
    BoxFuture, PResult, PlatformError, SystemMt, SystemMtPrepareOutcome, SystemMtState,
    SystemMtStatus,
};
use serde_json::{json, Value};
use tokio::sync::oneshot;

/// 进程内唯一的 helper 客户端（惰性启动，不触碰系统直到第一次请求）。
pub fn native_system_mt() -> Arc<NativeSystemMt> {
    static C: OnceLock<Arc<NativeSystemMt>> = OnceLock::new();
    Arc::clone(C.get_or_init(|| Arc::new(NativeSystemMt::new())))
}

/// 单次 helper 往返上限（spec §7.1）。超时即杀进程，下一次请求重启新 helper。
/// `prepare` 含用户点系统确认与 1.2 GB 下载，不能用 12 s 掐断；它单独给 15 min。
const CALL_TIMEOUT: Duration = Duration::from_secs(12);
const PREPARE_TIMEOUT: Duration = Duration::from_secs(15 * 60);

type Resp<T> = oneshot::Sender<PResult<T>>;

enum Job {
    Status {
        src: String,
        dst: String,
        resp: Resp<SystemMtStatus>,
    },
    Prepare {
        src: String,
        dst: String,
        resp: Resp<SystemMtPrepareOutcome>,
    },
    Translate {
        id: u64,
        text: String,
        src: String,
        dst: String,
        resp: Resp<String>,
    },
    Quit,
}

pub struct NativeSystemMt {
    tx: Sender<Job>,
    /// 供 Drop 时关闭 helper（worker 线程持有子进程）。
    next_id: std::sync::atomic::AtomicU64,
}

impl NativeSystemMt {
    fn new() -> Self {
        Self::with_helper(None)
    }

    /// `forced` 仅供测试注入 fake helper 路径；生产走 [`resolve_helper`]。
    fn with_helper(forced: Option<PathBuf>) -> Self {
        Self::with_helper_timeouts(forced, CALL_TIMEOUT, PREPARE_TIMEOUT)
    }

    /// 测试可缩短超时（生产用 [`CALL_TIMEOUT`] / [`PREPARE_TIMEOUT`]）。
    fn with_helper_timeouts(
        forced: Option<PathBuf>,
        call_timeout: Duration,
        prepare_timeout: Duration,
    ) -> Self {
        let (tx, rx) = mpsc::channel::<Job>();
        let spawned = std::thread::Builder::new()
            .name("system-mt-helper".into())
            .spawn(move || worker(rx, forced, call_timeout, prepare_timeout));
        if let Err(e) = spawned {
            tracing::warn!(target: "ptt::platform", err = %e, "system mt helper worker spawn failed");
        }
        Self {
            tx,
            next_id: std::sync::atomic::AtomicU64::new(1),
        }
    }

    fn id(&self) -> u64 {
        self.next_id
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    }
}

impl Drop for NativeSystemMt {
    fn drop(&mut self) {
        let _ = self.tx.send(Job::Quit);
    }
}

impl SystemMt for NativeSystemMt {
    fn status(&self, src: String, dst: String) -> BoxFuture<PResult<SystemMtStatus>> {
        let (resp, rx) = oneshot::channel();
        let _ = self.tx.send(Job::Status { src, dst, resp });
        Box::pin(async move {
            rx.await
                .unwrap_or_else(|_| Err(PlatformError::SystemMtUnavailable("helper_gone".into())))
        })
    }

    fn prepare(&self, src: String, dst: String) -> BoxFuture<PResult<SystemMtPrepareOutcome>> {
        let (resp, rx) = oneshot::channel();
        let _ = self.tx.send(Job::Prepare { src, dst, resp });
        Box::pin(async move {
            rx.await
                .unwrap_or_else(|_| Err(PlatformError::SystemMtUnavailable("helper_gone".into())))
        })
    }

    fn translate(
        &self,
        _id: u64,
        text: String,
        src: String,
        dst: String,
    ) -> BoxFuture<PResult<String>> {
        let id = self.id();
        let (resp, rx) = oneshot::channel();
        let _ = self.tx.send(Job::Translate {
            id,
            text,
            src,
            dst,
            resp,
        });
        Box::pin(async move {
            rx.await
                .unwrap_or_else(|_| Err(PlatformError::SystemMtUnavailable("helper_gone".into())))
        })
    }
}

/// worker：单线程串行处理请求；持有 helper 子进程，异常时杀掉并在下一次请求时重启。
fn worker(
    rx: mpsc::Receiver<Job>,
    forced: Option<PathBuf>,
    call_timeout: Duration,
    prepare_timeout: Duration,
) {
    let mut proc: Option<HelperProc> = None;
    while let Ok(job) = rx.recv() {
        match job {
            Job::Quit => break,
            Job::Status { src, dst, resp } => {
                let req = json!({"op":"status","src":src,"dst":dst});
                // macOS 26 的 LanguageAvailability 会在进程内缓存旧状态（系统在后台装/激活语言包后，
                // 长驻 helper 仍可能报 supported）。状态查询每次用新进程，拿到的才是当前事实；
                // 长期进程只留给 prepare / translate。
                let mut fresh: Option<HelperProc> = None;
                let r = proc_roundtrip(&mut fresh, &req, forced.as_deref(), call_timeout)
                    .and_then(parse_status);
                if let Some(mut p) = fresh {
                    p.shutdown();
                }
                let _ = resp.send(r);
            }
            Job::Prepare { src, dst, resp } => {
                let req = json!({"op":"prepare","src":src,"dst":dst});
                let _ = resp.send(
                    proc_roundtrip(&mut proc, &req, forced.as_deref(), prepare_timeout)
                        .and_then(parse_prepare),
                );
            }
            Job::Translate {
                id,
                text,
                src,
                dst,
                resp,
            } => {
                let req = json!({"op":"translate","id":id,"text":text,"src":src,"dst":dst});
                let _ = resp.send(
                    proc_roundtrip(&mut proc, &req, forced.as_deref(), call_timeout)
                        .and_then(parse_translate),
                );
            }
        }
    }
    if let Some(mut p) = proc {
        p.shutdown();
    }
}

fn proc_roundtrip(
    proc: &mut Option<HelperProc>,
    req: &Value,
    forced: Option<&Path>,
    timeout: Duration,
) -> PResult<Value> {
    if proc.is_none() {
        *proc = Some(spawn_helper(forced)?);
    }
    let p = proc.as_mut().ok_or_else(|| helper_unavailable("spawn"))?;
    match p.call(req, timeout) {
        Ok(v) => Ok(v),
        Err(e) => {
            // 协议/进程/超时异常：杀掉，下次请求重启（崩溃自动恢复一次）。
            if let Some(mut p) = proc.take() {
                p.shutdown();
            }
            Err(e)
        }
    }
}

fn helper_unavailable(reason: &str) -> PlatformError {
    PlatformError::SystemMtUnavailable(reason.to_string())
}

fn spawn_helper(forced: Option<&Path>) -> PResult<HelperProc> {
    let path = match forced {
        Some(p) if p.is_file() => p.to_path_buf(),
        _ => resolve_helper().ok_or_else(|| helper_unavailable("helper_missing"))?,
    };
    let mut child = Command::new(&path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| helper_unavailable("helper_spawn_failed"))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| helper_unavailable("helper_no_stdin"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| helper_unavailable("helper_no_stdout"))?;
    Ok(HelperProc {
        child,
        stdin,
        out: Some(BufReader::new(stdout)),
    })
}

/// 解析 helper 可执行路径：
/// 1. `PTT_SYSTEM_MT_HELPER` 环境变量（真机 smoke / 开发直跑）；
/// 2. 当前可执行同目录（Tauri externalBin 落在 `Contents/MacOS/`，可能带 target-triple 后缀）；
/// 3. `../Resources/`（若作为资源打包）；
/// 4. 开发构建的 `target/{debug,release}/`。
fn resolve_helper() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("PTT_SYSTEM_MT_HELPER") {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let names = [
        "system-mt-helper",
        "system-mt-helper-aarch64-apple-darwin",
        "system-mt-helper-x86_64-apple-darwin",
    ];
    let mut candidates: Vec<PathBuf> = Vec::new();
    for n in names {
        candidates.push(dir.join(n));
        candidates.push(dir.join("..").join("Resources").join(n));
    }
    // 开发：target/<profile>/ 下的构建产物（helper 由脚本编到同目录）。
    if let Some(profile_dir) = dir.parent() {
        for n in names {
            candidates.push(profile_dir.join(n));
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

struct HelperProc {
    child: Child,
    stdin: ChildStdin,
    /// 读取端会被临时交给读线程；超时/崩溃后保持 `None`，由下一次请求重启 helper。
    out: Option<BufReader<ChildStdout>>,
}

impl HelperProc {
    /// 一次请求-应答。`read_line` 放到独立线程里，主线程最多等 `timeout`（spec §7.1）；
    /// 超时或读失败就杀进程，保证字幕链不会被一个卡死的 helper 永久拖住。
    fn call(&mut self, req: &Value, timeout: Duration) -> PResult<Value> {
        let mut line = serde_json::to_string(req).map_err(|_| helper_unavailable("encode"))?;
        line.push('\n');
        self.stdin
            .write_all(line.as_bytes())
            .and_then(|()| self.stdin.flush())
            .map_err(|_| helper_unavailable("write_failed"))?;
        let out = self
            .out
            .take()
            .ok_or_else(|| helper_unavailable("read_failed"))?;
        let (tx, rx) = mpsc::channel::<(std::io::Result<usize>, String, BufReader<ChildStdout>)>();
        let spawned = std::thread::Builder::new()
            .name("system-mt-read".into())
            .spawn(move || {
                let mut out = out;
                let mut resp = String::new();
                let r = out.read_line(&mut resp);
                let _ = tx.send((r, resp, out));
            });
        if spawned.is_err() {
            self.shutdown();
            return Err(helper_unavailable("read_failed"));
        }
        match rx.recv_timeout(timeout) {
            Ok((Ok(0), _, _)) => {
                self.shutdown();
                Err(helper_unavailable("helper_crashed"))
            }
            Ok((Ok(_), resp, out)) => {
                self.out = Some(out);
                serde_json::from_str(resp.trim()).map_err(|_| helper_unavailable("bad_response"))
            }
            Ok((Err(_), _, _)) => {
                self.shutdown();
                Err(helper_unavailable("read_failed"))
            }
            // 读线程仍持有管道；杀掉子进程后它会自行退出，结果丢弃。
            Err(RecvTimeoutError::Timeout) => {
                self.shutdown();
                Err(helper_unavailable("timeout"))
            }
            Err(RecvTimeoutError::Disconnected) => {
                self.shutdown();
                Err(helper_unavailable("helper_crashed"))
            }
        }
    }

    fn shutdown(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn ok_flag(v: &Value) -> PResult<()> {
    if v.get("ok").and_then(Value::as_bool).unwrap_or(false) {
        return Ok(());
    }
    Err(match v.get("code").and_then(Value::as_str).unwrap_or("") {
        "not_installed" => PlatformError::SystemMtPack,
        "unsupported" => PlatformError::SystemMtUnsupported,
        other => {
            let reason = if other.is_empty() {
                "helper_error"
            } else {
                other
            };
            PlatformError::SystemMtUnavailable(reason.to_string())
        }
    })
}

fn parse_status(v: Value) -> PResult<SystemMtStatus> {
    ok_flag(&v)?;
    let state = match v.get("state").and_then(Value::as_str).unwrap_or("") {
        "installed" => SystemMtState::Installed,
        "supported" => SystemMtState::Supported,
        "unsupported" => SystemMtState::Unsupported,
        _ => return Err(helper_unavailable("bad_state")),
    };
    Ok(SystemMtStatus {
        state,
        src: v
            .get("src")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        dst: v
            .get("dst")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    })
}

fn parse_prepare(v: Value) -> PResult<SystemMtPrepareOutcome> {
    ok_flag(&v)?;
    Ok(
        match v.get("outcome").and_then(Value::as_str).unwrap_or("") {
            "installed" => SystemMtPrepareOutcome::Installed,
            "cancelled" => SystemMtPrepareOutcome::Cancelled,
            "unsupported" => SystemMtPrepareOutcome::Unsupported,
            _ => SystemMtPrepareOutcome::Failed,
        },
    )
}

fn parse_translate(v: Value) -> PResult<String> {
    ok_flag(&v)?;
    Ok(v.get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string())
}

/// 供测试：从给定 helper 脚本启动并跑一次，不进入全局 OnceLock。
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn script(body: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = script_in(dir.path(), body);
        (dir, path)
    }

    fn script_in(dir: &std::path::Path, body: &str) -> PathBuf {
        let path = dir.join("fake-helper.sh");
        std::fs::write(&path, body).expect("write");
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        path
    }

    fn block_on<F: std::future::Future>(fut: F) -> F::Output {
        use std::task::{Context, Poll, Waker};
        let mut cx = Context::from_waker(Waker::noop());
        let mut fut = Box::pin(fut);
        // worker 在独立线程里推进；这里轮询+sleep，不能用纯忙等（oneshot 需要时间）。
        // 上限 30s：CI/沙箱首次执行新建的 helper 脚本可能被系统扫描拖慢（实测可达十几秒）。
        for _ in 0..30_000 {
            if let Poll::Ready(v) = fut.as_mut().poll(&mut cx) {
                return v;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        panic!("future 超时 Pending");
    }

    #[test]
    fn resolves_env_override() {
        let (_d, p) = script("#!/bin/sh\nexit 0\n");
        std::env::set_var("PTT_SYSTEM_MT_HELPER", &p);
        assert_eq!(resolve_helper().as_deref(), Some(p.as_path()));
        std::env::remove_var("PTT_SYSTEM_MT_HELPER");
    }

    #[test]
    fn status_supported_and_installed() {
        let (_d, p) = script(
            "#!/bin/sh\nread line\nprintf '{\"ok\":true,\"state\":\"supported\",\"src\":\"zh-Hans\",\"dst\":\"en\"}\\n'\n",
        );
        let c = NativeSystemMt::with_helper(Some(p));
        let st = block_on(c.status("zh-Hans".into(), "en".into())).unwrap();
        assert_eq!(st.state, SystemMtState::Supported);
        assert_eq!(st.src, "zh-Hans");
    }

    /// 语言包状态每次用新 helper：系统在后台装好语言包后，长驻进程的缓存不能继续冒充 supported（票 04）。
    #[test]
    fn status_spawns_fresh_helper_each_time() {
        let dir = tempfile::tempdir().expect("tempdir");
        let counter = dir.path().join("status-count");
        let body = format!(
            "#!/bin/sh\nN=$(cat '{c}' 2>/dev/null || echo 0)\nN=$((N+1))\necho \"$N\" > '{c}'\nread line\nprintf '{{\"ok\":true,\"state\":\"installed\",\"src\":\"zh-Hans\",\"dst\":\"en\"}}\\n'\n",
            c = counter.display()
        );
        let p = script_in(dir.path(), &body);
        let c = NativeSystemMt::with_helper(Some(p));
        let a = block_on(c.status("zh-Hans".into(), "en".into())).unwrap();
        assert_eq!(a.state, SystemMtState::Installed);
        let b = block_on(c.status("zh-Hans".into(), "en".into())).unwrap();
        assert_eq!(b.state, SystemMtState::Installed);
        let count = std::fs::read_to_string(&counter).expect("count");
        assert_eq!(count.trim(), "2", "两次 status 必须各起一次新 helper");
    }

    #[test]
    fn prepare_cancelled_and_translate() {
        let (_d, p) = script(
            "#!/bin/sh\nread a\nprintf '{\"ok\":true,\"outcome\":\"cancelled\"}\\n'\nread b\nprintf '{\"ok\":true,\"text\":\"你好\"}\\n'\n",
        );
        let c = NativeSystemMt::with_helper(Some(p));
        let o = block_on(c.prepare("zh-Hans".into(), "en".into())).unwrap();
        assert_eq!(o, SystemMtPrepareOutcome::Cancelled);
        let t = block_on(c.translate(1, "hello".into(), "en".into(), "zh-Hans".into())).unwrap();
        assert_eq!(t, "你好");
    }

    #[test]
    fn pack_error_maps() {
        let (_d, p) =
            script("#!/bin/sh\nread line\nprintf '{\"ok\":false,\"code\":\"not_installed\"}\\n'\n");
        let c = NativeSystemMt::with_helper(Some(p));
        let e = block_on(c.translate(1, "x".into(), "en".into(), "zh-Hans".into())).unwrap_err();
        assert_eq!(e, PlatformError::SystemMtPack);
    }

    /// 卡死的 helper 必须在单请求超时后被杀，下一次请求重启新进程（spec §7.1）。
    #[test]
    fn timeout_kills_and_restarts_helper() {
        let dir = tempfile::tempdir().expect("tempdir");
        // 用请求 id 决定行为（id=1 卡住、id>=2 立即应答），不依赖进程启动先后与文件计数。
        let body = "#!/bin/sh\nread line\ncase \"$line\" in\n  *'\"id\":2'*|*'\"id\":3'*) ;;\n  *) sleep 3 ;;\nesac\nprintf '{\"ok\":true,\"text\":\"ok\"}\\n'\n";
        let p = script_in(dir.path(), body);
        let c = NativeSystemMt::with_helper_timeouts(
            Some(p),
            Duration::from_secs(1),
            Duration::from_secs(5),
        );
        let e = block_on(c.translate(1, "x".into(), "en".into(), "zh-Hans".into())).unwrap_err();
        assert_eq!(
            e,
            PlatformError::SystemMtUnavailable("timeout".into()),
            "超时必须映射为 unavailable/timeout"
        );
        let t = block_on(c.translate(2, "x".into(), "en".into(), "zh-Hans".into())).unwrap();
        assert_eq!(t, "ok", "超时后应重启 helper 并继续可用");
    }

    /// helper 自己退出后，下一次请求读不到应答要报错，再下一次请求重启后恢复。
    #[test]
    fn crashed_helper_is_restarted_on_next_request() {
        let dir = tempfile::tempdir().expect("tempdir");
        let counter = dir.path().join("count");
        let body = format!(
            "#!/bin/sh\nN=$(cat '{c}' 2>/dev/null || echo 0)\nN=$((N+1))\necho \"$N\" > '{c}'\nread line\nif [ \"$N\" -eq 1 ]; then printf '{{\"ok\":true,\"text\":\"ok1\"}}\\n'; exit 0; fi\nprintf '{{\"ok\":true,\"text\":\"ok%s\"}}\\n' \"$N\"\n",
            c = counter.display()
        );
        let p = script_in(dir.path(), &body);
        let c = NativeSystemMt::with_helper(Some(p));
        let a = block_on(c.translate(1, "x".into(), "en".into(), "zh-Hans".into())).unwrap();
        assert_eq!(a, "ok1");
        assert!(
            block_on(c.translate(2, "x".into(), "en".into(), "zh-Hans".into())).is_err(),
            "helper 已退出，这一次必须失败而不是永久阻塞"
        );
        let b = block_on(c.translate(3, "x".into(), "en".into(), "zh-Hans".into())).unwrap();
        assert_eq!(b, "ok2", "失败后下一次请求应重启 helper");
    }
}
