//! 会议检测骨架（U8 15c，契约 spec/ipc/12-u8-ux-skeleton.md）：**默认关闭、只提示**。
//!
//! 检测源只有两个只读信号（平台探针 `ptt_platform::meeting::MeetingProbe`）：已知会议软件在运行 + 默认麦克风被某进程占用。
//! 不读窗口标题/内容、不读摄像头、不读静音状态；不自动开始旁听、不自动静音。
//! **自占用不自触发**：本应用自己开着会话、回环自测、麦克风采集时，麦克风“被占用”是我们造成的，一律不判定。
//! 蓝牙耳机麦克风读不到占用状态，必漏判（N-107）。开关关闭时**不调用探针**。

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use ptt_platform::meeting::{MeetingApp, MeetingProbe};

/// 轮询间隔（秒）。
pub const POLL_S: u64 = 5;
/// 连续几次判定为“在开会”才提示（去抖）。
pub const CONFIRM_TICKS: u32 = 2;
/// 提示后需连续几次判定为“不在开会”才重新武装（同一场会只提示一次）。
pub const REARM_TICKS: u32 = 3;

/// 本进程“自己在用麦克风”的计数（回环自测、向导回环等持有守卫期间 >0）。
static SELF_MIC: AtomicU32 = AtomicU32::new(0);

/// 自占用守卫：持有期间检测不判定。（测试互斥见文件末尾的 `mic_test_lock`；守卫本身不加锁。）
pub struct SelfMicGuard;

impl SelfMicGuard {
    pub fn acquire() -> Self {
        SELF_MIC.fetch_add(1, Ordering::SeqCst);
        SelfMicGuard
    }
}

impl Drop for SelfMicGuard {
    fn drop(&mut self) {
        SELF_MIC.fetch_sub(1, Ordering::SeqCst);
    }
}

pub fn self_mic_busy() -> bool {
    SELF_MIC.load(Ordering::SeqCst) > 0
}

/// 单次观测的判定：会议软件在运行 **且** 麦克风被占用 **且** 不是我们自己占的。读不到任一信号不判定。
pub fn decide(
    apps: Option<Vec<MeetingApp>>,
    mic_in_use: Option<bool>,
    own_using: bool,
) -> Option<Vec<MeetingApp>> {
    if own_using {
        return None;
    }
    let apps = apps?;
    (!apps.is_empty() && mic_in_use == Some(true)).then_some(apps)
}

/// 去抖与“只提示一次”。
#[derive(Debug, Default)]
pub struct Detector {
    positive: u32,
    negative: u32,
    fired: bool,
}

impl Detector {
    /// 喂入一次判定；返回 `Some(apps)` 表示本次应提示。
    pub fn observe(&mut self, v: Option<Vec<MeetingApp>>) -> Option<Vec<MeetingApp>> {
        match v {
            Some(apps) => {
                self.negative = 0;
                self.positive += 1;
                if !self.fired && self.positive >= CONFIRM_TICKS {
                    self.fired = true;
                    return Some(apps);
                }
            }
            None => {
                self.positive = 0;
                self.negative += 1;
                if self.negative >= REARM_TICKS {
                    self.fired = false;
                }
            }
        }
        None
    }
}

/// 一次轮询：关闭时**不碰探针**；`own_using` = 会话在跑或本进程在用麦克风。
pub fn tick(
    probe: &dyn MeetingProbe,
    det: &mut Detector,
    enabled: bool,
    own_using: bool,
) -> Option<Vec<MeetingApp>> {
    if !enabled {
        *det = Detector::default();
        return None;
    }
    let v = decide(
        probe.running_meeting_apps(),
        probe.default_input_in_use(),
        own_using || self_mic_busy(),
    );
    det.observe(v)
}

/// 启动后台轮询（应用 setup 末尾调用一次）。
pub fn spawn(app: &tauri::AppHandle) {
    let h = app.clone();
    let probe: Arc<dyn MeetingProbe> = crate::platform::meeting_probe();
    tauri::async_runtime::spawn(async move {
        let mut iv = tokio::time::interval(Duration::from_secs(POLL_S));
        let mut det = Detector::default();
        loop {
            iv.tick().await;
            let Some(state) = tauri::Manager::try_state::<crate::ipc::AppState>(&h) else {
                continue;
            };
            let enabled = state
                .services()
                .config
                .get()
                .get_bool("meeting_detect.enabled")
                .unwrap_or(false);
            let own = state.snapshot().session_id.is_some();
            let p = Arc::clone(&probe);
            // 探针是系统调用：放阻塞线程；det 在循环里持有，往返传递
            let mut d = std::mem::take(&mut det);
            let r = tauri::async_runtime::spawn_blocking(move || {
                let r = tick(&*p, &mut d, enabled, own);
                (r, d)
            })
            .await;
            let Ok((hit, d)) = r else { continue };
            det = d;
            if hit.is_some() {
                notify(&h);
            }
        }
    });
}

