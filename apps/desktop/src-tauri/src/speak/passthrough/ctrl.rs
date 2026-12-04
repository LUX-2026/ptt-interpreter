//! 直通控制器：汇总全部输入，算出 [`PassState`]，并把“是否直通”暴露为热路径上的一个原子。
//!
//! 并发约定：
//! - 所有写入口（`set_*`/`mute_for`/`tick`）串行（`emit_lock`），状态变化回调在锁内按序调用，保证事件顺序与状态一致；
//!   **回调里不得再调用本控制器的写入口**（会死锁），读（`state()`/`passing()`/`wants_mic()`）是原子读，随便用。
//! - 按发言键的静音走 [`PassController::mute_for`]：同步置标志、先于发言 actor 的相位通知，保证原声不漏进译音（§14.3）。
//!   若 `KEY_GUARD_MS` 内 actor 没有离开 Idle（键被忽略：trigger=off、输出锁定…），标志自然过期，不会把直通卡死。
//! - 恢复滞后（`RECOVER_LAG_MS`）：忙→闲后再等 300ms 才回 `Passing`，避免译音尾音被吞与来回抖动；由 `tick()` 推进（约 100ms 一次）。

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use ptt_core::Phase;

use super::logic::{decide, PassInputs, PassMode, PassReason, PassState};

/// 译音/按键结束后的恢复滞后（自拟初值，待真机标定）。
pub const RECOVER_LAG_MS: u64 = 300;
/// 按发言键后同步静音的兜底时长：这段时间内 actor 没有进入非 Idle 相位就放弃静音。
pub const KEY_GUARD_MS: u64 = 1_000;

/// 毫秒时钟（与发言 actor 同源，测试注入虚拟时间）。
pub type NowFn = Arc<dyn Fn() -> u64 + Send + Sync>;
/// 状态变化回调（在写入锁内调用，见模块文档）。
pub type Notify = Arc<dyn Fn(PassState) + Send + Sync>;

struct Inner {
    i: PassInputs,
    phase_busy: bool,
    /// 同步静音到期时刻（毫秒时钟；0 = 无）。
    held_until: u64,
    busy_prev: bool,
    idle_since: Option<u64>,
    state: PassState,
}

pub struct PassController {
    inner: Mutex<Inner>,
    emit_lock: Mutex<()>,
    /// 热路径镜像：当前是否 `Passing`。
    passing: AtomicBool,
    /// 状态镜像（编码见 `encode`），供回调里安全读取。
    code: AtomicU32,
    now: NowFn,
    notify: RwLock<Option<Notify>>,
    /// 云端发言忙（票 79）：采集或云端译音未播完；热路径与状态判定都要算进去。
    cloud_busy: RwLock<Option<Arc<AtomicBool>>>,
}

fn encode(s: PassState) -> u32 {
    let r = |r: Option<PassReason>| match r {
        None => 0,
        Some(PassReason::Live) => 1,
        Some(PassReason::SpeakerOutput) => 2,
        Some(PassReason::SelfLoop) => 3,
        Some(PassReason::Rehearsal) => 4,
        Some(PassReason::NoVmic) => 5,
        Some(PassReason::NoMic) => 6,
        Some(PassReason::Muted) => 7,
        Some(PassReason::Panic) => 8,
        Some(PassReason::ConfigOff) => 9,
    };
    match s {
        PassState::Off(x) => r(x),
        PassState::Passing => 0x10,
        PassState::Translating => 0x20,
        PassState::Paused(x) => 0x30 | r(Some(x)),
    }
}

fn decode(c: u32) -> PassState {
    let reason = |n: u32| match n {
        1 => Some(PassReason::Live),
        2 => Some(PassReason::SpeakerOutput),
        3 => Some(PassReason::SelfLoop),
        4 => Some(PassReason::Rehearsal),
        5 => Some(PassReason::NoVmic),
        6 => Some(PassReason::NoMic),
        7 => Some(PassReason::Muted),
        8 => Some(PassReason::Panic),
        9 => Some(PassReason::ConfigOff),
        _ => None,
    };
    match c & 0xF0 {
        0x10 => PassState::Passing,
        0x20 => PassState::Translating,
        0x30 => PassState::Paused(reason(c & 0xF).unwrap_or(PassReason::Live)),
        _ => PassState::Off(reason(c & 0xF)),
    }
}

impl PassController {
    pub fn new(now: NowFn) -> Arc<Self> {
        let i = PassInputs::default();
        let state = decide(&i);
        Arc::new(Self {
            inner: Mutex::new(Inner {
                i,
                phase_busy: false,
                held_until: 0,
                busy_prev: false,
                idle_since: None,
                state,
            }),
            emit_lock: Mutex::new(()),
            passing: AtomicBool::new(state == PassState::Passing),
            code: AtomicU32::new(encode(state)),
            now,
            notify: RwLock::new(None),
            cloud_busy: RwLock::new(None),
        })
    }

    /// 绑定云端发言忙标志（票 79）：云端说话/译音期间直通必须让路，与本地 `set_phase` 同一效果。
    pub fn bind_cloud_busy(&self, flag: Arc<AtomicBool>) {
        {
            *self
                .cloud_busy
                .write()
                .unwrap_or_else(PoisonError::into_inner) = Some(flag);
        }
        self.tick();
    }

