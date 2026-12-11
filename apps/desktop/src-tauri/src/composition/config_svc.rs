//! 配置服务（W1）：启动时经 `ptt_store::config_io::ConfigHandle` 读/写 `config.json`（原子写、0600 已由
//! `ptt_platform::fs_perm::write_atomic` 保证），内存里持有当前 `Config`。
//!
//! 命令层只转发：`get_config / set_config / apply_preset / restore_recommended / config_export / config_import /
//! onboarding_set / hotwords_*` 都落在这里。对外（IPC）一律经 [`mask_secrets`]：密钥不回传前端明文，
//! 回传占位 [`SECRET_MASK`]；`set_config` 收到占位值视为“不改这个密钥”。

use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use ptt_core::config::derive_context_chars;
use ptt_core::config_io::{self, ImportOutcome};
use ptt_core::preset::{self, PresetApplied, PresetId, TierLetter};
use ptt_core::{AppError, Config, ErrorCode};
use ptt_store::config_io::{ConfigHandle, ConfigLoadError};
use ptt_store::ReadOnlyReason;
use serde_json::{json, Value};

/// 回传前端的密钥占位（非空密钥显示为它；空密钥仍为空串，前端据此判断“已填/未填”）。
pub const SECRET_MASK: &str = "********";

enum Backing {
    File(Box<ConfigHandle>),
    Memory(Config),
}

/// 启动加载时的提示（不含配置内容）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoadNotes {
    /// 配置损坏已回退推荐配置（原文件已备份）。
    pub corrupt: bool,
    /// 只读原因（版本更高 / 迁移失败）；`None` = 可写。供启动提示（03）区分文案。
    pub read_only: Option<ReadOnlyReason>,
    pub migrated_from: Option<u32>,
}

