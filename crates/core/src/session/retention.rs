//! 音频落盘保留的纯计算（privacy.audio_retention_hours / audio_cache_mb / no_save_session）。
//!
//! 与 `ptt-store::retention`（按库内 utterance.ts 清 audio_path）互补：这里面向“磁盘上的文件清单”，
//! 供启动清理、定时清理、“一键清除”使用；不做任何文件 IO，只返回要删的路径与原因计数。

use std::path::{Component, Path};

use crate::Config;

pub const MS_PER_HOUR: i64 = 3_600_000;
const MB: u64 = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioRetention {
    /// privacy.audio_retention_hours，默认 24，范围 1–168。
    pub hours: u32,
    /// privacy.audio_cache_mb，默认 500，范围 100–5000；超限删最旧。
    pub cache_mb: u32,
}

impl Default for AudioRetention {
    fn default() -> Self {
        Self {
            hours: 24,
            cache_mb: 500,
        }
    }
}

impl AudioRetention {
    /// 取自配置；缺失/越界回落默认。
    pub fn from_config(cfg: &Config) -> Self {
        let d = Self::default();
        let pick = |key: &str, lo: i64, hi: i64, dv: u32| {
            cfg.get_i64(key)
                .filter(|n| (lo..=hi).contains(n))
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(dv)
        };
        Self {
            hours: pick("privacy.audio_retention_hours", 1, 168, d.hours),
            cache_mb: pick("privacy.audio_cache_mb", 100, 5000, d.cache_mb),
        }
    }

    pub fn ttl_ms(&self) -> i64 {
        i64::from(self.hours) * MS_PER_HOUR
    }

    pub fn cap_bytes(&self) -> u64 {
        u64::from(self.cache_mb) * MB
    }
}

/// 磁盘上的一个落盘音频文件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioFile {
    pub path: String,
    /// 创建/最后写入时间（unix ms）。
    pub ts_ms: i64,
    pub bytes: u64,
    /// 属于仍在运行的会话，且仍需用于补识别：任何清理都不得删除。
    pub in_use: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CleanupPlan {
    pub delete: Vec<String>,
    pub expired: usize,
    pub over_cap: usize,
    /// 因 in_use 而保留的文件数（即便已过期/超限）。
    pub kept_in_use: usize,
}

/// 启动/定时清理：先删过期（年龄 >= ttl），再按总量上限从最旧删起。`in_use` 一律保留。
pub fn plan_audio_cleanup(files: &[AudioFile], now_ms: i64, ret: &AudioRetention) -> CleanupPlan {
    let mut plan = CleanupPlan::default();
    let ttl = ret.ttl_ms();
    let mut left: Vec<&AudioFile> = Vec::new();
    for f in files {
        if f.in_use {
            plan.kept_in_use += 1;
            left.push(f);
        } else if now_ms.saturating_sub(f.ts_ms) >= ttl {
            plan.delete.push(f.path.clone());
            plan.expired += 1;
        } else {
            left.push(f);
        }
    }
    let mut total: u64 = left.iter().map(|f| f.bytes).sum();
    let cap = ret.cap_bytes();
    if total > cap {
        let mut victims: Vec<&&AudioFile> = left.iter().filter(|f| !f.in_use).collect();
        victims.sort_by(|a, b| a.ts_ms.cmp(&b.ts_ms).then_with(|| a.path.cmp(&b.path)));
        for f in victims {
            if total <= cap {
                break;
            }
            total = total.saturating_sub(f.bytes);
            plan.delete.push(f.path.clone());
            plan.over_cap += 1;
        }
    }
    plan
}

/// “本场不保存”的解析：单场开关（`privacy.no_save_session` 或会前/会中用户切换）
/// 与全局 `privacy.save_history=false` 任一成立即不保存。
pub fn resolve_no_save(save_history: bool, no_save_session: bool, user_toggle: bool) -> bool {
    !save_history || no_save_session || user_toggle
}

/// 单个音频文件的处置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioDisposition {
    Keep,
    DeleteNow,
}

/// 句子音频的处置：
/// - 普通会话：保留到 TTL（供回放/补识别/崩溃恢复）；
/// - “不保存”会话：仅在识别未完成（积压补识别需要）时暂存，识别完成或会话结束立即删。
pub fn audio_disposition(
    no_save: bool,
    pending_asr: bool,
    session_ended: bool,
) -> AudioDisposition {
    if no_save && (session_ended || !pending_asr) {
        AudioDisposition::DeleteNow
    } else {
        AudioDisposition::Keep
    }
}

