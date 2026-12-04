//! 启动顺序（见 docs/pitfalls.md）：
//!
//! 1. 拿锁（single-instance 插件已在 Builder 阶段保证，走到这里即持锁）；
//! 2. 读**旧**实例 pid 记录（必须在登记新记录**之前**读，调用方传入 `previous_instance`）；
//! 3. `startup_recovery`（持锁，一次，且必须在创建新会话之前）；
//! 4. 之后才允许 `session_start` 创建新会话（由命令触发，不在这里）。
//!
//! 本函数纯同步，进程查询/会话库均经 trait 注入；`lib.rs` 的 setup 在启动线程里调用一次。

use std::path::Path;

use ptt_core::session::instance::{decide_instance, InstanceDecision, PidRecord, ProcessControl};
use ptt_core::session::recovery::{ResumeOffer, StartupCtx};
use ptt_store::recovery::{startup_recovery, StartupReport as RecoveryReport};
use ptt_store::Store;

pub struct StartupInput {
    /// 被新记录覆盖前的旧实例 pid 记录（`register_instance` 的返回值）。
    pub previous_instance: Option<PidRecord>,
    pub my_pid: u32,
    pub now_ms: i64,
    /// 配置 `privacy.save_history`。
    pub save_history: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StartupReport {
    /// 旧记录指向的实例仍存活（single-instance 插件本应拦下；只告警，不阻断）。
    pub previous_instance_alive: bool,
    pub recovery: RecoveryReport,
}

/// 执行启动清理与恢复。失败不阻断启动（只体现在报告里）。
pub fn run_startup(
    input: &StartupInput,
    ctl: &mut dyn ProcessControl,
    store: &mut dyn Store,
) -> StartupReport {
    let mut rep = cleanup_instances(input, ctl);
    recover_sessions(input, store, &mut rep);
    rep
}

/// 步骤 2：旧实例告警。**不碰会话库**（调用方不应在这期间持着会话库锁）。
pub fn cleanup_instances(input: &StartupInput, ctl: &mut dyn ProcessControl) -> StartupReport {
    let mut rep = StartupReport::default();
    if let InstanceDecision::AlreadyRunning { .. } =
        decide_instance(input.previous_instance.as_ref(), input.my_pid, &*ctl)
    {
        rep.previous_instance_alive = true;
    }
    rep
}

/// 步骤 4：崩溃恢复（调用方持会话库锁；只做库操作，不睡眠）。
pub fn recover_sessions(input: &StartupInput, store: &mut dyn Store, rep: &mut StartupReport) {
    let ctx = StartupCtx::new(input.now_ms, true, input.save_history);
    rep.recovery = startup_recovery(store, &ctx);
}

/// WD-5 崩溃恢复行要指向的场次（N-1104）：优先有可恢复内容的 `OfferResume`；否则在
/// `marked_interrupted` 里取**仍存在**的第一个。`DiscardEmpty` 会在同一启动流程里删掉空场，
/// 若把已删 id 写进恢复行，「查看这一场」就会跳到无关旧场。
pub fn abnormal_recovery_target(
    store: &dyn Store,
    offers: &[ResumeOffer],
    marked_interrupted: &[i64],
) -> Option<(i64, u32)> {
    if let Some(o) = offers.first() {
        return Some((
            o.session_id,
            u32::try_from(o.utterances).unwrap_or(u32::MAX),
        ));
    }
    marked_interrupted.iter().find_map(|id| {
        store.get_session(*id).ok().map(|_| {
            let n = store.list_utterances(*id).len();
            (*id, u32::try_from(n).unwrap_or(u32::MAX))
        })
    })
}

/// 保留期清理的结果（只含计数，不含路径/文本）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RetentionOutcome {
    pub sessions_deleted: usize,
    pub sessions_purged: usize,
    /// 库里到期而被清掉的音频文件数（`audio_path` 到期 + 被清正文的会话）。
    pub audio_db_deleted: usize,
    /// 磁盘扫描发现过期/超上限而删的文件数。
    pub audio_disk_deleted: usize,
    /// 删不掉/被安全检查拒绝的残留类别（空 = 干净）。
    pub residual: Vec<String>,
}

/// 刚写过的音频视为“正在使用”的窗口（R-C2）：采集线程可能仍在写它，不参与过期/总量清理。
const RECENT_WRITE_MS: i64 = 120_000;

