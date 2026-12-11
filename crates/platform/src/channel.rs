use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::broadcast::{self, error::RecvError};

#[derive(Debug, Default)]
pub struct DropCounter(AtomicU64);

impl DropCounter {
    pub fn add(&self, n: u64) {
        self.0.fetch_add(n, Ordering::Relaxed);
    }
    pub fn get(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

pub async fn recv_frame<T: Clone>(
    rx: &mut broadcast::Receiver<T>,
    dropped: &DropCounter,
) -> Option<T> {
    loop {
        match rx.recv().await {
            Ok(v) => return Some(v),
            Err(RecvError::Lagged(n)) => dropped.add(n),
            Err(RecvError::Closed) => return None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recv<T> {
    Event(T),
    /// 事件已丢失：收到后必须调用 state() 读取最新状态。
    Snapshot,
    Closed,
}

/// 收到 `Snapshot` 后必须调用 state() 读最新状态。
pub async fn recv_event<T: Clone>(rx: &mut broadcast::Receiver<T>) -> Recv<T> {
    match rx.recv().await {
        Ok(v) => Recv::Event(v),
        Err(RecvError::Lagged(_)) => Recv::Snapshot,
        Err(RecvError::Closed) => Recv::Closed,
    }
}
