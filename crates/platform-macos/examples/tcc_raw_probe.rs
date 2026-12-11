//! 探针：打印私有 `TCCAccessPreflight` 对若干服务名的原始返回值（本进程的责任方视角）。
//! 运行：`cargo run -p ptt-platform-macos --example tcc_raw_probe`。只读，不弹窗。
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn main() {
    use objc2_core_foundation::CFString;
    use std::ffi::{c_char, c_int, c_void};
    type F = unsafe extern "C" fn(*const CFString, *const c_void) -> c_int;
    unsafe {
        let h = libc::dlopen(
            c"/System/Library/PrivateFrameworks/TCC.framework/TCC".as_ptr() as *const c_char,
            libc::RTLD_LAZY,
        );
        let sym = libc::dlsym(h, c"TCCAccessPreflight".as_ptr() as *const c_char);
        if sym.is_null() {
            println!("symbol missing");
            return;
        }
        let f: F = std::mem::transmute(sym);
        for name in [
            "kTCCServiceAudioCapture",
            "kTCCServiceScreenCapture",
            "kTCCServiceMicrophone",
            "kTCCServiceListenEvent",
        ] {
            let s = CFString::from_str(name);
            println!("{name} -> {}", f(&*s as *const CFString, std::ptr::null()));
        }
    }
}
#[cfg(not(target_os = "macos"))]
fn main() {}
