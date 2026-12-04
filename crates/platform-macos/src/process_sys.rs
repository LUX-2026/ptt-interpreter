#![allow(unsafe_code)]
//! 进程内存口径：`phys_footprint`（Activity Monitor“内存”列同口径，含 Metal/GPU 共享缓冲）。
//!
//! 为什么不用 RSS：音频/推理缓冲主要落在 Metal 共享内存里，RSS 明显偏低而 footprint 更接近真实占用（X-07，待后续评估）。
//! `proc_pid_rusage(RUSAGE_INFO_V2)` 的 `ri_phys_footprint`：读自己或同用户子进程无需特权。

/// 进程 `pid` 的 `phys_footprint`（字节）。进程已退出/无权限/调用失败返回 `None`。
pub fn process_phys_footprint(pid: u32) -> Option<u64> {
    let pid = libc::c_int::try_from(pid).ok()?;
    let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
    let rc = unsafe {
        libc::proc_pid_rusage(
            pid,
            libc::RUSAGE_INFO_V2,
            (&mut info as *mut libc::rusage_info_v2).cast::<libc::rusage_info_t>(),
        )
    };
    (rc == 0 && info.ri_phys_footprint > 0).then_some(info.ri_phys_footprint)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_process_footprint_is_positive_and_dead_pid_is_none() {
        let me = process_phys_footprint(std::process::id());
        assert!(me.is_some_and(|b| b > 1 << 20), "{me:?}");
        assert_eq!(process_phys_footprint(u32::MAX - 1), None);
    }
}