/// 一键清除的范围。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClearScope {
    /// 只清音频缓存。
    AudioOnly,
    /// 清音频 + 全部历史（会话、句子、纪要）。
    AudioAndHistory,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClearPlan {
    pub delete: Vec<String>,
    pub wipe_history: bool,
    /// 有运行中会话时清历史会误删正在写的数据：返回该标志，UI 需先结束会议。
    pub blocked_by_running: bool,
    pub kept_in_use: usize,
}

/// 一键清除计划。`running_session`：当前是否有运行中会话。
/// - 仅清音频：删除全部非 in_use 文件；
/// - 清历史：运行中会话时阻塞（不删任何东西），否则全部删除。
pub fn plan_clear(files: &[AudioFile], scope: ClearScope, running_session: bool) -> ClearPlan {
    if scope == ClearScope::AudioAndHistory && running_session {
        return ClearPlan {
            blocked_by_running: true,
            ..ClearPlan::default()
        };
    }
    let mut plan = ClearPlan {
        wipe_history: scope == ClearScope::AudioAndHistory,
        ..ClearPlan::default()
    };
    for f in files {
        if f.in_use && scope == ClearScope::AudioOnly {
            plan.kept_in_use += 1;
        } else {
            plan.delete.push(f.path.clone());
        }
    }
    plan
}

/// 删除前的路径安全检查：`root` 与 `path` 都必须是绝对路径，`path` 在 `root` 之内（且不等于 `root`），
/// 且不含 `..`。**相对路径一律拒绝**（更安全：不依赖进程 cwd）。纯词法判断，不解析符号链接：
/// app 层删除前须先 `canonicalize`（解析符号链接）路径与 root，再用本函数判定。
pub fn is_safe_audio_path(root: &Path, path: &Path) -> bool {
    if !root.is_absolute() || !path.is_absolute() {
        return false;
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return false;
    }
    path.starts_with(root) && path != root
}

