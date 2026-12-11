//! 硬件/系统事实（向导“检查这台电脑”与启动档位）：sysctl 读取，避免 app 层再依赖 sysinfo。
//! 业务 crate 只经 `ptt_platform::SystemInfo` 使用（票 bl-13）。

// sysctl 是 C API，必须在 unsafe 块里调用；本模块每个块都写明缓冲区与长度的来源。
#![allow(unsafe_code)]

use ptt_platform::{SystemFacts, SystemInfo};
use std::ffi::CString;

pub struct MacSystemInfo;

fn sysctl_u32(name: &str) -> Option<u32> {
    let c = CString::new(name).ok()?;
    let mut val: u32 = 0;
    let mut size = std::mem::size_of::<u32>();
    // SAFETY: 缓冲区与长度都指向本栈变量，name 为 NUL 结尾；失败只返回非 0。
    let rc = unsafe {
        libc::sysctlbyname(
            c.as_ptr(),
            (&mut val as *mut u32).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    (rc == 0 && size == std::mem::size_of::<u32>()).then_some(val)
}

fn sysctl_u64(name: &str) -> Option<u64> {
    let c = CString::new(name).ok()?;
    let mut val: u64 = 0;
    let mut size = std::mem::size_of::<u64>();
    // SAFETY: 同上。
    let rc = unsafe {
        libc::sysctlbyname(
            c.as_ptr(),
            (&mut val as *mut u64).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    (rc == 0 && size == std::mem::size_of::<u64>()).then_some(val)
}

fn sysctl_string(name: &str) -> Option<String> {
    let c = CString::new(name).ok()?;
    let mut size: libc::size_t = 0;
    // 第一次只问长度。
    // SAFETY: data 为 null 且 oldlenp 合法时 sysctl 只写长度。
    let rc = unsafe {
        libc::sysctlbyname(
            c.as_ptr(),
            std::ptr::null_mut(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 || size == 0 {
        return None;
    }
    let mut buf = vec![0u8; size];
    // SAFETY: buf 至少 size 字节，size 在调用前后一致。
    let rc = unsafe {
        libc::sysctlbyname(
            c.as_ptr(),
            buf.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return None;
    }
    buf.truncate(size);
    while buf.last() == Some(&0) {
        buf.pop();
    }
    String::from_utf8(buf).ok().filter(|s| !s.is_empty())
}

impl SystemInfo for MacSystemInfo {
    fn facts(&self) -> SystemFacts {
        SystemFacts {
            cpu_arch: std::env::consts::ARCH.to_string(),
            physical_cores: sysctl_u32("hw.physicalcpu").filter(|n| *n > 0).unwrap_or(1),
            total_memory_bytes: sysctl_u64("hw.memsize").unwrap_or(0),
            os_version: sysctl_string("kern.osproductversion"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn facts_report_real_machine() {
        let f = MacSystemInfo.facts();
        assert!(f.physical_cores >= 1);
        assert!(f.total_memory_bytes > 0);
        assert!(!f.cpu_arch.is_empty());
    }
}
