//! 界面记忆状态服务（V2-1A，07 §G05）：`state.json.ui` 的读写，命令 `ui_state_get` / `ui_state_set` 的后端。
//!
//! - 内存为准、写回落盘：`set` 先在内存副本上过白名单校验（`ptt_core::ui_state`），成功才落盘；落盘失败不回滚内存
//!   （界面记忆是"尽力而为"，不能因磁盘问题让设置页切不了标签），记一条不含取值的告警。
//! - 写 `state.json` 是"读-改-写"，且 `quick_mru` 也写同一个文件：两者共用 [`STATE_FILE_LOCK`]，互不丢更新；
//!   写回时只动 `ui` 键，其余键（`benchmark`/`tier`/`quick_mru`/`selftest`/`record`/…）原样保留。
//! - 不进 `config.json`、不进导出（C-9）。取不到数据目录时只记内存。

use std::path::PathBuf;
use std::sync::Mutex;

use ptt_core::ui_state::{UiState, UiStateError};
use ptt_core::{AppError, ErrorCode};
use serde_json::{json, Value};

/// 所有对 `state.json` 的读-改-写共用的锁（`quick_mru` 与 `ui` 都在里面）。
pub static STATE_FILE_LOCK: Mutex<()> = Mutex::new(());

/// 自动切换系统默认输入的原麦记录（票 16）：`state.json auto_default_input`。
/// 与 `ui`/`quick_mru`/`selftest` 共用文件与锁；只动自己这个键，其余原样保留。
pub struct SavedDefaultInputFile {
    path: Option<PathBuf>,
}

impl SavedDefaultInputFile {
    pub fn new(path: Option<PathBuf>) -> Self {
        Self { path }
    }
}

impl ptt_platform::SavedDefaultInputStore for SavedDefaultInputFile {
    fn load(&self) -> Option<ptt_platform::SavedDefaultInput> {
        let path = self.path.as_ref()?;
        let _guard = STATE_FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let v: Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
        serde_json::from_value(v.get("auto_default_input")?.clone()).ok()
    }

    fn save(&self, saved: Option<&ptt_platform::SavedDefaultInput>) {
        let Some(path) = &self.path else {
            return;
        };
        let _guard = STATE_FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut root = std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        match saved {
            Some(s) => match serde_json::to_value(s) {
                Ok(v) => root["auto_default_input"] = v,
                Err(e) => {
                    tracing::warn!(target: "ptt::app", err = %e, "auto default input record encode failed");
                    return;
                }
            },
            None => {
                if let Some(o) = root.as_object_mut() {
                    o.remove("auto_default_input");
                }
            }
        }
        let text = serde_json::to_string_pretty(&root).unwrap_or_default();
        if let Err(e) = ptt_platform::fs_perm::write_atomic_private(path, text.as_bytes()) {
            tracing::warn!(target: "ptt::app", err = %e, "auto default input record write failed");
        }
    }
}

pub struct UiStateService {
    path: Option<PathBuf>,
    mem: Mutex<UiState>,
}

impl UiStateService {
    /// `path` = `state.json` 路径（取不到数据目录时为 None：只记内存）。文件缺失/损坏按默认。
    pub fn open(path: Option<PathBuf>) -> Self {
        let ui = path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .map(|v| UiState::from_state(&v))
            .unwrap_or_default();
        Self {
            path,
            mem: Mutex::new(ui),
        }
    }

    fn mem(&self) -> std::sync::MutexGuard<'_, UiState> {
        self.mem.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn get(&self) -> UiState {
        self.mem().clone()
    }

    /// 合并补丁（白名单）。未知键 → `invalid_key:<键>`；取值不对 → `invalid_value:<键>`；失败时一个字都不生效。
    pub fn set(&self, patch: &Value) -> Result<UiState, AppError> {
        let mut g = self.mem();
        g.apply_patch(patch).map_err(|e| {
            let detail = match &e {
                UiStateError::NotObject => "invalid_patch".to_string(),
                other => other.to_string(),
            };
            AppError::with_detail(ErrorCode::Internal, detail)
        })?;
        let snapshot = g.clone();
        // 持内存锁写盘：同一时刻只有一个写者，且文件内容与内存一致。
        self.persist(&snapshot);
        Ok(snapshot)
    }

