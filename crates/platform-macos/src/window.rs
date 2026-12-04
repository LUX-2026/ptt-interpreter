//! 浮层/悬浮球的原生窗口样式（15a）：层级、跨 Space/全屏可见、共享屏幕可见性、鼠标事件。
//!
//! 为什么不用 tauri-nspanel：它只能经 git 引入（未获用户联网批准；待后续评估 N-100）；这里改用已在 C16 登记的
//! objc2-app-kit 直接设置 `NSWindow` 的同类属性，窗口由 Tauri 以 `focusable(false)` 创建（canBecomeKey=false，
//! 点击不抢焦点）。纯映射（标志位）在所有平台可测，`unsafe` 的原生调用仅 macOS 编译，真机验收见分册 27。

/// 浮层窗口的集合行为（与 app 层 `overlay::SpaceBehavior` 同形，此 crate 不依赖 app）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowFlags {
    pub join_all_spaces: bool,
    pub full_screen_auxiliary: bool,
    pub stationary: bool,
    pub ignores_cycle: bool,
}

// NSWindowCollectionBehavior 的位值（AppKit 头文件，稳定 ABI）。
const CAN_JOIN_ALL_SPACES: usize = 1 << 0;
const STATIONARY: usize = 1 << 4;
const IGNORES_CYCLE: usize = 1 << 6;
const FULL_SCREEN_AUXILIARY: usize = 1 << 8;

/// 标志位 → NSWindowCollectionBehavior 原始值。
pub fn collection_bits(f: WindowFlags) -> usize {
    let mut b = 0;
    if f.join_all_spaces {
        b |= CAN_JOIN_ALL_SPACES;
    }
    if f.full_screen_auxiliary {
        b |= FULL_SCREEN_AUXILIARY;
    }
    if f.stationary {
        b |= STATIONARY;
    }
    if f.ignores_cycle {
        b |= IGNORES_CYCLE;
    }
    b
}

/// 逻辑坐标（左上原点、y 向下）→ AppKit 全局坐标（左下原点、y 向上）的 y；`primary_h` 为主屏高度。
pub fn appkit_y(top_y: f64, win_h: f64, primary_h: f64) -> f64 {
    primary_h - top_y - win_h
}

/// 取键前的前台应用：前台就是本应用（或取不到）时无需归还，返回 `None`（前端整体设计 04 册 F2）。
pub fn prev_app_to_restore(frontmost: Option<i32>, me: i32) -> Option<i32> {
    frontmost.filter(|p| *p != me)
}

/// 归还键盘时是否真的要把前台还给 `prev`：只有“此刻前台仍是本应用”才还；
/// 用户已主动点了别的应用（前台不是我们）则不抢回（F3）。
pub fn should_restore_frontmost(current_front: Option<i32>, me: i32) -> bool {
    current_front == Some(me)
}

#[cfg(target_os = "macos")]
mod native {
    #![allow(unsafe_code)]
    use super::{collection_bits, WindowFlags};
    use objc2_app_kit::{
        NSApplicationActivationOptions, NSRunningApplication, NSWindow, NSWindowCollectionBehavior,
        NSWindowSharingType, NSWorkspace,
    };

    /// 取 `NSWindow`；`ptr` 必须是 Tauri `ns_window()` 返回的有效指针，且只在主线程调用。
    fn win<'a>(ptr: *mut std::ffi::c_void) -> Option<&'a NSWindow> {
        // SAFETY：调用方保证指针来自存活窗口、在主线程使用；空指针返回 None。
        unsafe { ptr.cast::<NSWindow>().as_ref() }
    }

    /// 设置窗口层级（NSWindowLevel 数值，floating=3、status=25）。
    pub fn set_level(ptr: *mut std::ffi::c_void, level: i32) {
        if let Some(w) = win(ptr) {
            w.setLevel(level as isize);
        }
    }

    /// 设置跨 Space/全屏可见等集合行为。
    pub fn set_collection(ptr: *mut std::ffi::c_void, f: WindowFlags) {
        if let Some(w) = win(ptr) {
            w.setCollectionBehavior(NSWindowCollectionBehavior::from_bits_retain(
                collection_bits(f),
            ));
        }
    }

    /// 共享屏幕/录屏时是否排除本窗口（`NSWindowSharingNone`）；对 ScreenCaptureKit/OBS 不保证（UI设计 §23.4）。
    pub fn set_hidden_from_capture(ptr: *mut std::ffi::c_void, hidden: bool) {
        if let Some(w) = win(ptr) {
            w.setSharingType(if hidden {
                NSWindowSharingType::None
            } else {
                NSWindowSharingType::ReadOnly
            });
        }
    }

    /// 窗口是否忽略鼠标事件（点击穿透）。
    pub fn set_ignores_mouse(ptr: *mut std::ffi::c_void, ignore: bool) {
        if let Some(w) = win(ptr) {
            w.setIgnoresMouseEvents(ignore);
        }
    }

    /// 当前前台应用的进程号（取不到返回 None）。
    pub fn frontmost_pid() -> Option<i32> {
        NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .map(|a| a.processIdentifier())
    }

    /// 取键前记录前台应用（排除本应用自己）。
    pub fn frontmost_other_than_self() -> Option<i32> {
        super::prev_app_to_restore(frontmost_pid(), std::process::id() as i32)
    }

    /// 归还键盘：仅当前台仍是本应用时，把前台还给 `prev`；返回是否发起了激活。
    pub fn restore_frontmost(prev: i32) -> bool {
        if !super::should_restore_frontmost(frontmost_pid(), std::process::id() as i32) {
            return false;
        }
        NSRunningApplication::runningApplicationWithProcessIdentifier(prev)
            .is_some_and(|a| a.activateWithOptions(NSApplicationActivationOptions::empty()))
    }

    /// 窗口不随应用失活而隐藏。
    pub fn set_no_hide_on_deactivate(ptr: *mut std::ffi::c_void) {
        if let Some(w) = win(ptr) {
            w.setHidesOnDeactivate(false);
        }
    }
}

#[cfg(target_os = "macos")]
pub use native::{
    frontmost_other_than_self, frontmost_pid, restore_frontmost, set_collection,
    set_hidden_from_capture, set_ignores_mouse, set_level, set_no_hide_on_deactivate,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_behavior_bits_cover_all_spaces_and_fullscreen() {
        let all = WindowFlags {
            join_all_spaces: true,
            full_screen_auxiliary: true,
            stationary: true,
            ignores_cycle: true,
        };
        assert_eq!(collection_bits(all), 1 | 16 | 64 | 256);
        let none = WindowFlags {
            join_all_spaces: false,
            full_screen_auxiliary: false,
            stationary: false,
            ignores_cycle: false,
        };
        assert_eq!(collection_bits(none), 0);
    }

    #[test]
    fn previous_app_is_recorded_only_when_it_is_another_app() {
        assert_eq!(prev_app_to_restore(Some(100), 7), Some(100));
        assert_eq!(prev_app_to_restore(Some(7), 7), None);
        assert_eq!(prev_app_to_restore(None, 7), None);
    }

    #[test]
    fn keyboard_is_given_back_only_if_we_are_still_frontmost() {
        assert!(should_restore_frontmost(Some(7), 7));
        // 用户已主动点了别的应用：不抢回
        assert!(!should_restore_frontmost(Some(100), 7));
        assert!(!should_restore_frontmost(None, 7));
    }

    #[test]
    fn appkit_y_flips_axis() {
        assert_eq!(appkit_y(0.0, 100.0, 900.0), 800.0);
        assert_eq!(appkit_y(800.0, 100.0, 900.0), 0.0);
    }
}