pub struct ConfigService {
    inner: Mutex<Backing>,
    notes: LoadNotes,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn invalid(paths: &[String]) -> AppError {
    AppError::with_detail(
        ErrorCode::Internal,
        format!("config_invalid:{}", paths.join(",")),
    )
}

fn io_err(e: &std::io::Error) -> AppError {
    // 只读配置的保存拒绝给可识别 detail；其余只记错误种类，不带路径/内容。
    if e.kind() == std::io::ErrorKind::PermissionDenied {
        return AppError::with_detail(ErrorCode::Internal, "config_read_only".to_string());
    }
    AppError::with_detail(ErrorCode::Internal, format!("config_io:{:?}", e.kind()))
}

/// 路径是否是密钥：与导出/诊断包/日志脱敏共用 `ptt_core::diagnostics::is_secret_path`（P3-v2-09-1；
/// 双方案复盘 M2：保留 `link.cloud.gemini.auth` 认证方式枚举）。
fn is_secret_leaf(path: &str) -> bool {
    ptt_core::diagnostics::is_secret_path(path)
}

/// 把非空密钥替换为占位（用于回传前端）。
pub fn mask_secrets(v: &Value) -> Value {
    mask_secrets_at(v, "")
}

fn mask_secrets_at(v: &Value, prefix: &str) -> Value {
    match v {
        Value::Object(m) => Value::Object(
            m.iter()
                .map(|(k, val)| {
                    let path = if prefix.is_empty() {
                        k.clone()
                    } else {
                        format!("{prefix}.{k}")
                    };
                    match val {
                        Value::String(s) if is_secret_leaf(&path) && !s.is_empty() => {
                            (k.clone(), Value::String(SECRET_MASK.into()))
                        }
                        other => (k.clone(), mask_secrets_at(other, &path)),
                    }
                })
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(|x| mask_secrets_at(x, prefix)).collect()),
        other => other.clone(),
    }
}

/// 把 patch 里值为占位的密钥键去掉（= 不改）。
fn strip_mask(v: &mut Value) {
    strip_mask_at(v, "");
}

fn strip_mask_at(v: &mut Value, prefix: &str) {
    match v {
        Value::Object(m) => {
            m.retain(|k, val| {
                let path = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                !(is_secret_leaf(&path) && val.as_str() == Some(SECRET_MASK))
            });
            for (k, c) in m.iter_mut() {
                let path = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                strip_mask_at(c, &path);
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|x| strip_mask_at(x, prefix)),
        _ => {}
    }
}

/// JSON merge patch（对象递归合并；数组与标量整体替换；`null` 写成 null，不删键）。
fn merge(dst: &mut Value, patch: &Value) {
    match (dst, patch) {
        (Value::Object(d), Value::Object(p)) => {
            for (k, pv) in p {
                match d.get_mut(k) {
                    Some(dv) if dv.is_object() && pv.is_object() => merge(dv, pv),
                    _ => {
                        d.insert(k.clone(), pv.clone());
                    }
                }
            }
        }
        (d, p) => *d = p.clone(),
    }
}

/// 两份配置之间变化的叶子键（点分路径，如 `devices.mic_uid`；数组整体算一个叶子；只在一侧存在也算变化）。
pub fn changed_keys(old: &Value, new: &Value) -> Vec<String> {
    fn walk(prefix: &str, a: Option<&Value>, b: Option<&Value>, out: &mut Vec<String>) {
        match (a, b) {
            (Some(Value::Object(x)), Some(Value::Object(y))) => {
                let mut keys: Vec<&String> = x.keys().chain(y.keys()).collect();
                keys.sort();
                keys.dedup();
                for k in keys {
                    let p = if prefix.is_empty() {
                        k.clone()
                    } else {
                        format!("{prefix}.{k}")
                    };
                    walk(&p, x.get(k), y.get(k), out);
                }
            }
            (a, b) if a != b => out.push(prefix.to_string()),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk("", Some(old), Some(new), &mut out);
    out
}

/// 在 `cur` 上合并 patch → schema 校验 → 重新判定 preset（patch 未显式给 `preset` 时）。纯函数，不落盘。
fn patched(cur: &Config, patch: &Value) -> Result<Config, AppError> {
    if !patch.is_object() {
        return Err(invalid(&["/".into()]));
    }
    let mut patch = patch.clone();
    strip_mask(&mut patch);
    let explicit_preset = patch.get("preset").is_some();
    let mut v = cur.as_value().clone();
    merge(&mut v, &patch);
    let mut cfg = Config::from_value(v)
        .map_err(|is| invalid(&is.into_iter().map(|i| i.path).collect::<Vec<_>>()))?;
    if !explicit_preset {
        cfg = preset::with_detected_preset(&cfg)
            .map_err(|is| invalid(&is.into_iter().map(|i| i.path).collect::<Vec<_>>()))?;
    }
    Ok(follow_context_budget(cur, &patch, cfg))
}

/// 第三个写入时刻：自动字符预算跟随轮数（`llm.tasks.translate.*`）。
///
/// 改动轮数时，若**改前**的字符预算等于 `derive_context_chars(改前轮数)`（= 用户没手设过），
/// 同一次写入把预算改成 `derive_context_chars(改后轮数)`；补丁显式给 `ctx_max_chars`
/// （手设、或前端「改回自动」/清空都写 `derive(当前轮数)`）一律以补丁为准。
/// 迁移与档位探测另有各自的基线（旧 schema 默认 / schema 默认），不经过这里。
fn follow_context_budget(cur: &Config, patch: &Value, cfg: Config) -> Config {
    if patch
        .pointer("/llm/tasks/translate/ctx_max_chars")
        .is_some()
    {
        return cfg;
    }
    let Some(new_turns) = cfg.get_i64("llm.tasks.translate.ctx_turns") else {
        return cfg;
    };
    let old_turns = cur
        .get_i64("llm.tasks.translate.ctx_turns")
        .unwrap_or(new_turns);
    if new_turns == old_turns {
        return cfg;
    }
    let to_usize = |n: i64| usize::try_from(n.max(0)).unwrap_or(0);
    let old_chars = cur.get_i64("llm.tasks.translate.ctx_max_chars");
    if old_chars != Some(derive_context_chars(to_usize(old_turns)) as i64) {
        return cfg; // 手动值不跟随
    }
    let new_chars = derive_context_chars(to_usize(new_turns)) as i64;
    let mut v = cfg.as_value().clone();
    if let Some(tr) = v
        .pointer_mut("/llm/tasks/translate")
        .and_then(Value::as_object_mut)
    {
        tr.insert("ctx_max_chars".into(), json!(new_chars));
    }
    Config::from_value(v).unwrap_or(cfg)
}

/// onboarding 进度（对应 `ptt_capability::wizard_steps::Persisted`，写入 `onboarding.*`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnboardingUpdate {
    pub step: u8,
    pub done: bool,
    pub ai_choice: Option<String>,
    pub done_steps: Vec<String>,
    pub later_steps: Vec<String>,
    /// 流程层：到达过完成页并选择出口。`None` = 本次不写，保留磁盘值。
    pub guided: Option<bool>,
    /// 地基层未满足项。`Some` 时由后端派生 `done = pending.is_empty()`。
    pub pending: Option<Vec<String>>,
}

impl ConfigService {
    /// 从目录加载（不存在则写入推荐配置）。备份失败 → `Err`，不迁移、不覆盖原文件。
    pub fn open(dir: &Path) -> Result<Self, ConfigLoadError> {
        let h = ConfigHandle::load(dir)?;
        let notes = LoadNotes {
            corrupt: h.corrupt.is_some(),
            read_only: h.read_only_reason,
            migrated_from: h.migrated_from,
        };
        Ok(Self {
            inner: Mutex::new(Backing::File(Box::new(h))),
            notes,
        })
    }

    /// 仅内存（测试/配置目录不可用时的降级：设置改动不落盘）。
    pub fn memory() -> Self {
        Self {
            inner: Mutex::new(Backing::Memory(Config::default())),
            notes: LoadNotes::default(),
        }
    }

    pub fn notes(&self) -> &LoadNotes {
        &self.notes
    }

    /// 是否落盘（false = 仅内存降级）。
    pub fn persistent(&self) -> bool {
        matches!(*lock(&self.inner), Backing::File(_))
    }

    pub fn get(&self) -> Config {
        match &*lock(&self.inner) {
            Backing::File(h) => h.config.clone(),
            Backing::Memory(c) => c.clone(),
        }
    }

    /// 原子的“读 → 改 → 写”：整个过程持同一把锁（评审 P2 #7：以前 `get()`、合并、`commit()` 各自拿锁，
    /// 并发的 `set_config`/`onboarding_set`/`hotword_add` 会基于同一份旧配置各改各的、后写覆盖先写，丢更新）。
    /// `f` 拿到当前配置，返回 `(新配置, 结果)`；新配置为 `None` 表示不改、不落盘。`f` 里不得再调用本服务的其它方法（同一把锁）。
    pub fn modify<R>(
        &self,
        f: impl FnOnce(&Config) -> Result<(Option<Config>, R), AppError>,
    ) -> Result<R, AppError> {
        let mut g = lock(&self.inner);
        let cur = match &*g {
            Backing::File(h) => h.config.clone(),
            Backing::Memory(c) => c.clone(),
        };
        let (next, out) = f(&cur)?;
        if let Some(next) = next {
            match &mut *g {
                Backing::File(h) => h.save(next).map_err(|e| io_err(&e))?,
                Backing::Memory(c) => *c = next,
            }
        }
        Ok(out)
    }

    /// 启动期调用：向导是否已完成（`onboarding.done`）。
    ///
    /// 只读配置（数据来自更新版本 / 迁移失败）视为已完成：只读视图里的 `onboarding.done` 不可信
    /// （更新版本的文件不按当前 schema 解释，迁移失败则回落推荐配置、`done=false`）；继续弹向导会陷入
    /// 「向导完成 → 保存被拒 → 下次启动再弹」的死循环，也会让 F5 门槛永远拦住旁听。只读原因由主窗
    /// 顶部横幅解释（migration-truth/03）。
    pub fn onboarding_done(&self) -> bool {
        self.notes().read_only.is_some() || self.get().get_bool("onboarding.done").unwrap_or(false)
    }

    /// `set_config`：合并 patch → schema 校验 → 重新判定 preset（patch 未显式给 `preset` 时）→ 落盘。
    /// 返回新配置（未脱敏，由调用方按需 [`mask_secrets`]）。
    pub fn set_patch(&self, patch: &Value) -> Result<Config, AppError> {
        self.set_patch_checked(patch, |_, _| Ok(()))
    }

    /// 同 [`Self::set_patch`]，但落盘前先过 `check(旧配置, 新配置)`：`Err` 则**不落盘**、配置不变（T-0051：
    /// 热键先试注册，成功才保存，失败保留旧键）。`check` 在配置锁内执行，里面不得再调用本服务的其它方法。
    pub fn set_patch_checked(
        &self,
        patch: &Value,
        check: impl FnOnce(&Config, &Config) -> Result<(), AppError>,
    ) -> Result<Config, AppError> {
        self.modify(|cur| {
            let cfg = patched(cur, patch)?;
            check(cur, &cfg)?;
            Ok((Some(cfg.clone()), cfg))
        })
    }

    pub fn apply_preset(&self, id: PresetId) -> Result<PresetApplied, AppError> {
        self.modify(|cur| {
            let applied = preset::apply_preset(cur, id)
                .map_err(|is| invalid(&is.into_iter().map(|i| i.path).collect::<Vec<_>>()))?;
            Ok((Some(applied.config.clone()), applied))
        })
    }

    pub fn restore_recommended(&self, tier: Option<TierLetter>) -> Result<Config, AppError> {
        self.modify(|cur| {
            let cfg = preset::restore_recommended(cur, tier)
                .map_err(|is| invalid(&is.into_iter().map(|i| i.path).collect::<Vec<_>>()))?;
            Ok((Some(cfg.clone()), cfg))
        })
    }

    /// 清除“设置”：整份恢复 schema 默认（API Key、热词、短语、向导进度等全部清空）。
    pub fn reset_to_default(&self) -> Result<(), AppError> {
        self.modify(|_| Ok((Some(Config::default()), ())))
    }

    pub fn export(&self) -> String {
        config_io::config_export(&self.get())
    }

    /// 导入：`Applied` 时落盘；`Rejected` 时当前配置不动。
    pub fn import(&self, text: &str) -> Result<ImportOutcome, AppError> {
        self.import_checked(text, |_, _| Ok(()))
    }

    /// 同 [`Self::import`]，但 `Applied` 落盘前先过 `check(旧, 新)`（热键预检，B380）：失败整体不落盘。
    pub fn import_checked(
        &self,
        text: &str,
        check: impl FnOnce(&Config, &Config) -> Result<(), AppError>,
    ) -> Result<ImportOutcome, AppError> {
        self.modify(|cur| {
            let out = config_io::config_import(cur, text);
            if let ImportOutcome::Applied(a) = &out {
                check(cur, &a.config)?;
            }
            let next = match &out {
                ImportOutcome::Applied(a) => Some(a.config.clone()),
                _ => None,
            };
            Ok((next, out))
        })
    }

    /// 启动期调用：向导流程是否已走完（`onboarding.guided`）。
    ///
    /// 自动开向导只看本键；`done` 是四项地基，环境退化时可为 false 而 `guided` 仍为 true。
    /// 只读配置（更新版本 / 迁移失败）视为已走完流程：继续弹向导会陷入保存被拒的死循环。
    pub fn onboarding_guided(&self) -> bool {
        self.notes().read_only.is_some()
            || self.get().get_bool("onboarding.guided").unwrap_or(false)
    }

    /// 四项地基未满足项，按 `Foundation::ALL` 的固定顺序；未知值忽略。
    pub fn onboarding_pending(&self) -> Vec<String> {
        let raw = self
            .get()
            .get("onboarding.pending")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let has = |key: &str| raw.iter().any(|v| v.as_str() == Some(key));
        ptt_capability::wizard_steps::Foundation::ALL
            .into_iter()
            .filter(|k| has(k.as_str()))
            .map(|k| k.as_str().to_owned())
            .collect()
    }

    /// `ui.pack_notice`：探测包型与上次已解释的不同才写新值；返回值表示本次是否变化。
    /// 只读配置不写。新装为 `null`，因此第一次启动会写当前包型（一次性说明由入口层消费）。
    pub fn note_pack_notice(&self, pack: &str) -> Result<bool, AppError> {
        if self.notes().read_only.is_some() {
            return Ok(false);
        }
        if self.get().get_str("ui.pack_notice") == Some(pack) {
            return Ok(false);
        }
        self.set_patch(&json!({ "ui": { "pack_notice": pack } }))?;
        Ok(true)
    }

    /// `onboarding_set`：局部合并 `onboarding.*`（保留未知/新增键，如 `guided/pending`）。
    /// 提交 `pending` 时 `done` 由它派生；未提交则沿用调用方的 `done`（旧调用兼容）。
    pub fn set_onboarding(&self, u: &OnboardingUpdate) -> Result<Config, AppError> {
        let mut ob = json!({
            "step": u.step,
            "done_steps": u.done_steps,
            "later_steps": u.later_steps,
        });
        if let Some(list) = ob.as_object_mut() {
            match &u.pending {
                Some(pending) => {
                    list.insert("pending".into(), json!(pending));
                    list.insert("done".into(), json!(pending.is_empty()));
                }
                None => {
                    list.insert("done".into(), json!(u.done));
                }
            }
            if let Some(guided) = u.guided {
                list.insert("guided".into(), json!(guided));
            }
            if let Some(c) = &u.ai_choice {
                list.insert("ai_choice".into(), json!(c));
            }
        }
        self.set_patch(&json!({ "onboarding": ob }))
    }

    /// 向热词列表追加一项（同词去重，上限 200，见 schema 描述）；`side` 为 `peer|mine`。
    pub fn hotword_add(&self, side: &str, term: &str) -> Result<Config, AppError> {
        let term = term.trim();
        if term.is_empty() || !matches!(side, "peer" | "mine") {
            return Err(invalid(&["hotwords".into()]));
        }
        self.modify(|cur| {
            let mut list = cur
                .get(&format!("hotwords.{side}"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if !list
                .iter()
                .any(|h| h.get("term").and_then(Value::as_str) == Some(term))
            {
                if list.len() >= HOTWORD_MAX {
                    return Err(AppError::with_detail(
                        ErrorCode::Internal,
                        "hotwords_full".to_string(),
                    ));
                }
                list.push(json!({ "term": term, "on": true }));
            }
            let cfg = patched(cur, &json!({ "hotwords": { side: list } }))?;
            Ok((Some(cfg.clone()), cfg))
        })
    }

    /// 整体替换某方向热词（`chain`: `peer|mine`）。
    pub fn hotwords_set(&self, side: &str, list: Vec<Value>) -> Result<Config, AppError> {
        if !matches!(side, "peer" | "mine") || list.len() > HOTWORD_MAX {
            return Err(invalid(&["hotwords".into()]));
        }
        self.set_patch(&json!({ "hotwords": { side: list } }))
    }
}

/// 热词每方向上限（spec/config.schema.json `hotwords.pinyin` 描述）。
pub const HOTWORD_MAX: usize = 200;

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn svc() -> (tempfile::TempDir, ConfigService) {
        let d = tempfile::tempdir().unwrap();
        let s = ConfigService::open(d.path()).unwrap();
        (d, s)
    }

    /// 评审 P2 #7：并发的读-改-写不得丢更新（以前各自基于旧配置合并，后写覆盖先写）。
    #[test]
    fn concurrent_hotword_adds_and_patches_never_lose_updates() {
        let (_d, s) = svc();
        let s = std::sync::Arc::new(s);
        let handles: Vec<_> = (0..16)
            .map(|i| {
                let s = std::sync::Arc::clone(&s);
                std::thread::spawn(move || {
                    s.hotword_add("peer", &format!("term{i}")).unwrap();
                    s.set_patch(&json!({ "privacy": { "retention_days": 10 + i } }))
                        .unwrap();
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        let cfg = s.get();
        let n = cfg
            .get("hotwords.peer")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        assert_eq!(n, 16, "16 个并发添加都应保留");
    }

    #[test]
    fn open_writes_default_and_reloads_persisted_changes() {
        let (d, s) = svc();
        assert!(s.persistent());
        assert!(d.path().join("config.json").exists());
        s.set_patch(&json!({ "privacy": { "retention_days": 30 } }))
            .unwrap();
        let again = ConfigService::open(d.path()).unwrap();
        assert_eq!(again.get().get_i64("privacy.retention_days"), Some(30));
    }

    #[cfg(unix)]
    #[test]
    fn config_file_holding_keys_is_owner_only_after_set() {
        use std::os::unix::fs::PermissionsExt;
        let (d, s) = svc();
        s.set_patch(&json!({ "llm": { "backends": { "deepseek": { "api_key": "sk-PERM" } } } }))
            .unwrap();
        let mode = fs::metadata(d.path().join("config.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    /// 装配断言（票 bl-03）：既有 `.bak` 备份（含 API Key，升级前可能是 0644）经真实 `ConfigService`
    /// 下一次保存（`set_patch`）后收紧为 0600；备份内容不变，密钥存储位置不变。
    /// 备份体保留升级前的 v5 内容（本测试不加载它，只验证权限与内容不变）。
    #[cfg(unix)]
    #[test]
    fn preexisting_backup_is_tightened_to_owner_only_on_next_save() {
        use std::os::unix::fs::PermissionsExt;
        let (d, s) = svc();
        let bak = d.path().join("config.json.bak");
        let body =
            br#"{"schema_version": 5, "llm": {"backends": {"deepseek": {"api_key": "sk-OLD"}}}}"#;
        fs::write(&bak, body).unwrap();
        fs::set_permissions(&bak, fs::Permissions::from_mode(0o644)).unwrap();
        assert_ne!(
            fs::metadata(&bak).unwrap().permissions().mode() & 0o077,
            0,
            "前置：备份是 0644"
        );

        s.set_patch(&json!({ "privacy": { "retention_days": 21 } }))
            .unwrap();

        assert_eq!(
            fs::metadata(&bak).unwrap().permissions().mode() & 0o777,
            0o600,
            "保存时收紧既有备份"
        );
        assert_eq!(fs::read(&bak).unwrap(), body, "备份内容不变");
        assert_eq!(s.get().get_i64("privacy.retention_days"), Some(21));
    }

    #[test]
    fn set_patch_rejects_unknown_and_out_of_range_without_writing() {
        let (d, s) = svc();
        let before = fs::read(d.path().join("config.json")).unwrap();
        let e = s.set_patch(&json!({ "nope": 1 })).unwrap_err();
        assert!(e.detail.unwrap().starts_with("config_invalid:"));
        let e = s
            .set_patch(&json!({ "listen": { "nope": "bogus" } }))
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Internal);
        assert_eq!(fs::read(d.path().join("config.json")).unwrap(), before);
        assert!(s.set_patch(&json!([1])).is_err());
    }

    #[test]
    fn set_patch_flips_preset_to_custom_then_back_to_matching() {
        let (_d, s) = svc();
        let c = s
            .set_patch(&json!({ "listen": { "enabled": true }, "speak": { "confirm": false } }))
            .unwrap();
        // careful 预设要求 confirm=true；改掉后（且旁听已开）匹配 fast
        assert_eq!(c.get_str("preset"), Some("fast"));
        let c = s
            .set_patch(
                &json!({ "speak": { "max_record_s": 20, "confirm": false, "trigger": "toggle" } }),
            )
            .unwrap();
        assert_eq!(c.get_str("preset"), Some("custom"));
    }

    #[test]
    fn explicit_preset_in_patch_is_respected() {
        let (_d, s) = svc();
        let c = s.set_patch(&json!({ "preset": "custom" })).unwrap();
        assert_eq!(c.get_str("preset"), Some("custom"));
    }

    #[test]
    fn secrets_are_masked_outbound_and_mask_in_patch_keeps_old_key() {
        let (_d, s) = svc();
        s.set_patch(&json!({ "llm": { "backends": { "deepseek": { "api_key": "sk-REAL-1" } } } }))
            .unwrap();
        let out = mask_secrets(s.get().as_value());
        assert_eq!(
            out["llm"]["backends"]["deepseek"]["api_key"],
            json!(SECRET_MASK)
        );
        // 前端把占位原样回写：不改密钥
        s.set_patch(&out).unwrap();
        assert_eq!(
            s.get().get_str("llm.backends.deepseek.api_key"),
            Some("sk-REAL-1")
        );
        // 空密钥不被伪装成占位
        let empty = mask_secrets(&json!({"api_key": ""}));
        assert_eq!(empty["api_key"], json!(""));

        // link.cloud.gemini.auth 是非密钥枚举，不遮蔽；云端真实 Key 仍遮蔽且补丁传占位时不覆盖
        s.set_patch(&json!({
            "link": {
                "cloud": {
                    "gemini": { "auth": "api_key", "api_key": "gem-REAL" },
                    "doubao": { "api_key": "db-REAL", "app_key": "app-REAL", "access_key": "acc-REAL" }
                }
            }
        }))
        .unwrap();
        let masked = mask_secrets(s.get().as_value());
        assert_eq!(masked["link"]["cloud"]["gemini"]["auth"], json!("api_key"));
        assert_eq!(
            masked["link"]["cloud"]["gemini"]["api_key"],
            json!(SECRET_MASK)
        );
        assert_eq!(
            masked["link"]["cloud"]["doubao"]["api_key"],
            json!(SECRET_MASK)
        );
        assert_eq!(
            masked["link"]["cloud"]["doubao"]["app_key"],
            json!(SECRET_MASK)
        );
        assert_eq!(
            masked["link"]["cloud"]["doubao"]["access_key"],
            json!(SECRET_MASK)
        );
        s.set_patch(&json!({
            "link": {
                "cloud": {
                    "gemini": { "auth": "adc", "api_key": SECRET_MASK }
                }
            }
        }))
        .unwrap();
        assert_eq!(s.get().get_str("link.cloud.gemini.auth"), Some("adc"));
        assert_eq!(
            s.get().get_str("link.cloud.gemini.api_key"),
            Some("gem-REAL")
        );
    }

    #[test]
    fn onboarding_done_reads_config_and_set_onboarding_persists() {
        let (d, s) = svc();
        assert!(!s.onboarding_done());
        s.set_onboarding(&OnboardingUpdate {
            step: 4,
            done: true,
            ai_choice: Some("later".into()),
            done_steps: vec!["models".into()],
            later_steps: vec!["voice".into()],
            guided: None,
            pending: None,
        })
        .unwrap();
        assert!(s.onboarding_done());
        let again = ConfigService::open(d.path()).unwrap();
        assert!(again.onboarding_done());
        assert_eq!(again.get().get_str("onboarding.ai_choice"), Some("later"));
        // G06：旧值与新值（perms|ai|mode）读写往返不丢；config v5 起 selftest 已移除
        let all: Vec<String> = [
            "models",
            "vmic",
            "voice",
            "guide",
            "rehearsal",
            "perms",
            "ai",
            "mode",
        ]
        .iter()
        .map(|x| (*x).to_string())
        .collect();
        s.set_onboarding(&OnboardingUpdate {
            step: 4,
            done: true,
            ai_choice: None,
            done_steps: all.clone(),
            later_steps: all.clone(),
            guided: None,
            pending: None,
        })
        .unwrap();
        let again = ConfigService::open(d.path()).unwrap();
        let got: Vec<String> = again
            .get()
            .get("onboarding.done_steps")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(got, all);
        // 非法步骤号被 schema 拒绝
        assert!(s
            .set_onboarding(&OnboardingUpdate {
                step: 9,
                done: false,
                ai_choice: None,
                done_steps: vec![],
                later_steps: vec![],
                guided: None,
                pending: None,
            })
            .is_err());
    }

    #[test]
    fn apply_preset_and_restore_recommended_persist() {
        let (d, s) = svc();
        let a = s.apply_preset(PresetId::Fast).unwrap();
        assert!(!a.changes.is_empty());
        assert_eq!(
            ConfigService::open(d.path())
                .unwrap()
                .get()
                .get_str("preset"),
            Some("fast")
        );
        s.set_patch(&json!({ "hotwords": { "peer": [{ "term": "Kubernetes" }] } }))
            .unwrap();
        let r = s.restore_recommended(None).unwrap();
        assert_eq!(r.get_str("preset"), Some("careful"));
        assert_eq!(
            r.get("hotwords.peer")
                .and_then(Value::as_array)
                .map(Vec::len),
            Some(1),
            "热词在保留项里"
        );
    }

    #[test]
    fn export_strips_keys_and_import_keeps_current_keys() {
        let (_d, s) = svc();
        s.set_patch(&json!({ "llm": { "backends": { "deepseek": { "api_key": "sk-REAL-2" } } } }))
            .unwrap();
        let text = s.export();
        assert!(!text.contains("sk-REAL-2"));
        let out = s.import(&text).unwrap();
        assert!(matches!(out, ImportOutcome::Applied(_)));
        assert_eq!(
            s.get().get_str("llm.backends.deepseek.api_key"),
            Some("sk-REAL-2")
        );
        // 非法文件：拒绝且不改
        let out = s.import("{ not json").unwrap();
        assert!(matches!(out, ImportOutcome::Rejected(_)));
    }

    /// B380：导入带非法/冲突热键时整体拒绝、不落盘，带 `hotkey:<键名>:<原因>`。
    #[test]
    fn import_runs_the_hotkey_preflight_and_rejects_without_saving() {
        let (_d, s) = svc();
        let mut v = s.get().as_value().clone();
        v["hotkeys"]["hold"] = json!("Ctrl+Alt+T"); // 与 toggle 默认键重复
        let text = serde_json::to_string(&v).unwrap();
        let before = s.get();
        let err = s
            .import_checked(&text, |old, new| {
                crate::meeting_ux::preflight_hotkeys(None, old, new)
            })
            .unwrap_err();
        assert!(format!("{err:?}").contains("hotkey:"), "{err:?}");
        assert_eq!(s.get(), before, "预检失败不得落盘");
    }

    #[test]
    fn hotword_add_dedups_and_validates() {
        let (_d, s) = svc();
        s.hotword_add("peer", " Kubernetes ").unwrap();
        s.hotword_add("peer", "Kubernetes").unwrap();
        assert_eq!(
            s.get()
                .get("hotwords.peer")
                .and_then(Value::as_array)
                .map(Vec::len),
            Some(1)
        );
        assert!(s.hotword_add("peer", "  ").is_err());
        assert!(s.hotword_add("other", "x").is_err());
        assert!(s.hotwords_set("mine", vec![json!({"term":"a"})]).is_ok());
        assert!(s
            .hotwords_set("mine", vec![json!({"term":"a"}); HOTWORD_MAX + 1])
            .is_err());
    }

    #[test]
    fn reset_to_default_clears_api_keys_on_disk() {
        let (d, s) = svc();
        s.set_patch(&json!({ "llm": { "backends": { "deepseek": { "api_key": "sk-REAL-3" } } } }))
            .unwrap();
        s.reset_to_default().unwrap();
        let on_disk = fs::read_to_string(d.path().join("config.json")).unwrap();
        assert!(!on_disk.contains("sk-REAL-3"));
        assert_eq!(s.get(), Config::default());
    }

    #[test]
    fn corrupt_file_falls_back_and_is_reported() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("config.json"), b"{ not json").unwrap();
        let s = ConfigService::open(d.path()).unwrap();
        assert!(s.notes().corrupt);
        assert!(!s.onboarding_done());
    }

    /// 票 path-review-1201/01：只读（数据来自更新版本）视为已 onboarding——启动不弹向导、放行 `listen_boot`。
    #[test]
    fn read_only_newer_version_counts_as_onboarded() {
        use crate::windows::{startup_windows, WindowKind};
        let d = tempfile::tempdir().unwrap();
        let original = br#"{"schema_version": 99}"#;
        fs::write(d.path().join("config.json"), original).unwrap();
        let s = ConfigService::open(d.path()).unwrap();
        assert_eq!(
            s.notes().read_only,
            Some(ReadOnlyReason::NewerVersion { found: 99 })
        );
        assert!(s.onboarding_done(), "只读配置视为已 onboarded");
        assert!(
            !startup_windows(s.onboarding_guided()).contains(&WindowKind::Wizard),
            "启动窗口决策不含向导"
        );
        assert_eq!(
            fs::read(d.path().join("config.json")).unwrap(),
            original,
            "只读不改原文件"
        );
    }

    /// 票 path-review-1201/01：迁移失败只读同样放行 onboarding，且只读视图保留用户值、原文件不变。
    #[test]
    fn read_only_migration_failure_counts_as_onboarded() {
        let d = tempfile::tempdir().unwrap();
        // 真实 loader 路径：`schema_version: 0` 没有对应迁移步骤 → `LoadOutcome::MigrationFailed`。
        let original = br#"{"schema_version": 0, "privacy": {"retention_days": 30}}"#;
        fs::write(d.path().join("config.json"), original).unwrap();
        let s = ConfigService::open(d.path()).unwrap();
        assert!(
            matches!(
                s.notes().read_only,
                Some(ReadOnlyReason::MigrationFailed { found: 0 })
            ),
            "前置：进入迁移失败只读，实际 {:?}",
            s.notes().read_only
        );
        assert!(s.onboarding_done(), "迁移失败只读同样视为已 onboarded");
        assert_eq!(
            s.get().get_i64("privacy.retention_days"),
            Some(30),
            "只读视图保留用户值"
        );
        assert_eq!(
            fs::read(d.path().join("config.json")).unwrap(),
            original,
            "迁移失败不改原文件"
        );
    }

    /// 票 path-review-1201/01 + 工单 07：可写 + `onboarding.guided=false` 的真实首启仍弹向导。
    #[test]
    fn writable_first_run_still_shows_wizard() {
        use crate::windows::{startup_windows, WindowKind};
        let (_d, s) = svc();
        assert_eq!(s.notes().read_only, None);
        assert!(!s.onboarding_guided());
        assert!(
            startup_windows(s.onboarding_guided()).contains(&WindowKind::Wizard),
            "正常首启仍创建向导窗"
        );
    }

    #[test]
    fn changed_keys_lists_dotted_leaf_paths() {
        let a = json!({ "devices": { "mic_uid": "a", "tts_out": null }, "preset": "careful", "hotwords": { "peer": [] } });
        let b = json!({ "devices": { "mic_uid": "b", "tts_out": null }, "preset": "custom", "hotwords": { "peer": [{"term":"x"}] }, "extra": 1 });
        assert_eq!(
            changed_keys(&a, &b),
            vec!["devices.mic_uid", "extra", "hotwords.peer", "preset"]
        );
        assert!(changed_keys(&a, &a).is_empty());
    }

    /// 验收 25：`onboarding_set` 保存进度不得抹掉 v6 的 `guided/pending`（只写本次提交的键）。
    #[test]
    fn onboarding_set_preserves_guided_and_pending() {
        let (_d, s) = svc();
        s.set_patch(&json!({ "onboarding": { "guided": true, "pending": ["models"] } }))
            .unwrap();
        s.set_onboarding(&OnboardingUpdate {
            step: 3,
            done: false,
            ai_choice: None,
            done_steps: vec![],
            later_steps: vec![],
            guided: None,
            pending: None,
        })
        .unwrap();
        assert_eq!(s.get().get_bool("onboarding.guided"), Some(true));
        assert_eq!(
            s.get()
                .get("onboarding.pending")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>()),
            Some(vec!["models"])
        );
    }

    /// 验收 13/25：完成页写 `guided=true` + `pending`，后端由 pending 派生 done，前端不直接决定 done。
    #[test]
    fn onboarding_set_writes_guided_and_pending_and_derives_done() {
        let (d, s) = svc();
        s.set_onboarding(&OnboardingUpdate {
            step: 4,
            done: true, // 前端旧字段即使说 true，也要被 pending 覆盖
            ai_choice: None,
            done_steps: vec![],
            later_steps: vec![],
            guided: Some(true),
            pending: Some(vec!["models".into()]),
        })
        .unwrap();
        assert_eq!(s.get().get_bool("onboarding.guided"), Some(true));
        assert_eq!(
            s.onboarding_pending(),
            vec!["models".to_string()],
            "pending 按提交值写回"
        );
        assert!(!s.onboarding_done(), "pending 非空 → done=false");
        let again = ConfigService::open(d.path()).unwrap();
        assert_eq!(again.onboarding_pending(), vec!["models".to_string()]);
    }

    /// 验收 13/25：自动开向导只看 guided；done=false 但 guided=true 不再开向导。
    #[test]
    fn onboarding_guided_is_the_startup_criterion() {
        use crate::windows::{startup_windows, WindowKind};
        let (_d, s) = svc();
        assert!(!s.onboarding_guided(), "首启 guided=false");
        s.set_patch(&json!({ "onboarding": { "guided": true, "pending": ["models"] } }))
            .unwrap();
        assert!(s.onboarding_guided());
        assert!(!s.onboarding_done());
        assert!(
            !startup_windows(s.onboarding_guided()).contains(&WindowKind::Wizard),
            "guided=true 即使 done=false 也不开向导"
        );
    }

    /// 只读配置：guided 视为 true（不弹向导），不写 pending/done/pack_notice。
    #[test]
    fn read_only_config_is_guided_and_never_written() {
        use crate::windows::{startup_windows, WindowKind};
        let d = tempfile::tempdir().unwrap();
        let original = br#"{"schema_version": 99}"#;
        fs::write(d.path().join("config.json"), original).unwrap();
        let s = ConfigService::open(d.path()).unwrap();
        assert!(s.onboarding_guided(), "只读视为已走完流程");
        assert!(!startup_windows(s.onboarding_guided()).contains(&WindowKind::Wizard));
        assert!(!s.note_pack_notice("minimal").unwrap());
        assert_eq!(
            fs::read(d.path().join("config.json")).unwrap(),
            original,
            "只读不改原文件"
        );
    }

    /// `ui.pack_notice`：包型变化才写新值并报告一次；同一包型不重复。
    #[test]
    fn pack_notice_is_written_once_per_pack_change() {
        let (_d, s) = svc();
        assert_eq!(s.get().get_str("ui.pack_notice"), None, "新装为 null");
        assert!(s.note_pack_notice("minimal").unwrap(), "null→minimal 变化");
        assert_eq!(s.get().get_str("ui.pack_notice"), Some("minimal"));
        assert!(!s.note_pack_notice("minimal").unwrap(), "同包型不再写");
        assert!(s.note_pack_notice("recommended").unwrap());
        assert_eq!(s.get().get_str("ui.pack_notice"), Some("recommended"));
    }

    #[test]
    fn memory_service_does_not_persist() {
        let s = ConfigService::memory();
        assert!(!s.persistent());
        s.set_patch(&json!({ "privacy": { "retention_days": 14 } }))
            .unwrap();
        assert_eq!(s.get().get_i64("privacy.retention_days"), Some(14));
    }

    /// CTX-3：自动预算下改轮数，同一个写入把字符预算改成 derive(新轮数)。
    #[test]
    fn changing_turns_while_budget_is_automatic_moves_the_budget() {
        use ptt_core::config::derive_context_chars;
        let (_d, s) = svc();
        assert_eq!(
            s.get().get_i64("llm.tasks.translate.ctx_max_chars"),
            Some(1200),
            "前置：新装自动预算 = derive(8)"
        );
        let c = s
            .set_patch(&json!({ "llm": { "tasks": { "translate": { "ctx_turns": 20 } } } }))
            .unwrap();
        assert_eq!(c.get_i64("llm.tasks.translate.ctx_turns"), Some(20));
        assert_eq!(
            c.get_i64("llm.tasks.translate.ctx_max_chars"),
            Some(derive_context_chars(20) as i64),
            "自动预算跟随轮数"
        );
    }

    /// CTX-8：手动预算保持手动——手设 400 后再改轮数，400 不动。
    #[test]
    fn manual_budget_stays_manual_when_turns_change() {
        use ptt_core::config::derive_context_chars;
        let (_d, s) = svc();
        s.set_patch(&json!({ "llm": { "tasks": { "translate": { "ctx_turns": 20 } } } }))
            .unwrap();
        s.set_patch(&json!({ "llm": { "tasks": { "translate": { "ctx_max_chars": 400 } } } }))
            .unwrap();
        let c = s
            .set_patch(&json!({ "llm": { "tasks": { "translate": { "ctx_turns": 5 } } } }))
            .unwrap();
        assert_eq!(c.get_i64("llm.tasks.translate.ctx_turns"), Some(5));
        assert_eq!(
            c.get_i64("llm.tasks.translate.ctx_max_chars"),
            Some(400),
            "手动值不跟随轮数（且 400 ≠ derive(5)={}）",
            derive_context_chars(5)
        );
    }

    /// CTX-9：改回自动（写入 derive(当前轮数)）后重新跟随；重启后仍是跟随的值。
    #[test]
    fn reset_to_automatic_then_follows_turns_after_restart() {
        use ptt_core::config::derive_context_chars;
        let (d, s) = svc();
        s.set_patch(&json!({ "llm": { "tasks": { "translate": { "ctx_turns": 20 } } } }))
            .unwrap();
        // 手动覆盖后「改回自动」= 前端写入 derive(当前轮数)。
        s.set_patch(&json!({ "llm": { "tasks": { "translate": { "ctx_max_chars": 400 } } } }))
            .unwrap();
        s.set_patch(&json!({
            "llm": { "tasks": { "translate": { "ctx_max_chars": derive_context_chars(20) } } }
        }))
        .unwrap();
        let c = s
            .set_patch(&json!({ "llm": { "tasks": { "translate": { "ctx_turns": 10 } } } }))
            .unwrap();
        assert_eq!(
            c.get_i64("llm.tasks.translate.ctx_max_chars"),
            Some(derive_context_chars(10) as i64),
            "改回自动后再次跟随轮数"
        );
        drop(s);
        let again = ConfigService::open(d.path()).unwrap();
        assert_eq!(
            again.get().get_i64("llm.tasks.translate.ctx_turns"),
            Some(10)
        );
        assert_eq!(
            again.get().get_i64("llm.tasks.translate.ctx_max_chars"),
            Some(derive_context_chars(10) as i64),
            "重启后仍是跟随后的值"
        );
    }
}