    /// 停止记录时后端写 `record.last_receipt{count,duration_s,ended_at}`（G05/G07，供“已保存 38 句·41 分钟”）。
    /// 不经 `ui_state_set`、不动其余键；取不到数据目录/写失败只记告警。
    pub fn write_record_receipt(&self, count: u32, duration_s: u32, ended_at: i64) {
        let Some(path) = &self.path else {
            return;
        };
        let _guard = STATE_FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut root = std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        root["record"] = json!({"last_receipt": {"count": count, "duration_s": duration_s, "ended_at": ended_at}});
        let text = serde_json::to_string_pretty(&root).unwrap_or_default();
        if let Err(e) = ptt_platform::fs_perm::write_atomic_private(path, text.as_bytes()) {
            tracing::warn!(target: "ptt::app", err = %e, "record receipt write failed");
        }
    }

    /// 写 `recovery.last_abnormal{count,at,session_id}`（WD-5）：启动恢复发现异常中断时后端写；
    /// 不经 `ui_state_set`、不动其余键；没有数据目录/写失败只记告警。
    pub fn write_recovery_abnormal(
        &self,
        count: u32,
        at: i64,
        session_id: Option<i64>,
        run_restored: bool,
    ) {
        let Some(path) = &self.path else {
            return;
        };
        let _guard = STATE_FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut root = std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        let mut rec = root
            .get("recovery")
            .cloned()
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        rec["last_abnormal"] = json!({"count": count, "at": at, "session_id": session_id, "run_restored": run_restored});
        root["recovery"] = rec;
        let text = serde_json::to_string_pretty(&root).unwrap_or_default();
        if let Err(e) = ptt_platform::fs_perm::write_atomic_private(path, text.as_bytes()) {
            tracing::warn!(target: "ptt::app", err = %e, "recovery abnormal write failed");
        }
    }

    /// 读 `recovery.last_abnormal`；缺失/类型不对 = `None`。
    pub fn read_recovery_abnormal(&self) -> Option<Value> {
        let path = self.path.as_ref()?;
        let _guard = STATE_FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let v: Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
        v.get("recovery")?
            .get("last_abnormal")
            .cloned()
            .filter(Value::is_object)
    }

    /// 清除 `recovery.last_abnormal`（同一场只提示一次）；其余键原样保留。
    pub fn clear_recovery_abnormal(&self) {
        let Some(path) = &self.path else {
            return;
        };
        let _guard = STATE_FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut root = std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        if let Some(rec) = root.get_mut("recovery").and_then(Value::as_object_mut) {
            rec.remove("last_abnormal");
        }
        let text = serde_json::to_string_pretty(&root).unwrap_or_default();
        if let Err(e) = ptt_platform::fs_perm::write_atomic_private(path, text.as_bytes()) {
            tracing::warn!(target: "ptt::app", err = %e, "recovery abnormal clear failed");
        }
    }

    /// 写 `selftest.last`（G22/G05）：自测完成时后端直接写，不经 `ui_state_set`，不动其余键；没有数据目录/写失败只记告警。
    pub fn write_selftest_last(&self, last: &Value) {
        let Some(path) = &self.path else {
            return;
        };
        let _guard = STATE_FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut root = std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        let mut st = root
            .get("selftest")
            .cloned()
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        st["last"] = last.clone();
        root["selftest"] = st;
        let text = serde_json::to_string_pretty(&root).unwrap_or_default();
        if let Err(e) = ptt_platform::fs_perm::write_atomic_private(path, text.as_bytes()) {
            tracing::warn!(target: "ptt::app", err = %e, "selftest last write failed");
        }
    }

    /// 读 `selftest.last`；缺失/类型不对 = `None`。
    pub fn read_selftest_last(&self) -> Option<Value> {
        let path = self.path.as_ref()?;
        let _guard = STATE_FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let v: Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
        v.get("selftest")?
            .get("last")
            .cloned()
            .filter(Value::is_object)
    }

