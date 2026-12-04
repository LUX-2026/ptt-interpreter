//! 识别落盘仓（N-286，ADR-0008）：识别队列满的段、识别失败的段，把 16kHz 单声道 PCM 存下来，供后台补识别与用户“重新识别”。
//!
//! - 有目录 → 每句一个 `<utt>.pcm`（f32 小端原始样本）；目录在 [`SpillStore::open`] 时清空（上次运行遗留的句子其状态机上下文已不在）。
//! - 无目录（测试/数据目录不可用）、队列积压或写盘失败 → 退回内存保存，**不丢音频**。
//! - 只存音频，不含任何文本；日志只写 utt 序号与大小。
//!
//! P2-23：`put` 不再在调用线程（识别完成/来帧任务）里做编码与 `fs::write`——慢盘会卡住整条帧接收链。
//! 现在只把样本放进共享内存并按 utt 投递到**有界队列**，由专用写线程落盘；写完前 `get` 从内存读，
//! 写完才移除内存副本。队列满/写盘失败按既有“退回内存”路径处理，音频仍可被 `get` 取到。

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{sync_channel, Receiver, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, PoisonError};

/// 落盘队列容量（utt 通知，样本本体在共享内存里）。
const WRITE_QUEUE: usize = 64;

/// 共享状态：样本、墓碑、代数。写线程与调用线程共用。
#[derive(Default)]
struct Shared {
    /// utt → (修订号, 样本)。写入成功且修订号未变才移除；写失败/队列满时它就是内存兜底。
    mem: HashMap<u64, (u64, Vec<f32>)>,
    /// `remove()` 的墓碑：写线程看到就跳过/删掉迟到文件，`get` 也按不存在处理。
    canceled: HashSet<u64>,
    /// `clear()` 代数：清空后旧任务一律作废（含正在写的）。
    epoch: u64,
    next_rev: u64,
}

struct SpillJob {
    utt: Option<u64>,
    rev: u64,
    epoch: u64,
    /// 测试用：写线程处理完这一条后回执（不参与线上逻辑）。
    ack: Option<Sender<()>>,
}

/// 落盘仓。
pub(super) struct SpillStore {
    dir: Option<PathBuf>,
    shared: Arc<Mutex<Shared>>,
    tx: Option<SyncSender<SpillJob>>,
}

impl SpillStore {
    /// 打开（并清空）落盘目录；`None` = 纯内存。
    pub(super) fn open(dir: Option<PathBuf>) -> Self {
        Self::open_with_gate(dir, None)
    }

    /// `gate`：测试注入的“慢盘”闸门，写线程处理第一条任务前阻塞，直到测试放行。
    fn open_with_gate(dir: Option<PathBuf>, gate: Option<Receiver<()>>) -> Self {
        if let Some(d) = &dir {
            let _ = std::fs::remove_dir_all(d);
            if let Err(e) = std::fs::create_dir_all(d) {
                tracing::warn!(target: "ptt::listen", err = %e, "asr spill dir unavailable, keep in memory");
            }
        }
        let shared = Arc::new(Mutex::new(Shared {
            next_rev: 1,
            ..Shared::default()
        }));
        let tx = dir.as_ref().map(|d| {
            let (tx, rx) = sync_channel::<SpillJob>(WRITE_QUEUE);
            let dir = d.clone();
            let shared = Arc::clone(&shared);
            let mut gate = gate;
            let spawned = std::thread::Builder::new()
                .name("ptt-spill-writer".into())
                .spawn(move || {
                    // 测试“慢盘”注入：只卡第一条，验证 `put` 不等待写盘。
                    if let Some(g) = gate.take() {
                        let _ = g.recv();
                    }
                    while let Ok(job) = rx.recv() {
                        if let Some(utt) = job.utt {
                            write_one(&dir, &shared, utt, job.rev, job.epoch);
                        }
                        if let Some(ack) = job.ack {
                            let _ = ack.send(());
                        }
                    }
                });
            if let Err(e) = spawned {
                tracing::warn!(target: "ptt::listen", err = %e, "asr spill writer spawn failed, keep in memory");
            }
            tx
        });
        Self { dir, shared, tx }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn path(&self, utt: u64) -> Option<PathBuf> {
        self.dir.as_ref().map(|d| d.join(format!("{utt}.pcm")))
    }

    /// 保存一句的音频（P2-23：调用线程只登记 + 投递，不在本线程编码/写盘）。
    pub(super) fn put(&mut self, utt: u64, pcm: Vec<f32>) {
        let (rev, epoch) = {
            let mut g = self.lock();
            g.canceled.remove(&utt);
            let rev = g.next_rev;
            g.next_rev = g.next_rev.wrapping_add(1);
            let epoch = g.epoch;
            g.mem.insert(utt, (rev, pcm));
            (rev, epoch)
        };
        let Some(tx) = &self.tx else {
            return;
        };
        let job = SpillJob {
            utt: Some(utt),
            rev,
            epoch,
            ack: None,
        };
        // 队列满（磁盘跟不上）：样本已留在内存，`get` 仍可读；不阻塞帧任务（有界队列即上限）。
        if let Err(TrySendError::Full(_)) = tx.try_send(job) {
            tracing::warn!(target: "ptt::listen", utt, "asr spill queue full, keep in memory");
        }
    }

    /// 读出一句的音频（不删除）；没有 → `None`。写完前从内存取，写完从磁盘取。
    pub(super) fn get(&self, utt: u64) -> Option<Vec<f32>> {
        {
            let g = self.lock();
            if g.canceled.contains(&utt) {
                return None;
            }
            if let Some((_, v)) = g.mem.get(&utt) {
                return Some(v.clone());
            }
        }
        let bytes = std::fs::read(self.path(utt)?).ok()?;
        Some(
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| f32::from_le_bytes(*c))
                .collect(),
        )
    }

