//! 权限预检的系统调用（macOS）。全部为只读查询，不触发授权弹窗。**真机未验证**。
#![allow(unsafe_code)]

use crate::perms::{ax_from_trusted, hid_from_raw, mic_from_raw, settings_url, PermSys};
use block2::RcBlock;
use objc2::runtime::Bool;
use objc2_app_kit::NSWorkspace;
use objc2_application_services::AXIsProcessTrusted;
use objc2_avf_audio::AVAudioApplication;
use objc2_core_foundation::CFString;
use objc2_foundation::{NSString, NSURL};
use objc2_io_kit::{IOHIDCheckAccess, IOHIDRequestAccess, IOHIDRequestType};
use ptt_platform::{PResult, PermKind, PermState, PlatformError};
use std::ffi::{c_char, c_int, c_void, CStr};
use std::time::Duration;

/// 等系统麦克风授权框的回应。授权框可能停留很久（用户离开电脑）；超时不改结论，只返回当前状态。
const MIC_REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

pub struct NativePermSys;

impl PermSys for NativePermSys {
    fn microphone(&self) -> PermState {
        // recordPermission 只读，不弹窗（弹窗由 requestRecordPermission 触发）。
        let app = unsafe { AVAudioApplication::sharedInstance() };
        mic_from_raw(unsafe { app.recordPermission() }.0 as i64)
    }
    fn accessibility(&self) -> PermState {
        ax_from_trusted(unsafe { AXIsProcessTrusted() })
    }
    fn input_monitoring(&self) -> PermState {
        hid_from_raw(IOHIDCheckAccess(IOHIDRequestType::ListenEvent).0)
    }
    fn open_url(&self, url: &str) -> PResult<()> {
        let s = NSString::from_str(url);
        let u = NSURL::URLWithString(&s)
            .ok_or_else(|| PlatformError::Os(format!("bad settings url: {url}")))?;
        if NSWorkspace::sharedWorkspace().openURL(&u) {
            Ok(())
        } else {
            Err(PlatformError::Os("open system settings failed".into()))
        }
    }
    /// 触发一次系统授权请求（WA-4）。只有 `NotDetermined` 会走到这里（已拒/已授权由管理器短路）。
    fn request(&self, k: PermKind) -> PermState {
        match k {
            PermKind::Microphone => {
                // 授权框的回调可能在别的线程；用通道等它，不轮询。
                let (tx, rx) = std::sync::mpsc::channel();
                let block = RcBlock::new(move |granted: Bool| {
                    let _ = tx.send(granted.as_bool());
                });
                unsafe { AVAudioApplication::requestRecordPermissionWithCompletionHandler(&block) };
                let _ = rx.recv_timeout(MIC_REQUEST_TIMEOUT);
                self.microphone()
            }
            PermKind::InputMonitoring => {
                // 把 app 加进“输入监控”列表（系统随后仍要求用户在该页勾选；此调用本身不弹窗）。
                // 未授权时 `input_monitoring()` 一律是 NotDetermined（无法区分“关掉/从未询问”），
                // 所以每次「去授权」都会到这里；重复调用只是确保列表里有本 app，无副作用。
                let _ = IOHIDRequestAccess(IOHIDRequestType::ListenEvent);
                self.input_monitoring()
            }
            // 辅助功能不在首启三行内；没有无弹窗的公开请求 API，退化为打开对应系统设置页。
            PermKind::Accessibility => {
                let _ = self.open_url(settings_url(PermKind::Accessibility));
                self.accessibility()
            }
            // 系统音频由 `MacPermissionManager` 经建 tap 触发，不进这里。
            PermKind::SystemAudio => self.microphone(),
        }
    }
}

const TCC_PATH: &CStr = c"/System/Library/PrivateFrameworks/TCC.framework/TCC";
const TCC_SYMBOL: &CStr = c"TCCAccessPreflight";

type PreflightFn = unsafe extern "C" fn(*const CFString, *const c_void) -> c_int;

/// 私有 `TCCAccessPreflight("kTCCServiceAudioCapture", NULL)`：0 授权 / 1 拒绝 / 2 未询问；
/// 框架或符号缺失返回 `None`（上层回退）。仅自用（adopted R-13），随系统更新可能失效。
pub fn tcc_audio_capture_preflight() -> Option<i32> {
    unsafe {
        let handle = libc::dlopen(TCC_PATH.as_ptr() as *const c_char, libc::RTLD_LAZY);
        if handle.is_null() {
            return None;
        }
        // 句柄不 dlclose：系统框架常驻，重复 dlopen 只增引用计数。
        let sym = libc::dlsym(handle, TCC_SYMBOL.as_ptr() as *const c_char);
        if sym.is_null() {
            return None;
        }
        let f: PreflightFn = std::mem::transmute(sym);
        let service = CFString::from_str("kTCCServiceAudioCapture");
        Some(f(&*service as *const CFString, std::ptr::null()))
    }
}