    fn cloud_busy_now(&self) -> bool {
        self.cloud_busy
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|b| b.load(Ordering::Acquire))
    }

    /// 绑定状态变化回调（只绑一次；晚于控制器创建，因为 `AppState` 后建）。
    pub fn bind_notify(&self, n: Notify) {
        *self.notify.write().unwrap_or_else(PoisonError::into_inner) = Some(n);
    }

    pub fn state(&self) -> PassState {
        decode(self.code.load(Ordering::Acquire))
    }

    /// 热路径：现在能不能把原声写进虚拟麦。
    pub fn passing(&self) -> bool {
        // 云端发言忙时立刻为假（不等 100ms tick 的状态镜像），避免原声与云端译音混写。
        if self.cloud_busy_now() {
            return false;
        }
        self.passing.load(Ordering::Acquire)
    }

    pub fn wants_mic(&self) -> bool {
        self.state().wants_mic()
    }

    fn update(&self, f: impl FnOnce(&mut Inner)) {
        let _order = self
            .emit_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let now = (self.now)();
        let changed = {
            let mut g = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            f(&mut g);
            let busy_raw = g.phase_busy || now < g.held_until || self.cloud_busy_now();
            if busy_raw {
                g.idle_since = None;
            } else if g.busy_prev {
                g.idle_since = Some(now);
            }
            g.busy_prev = busy_raw;
            let recovering = g
                .idle_since
                .is_some_and(|t| now < t.saturating_add(RECOVER_LAG_MS));
            g.i.busy = busy_raw || recovering;
            let s = decide(&g.i);
            self.passing
                .store(s == PassState::Passing, Ordering::Release);
            self.code.store(encode(s), Ordering::Release);
            if s == g.state {
                None
            } else {
                g.state = s;
                Some(s)
            }
        };
        if let Some(s) = changed {
            self.fire(s);
        }
    }

    fn fire(&self, s: PassState) {
        // 可观测性（N-210）：直通状态每次变化落一行日志（只有状态与原因码，不含任何文本）。
        tracing::info!(
            target: "ptt::app",
            state = s.state_str(),
            reason = s.reason().map_or("none", PassReason::as_str),
            "passthrough state changed"
        );
        let n = self
            .notify
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(n) = n {
            n(s);
        }
    }

    /// 重新发一次当前状态（页面刚订阅/会话开始时）。
    pub fn emit_current(&self) {
        let _order = self
            .emit_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        self.fire(self.state());
    }

    pub fn set_mode(&self, m: PassMode) {
        self.update(|g| g.i.mode = m);
    }

    pub fn set_trigger_live(&self, live: bool) {
        self.update(|g| g.i.trigger_live = live);
    }

    /// 一直说降级相位镜像（票 15 / IA-1）：`true` = `MicFallback`，直通的 `Paused(live)` 失效、原声送出。
    /// 配置 `speak.mode` 不改；用户重新开一直说（`MicLive`）时置回 `false`。
    pub fn set_mic_fallback(&self, on: bool) {
        self.update(|g| g.i.mic_fallback = on);
    }

    pub fn set_session(&self, active: bool) {
        self.update(|g| {
            g.i.session_active = active;
            if !active {
                g.phase_busy = false;
                g.held_until = 0;
            }
        });
    }

    /// 发言静音镜像（`SpeakMuteChanged`）：静音中原声也不直通（并释放麦克风）。
    pub fn set_speak_muted(&self, on: bool) {
        self.update(|g| g.i.speak_muted = on);
    }

    /// 一键全停锁定镜像（与发言 actor 的 `output_locked` 同步，不随会话起止清除：锁定本就跨会话保留）：`true` = 全停（原声也暂停并释放麦克风），`false` = 用户已手动恢复（发言 actor 宣告 `OutputUnlocked`）。
    pub fn set_panic_locked(&self, on: bool) {
        self.update(|g| g.i.panic_locked = on);
    }

    pub fn set_rehearsal(&self, on: bool) {
        self.update(|g| g.i.rehearsal = on);
    }

    pub fn set_speaker_output(&self, on: bool) {
        self.update(|g| g.i.speaker_output = on);
    }

    pub fn set_self_loop(&self, on: bool) {
        self.update(|g| g.i.self_loop = on);
    }

    pub fn set_vmic_ok(&self, ok: bool) {
        self.update(|g| g.i.vmic_ok = ok);
    }

    pub fn set_mic_ok(&self, ok: bool) {
        self.update(|g| g.i.mic_ok = ok);
    }

    /// 设备/权限/配置变化后重试：把“虚拟麦不可用/麦克风不可用”的判定清掉，下一次真实打开再定。
    pub fn rearm(&self) {
        self.update(|g| {
            g.i.vmic_ok = true;
            g.i.mic_ok = true;
        });
    }

    /// 发言相位变化（`Notice::Phase`）：非 Idle = 译音链路接手，同步静音标志可释放。
    pub fn set_phase(&self, p: Phase) {
        self.update(|g| {
            g.phase_busy = p != Phase::Idle;
            if g.phase_busy {
                g.held_until = 0;
            }
        });
    }

    /// 同步静音 `ms` 毫秒（按发言键 `KEY_GUARD_MS`、全停短静音）。
    pub fn mute_for(&self, ms: u64) {
        let now = (self.now)();
        self.update(|g| g.held_until = g.held_until.max(now.saturating_add(ms)));
    }

    /// 按发言键：在入队给 actor 之前调用。
    pub fn key_pressed(&self) {
        self.mute_for(KEY_GUARD_MS);
    }

    /// 推进计时（恢复滞后、同步静音到期）。约 100ms 一次。
    pub fn tick(&self) {
        self.update(|_| {});
    }
}
