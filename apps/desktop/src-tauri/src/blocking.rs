//! 在 async 任务里做“可能阻塞”的同步工作（SQLite 写、虚拟麦 `open()`）而不占死 tokio worker。
//!
//! 多线程运行时（生产：Tauri 的 tokio）→ `block_in_place`：当前 worker 把其上排队的其他任务让给别的 worker，
//! 所以取消键/热键 tick/其他 actor 不会因为这一次慢写被拖住；语义与直接调用完全一致（同步返回结果，不改变顺序）。
//! 单线程运行时（`#[tokio::test]` 默认）或没有运行时 → 直接在当前线程执行（`block_in_place` 在那里会 panic）。
//! 测试里因此看不到差别：这一层的行为由 [`tests`] 里的多线程用例验证。

use tokio::runtime::{Handle, RuntimeFlavor};

/// 同步执行 `f`；在多线程运行时里先让出当前 worker（见模块文档）。
pub fn run_blocking<R>(f: impl FnOnce() -> R) -> R {
    match Handle::try_current() {
        Ok(h) if h.runtime_flavor() == RuntimeFlavor::MultiThread => tokio::task::block_in_place(f),
        _ => f(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn runs_inline_without_runtime_and_on_current_thread_runtime() {
        assert_eq!(run_blocking(|| 7), 7);
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        assert_eq!(rt.block_on(async { run_blocking(|| 8) }), 8);
    }

    /// 在多线程运行时里，一个任务长时间 `run_blocking` 时，同一 worker 上排队的另一个任务仍能运行。
    #[test]
    fn multi_thread_blocking_call_does_not_starve_other_tasks() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_time()
            .build()
            .unwrap();
        let ran = Arc::new(AtomicBool::new(false));
        let ran2 = Arc::clone(&ran);
        rt.block_on(async move {
            let blocker = tokio::spawn(async {
                run_blocking(|| std::thread::sleep(Duration::from_millis(300)));
            });
            tokio::time::sleep(Duration::from_millis(30)).await; // 让 blocker 先进入阻塞段
            let other = tokio::spawn(async move { ran2.store(true, Ordering::SeqCst) });
            // 单 worker：若不让出，`other` 要等 300ms 阻塞结束才可能跑；让出后很快跑完。
            tokio::time::timeout(Duration::from_millis(150), other)
                .await
                .expect("other task starved by blocking call")
                .unwrap();
            blocker.await.unwrap();
        });
        assert!(ran.load(Ordering::SeqCst));
    }
}