    fn persist(&self, ui: &UiState) {
        let Some(path) = &self.path else {
            return;
        };
        let _guard = STATE_FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut root = std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        ui.write_into(&mut root);
        let text = serde_json::to_string_pretty(&root).unwrap_or_default();
        if let Err(e) = ptt_platform::fs_perm::write_atomic_private(path, text.as_bytes()) {
            tracing::warn!(target: "ptt::app", err = %e, "ui_state write failed");
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn ui_state_roundtrips_through_state_json_and_keeps_other_keys() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state.json");
        std::fs::write(
            &p,
            r#"{"state_version":1,"tier":"B","quick_mru":[{"id":"x"}]}"#,
        )
        .unwrap();
        let s = UiStateService::open(Some(p.clone()));
        assert_eq!(s.get(), UiState::default());
        let got = s
            .set(&json!({"settings_tab": "keys", "close_hint_seen": true, "hints_seen": ["h1"]}))
            .unwrap();
        assert_eq!(got.settings_tab.as_deref(), Some("keys"));
        // 重新打开：读回
        let again = UiStateService::open(Some(p.clone()));
        assert_eq!(again.get(), got);
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["tier"], "B");
        assert_eq!(v["quick_mru"][0]["id"], "x");
        assert_eq!(v["state_version"], 1, "增键不升 state_version");
        assert_eq!(v["ui"]["settings_tab"], "keys");
    }

    #[test]
    fn selftest_last_roundtrips_and_keeps_other_keys() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state.json");
        std::fs::write(&p, r#"{"tier":"B","selftest":{"x":1}}"#).unwrap();
        let s = UiStateService::open(Some(p.clone()));
        assert!(s.read_selftest_last().is_none());
        s.write_selftest_last(&json!({"run_id": "r1", "verdict": "ok"}));
        assert_eq!(s.read_selftest_last().unwrap()["run_id"], "r1");
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(
            (v["tier"].as_str(), v["selftest"]["x"].as_i64()),
            (Some("B"), Some(1))
        );
    }

    /// 票 16：原麦记录读写只动自己的键；清除后其余键原样保留。
    #[test]
    fn saved_default_input_roundtrips_and_keeps_other_keys() {
        use ptt_platform::SavedDefaultInputStore;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state.json");
        std::fs::write(&p, r#"{"tier":"B","ui":{"settings_tab":"keys"}}"#).unwrap();
        let store = SavedDefaultInputFile::new(Some(p.clone()));
        assert_eq!(store.load(), None);
        let saved = ptt_platform::SavedDefaultInput {
            uid: "uid-mic".into(),
            name: "内置麦克风".into(),
        };
        store.save(Some(&saved));
        assert_eq!(store.load(), Some(saved));
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(
            (v["tier"].as_str(), v["ui"]["settings_tab"].as_str()),
            (Some("B"), Some("keys"))
        );
        store.save(None);
        assert_eq!(store.load(), None);
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert!(v.get("auto_default_input").is_none());
        assert_eq!(v["tier"], "B", "清除记录不动其余键");
    }

    #[test]
    fn unknown_or_bad_keys_are_rejected_and_nothing_is_written() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state.json");
        let s = UiStateService::open(Some(p.clone()));
        let e = s
            .set(&json!({"close_hint_seen": true, "tier": "A"}))
            .unwrap_err();
        assert!(
            e.detail.as_deref().is_some_and(|d| d == "invalid_key:tier"),
            "{e:?}"
        );
        let e = s.set(&json!({"settings_tab": "nope"})).unwrap_err();
        assert!(
            e.detail
                .as_deref()
                .is_some_and(|d| d == "invalid_value:settings_tab"),
            "{e:?}"
        );
        assert_eq!(s.get(), UiState::default(), "失败不得部分生效");
        assert!(!p.exists(), "失败不落盘");
    }

    #[test]
    fn works_without_a_path_and_with_a_corrupt_file() {
        let s = UiStateService::open(None);
        s.set(&json!({"mic_hint_collapsed": true})).unwrap();
        assert!(s.get().mic_hint_collapsed);
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state.json");
        std::fs::write(&p, "{not json").unwrap();
        let s = UiStateService::open(Some(p.clone()));
        assert_eq!(s.get(), UiState::default());
        s.set(&json!({"close_hint_seen": true})).unwrap();
        assert!(
            UiStateService::open(Some(p)).get().close_hint_seen,
            "损坏文件被重写"
        );
    }

    /// 不进导出：`config_export` 的内容里没有 ui 记忆键（它们根本不在 config schema 里）。
    #[test]
    fn ui_memory_keys_are_not_config_keys() {
        for k in UiState::KEYS {
            assert!(
                ptt_core::Config::from_value(
                    json!({"schema_version": ptt_core::config::SCHEMA_VERSION, "ui": {k: true}})
                )
                .is_err(),
                "config.ui.{k} 必须不被 schema 接受（只在 state.json）"
            );
        }
    }
}