    /// 删除一句的音频（内存与磁盘）。
    pub(super) fn remove(&mut self, utt: u64) {
        {
            let mut g = self.lock();
            g.mem.remove(&utt);
            g.canceled.insert(utt);
        }
        if let Some(p) = self.path(utt) {
            let _ = std::fs::remove_file(p);
        }
    }

    /// 全部清掉（会话结束/暂停作废）。
    pub(super) fn clear(&mut self) {
        {
            let mut g = self.lock();
            g.epoch = g.epoch.wrapping_add(1);
            g.mem.clear();
            g.canceled.clear();
        }
        if let Some(d) = &self.dir {
            if let Ok(rd) = std::fs::read_dir(d) {
                for e in rd.flatten() {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
    }

    #[cfg(test)]
    pub(super) fn on_disk(&self, utt: u64) -> bool {
        !self.lock().canceled.contains(&utt) && self.path(utt).is_some_and(|p| p.exists())
    }

    /// 测试用：等写线程把当前队列处理完（确定性同步点，不依赖墙钟）。
    #[cfg(test)]
    pub(super) fn flush_wait(&self) {
        let Some(tx) = &self.tx else {
            return;
        };
        let (ack_tx, ack_rx) = std::sync::mpsc::channel();
        let job = SpillJob {
            utt: None,
            rev: 0,
            epoch: self.lock().epoch,
            ack: Some(ack_tx),
        };
        if tx.send(job).is_ok() {
            // 允许丢弃：写线程已退出时回执通道先断开，测试同步点等不到回执属预期
            let _ = ack_rx.recv();
        }
    }
}

/// 写线程体：把内存里的样本编码落盘；代数变化/墓碑/修订号已更新则跳过。
fn write_one(dir: &std::path::Path, shared: &Arc<Mutex<Shared>>, utt: u64, rev: u64, epoch: u64) {
    let pcm = {
        let g = shared.lock().unwrap_or_else(PoisonError::into_inner);
        if g.epoch != epoch || g.canceled.contains(&utt) {
            return;
        }
        match g.mem.get(&utt) {
            Some((r, v)) if *r == rev => v.clone(),
            _ => return,
        }
    };
    let mut bytes = Vec::with_capacity(pcm.len() * 4);
    for s in &pcm {
        bytes.extend_from_slice(&s.to_le_bytes());
    }
    let p = dir.join(format!("{utt}.pcm"));
    match std::fs::write(&p, bytes) {
        Ok(()) => {
            tracing::info!(target: "ptt::listen", utt, count = pcm.len(), "asr audio spilled to disk");
            let mut g = shared.lock().unwrap_or_else(PoisonError::into_inner);
            if g.epoch == epoch {
                if g.mem.get(&utt).is_some_and(|(r, _)| *r == rev) {
                    g.mem.remove(&utt);
                }
            } else {
                // clear() 已发生：这次写入迟到，删掉文件（数据作废）。
                let _ = std::fs::remove_file(&p);
            }
        }
        Err(e) => {
            // 写失败：内存副本留着兜底，不丢音频。
            tracing::warn!(target: "ptt::listen", utt, err = %e, "asr spill write failed, keep in memory");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("ptt-spill-test-{}-{tag}", std::process::id()))
    }

    #[test]
    fn roundtrip_on_disk_and_memory() {
        let dir = temp_dir("roundtrip");
        let mut s = SpillStore::open(Some(dir.clone()));
        s.put(3, vec![0.5, -0.25, 1.0]);
        // P2-23：写盘在专用线程；用确定性 flush 等它完成，不做墙钟等待。
        s.flush_wait();
        assert!(s.on_disk(3));
        assert_eq!(s.get(3), Some(vec![0.5, -0.25, 1.0]));
        s.remove(3);
        assert!(!s.on_disk(3));
        assert_eq!(s.get(3), None);
        s.put(4, vec![0.1]);
        s.clear();
        s.flush_wait();
        assert_eq!(s.get(4), None);
        // 重新打开会清空遗留文件（先等旧仓写线程落完盘，避免跨仓交错）
        s.put(5, vec![0.2]);
        s.flush_wait();
        let s2 = SpillStore::open(Some(dir.clone()));
        assert_eq!(s2.get(5), None);
        // 允许丢弃：临时文件/目录清理，失败不影响断言
        let _ = std::fs::remove_dir_all(dir);

        let mut m = SpillStore::open(None);
        m.put(1, vec![0.3]);
        assert_eq!(m.get(1), Some(vec![0.3]));
        m.remove(1);
        assert_eq!(m.get(1), None);
    }

    /// P2-23：写线程被“慢盘”卡住时，`put` 已返回且音频可读；放行后落盘。
    /// 旧实现 `put` 内同步 `fs::write`，第一条 `on_disk` 断言就会红（文件已在调用线程写出）。
    #[test]
    fn put_is_offloaded_and_memory_serves_until_disk_flush() {
        let dir = temp_dir("offload");
        let (gate_tx, gate_rx) = std::sync::mpsc::channel();
        let mut s = SpillStore::open_with_gate(Some(dir.clone()), Some(gate_rx));
        s.put(7, vec![0.5, -0.25, 1.0]);
        assert!(!s.on_disk(7), "put 不得在调用线程写盘（慢盘会卡住帧接收）");
        assert_eq!(
            s.get(7),
            Some(vec![0.5, -0.25, 1.0]),
            "写完前从内存读，音频不丢"
        );

        // 慢盘期间灌入超过队列容量的句子：不得阻塞、不得丢。
        for utt in 100..100 + (WRITE_QUEUE as u64) + 20 {
            s.put(utt, vec![utt as f32]);
        }
        for utt in 100..100 + (WRITE_QUEUE as u64) + 20 {
            assert_eq!(
                s.get(utt),
                Some(vec![utt as f32]),
                "慢盘/队列满时 utt {utt} 的音频必须仍可读"
            );
        }

        // 允许丢弃：测试放行写入门；写线程已退出时接收端已丢弃，放行失败不影响断言
        let _ = gate_tx.send(());
        s.flush_wait();
        assert!(s.on_disk(7), "放行后第一条应落盘");
        assert_eq!(s.get(7), Some(vec![0.5, -0.25, 1.0]));
        // 允许丢弃：临时文件/目录清理，失败不影响断言
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 清空后迟到的写入必须作废（代数变化）：不重建文件、`get` 返回 None。
    #[test]
    fn clear_invalidates_in_flight_writes() {
        let dir = temp_dir("clear");
        let (gate_tx, gate_rx) = std::sync::mpsc::channel();
        let mut s = SpillStore::open_with_gate(Some(dir.clone()), Some(gate_rx));
        s.put(9, vec![0.9]);
        s.clear();
        // 允许丢弃：测试放行写入门；写线程已退出时接收端已丢弃，放行失败不影响断言
        let _ = gate_tx.send(());
        s.flush_wait();
        assert!(!s.on_disk(9), "清空后迟到写入不得留下文件");
        assert_eq!(s.get(9), None);
        // 允许丢弃：临时文件/目录清理，失败不影响断言
        let _ = std::fs::remove_dir_all(dir);
    }
}