/// 过滤出可安全删除的路径，同时返回被拒绝的数量（调用方记日志，不记路径之外的内容）。
pub fn filter_safe_paths(root: &Path, paths: &[String]) -> (Vec<String>, usize) {
    let mut ok = Vec::new();
    let mut rejected = 0;
    for p in paths {
        if is_safe_audio_path(root, Path::new(p)) {
            ok.push(p.clone());
        } else {
            rejected += 1;
        }
    }
    (ok, rejected)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(path: &str, ts: i64, mb: u64, in_use: bool) -> AudioFile {
        AudioFile {
            path: path.into(),
            ts_ms: ts,
            bytes: mb * MB,
            in_use,
        }
    }

    #[test]
    fn retention_defaults_and_config_bounds() {
        let r = AudioRetention::from_config(&Config::default());
        assert_eq!(r, AudioRetention::default());
        assert_eq!(r.ttl_ms(), 24 * MS_PER_HOUR);
        let mut v = Config::default().as_value().clone();
        v["privacy"]["audio_retention_hours"] = serde_json::json!(72);
        v["privacy"]["audio_cache_mb"] = serde_json::json!(200);
        let r = AudioRetention::from_config(&Config::from_value(v).unwrap());
        assert_eq!((r.hours, r.cache_mb), (72, 200));
    }

    #[test]
    fn retention_ttl_boundary_exactly_expired() {
        let ret = AudioRetention::default();
        let now = 100 * MS_PER_HOUR;
        let files = [
            f("edge", now - 24 * MS_PER_HOUR, 1, false),
            f("fresh", now - 24 * MS_PER_HOUR + 1, 1, false),
        ];
        let p = plan_audio_cleanup(&files, now, &ret);
        assert_eq!(p.delete, vec!["edge".to_string()]);
        assert_eq!((p.expired, p.over_cap), (1, 0));
    }

    #[test]
    fn retention_cap_deletes_oldest_first_and_stops_at_cap() {
        let ret = AudioRetention {
            hours: 24,
            cache_mb: 100,
        };
        let now = 10 * MS_PER_HOUR;
        let files = [
            f("c", now - 1, 40, false),
            f("a", now - 3, 40, false),
            f("b", now - 2, 40, false),
        ];
        let p = plan_audio_cleanup(&files, now, &ret);
        assert_eq!(p.delete, vec!["a".to_string()]); // 120MB -> 80MB 即停
        assert_eq!(p.over_cap, 1);
    }

    #[test]
    fn retention_in_use_is_never_deleted_even_when_expired_or_over_cap() {
        let ret = AudioRetention {
            hours: 1,
            cache_mb: 100,
        };
        let now = 1_000 * MS_PER_HOUR;
        let files = [f("live", 0, 200, true), f("old", 0, 1, false)];
        let p = plan_audio_cleanup(&files, now, &ret);
        assert_eq!(p.delete, vec!["old".to_string()]);
        assert_eq!(p.kept_in_use, 1);
    }

    #[test]
    fn retention_empty_and_overflow_safe() {
        let p = plan_audio_cleanup(&[], 0, &AudioRetention::default());
        assert_eq!(p, CleanupPlan::default());
        let files = [f("x", i64::MIN, 1, false)];
        let p = plan_audio_cleanup(&files, i64::MAX, &AudioRetention::default());
        assert_eq!(p.delete.len(), 1); // saturating，不 panic
    }

    #[test]
    fn retention_no_save_resolution_any_source_wins() {
        assert!(!resolve_no_save(true, false, false));
        assert!(resolve_no_save(false, false, false));
        assert!(resolve_no_save(true, true, false));
        assert!(resolve_no_save(true, false, true));
    }

    #[test]
    fn retention_no_save_audio_only_kept_while_asr_pending() {
        use AudioDisposition::*;
        assert_eq!(audio_disposition(true, true, false), Keep);
        assert_eq!(audio_disposition(true, false, false), DeleteNow);
        assert_eq!(audio_disposition(true, true, true), DeleteNow);
        assert_eq!(audio_disposition(false, false, true), Keep);
        assert_eq!(audio_disposition(false, true, false), Keep);
    }

    #[test]
    fn retention_clear_audio_only_keeps_in_use() {
        let files = [f("a", 1, 1, false), f("live", 1, 1, true)];
        let p = plan_clear(&files, ClearScope::AudioOnly, true);
        assert_eq!(p.delete, vec!["a".to_string()]);
        assert_eq!(
            (p.kept_in_use, p.wipe_history, p.blocked_by_running),
            (1, false, false)
        );
    }

    #[test]
    fn retention_clear_history_blocked_while_running_else_deletes_all() {
        let files = [f("a", 1, 1, false), f("b", 1, 1, true)];
        let blocked = plan_clear(&files, ClearScope::AudioAndHistory, true);
        assert!(blocked.blocked_by_running && blocked.delete.is_empty() && !blocked.wipe_history);
        let ok = plan_clear(&files, ClearScope::AudioAndHistory, false);
        assert!(ok.wipe_history && !ok.blocked_by_running);
        assert_eq!(ok.delete.len(), 2);
    }

    #[test]
    fn retention_path_safety_rejects_traversal_and_outsiders() {
        let root = Path::new("/data/audio");
        assert!(is_safe_audio_path(root, Path::new("/data/audio/s1/a.wav")));
        assert!(!is_safe_audio_path(root, Path::new("/data/audio")));
        assert!(!is_safe_audio_path(root, Path::new("/data/audio/../x")));
        assert!(!is_safe_audio_path(root, Path::new("/etc/passwd")));
        assert!(!is_safe_audio_path(root, Path::new("/data/audio2/a.wav")));
        // 相对路径一律拒绝（含看似在 root 下的相对子路径、以及相对 root）
        assert!(!is_safe_audio_path(root, Path::new("s1/a.wav")));
        assert!(!is_safe_audio_path(root, Path::new("data/audio/s1/a.wav")));
        assert!(!is_safe_audio_path(
            Path::new("audio"),
            Path::new("audio/a.wav")
        ));
        let (ok, rej) = filter_safe_paths(
            root,
            &[
                "/data/audio/a.wav".into(),
                "/tmp/b.wav".into(),
                "../c".into(),
            ],
        );
        assert_eq!((ok, rej), (vec!["/data/audio/a.wav".to_string()], 2));
    }
}