/// 保留期清理（W-02）：历史到期会话（`privacy.retention_days`，默认 `null`=不自动清理，设了天数才清）、不保存会话的正文、
/// 库内音频引用到期，以及磁盘音频目录的“过期 + 总量上限”（`audio_retention_hours` / `audio_cache_mb`）。
/// 启动恢复之后与每次会话结束后各跑一次（幂等）。`session_active`：此刻仍有会话在跑——只做库侧到期清理，
/// 跳过磁盘扫描（R-C2，避免删到正在写的音频）；另外近 2 分钟内写过的文件一律按 `in_use` 保留。
/// 磁盘清理删掉的文件会同步清掉库里的 `audio_path`（R-B6，避免悬空引用）。失败只体现在残留类别里。
/// 调用方持有整把 store 锁（启动路径）；会话结束路径用 [`run_retention_sweep_shared`] 只在库操作时短暂持锁。
pub fn run_retention_sweep(
    cfg: &ptt_core::Config,
    audio_root: Option<&Path>,
    now_ms: i64,
    session_active: bool,
    store: &mut dyn Store,
) -> RetentionOutcome {
    let (mut out, db_paths) = sweep_db(cfg, now_ms, store);
    let deleted = sweep_disk(cfg, audio_root, now_ms, session_active, &db_paths, &mut out);
    if !deleted.is_empty() {
        let _ = store.clear_audio_paths(&deleted);
    }
    out
}

