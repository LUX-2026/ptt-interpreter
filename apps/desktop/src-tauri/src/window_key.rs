//! 窗口键盘焦点“按需取得、用完归还”（前端整体设计 04 册 4.1 F1–F3，批 0）。
//!
//! 背景：应用是 Accessory（菜单栏常驻），H 类窗口（字幕窗、悬浮球）默认**不抢键盘**（F1）。需要输入时（输入坞、行内编辑、
//! 确认窗 textarea）前端调 `window_request_key(label)`：本模块记录当前前台应用 → 让窗口可成为 key window 并激活应用；
//! 用完（Esc、关闭输入坞、发送后空闲、失焦）调 `window_release_key(label)`：窗口交还键盘，并把键盘**还给取键时记录的应用**
//! （用户若已主动点了别的应用则不抢回）。
//!
//! 纯逻辑在 [`WindowKeyService`]（无 Tauri、无平台 API，可单测）；原生动作经 [`KeyDriver`] 注入（生产 = `platform::TauriKeyDriver`，
//! 测试 = 记录型替身）。`overlay` 取键期间还要通知 `OverlayRuntime`（取键中一律不穿透，04 册 4.3），经构造时给的回调。
//!
//! 幂等：已持有键的窗口再次请求直接返回 `key:true`（**不**重新记录前台应用——此时前台就是我们自己）；未持有时释放是空操作。
//! 与既有输入焦点修复（N-160 `window-focus.ts` / `windows.rs::needs_keyboard`）并存、不回退：旧守卫仍是兜底。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use specta::Type;

/// 键盘归属变化事件名（载荷 [`WindowKeyDto`]）。前端 `HudDriver.onKeyChanged` 监听；不经 specta 事件信封（同 `quick://toast`）。
pub const WINDOW_KEY_CHANGED_EVENT: &str = "window_key_changed";

/// 允许取键的窗口 label：除悬浮球（永不可成为 key）外的 WebView 窗口。
pub const KEYABLE_LABELS: [&str; 3] = ["main", "overlay", "wizard"];

/// 取键失败的原因（`WindowKeyDto.reason` 的稳定取值）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyFail {
    /// 这个平台/激活策略下没法让应用取得键盘（例如非 macOS 的实现）。
    NoActivationPolicy,
    /// 窗口不存在（已关闭/未创建）或 label 不允许取键。
    WindowMissing,
    /// 激活/成为 key 超时或系统拒绝。
    Timeout,
}

impl KeyFail {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NoActivationPolicy => "no_activation_policy",
            Self::WindowMissing => "window_missing",
            Self::Timeout => "timeout",
        }
    }
}

/// 取键前的前台应用（macOS = 进程号）；`None` = 取不到或前台就是本应用（无需归还）。
pub type PrevApp = Option<i32>;

/// 原生动作（平台实现）。方法可能在非主线程调用，实现内部自行派发到主线程。
pub trait KeyDriver: Send + Sync {
    /// 让 `label` 窗口可成为 key、激活应用并 `makeKeyAndOrderFront`；成功返回取键前的前台应用。
    fn grab(&self, label: &str) -> Result<PrevApp, KeyFail>;
    /// 窗口交还键盘；若 `prev` 有值且前台仍是本应用，则把键盘还给 `prev`（前台已是别的应用则不动）。
    fn give_back(&self, label: &str, prev: PrevApp);
}

/// `window_request_key / window_release_key` 的返回与 `window_key_changed` 的载荷。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct WindowKeyDto {
    pub label: String,
    /// 调用后该窗口是否持有键盘。
    pub key: bool,
    /// `key=false` 且是失败（而非正常归还）时的原因：`no_activation_policy` / `window_missing` / `timeout`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// 一次调用的结果：返回给前端的 DTO + 是否真的发生了变化（决定是否广播事件）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyOutcome {
    pub dto: WindowKeyDto,
    pub changed: bool,
}

type OverlayHook = Arc<dyn Fn(bool) + Send + Sync>;

/// 服务：持有登记表 + 原生驱动 + overlay 取键回调。`app.manage(Arc<WindowKeyService>)`。
pub struct WindowKeyService {
    driver: Arc<dyn KeyDriver>,
    held: Mutex<HashMap<String, PrevApp>>,
    on_overlay_key: OverlayHook,
}

impl WindowKeyService {
    pub fn new(driver: Arc<dyn KeyDriver>, on_overlay_key: OverlayHook) -> Self {
        Self {
            driver,
            held: Mutex::new(HashMap::new()),
            on_overlay_key,
        }
    }

    pub fn is_held(&self, label: &str) -> bool {
        self.held
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains_key(label)
    }

    fn dto(label: &str, key: bool, reason: Option<KeyFail>) -> WindowKeyDto {
        WindowKeyDto {
            label: label.to_string(),
            key,
            reason: reason.map(|r| r.as_str().to_string()),
        }
    }

    /// F2：取键。已持有 → 幂等返回 `key:true`；失败不改状态，返回 `key:false` + 原因。
    pub fn request(&self, label: &str) -> KeyOutcome {
        if !KEYABLE_LABELS.contains(&label) {
            return KeyOutcome {
                dto: Self::dto(label, false, Some(KeyFail::WindowMissing)),
                changed: false,
            };
        }
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        if held.contains_key(label) {
            return KeyOutcome {
                dto: Self::dto(label, true, None),
                changed: false,
            };
        }
        match self.driver.grab(label) {
            Ok(prev) => {
                held.insert(label.to_string(), prev);
                drop(held);
                if label == "overlay" {
                    (self.on_overlay_key)(true);
                }
                KeyOutcome {
                    dto: Self::dto(label, true, None),
                    changed: true,
                }
            }
            Err(e) => KeyOutcome {
                dto: Self::dto(label, false, Some(e)),
                changed: false,
            },
        }
    }

    /// F3：归还。未持有 → 空操作（幂等）。
    pub fn release(&self, label: &str) -> KeyOutcome {
        let prev = self
            .held
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(label);
        let Some(prev) = prev else {
            return KeyOutcome {
                dto: Self::dto(label, false, None),
                changed: false,
            };
        };
        self.driver.give_back(label, prev);
        if label == "overlay" {
            (self.on_overlay_key)(false);
        }
        KeyOutcome {
            dto: Self::dto(label, false, None),
            changed: true,
        }
    }

    /// 窗口被销毁/隐藏时清掉登记（不动原生状态：窗口都没了）。返回是否曾持有。
    pub fn forget(&self, label: &str) -> bool {
        let had = self
            .held
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(label)
            .is_some();
        if had && label == "overlay" {
            (self.on_overlay_key)(false);
        }
        had
    }
}

#[cfg(test)]
mod tests;