fn notify(app: &tauri::AppHandle) {
    // 只提示：一行反馈告诉用户怎么开始（不自动开始）。
    let toast = crate::quick::QuickToast {
        text: crate::tray::text("quick.toast.meeting_detected"),
        undo: None,
        action: None,
    };
    let _ = tauri::Emitter::emit(app, crate::quick::QUICK_TOAST_EVENT, toast);
}

// ───────────── G26：会议软件探针（V2-8c，受 `meeting_detect.enabled` 控制，N-302） ─────────────
//
// `meeting_detect.enabled`（默认 false，D38）管"自动提醒"（`quick://toast`，上面的 [`spawn`]），
// 也管自测的"会议软件启动→静默自测"（G27）：**关闭时两种用途都不读进程列表**（N-302，2026-11-07 裁定）；
// 本探针**只读"已知会议软件进程是否在运行"（进程名）**，不看麦克风占用、不读窗口标题/内容、**不发任何事件/toast**，
// 只把"新出现的会议软件"交给自动触发调度（同软件 10 分钟 ≤ 1 次）。

/// 新出现的会议软件检测：对比上一次的进程集合。读不到（`None`）不改变状态；第一次读到只记录不触发（启动时已在运行的由 `startup` 触发覆盖）。
#[derive(Debug, Default)]
pub struct AppEdges {
    primed: bool,
    seen: std::collections::HashSet<&'static str>,
}

impl AppEdges {
    /// 喂入一次探测；返回**新出现**的会议软件（规范名）。
    pub fn observe(&mut self, now: Option<Vec<MeetingApp>>) -> Vec<&'static str> {
        let Some(apps) = now else {
            return Vec::new();
        };
        let cur: std::collections::HashSet<&'static str> =
            apps.iter().map(|a| a.as_str()).collect();
        let fresh: Vec<&'static str> = if self.primed {
            let mut v: Vec<_> = cur.difference(&self.seen).copied().collect();
            v.sort_unstable();
            v
        } else {
            Vec::new()
        };
        self.primed = true;
        self.seen = cur;
        fresh
    }
}

/// 一次自测探针轮询：`meeting_detect.enabled` 关闭时**不碰探针**并清空基线（重新打开后首读只记录）。
/// 返回**新出现**的会议软件。
pub fn tick_selftest_probe(
    probe: &dyn MeetingProbe,
    edges: &mut AppEdges,
    enabled: bool,
) -> Vec<&'static str> {
    if !enabled {
        *edges = AppEdges::default();
        return Vec::new();
    }
    edges.observe(probe.running_meeting_apps())
}

/// 启动自测用的会议软件探针轮询（应用 setup 末尾调用一次；与 [`spawn`] 互不影响）。
pub fn spawn_selftest_probe(app: &tauri::AppHandle) {
    let h = app.clone();
    let probe: Arc<dyn MeetingProbe> = crate::platform::meeting_probe();
    tauri::async_runtime::spawn(async move {
        let mut iv = tokio::time::interval(Duration::from_secs(POLL_S));
        let mut edges = AppEdges::default();
        loop {
            iv.tick().await;
            let Some(state) = tauri::Manager::try_state::<crate::ipc::AppState>(&h) else {
                continue;
            };
            let Some(auto) = state.services().auto_selftest.get().cloned() else {
                continue;
            };
            let enabled = state
                .services()
                .config
                .get()
                .get_bool("meeting_detect.enabled")
                .unwrap_or(false);
            let p = Arc::clone(&probe);
            let mut e = std::mem::take(&mut edges);
            let r = tauri::async_runtime::spawn_blocking(move || {
                let fresh = tick_selftest_probe(&*p, &mut e, enabled);
                (fresh, e)
            })
            .await;
            let Ok((fresh, e)) = r else { continue };
            edges = e;
            for app in fresh {
                auto.post(crate::selftest::trigger::Source::Meeting(app.to_string()));
            }
        }
    });
}

#[cfg(test)]
mod tests;

// ───────────── 测试专用：`SELF_MIC` 全局互斥（仅 `cfg(test)`） ─────────────

/// 测试期全局互斥：`SELF_MIC` 是进程级计数，lib 测试二进制里多个用例并行跑时，
/// 一个用例持有守卫会让另一个用例的 `tick` 被误判为“自占用”。
///
/// **防回归**：锁必须由测试函数体在最外层持有，不能塞进 [`SelfMicGuard`]——被测函数的
/// 观察窗口（如 `tick(..., true, false)` 的两行、`assert!(!self_mic_busy())`）发生在
/// acquire 之前/之后，只有整段函数持锁才能隔离“别的用例此刻正持守卫”。若把锁放进守卫，
/// 测试先拿锁、守卫再 acquire 还会自锁死。生产构建不编译这段。
///
/// **门禁**：`scripts/lib/strip_rust_nontest.py` 已改为只跳过被 `#[cfg(test)]` 修饰的那一个
/// item，不再截断文件剩余部分；测试专用 item 不再要求放在文件末尾。
#[cfg(test)]
pub(crate) fn mic_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