/// 同 [`run_retention_sweep`]，但不整段持锁：库侧清理与“清悬空引用”各自短暂持锁，目录扫描/删文件在锁外
/// （R-B6：会话结束时到期会话多、文件多也不卡住别的库操作；调用方应放在后台线程）。
pub fn run_retention_sweep_shared(
    cfg: &ptt_core::Config,
    audio_root: Option<&Path>,
    now_ms: i64,
    session_active: bool,
    store: &super::SharedStore,
) -> RetentionOutcome {
    let lock = || {
        store
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    let (mut out, db_paths) = sweep_db(cfg, now_ms, &mut **lock());
    let deleted = sweep_disk(cfg, audio_root, now_ms, session_active, &db_paths, &mut out);
    if !deleted.is_empty() {
        let _ = lock().clear_audio_paths(&deleted);
    }
    out
}

/// 库侧到期清理；返回结果骨架与库里到期的音频路径（文件尚未删）。
fn sweep_db(
    cfg: &ptt_core::Config,
    now_ms: i64,
    store: &mut dyn Store,
) -> (RetentionOutcome, Vec<String>) {
    use ptt_store::retention::{sweep, FixedClock, RetentionPolicy};
    let policy = RetentionPolicy::from_config(cfg);
    let rep = sweep(store, &FixedClock(now_ms), &policy);
    let out = RetentionOutcome {
        sessions_deleted: rep.sessions_deleted,
        sessions_purged: rep.sessions_purged,
        audio_db_deleted: rep.audio_paths.len(),
        ..RetentionOutcome::default()
    };
    (out, rep.audio_paths)
}

/// 删库侧到期的文件 + 磁盘扫描的过期/超总量文件；返回磁盘扫描删掉的路径（用来清库里的引用）。
fn sweep_disk(
    cfg: &ptt_core::Config,
    audio_root: Option<&Path>,
    now_ms: i64,
    session_active: bool,
    db_paths: &[String],
    out: &mut RetentionOutcome,
) -> Vec<String> {
    use ptt_core::session::retention::{plan_audio_cleanup, AudioRetention};
    out.residual
        .extend(super::privacy_svc::delete_audio_files(audio_root, db_paths));
    let Some(root) = audio_root.filter(|_| !session_active) else {
        return Vec::new();
    };
    let mut files = scan_audio_dir(root);
    for f in &mut files {
        f.in_use = now_ms.saturating_sub(f.ts_ms) < RECENT_WRITE_MS;
    }
    let plan = plan_audio_cleanup(&files, now_ms, &AudioRetention::from_config(cfg));
    out.audio_disk_deleted = plan.delete.len();
    out.residual.extend(super::privacy_svc::delete_audio_files(
        Some(root),
        &plan.delete,
    ));
    plan.delete
}

/// 扫描音频目录下的普通文件（不跟随符号链接）。`in_use` 由调用方按“近期写入”标注。
fn scan_audio_dir(root: &Path) -> Vec<ptt_core::session::retention::AudioFile> {
    walkdir::WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .filter_map(|e| {
            let md = e.metadata().ok()?;
            let ts = md
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?;
            Some(ptt_core::session::retention::AudioFile {
                path: e.path().to_string_lossy().into_owned(),
                ts_ms: i64::try_from(ts.as_millis()).ok()?,
                bytes: md.len(),
                in_use: false,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ptt_core::session::instance::{ProcError, ProcInfo};
    use ptt_store::model::{ChainKind, NewSession, NewUtterance, Tier};
    use ptt_store::{MemoryStore, Store};
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Procs {
        alive: HashMap<u32, ProcInfo>,
        terminated: Vec<u32>,
    }
    impl ProcessControl for Procs {
        fn probe(&self, pid: u32) -> Option<ProcInfo> {
            self.alive.get(&pid).cloned()
        }
        fn terminate(&mut self, pid: u32) -> Result<(), ProcError> {
            self.terminated.push(pid);
            self.alive.remove(&pid);
            Ok(())
        }
        fn kill(&mut self, pid: u32) -> Result<(), ProcError> {
            self.alive.remove(&pid);
            Ok(())
        }
    }
    fn rec(pid: u32, name: &str, t: i64) -> PidRecord {
        PidRecord {
            pid,
            name: name.into(),
            started_at_ms: t,
        }
    }
    fn info(name: &str, t: i64) -> ProcInfo {
        ProcInfo {
            name: name.into(),
            started_at_ms: t,
        }
    }
    fn new_session() -> NewSession {
        NewSession {
            started_at: 1,
            preset: "careful".into(),
            tier: Tier::B,
            peer_lang: "en".into(),
            my_lang: "zh".into(),
            title: None,
            no_save: false,
        }
    }
    #[test]
    fn abnormal_recovery_target_skips_a_discarded_empty_session() {
        let mut store = MemoryStore::new();
        let kept = store.create_session(new_session()).unwrap();
        let empty = store.create_session(new_session()).unwrap();
        store.delete_session(empty).unwrap();
        // N-1104：被 DiscardEmpty 删掉的空场即使排在前面，也不能成为恢复行目标。
        assert_eq!(
            abnormal_recovery_target(&store, &[], &[empty, kept]),
            Some((kept, 0))
        );
        assert_eq!(
            abnormal_recovery_target(&store, &[], &[empty]),
            None,
            "没有仍存在的场次就不写恢复行"
        );
    }

    #[test]
    fn previous_instance_still_alive_is_reported_but_does_not_block() {
        let mut procs = Procs::default();
        procs.alive.insert(100, info("ptt-app", 1_000));
        let mut store = MemoryStore::new();
        let rep = run_startup(
            &StartupInput {
                previous_instance: Some(rec(100, "ptt-app", 1_000)),
                my_pid: 300,
                now_ms: 10_000,
                save_history: true,
            },
            &mut procs,
            &mut store,
        );
        assert!(rep.previous_instance_alive);
    }

    #[test]
    fn retention_sweep_deletes_expired_sessions_and_disk_audio_but_keeps_fresh() {
        let dir = tempfile::tempdir().unwrap();
        let audio = dir.path().join("audio");
        std::fs::create_dir_all(&audio).unwrap();
        let old = audio.join("old.wav");
        let fresh = audio.join("fresh.wav");
        std::fs::write(&old, b"x").unwrap();
        std::fs::write(&fresh, b"x").unwrap();
        let mut store = MemoryStore::default();
        let id = store.create_session(new_session()).unwrap(); // started_at = 1（远古）
        store.end_session(id, 2).unwrap();
        let mut cfg = ptt_core::Config::default();
        cfg = cfg_with(&cfg, "privacy", "retention_days", serde_json::json!(90));
        // 把 old 的 mtime 拨到 48 小时前（默认音频保留 24 小时）。
        let old_time = std::time::SystemTime::now() - std::time::Duration::from_secs(48 * 3600);
        std::fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(old_time)
            .unwrap();
        let now = i64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis(),
        )
        .unwrap();
        let out = run_retention_sweep(&cfg, Some(&audio), now, false, &mut store);
        assert_eq!(out.audio_disk_deleted, 1);
        assert!(!old.exists() && fresh.exists());
        assert!(out.residual.is_empty(), "{:?}", out.residual);
        // 历史：会话 ended_at=2 远早于 90 天前 → 被删。
        assert_eq!(out.sessions_deleted, 1);
        assert!(store.list_sessions().is_empty());
    }

    fn now_unix_ms() -> i64 {
        i64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis(),
        )
        .unwrap()
    }

    /// R-C2：此刻仍有会话在跑时只做库侧清理，不扫磁盘（即便文件早已过期）。
    #[test]
    fn retention_sweep_skips_disk_scan_while_a_session_is_active() {
        let dir = tempfile::tempdir().unwrap();
        let audio = dir.path().join("audio");
        std::fs::create_dir_all(&audio).unwrap();
        let old = audio.join("old.wav");
        std::fs::write(&old, b"x").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(72 * 3600))
            .unwrap();
        let mut store = MemoryStore::default();
        let out = run_retention_sweep(
            &ptt_core::Config::default(),
            Some(&audio),
            now_unix_ms(),
            true,
            &mut store,
        );
        assert_eq!(out.audio_disk_deleted, 0);
        assert!(old.exists());
    }

    /// R-C2：近 2 分钟写过的文件按 in_use 保留，哪怕总量已超上限（稀疏大文件，不占真实磁盘）。
    #[test]
    fn retention_sweep_keeps_recently_written_files_even_over_the_cap() {
        let dir = tempfile::tempdir().unwrap();
        let audio = dir.path().join("audio");
        std::fs::create_dir_all(&audio).unwrap();
        let live = audio.join("live.wav");
        std::fs::File::create(&live)
            .unwrap()
            .set_len(150 * 1024 * 1024)
            .unwrap();
        let cfg = cfg_with(
            &ptt_core::Config::default(),
            "privacy",
            "audio_cache_mb",
            serde_json::json!(100),
        );
        let mut store = MemoryStore::default();
        let out = run_retention_sweep(&cfg, Some(&audio), now_unix_ms(), false, &mut store);
        assert_eq!(out.audio_disk_deleted, 0);
        assert!(live.exists(), "正在写的文件不因总量上限被删");
    }

    /// R-B6：磁盘清理删了文件，库里对应的 audio_path 同步清掉（不留悬空引用）；共享锁版本行为一致。
    #[test]
    fn retention_sweep_clears_dangling_audio_refs_in_the_store() {
        let dir = tempfile::tempdir().unwrap();
        let audio = dir.path().join("audio");
        std::fs::create_dir_all(&audio).unwrap();
        let old = audio.join("old.wav");
        std::fs::write(&old, b"x").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(72 * 3600))
            .unwrap();
        let mut store = MemoryStore::default();
        let sid = store.create_session(new_session()).unwrap();
        let mut u = NewUtterance::new(sid, ChainKind::Listen, "k", now_unix_ms());
        u.audio_path = Some(old.to_string_lossy().into_owned());
        store.add_utterance(u).unwrap();
        let shared: super::super::SharedStore = Mutex::new(Box::new(store));
        let out = run_retention_sweep_shared(
            &ptt_core::Config::default(),
            Some(&audio),
            now_unix_ms(),
            false,
            &shared,
        );
        assert_eq!(out.audio_disk_deleted, 1);
        assert!(!old.exists());
        let g = shared.lock().unwrap();
        assert!(g
            .list_utterances(sid)
            .iter()
            .all(|u| u.audio_path.is_none()));
    }

    fn cfg_with(
        base: &ptt_core::Config,
        sect: &str,
        key: &str,
        v: serde_json::Value,
    ) -> ptt_core::Config {
        let mut root = base.as_value().clone();
        root[sect][key] = v;
        ptt_core::Config::from_value(root).unwrap()
    }

    #[test]
    fn retention_sweep_keeps_everything_when_history_is_forever_and_files_are_fresh() {
        let dir = tempfile::tempdir().unwrap();
        let audio = dir.path().join("audio");
        std::fs::create_dir_all(&audio).unwrap();
        std::fs::write(audio.join("a.wav"), b"x").unwrap();
        let mut store = MemoryStore::default();
        let id = store.create_session(new_session()).unwrap();
        store.end_session(id, 2).unwrap();
        let cfg = cfg_with(
            &ptt_core::Config::default(),
            "privacy",
            "retention_days",
            serde_json::Value::Null,
        );
        let now = i64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis(),
        )
        .unwrap();
        let out = run_retention_sweep(&cfg, Some(&audio), now, false, &mut store);
        assert_eq!(out, RetentionOutcome::default());
        assert!(audio.join("a.wav").exists());
        assert_eq!(store.list_sessions().len(), 1);
    }
}
