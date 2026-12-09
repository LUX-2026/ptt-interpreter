//! 会中体验与热键组的 app 侧粘合（T-0032）：只做组装与转发，业务判定在 `ptt_core::ptt_ux` / `ptt_platform::hotkey_logic`。
//!
//! - [`ConfirmKeyHost`]：确认期临时全局键（⌃⌥Y 发送 / ⌃⌥N 丢弃 / ⌃⌥R 重译）。进入确认态才注册，离开立即注销
//!   （`TempKeyScope` 的 RAII：Drop 即注销）；确认面板本身不抢焦点，回车/Esc 不会打到会议软件（见 docs/pitfalls.md）。
//! - [`check_hotkey_config`]：录入/保存热键时的冲突检测（应用内重复 + 系统/会议软件保留键）。
//! - [`probe_vmic`]：把 platform 的 `virtual_mic_in_use()` 映射为 core 的 `VmicProbe`。
//!
//! 通过 `HotkeyService` / `VirtualMicProvider` trait 访问平台，测试用 `ptt_platform::mock`；真机行为见 README.md「已知限制」。

use std::sync::Arc;

use ptt_core::ptt_ux::vmic_watch::VmicProbe;
use ptt_core::{AppError, Config, ErrorCode};
use ptt_platform::hotkey_logic::{
    classify_register_error, detect_conflicts, parse_hotkey, Conflict, HotkeyRegisterFailure,
    SpecError, TempKeyScope,
};
use ptt_platform::{
    HotkeyEvent, HotkeyId, HotkeyService, KeyCombo, PlatformError, VirtualMicProvider,
};

/// 确认期临时键的稳定 id（与全局常驻键分段，避免冲突）。
pub const HK_CONFIRM_SEND: HotkeyId = HotkeyId(10);
pub const HK_CONFIRM_DISCARD: HotkeyId = HotkeyId(11);
pub const HK_CONFIRM_RETRANSLATE: HotkeyId = HotkeyId(12);

/// 确认期热键触发的动作（文本由调用方补：重译要带当前原文）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmKeyAction {
    Send,
    Discard,
    Retranslate,
    /// 撤回窗口内的 ⌃⌥N（`hotkeys.confirm_discard`，D34/D58④）：等同 Esc 撤回（N-351）。
    Undo,
}

/// 确认期某个临时键没注册上：按真实配置键名上报（`hotkey_failed` 的 detail 用它），不再聚合为 `confirm`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmKeyFailure {
    pub key: &'static str,
    pub reason: Option<HotkeyRegisterFailure>,
}

pub struct ConfirmKeyHost {
    svc: Arc<dyn HotkeyService>,
    /// (稳定 id, 配置键名, 当前键位)
    keys: Vec<(HotkeyId, &'static str, KeyCombo)>,
    /// 确认期每个键各自的注册（Drop 注销）：某个键失败不连坐其余键。
    scopes: Vec<(HotkeyId, TempKeyScope)>,
    /// 撤回窗口期间只注册“撤回”这一个键（N-351）；与确认期的整组临时键互斥。
    undo_scope: Option<TempKeyScope>,
    /// 确认期是否已开；即使所有键都注册失败也算开，避免 `classify` 误判成撤回窗口。
    active: bool,
    /// 每个键最近一次失败时用的键位：同一个坏键位不重复上报（跨多次确认生效）。
    failed: Vec<(HotkeyId, KeyCombo)>,
    /// 最近一次读到的配置串：未变化的热更新不重复处理/上报。
    specs: Vec<(&'static str, String)>,
}

impl ConfirmKeyHost {
    /// 读 `hotkeys.confirm_send/confirm_discard/confirm_retranslate`；任一不合法即报错（设置页应已拦截）。
    pub fn from_config(svc: Arc<dyn HotkeyService>, cfg: &Config) -> Result<Self, SpecError> {
        let mut keys = Vec::new();
        let mut specs = Vec::new();
        for (id, name) in [
            (HK_CONFIRM_SEND, "confirm_send"),
            (HK_CONFIRM_DISCARD, "confirm_discard"),
            (HK_CONFIRM_RETRANSLATE, "confirm_retranslate"),
        ] {
            let spec = cfg
                .get_str(&format!("hotkeys.{name}"))
                .unwrap_or_else(|| default_hotkey(name));
            keys.push((id, name, parse_hotkey(spec)?));
            specs.push((name, spec.to_string()));
        }
        Ok(Self {
            svc,
            keys,
            scopes: Vec::new(),
            undo_scope: None,
            active: false,
            failed: Vec::new(),
            specs,
        })
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    /// 进入/离开确认态时调用（对应 `Notice::ConfirmKeys(bool)`）。幂等。
    /// 每个键独立注册：某个键被占用只影响它自己，其余键照常可用；失败按配置键名返回，面板按钮始终可用。
    pub fn set_active(&mut self, on: bool) -> Vec<ConfirmKeyFailure> {
        if !on {
            self.active = false;
            self.scopes.clear(); // Drop → 立即注销
            return Vec::new();
        }
        // 确认期整组键接管同一个 ⌃⌥N：先放掉撤回窗口的单键，免得同一组合注册两次。
        self.undo_scope = None;
        if self.active {
            return Vec::new();
        }
        self.active = true;
        let mut failures = Vec::new();
        for (id, name, combo) in &self.keys {
            match TempKeyScope::register(Arc::clone(&self.svc), &[(*id, combo.clone())]) {
                Ok(scope) => {
                    self.scopes.push((*id, scope));
                    self.failed.retain(|(fid, _)| fid != id);
                }
                Err(e) => {
                    if self.failed.iter().any(|(fid, c)| fid == id && c == combo) {
                        continue;
                    }
                    self.failed.retain(|(fid, _)| fid != id);
                    self.failed.push((*id, combo.clone()));
                    failures.push(ConfirmKeyFailure {
                        key: name,
                        reason: classify_register_error(&e),
                    });
                }
            }
        }
        failures
    }

    /// 撤回窗口（`Phase::Holding`）开/关时调用（N-351）：窗口内临时注册 `hotkeys.confirm_discard`（⌃⌥N）= 撤回，
    /// 离开窗口即注销。幂等；确认期整组键已在时不重复注册。同一个坏键位只报一次。
    pub fn set_undo_active(&mut self, on: bool) -> Option<ConfirmKeyFailure> {
        if !on {
            self.undo_scope = None;
            return None;
        }
        if self.active || self.undo_scope.is_some() {
            return None;
        }
        let (id, name, combo) = self
            .keys
            .iter()
            .find(|(id, _, _)| *id == HK_CONFIRM_DISCARD)
            .cloned()?;
        match TempKeyScope::register(Arc::clone(&self.svc), &[(id, combo.clone())]) {
            Ok(scope) => {
                self.undo_scope = Some(scope);
                self.failed.retain(|(fid, _)| *fid != id);
                None
            }
            Err(e) => {
                if self.failed.iter().any(|(fid, c)| *fid == id && c == &combo) {
                    return None;
                }
                self.failed.retain(|(fid, _)| *fid != id);
                self.failed.push((id, combo));
                Some(ConfirmKeyFailure {
                    key: name,
                    reason: classify_register_error(&e),
                })
            }
        }
    }

    /// 配置热更新：确认键改了键位就重新注册。确认期外只记下新键位；确认期内逐个换键，
    /// 新键失败则回滚该键旧键位并按真实键名上报。非法键位保留旧键并上报 `Invalid`。
    pub fn reload(&mut self, cfg: &Config) -> Vec<ConfirmKeyFailure> {
        let mut failures = Vec::new();
        for i in 0..self.keys.len() {
            let (id, name, current) = self.keys[i].clone();
            let spec = cfg
                .get_str(&format!("hotkeys.{name}"))
                .unwrap_or_else(|| default_hotkey(name))
                .to_string();
            if self.specs.iter().any(|(n, s)| *n == name && s == &spec) {
                continue;
            }
            if let Some(entry) = self.specs.iter_mut().find(|(n, _)| *n == name) {
                entry.1 = spec.clone();
            }
            let new = match parse_hotkey(&spec) {
                Ok(c) => c,
                Err(_) => {
                    failures.push(ConfirmKeyFailure {
                        key: name,
                        reason: Some(HotkeyRegisterFailure::Invalid),
                    });
                    continue;
                }
            };
            if new == current {
                continue;
            }
            self.keys[i].2 = new.clone();
            self.failed.retain(|(fid, _)| *fid != id);
            if !self.active {
                continue;
            }
            self.scopes.retain(|(sid, _)| *sid != id); // 旧键随 Drop 注销
            match TempKeyScope::register(Arc::clone(&self.svc), &[(id, new.clone())]) {
                Ok(scope) => self.scopes.push((id, scope)),
                Err(e) => {
                    if !self.failed.iter().any(|(fid, c)| *fid == id && c == &new) {
                        self.failed.retain(|(fid, _)| *fid != id);
                        self.failed.push((id, new.clone()));
                        failures.push(ConfirmKeyFailure {
                            key: name,
                            reason: classify_register_error(&e),
                        });
                    }
                    // 回滚：旧键位重新注册；连旧键都回不去就留空（失败已报出）。
                    self.keys[i].2 = current.clone();
                    if let Ok(scope) =
                        TempKeyScope::register(Arc::clone(&self.svc), &[(id, current)])
                    {
                        self.scopes.push((id, scope));
                    }
                }
            }
        }
        failures
    }

    /// 把热键事件映射为确认动作；未处于确认态（临时键未注册）一律忽略。只响应按下。
    pub fn classify(&self, ev: &HotkeyEvent) -> Option<ConfirmKeyAction> {
        if !self.active {
            // 撤回窗口：只有“撤回”键注册着。
            let HotkeyEvent::Pressed(id, _) = ev else {
                return None;
            };
            return (self.undo_scope.is_some() && *id == HK_CONFIRM_DISCARD)
                .then_some(ConfirmKeyAction::Undo);
        }
        let HotkeyEvent::Pressed(id, _) = ev else {
            return None;
        };
        match *id {
            HK_CONFIRM_SEND => Some(ConfirmKeyAction::Send),
            HK_CONFIRM_DISCARD => Some(ConfirmKeyAction::Discard),
            HK_CONFIRM_RETRANSLATE => Some(ConfirmKeyAction::Retranslate),
            _ => None,
        }
    }
}

/// 热键配置的一个问题。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeyIssueKind {
    /// 规格不合法（无修饰键等）。
    Invalid(SpecError),
    /// 与应用内另一个热键重复，或撞系统/会议软件保留键。
    Conflict(Conflict),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeyIssue {
    /// 配置键名，如 `confirm_send`；场景热键为 `scene_<场景 id>`（T-0048）。
    pub key: String,
    pub kind: HotkeyIssueKind,
}

/// 参与全局注册的热键（`send`/`discard` 是面板内按键，不是全局键，不在此列）。
/// `phrase_1…6` 是常用语热键 ⌃⌥1…⌃⌥6（固定键位，无对应配置键，见 UI设计 §16 / `quick_phrase::HOTKEY_SLOTS`），
/// 列入这里只为让冲突检测覆盖它们（其它键改成 ⌃⌥1 会报冲突）。
///
/// `scene_next`（循环切场景）与 `cancel`（录音期间的取消键，T-0048/T-0051）同属全局键；每个场景自己的热键
/// （`scenes[].hotkey`，名字 `scene_<id>`）在 [`check_hotkey_config`] 里一并检查。
const GLOBAL_HOTKEYS: [(&str, &str); 22] = [
    ("phrase_1", "Ctrl+Alt+1"),
    ("phrase_2", "Ctrl+Alt+2"),
    ("phrase_3", "Ctrl+Alt+3"),
    ("phrase_4", "Ctrl+Alt+4"),
    ("phrase_5", "Ctrl+Alt+5"),
    ("phrase_6", "Ctrl+Alt+6"),
    ("hold", "Ctrl+Alt+Return"),
    ("toggle", "Ctrl+Alt+T"),
    ("toggle_overlay", "Ctrl+Alt+S"),
    ("pause_listen", "Ctrl+Alt+P"),
    ("unlock_overlay", "Ctrl+Alt+L"),
    ("confirm_send", "Ctrl+Alt+Y"),
    ("confirm_discard", "Ctrl+Alt+N"),
    ("confirm_retranslate", "Ctrl+Alt+R"),
    ("replay", "Ctrl+Alt+Z"),
    ("panic", "Ctrl+Alt+X"),
    ("read_latest", "Ctrl+Alt+V"),
    ("scene_next", "Ctrl+Alt+G"),
    ("speak_mode", "Ctrl+Alt+M"),
    ("focus_overlay", "Ctrl+Alt+F"),
    ("cancel", "Ctrl+Alt+C"),
    // V2 G02：发言静音键，默认空串=未设置（⌃⌥M 已是 speak_mode，不得挪用）；**唯一允许空串的热键**，见 [`is_unset_hotkey`]。
    ("mute", ""),
];

/// `hotkeys.mute` 为空串=未设置：校验放行、热键注册表跳过（G02）。其余热键空串仍按非法（`empty`）处理。
pub fn is_unset_hotkey(name: &str, spec: &str) -> bool {
    name == "mute" && spec.is_empty()
}

/// 配置里各场景绑定的热键：`(scene_<id>, 规格)`（空/缺省不计）。
pub fn scene_hotkeys(cfg: &Config) -> Vec<(String, String)> {
    cfg.get("scenes")
        .and_then(serde_json::Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|s| {
                    let id = s.get("id")?.as_str()?;
                    let hk = s.get("hotkey")?.as_str().filter(|h| !h.is_empty())?;
                    Some((format!("scene_{id}"), hk.to_string()))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 校验整套热键配置：每个键必须合法，且两两不重复、不撞保留键。供设置页保存前与 [测试] 前调用。
/// 含 `hotkeys.scene_next`/`hotkeys.cancel` 与各场景热键（`scene_<id>`）。
pub fn check_hotkey_config(cfg: &Config) -> Vec<HotkeyIssue> {
    let mut parsed: Vec<(String, KeyCombo)> = Vec::new();
    let mut issues = Vec::new();
    let named: Vec<(String, String)> = GLOBAL_HOTKEYS
        .iter()
        .map(|(name, default)| {
            let spec = cfg.get_str(&format!("hotkeys.{name}")).unwrap_or(default);
            ((*name).to_string(), spec.to_string())
        })
        .filter(|(name, spec)| !is_unset_hotkey(name, spec))
        .chain(scene_hotkeys(cfg))
        .collect();
    for (name, spec) in named {
        match parse_hotkey(&spec) {
            Ok(c) => parsed.push((name, c)),
            Err(e) => issues.push(HotkeyIssue {
                key: name,
                kind: HotkeyIssueKind::Invalid(e),
            }),
        }
    }
    for (name, combo) in &parsed {
        let others: Vec<(&str, KeyCombo)> = parsed
            .iter()
            .filter(|(n, _)| n != name)
            .map(|(n, c)| (n.as_str(), c.clone()))
            .collect();
        for c in detect_conflicts(combo, &others) {
            issues.push(HotkeyIssue {
                key: name.clone(),
                kind: HotkeyIssueKind::Conflict(c),
            });
        }
    }
    issues
}

/// `SpecError` → `hotkeys_check` 的 `detail` 标签（`E_HOTKEY_CONFLICT` 的原因后缀同用）。
pub fn spec_error_detail(e: &SpecError) -> &'static str {
    match e {
        SpecError::Empty => "empty",
        SpecError::NoKey => "no_key",
        SpecError::MultipleKeys => "multiple_keys",
        SpecError::UnknownKey(_) => "unknown_key",
        SpecError::NoModifier => "no_modifier",
        SpecError::ShiftOnly => "shift_only",
        SpecError::OptionOnly => "option_only",
    }
}

/// 某个全局键的默认键位（单一来源 = [`GLOBAL_HOTKEYS`]；`quick_run`/`quick_hotkeys`/确认键都读它，R-C3）。
/// 测试 `hotkey_defaults_match_schema` 断言它与 `spec/config.schema.json` 的 default 一致。未知名返回空串。
pub fn default_hotkey(name: &str) -> &'static str {
    GLOBAL_HOTKEYS
        .iter()
        .find(|(n, _)| *n == name)
        .map_or("", |(_, d)| *d)
}

/// 预检试注册用的临时 id（注册后立刻注销，不与任何常驻/临时键重号）。
const HK_PROBE: HotkeyId = HotkeyId(98);

/// 配置里可由用户改的全局键与场景键的当前规格（`phrase_*` 固定键位不在内），缺省取默认值。
fn named_specs(cfg: &Config) -> std::collections::BTreeMap<String, String> {
    GLOBAL_HOTKEYS
        .iter()
        .filter(|(name, _)| !name.starts_with("phrase_"))
        .map(|(name, default)| {
            let spec = cfg.get_str(&format!("hotkeys.{name}")).unwrap_or(default);
            ((*name).to_string(), spec.to_string())
        })
        .filter(|(name, spec)| !is_unset_hotkey(name, spec))
        .chain(scene_hotkeys(cfg))
        .collect()
}

fn hotkey_conflict(key: &str, reason: &str) -> AppError {
    AppError::with_detail(ErrorCode::HotkeyConflict, format!("hotkey:{key}:{reason}"))
}

/// 热键“先试注册、成功再落盘”的预检（T-0051）：`new` 相对 `old` **变化了**的热键（含场景热键、录音/确认期的临时键），
/// 先做规格与冲突检查（非法、仅 Option、撞保留键、与其它热键重复），再用临时 id 向系统试注册一次并立刻注销。
/// 任一失败返回 `E_HOTKEY_CONFLICT`，`detail=hotkey:<键名>:<原因>`（原因：`option_only|no_modifier|shift_only|empty|no_key|
/// multiple_keys|unknown_key|app|reserved|refused|invalid|register_failed`），调用方据此**不落盘**，旧键保持不动。
/// 没有变化的键不试注册（它们已在服务里，重复注册会被判重）；试注册被服务判为“本服务内重复”的不拦（上面的应用内冲突检查已覆盖）。
pub fn preflight_hotkeys(
    svc: Option<&dyn HotkeyService>,
    old: &Config,
    new: &Config,
) -> Result<(), AppError> {
    let (before, after) = (named_specs(old), named_specs(new));
    let changed: Vec<(&String, &String)> = after
        .iter()
        .filter(|(name, spec)| before.get(*name) != Some(*spec))
        .collect();
    if changed.is_empty() {
        return Ok(());
    }
    let issues = check_hotkey_config(new);
    for (name, _) in &changed {
        if let Some(i) = issues.iter().find(|i| &i.key == *name) {
            let reason = match &i.kind {
                HotkeyIssueKind::Invalid(e) => spec_error_detail(e),
                HotkeyIssueKind::Conflict(Conflict::App(_)) => "app",
                HotkeyIssueKind::Conflict(Conflict::Reserved(_)) => "reserved",
            };
            return Err(hotkey_conflict(name, reason));
        }
    }
    // 平台热键服务未装配（测试/降级）：只做上面的规格与冲突检查。
    let Some(svc) = svc else {
        return Ok(());
    };
    for (name, spec) in changed {
        let combo = parse_hotkey(spec).map_err(|e| hotkey_conflict(name, spec_error_detail(&e)))?;
        match svc.register(HK_PROBE, combo) {
            Ok(()) => {
                let _ = svc.unregister(HK_PROBE);
            }
            Err(e) => match classify_register_error(&e) {
                Some(HotkeyRegisterFailure::Conflict) => {}
                Some(HotkeyRegisterFailure::Refused) => {
                    return Err(hotkey_conflict(name, "refused"))
                }
                Some(HotkeyRegisterFailure::Invalid) => {
                    return Err(hotkey_conflict(name, "invalid"))
                }
                None => return Err(hotkey_conflict(name, "register_failed")),
            },
        }
    }
    Ok(())
}

/// platform 的“虚拟麦是否在运行”→ core 的探测结果。`Unsupported` 与其它错误都不下结论。
pub fn probe_vmic(p: &dyn VirtualMicProvider) -> VmicProbe {
    match p.virtual_mic_in_use() {
        Ok(true) => VmicProbe::InUse,
        Ok(false) => VmicProbe::NotInUse,
        Err(PlatformError::Unsupported) => VmicProbe::Unsupported,
        Err(_) => VmicProbe::Failed,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use ptt_core::ptt_ux::vmic_watch::{VmicHint, VmicWatcher, NOT_READ_GRACE_MS};
    use ptt_platform::mock;
    use serde_json::json;

    fn cfg_with(hotkeys: serde_json::Value) -> Config {
        Config::from_value(
            json!({"schema_version": ptt_core::config::SCHEMA_VERSION, "hotkeys": hotkeys}),
        )
        .unwrap()
    }

    /// G02：`hotkeys.mute` 空串合法（默认）；其他键空串仍拒（`empty`）；设了键位则参与冲突检测。
    #[test]
    fn hotkeys_mute_empty_is_valid_but_other_keys_empty_still_rejected() {
        assert!(
            check_hotkey_config(&Config::default()).is_empty(),
            "默认配置（mute 空）无问题"
        );
        assert!(check_hotkey_config(&cfg_with(json!({"mute": ""}))).is_empty());
        let bad = check_hotkey_config(&cfg_with(json!({"panic": ""})));
        assert!(bad
            .iter()
            .any(|i| i.key == "panic" && i.kind == HotkeyIssueKind::Invalid(SpecError::Empty)));
        let bad = check_hotkey_config(&cfg_with(json!({"scene_next": ""})));
        assert!(bad.iter().any(|i| i.key == "scene_next"));
        // 设了键位：与别的键重复会报冲突；合法且不重复则无问题
        assert!(check_hotkey_config(&cfg_with(json!({"mute": "Ctrl+Alt+U"}))).is_empty());
        let dup = check_hotkey_config(&cfg_with(json!({"mute": "Ctrl+Alt+X"})));
        assert!(dup.iter().any(|i| i.key == "mute" || i.key == "panic"));
        // 预检：mute 从空改成合法键放行，改回空串也放行；panic 改成空串被拒
        let old = Config::default();
        let set =
            Config::from_value(json!({"schema_version": ptt_core::config::SCHEMA_VERSION, "hotkeys": {"mute": "Ctrl+Alt+U"}}))
                .unwrap();
        assert!(preflight_hotkeys(None, &old, &set).is_ok());
        assert!(preflight_hotkeys(None, &set, &old).is_ok());
        let empty_panic = Config::from_value(
            json!({"schema_version": ptt_core::config::SCHEMA_VERSION, "hotkeys": {"panic": ""}}),
        )
        .unwrap();
        assert!(preflight_hotkeys(None, &old, &empty_panic).is_err());
        assert_eq!(default_hotkey("mute"), "");
    }

    #[test]
    fn ptt_ux_confirm_keys_registered_only_while_active_and_unregistered_at_once() {
        let (svc, h) = mock::build();
        let mut host = ConfirmKeyHost::from_config(svc.hotkey.clone(), &Config::default()).unwrap();
        assert_eq!(h.hotkey.registered(), 0, "未进入确认态不得注册");
        assert!(host.set_active(true).is_empty());
        assert!(host.is_active());
        assert_eq!(h.hotkey.registered(), 3);
        assert!(host.set_active(true).is_empty()); // 幂等：不重复注册
        assert_eq!(h.hotkey.registered(), 3);
        host.set_active(false);
        assert!(!host.is_active());
        assert_eq!(h.hotkey.registered(), 0, "离开确认态立即注销");
        host.set_active(false);
    }

    #[test]
    fn ptt_ux_confirm_keys_map_to_actions_only_when_active() {
        let (svc, h) = mock::build();
        let mut host = ConfirmKeyHost::from_config(svc.hotkey.clone(), &Config::default()).unwrap();
        let pressed = |id| HotkeyEvent::Pressed(id, 1);
        assert_eq!(
            host.classify(&pressed(HK_CONFIRM_SEND)),
            None,
            "未注册时忽略"
        );
        assert!(host.set_active(true).is_empty());
        assert_eq!(
            host.classify(&pressed(HK_CONFIRM_SEND)),
            Some(ConfirmKeyAction::Send)
        );
        assert_eq!(
            host.classify(&pressed(HK_CONFIRM_DISCARD)),
            Some(ConfirmKeyAction::Discard)
        );
        assert_eq!(
            host.classify(&pressed(HK_CONFIRM_RETRANSLATE)),
            Some(ConfirmKeyAction::Retranslate)
        );
        assert_eq!(
            host.classify(&HotkeyEvent::Released(HK_CONFIRM_SEND, 2)),
            None
        );
        assert_eq!(host.classify(&pressed(HotkeyId(99))), None);
        // 经 mock 真正“按下”已注册的键能收到事件；注销后按键无效。
        assert!(h.hotkey.press(HK_CONFIRM_SEND, 3));
        host.set_active(false);
        assert!(!h.hotkey.press(HK_CONFIRM_SEND, 4), "注销后按键不再送达");
    }

    /// 票 01：确认键逐个注册——某个键失败不连坐其余键，失败按真实配置键名返回；同一坏键位只报一次。
    #[test]
    fn ptt_ux_confirm_key_failure_is_per_key_named_and_deduped() {
        let (svc, h) = mock::build();
        // 预先占用 ⌃⌥Y（confirm_send）。
        let send_combo = parse_hotkey("Ctrl+Alt+Y").unwrap();
        svc.hotkey
            .register(HotkeyId(900), send_combo.clone())
            .unwrap();
        let mut host = ConfirmKeyHost::from_config(svc.hotkey.clone(), &Config::default()).unwrap();
        let failures = host.set_active(true);
        assert_eq!(failures.len(), 1, "{failures:?}");
        assert_eq!(failures[0].key, "confirm_send");
        assert!(host.is_active(), "部分失败仍算进入确认态");
        assert!(!h.hotkey.press(HK_CONFIRM_SEND, 1), "冲突键不可用");
        assert!(h.hotkey.press(HK_CONFIRM_DISCARD, 1), "其余键照常可用");
        assert!(h.hotkey.press(HK_CONFIRM_RETRANSLATE, 1));
        // 离开再进：同一个坏键位不重复上报。
        host.set_active(false);
        assert!(host.set_active(true).is_empty(), "坏键不重复刷屏");
        assert_eq!(h.hotkey.combo(HK_CONFIRM_SEND), None);
        assert_eq!(
            h.hotkey.combo(HK_CONFIRM_DISCARD),
            Some(parse_hotkey("Ctrl+Alt+N").unwrap())
        );
    }

    #[test]
    fn ptt_ux_confirm_key_registration_failure_keeps_other_keys() {
        let (svc, h) = mock::build();
        let mut host = ConfirmKeyHost::from_config(svc.hotkey.clone(), &Config::default()).unwrap();
        // 第 2 次注册（confirm_discard）失败。
        h.hotkey.fail_nth_register(2);
        let failures = host.set_active(true);
        assert_eq!(failures.len(), 1, "{failures:?}");
        assert_eq!(failures[0].key, "confirm_discard");
        assert!(host.is_active());
        assert_eq!(h.hotkey.registered(), 2, "只少了失败的那一个键");
        assert!(!h.hotkey.press(HK_CONFIRM_DISCARD, 1));
        assert!(h.hotkey.press(HK_CONFIRM_SEND, 1));
    }

    /// 票 01：确认期改键——成功则换到新键；新键被占用则回滚旧键；非法规格保留旧键。
    #[test]
    fn ptt_ux_confirm_keys_reload_rebinds_rolls_back_and_rejects_bad_spec() {
        let (svc, h) = mock::build();
        let mut host = ConfirmKeyHost::from_config(svc.hotkey.clone(), &Config::default()).unwrap();
        assert!(host.set_active(true).is_empty());
        let old_send = parse_hotkey("Ctrl+Alt+Y").unwrap();
        let new_send = parse_hotkey("Ctrl+Alt+K").unwrap();
        assert_eq!(h.hotkey.combo(HK_CONFIRM_SEND), Some(old_send.clone()));
        // 正常改键：注册新键、注销旧键。
        assert!(host
            .reload(&cfg_with(json!({"confirm_send": "Ctrl+Alt+K"})))
            .is_empty());
        assert_eq!(h.hotkey.combo(HK_CONFIRM_SEND), Some(new_send.clone()));
        assert!(h.hotkey.press(HK_CONFIRM_SEND, 1));
        // 改到被占用的键：报真实键名并回滚旧键位。
        svc.hotkey
            .register(HotkeyId(901), parse_hotkey("Ctrl+Alt+J").unwrap())
            .unwrap();
        let failures = host.reload(&cfg_with(json!({"confirm_send": "Ctrl+Alt+J"})));
        assert_eq!(failures.len(), 1, "{failures:?}");
        assert_eq!(failures[0].key, "confirm_send");
        assert_eq!(
            h.hotkey.combo(HK_CONFIRM_SEND),
            Some(new_send),
            "失败必须回滚到改键前的有效键位"
        );
        // 非法规格：保留旧键并报 Invalid。
        let failures = host.reload(&cfg_with(json!({"confirm_send": "Y"})));
        assert_eq!(failures.len(), 1, "{failures:?}");
        assert_eq!(failures[0].key, "confirm_send");
        assert_eq!(failures[0].reason, Some(HotkeyRegisterFailure::Invalid));
        assert!(h.hotkey.combo(HK_CONFIRM_SEND).is_some());
    }

    /// N-351：撤回窗口只注册 ⌃⌥N；失败也按真实配置键名上报，且同一坏键不重复。
    #[test]
    fn ptt_ux_undo_key_failure_names_discard_and_dedupes() {
        let (svc, _h) = mock::build();
        svc.hotkey
            .register(HotkeyId(902), parse_hotkey("Ctrl+Alt+N").unwrap())
            .unwrap();
        let mut host = ConfirmKeyHost::from_config(svc.hotkey.clone(), &Config::default()).unwrap();
        let f = host.set_undo_active(true).expect("⌃⌥N 被占用应上报");
        assert_eq!(f.key, "confirm_discard");
        host.set_undo_active(false);
        assert!(host.set_undo_active(true).is_none(), "同一坏键不重复");
    }

    #[test]
    fn ptt_ux_confirm_keys_follow_config_and_reject_bad_spec() {
        let (svc, _h) = mock::build();
        let cfg = cfg_with(json!({"confirm_send": "Ctrl+Alt+K"}));
        assert!(ConfirmKeyHost::from_config(svc.hotkey.clone(), &cfg).is_ok());
        let bad = cfg_with(json!({"confirm_send": "Y"}));
        assert!(matches!(
            ConfirmKeyHost::from_config(svc.hotkey.clone(), &bad),
            Err(SpecError::NoModifier)
        ));
    }

    #[test]
    fn ptt_ux_hotkey_defaults_have_no_conflicts() {
        assert_eq!(check_hotkey_config(&Config::default()), vec![]);
    }

    #[test]
    fn ptt_ux_hotkey_duplicate_and_reserved_and_invalid_detected() {
        // panic 与 confirm_send 撞键 → 双方各报一次应用内冲突。
        let cfg = cfg_with(json!({"panic": "Ctrl+Alt+Y"}));
        let issues = check_hotkey_config(&cfg);
        assert!(issues.iter().any(|i| i.key == "panic"
            && i.kind == HotkeyIssueKind::Conflict(Conflict::App("confirm_send".into()))));
        assert!(issues.iter().any(|i| i.key == "confirm_send"
            && i.kind == HotkeyIssueKind::Conflict(Conflict::App("panic".into()))));
        // 撞会议软件保留键（Zoom 静音）。
        let z = check_hotkey_config(&cfg_with(json!({"panic": "Cmd+Shift+A"})));
        assert!(z.iter().any(|i| i.key == "panic"
            && matches!(&i.kind, HotkeyIssueKind::Conflict(Conflict::Reserved(s)) if s.contains("Zoom"))));
        // 没有修饰键。
        let inv = check_hotkey_config(&cfg_with(json!({"panic": "X"})));
        assert!(
            inv.iter()
                .any(|i| i.key == "panic"
                    && i.kind == HotkeyIssueKind::Invalid(SpecError::NoModifier))
        );
    }

    /// R-C3：热键默认值只有一份（`GLOBAL_HOTKEYS`），且与 spec/config.schema.json 的 default 逐项一致（防漂移）。
    #[test]
    fn hotkey_defaults_match_schema() {
        let d = Config::default();
        for (name, default) in GLOBAL_HOTKEYS
            .iter()
            .filter(|(n, _)| !n.starts_with("phrase_"))
        {
            assert_eq!(
                d.get_str(&format!("hotkeys.{name}")),
                Some(*default),
                "hotkeys.{name} 的默认键位与 schema 不一致"
            );
        }
        assert_eq!(default_hotkey("panic"), "Ctrl+Alt+X");
        assert_eq!(default_hotkey("nope"), "");
    }

    #[test]
    fn ptt_ux_hotkey_phrase_slots_are_covered_by_conflict_detection() {
        assert_eq!(
            GLOBAL_HOTKEYS.len(),
            // 11 个原有全局键 + scene_next + cancel（T-0048）+ speak_mode（U7b）+ focus_overlay（F6）+ mute（V2 G02，默认空串）+ 常用语槽位
            16 + ptt_core::quick_phrase::HOTKEY_SLOTS
        );
        // 把 panic 改成 ⌃⌥1：与常用语 1 互报冲突。
        let issues = check_hotkey_config(&cfg_with(json!({"panic": "Ctrl+Alt+1"})));
        assert!(issues.iter().any(|i| i.key == "panic"
            && i.kind == HotkeyIssueKind::Conflict(Conflict::App("phrase_1".into()))));
        assert!(issues.iter().any(|i| i.key == "phrase_1"
            && i.kind == HotkeyIssueKind::Conflict(Conflict::App("panic".into()))));
    }

    #[test]
    fn hotkey_option_only_is_reported_as_invalid_option_only_including_defaults_clean() {
        let issues = check_hotkey_config(&cfg_with(json!({"panic": "Alt+Shift+K"})));
        assert!(
            issues
                .iter()
                .any(|i| i.key == "panic"
                    && i.kind == HotkeyIssueKind::Invalid(SpecError::OptionOnly))
        );
        // 场景热键同样拒绝
        let mut v = Config::default().as_value().clone();
        v["scenes"] = json!([{"id": "a", "name": "a", "values": {}, "hotkey": "Alt+K"}]);
        let c = Config::from_value(v).unwrap();
        assert!(check_hotkey_config(&c).iter().any(
            |i| i.key == "scene_a" && i.kind == HotkeyIssueKind::Invalid(SpecError::OptionOnly)
        ));
        // 全部默认值（含 scene_next/cancel）都不是仅 Option
        assert_eq!(check_hotkey_config(&Config::default()), vec![]);
    }

    fn patch_cfg(f: impl FnOnce(&mut serde_json::Value)) -> Config {
        let mut v = Config::default().as_value().clone();
        f(&mut v);
        Config::from_value(v).unwrap()
    }

    #[test]
    fn hotkey_preflight_unchanged_keys_are_not_probed_and_probe_leaves_nothing_registered() {
        let (svc, h) = mock::build();
        let old = Config::default();
        let new = patch_cfg(|v| v["hotkeys"]["toggle"] = json!("Ctrl+Alt+K"));
        // 无变化：即使第一次 register 会失败也不会被调用
        h.hotkey.fail_nth_register(1);
        assert!(preflight_hotkeys(Some(svc.hotkey.as_ref()), &old, &old).is_ok());
        h.hotkey.fail_nth_register(99);
        assert!(preflight_hotkeys(Some(svc.hotkey.as_ref()), &old, &new).is_ok());
        assert_eq!(h.hotkey.registered(), 0, "预检的试注册立即注销");
    }

    #[test]
    fn hotkey_preflight_register_failure_reports_conflict_with_reason_and_nothing_leaks() {
        let (svc, h) = mock::build();
        let old = Config::default();
        let new = patch_cfg(|v| v["hotkeys"]["toggle"] = json!("Ctrl+Alt+K"));
        h.hotkey.fail_nth_register(1);
        let e = preflight_hotkeys(Some(svc.hotkey.as_ref()), &old, &new).unwrap_err();
        assert_eq!(e.code, ptt_core::ErrorCode::HotkeyConflict);
        assert_eq!(e.detail.as_deref(), Some("hotkey:toggle:register_failed"));
        assert_eq!(h.hotkey.registered(), 0);
    }

    #[test]
    fn hotkey_preflight_rejects_option_only_reserved_and_duplicates_before_touching_the_os() {
        let (svc, h) = mock::build();
        let old = Config::default();
        h.hotkey.fail_nth_register(1); // 若走到试注册就会失败；下面的拒绝都应在此之前
        let detail = |new: &Config| {
            preflight_hotkeys(Some(svc.hotkey.as_ref()), &old, new)
                .unwrap_err()
                .detail
                .unwrap()
        };
        assert_eq!(
            detail(&patch_cfg(|v| v["hotkeys"]["toggle"] = json!("Alt+K"))),
            "hotkey:toggle:option_only"
        );
        assert_eq!(
            detail(&patch_cfg(|v| v["hotkeys"]["toggle"] = json!("Cmd+Space"))),
            "hotkey:toggle:reserved"
        );
        assert_eq!(
            detail(&patch_cfg(|v| v["hotkeys"]["toggle"] = json!("Ctrl+Alt+Z"))),
            "hotkey:toggle:app"
        );
        // 循环切换预设键（scene_next）：改成与既有键相同的组合，保存前如实报冲突，不静默覆盖
        assert_eq!(
            detail(&patch_cfg(
                |v| v["hotkeys"]["scene_next"] = json!("Ctrl+Alt+Z")
            )),
            "hotkey:scene_next:app"
        );
        assert_eq!(
            detail(&patch_cfg(|v| v["hotkeys"]["toggle"] = json!("Ctrl+Alt+"))),
            "hotkey:toggle:no_key"
        );
        assert_eq!(
            detail(&patch_cfg(
                |v| v["scenes"] =
                    json!([{"id": "a", "name": "a", "values": {}, "hotkey": "Alt+Shift+K"}])
            )),
            "hotkey:scene_a:option_only"
        );
        assert_eq!(h.hotkey.registered(), 0);
    }

    #[test]
    fn hotkey_preflight_covers_cancel_and_temp_keys_that_are_not_registered_right_now() {
        let (svc, h) = mock::build();
        let old = Config::default();
        let new = patch_cfg(|v| v["hotkeys"]["cancel"] = json!("Ctrl+Alt+K"));
        h.hotkey.fail_nth_register(1);
        let e = preflight_hotkeys(Some(svc.hotkey.as_ref()), &old, &new).unwrap_err();
        assert_eq!(e.detail.as_deref(), Some("hotkey:cancel:register_failed"));
    }

    #[test]
    fn ptt_ux_hotkey_panic_is_ctrl_alt_x_by_default() {
        let c = Config::default();
        assert_eq!(c.get_str("hotkeys.panic"), Some("Ctrl+Alt+X"));
        assert_eq!(c.get_str("hotkeys.confirm_send"), Some("Ctrl+Alt+Y"));
        assert_eq!(c.get_str("hotkeys.confirm_discard"), Some("Ctrl+Alt+N"));
        assert_eq!(c.get_str("hotkeys.confirm_retranslate"), Some("Ctrl+Alt+R"));
    }

    #[test]
    fn ptt_ux_vmic_probe_maps_platform_results_and_watcher_says_reading_only() {
        let (svc, h) = mock::build();
        assert_eq!(probe_vmic(svc.vmic.as_ref()), VmicProbe::NotInUse);
        h.vmic.set_in_use(true);
        assert_eq!(probe_vmic(svc.vmic.as_ref()), VmicProbe::InUse);
        let mut w = VmicWatcher::new();
        assert_eq!(
            w.observe(0, probe_vmic(svc.vmic.as_ref()), false),
            Some(VmicHint::Reading)
        );
        h.vmic.set_in_use(false);
        assert_eq!(w.observe(1_000, probe_vmic(svc.vmic.as_ref()), false), None);
        assert_eq!(
            w.observe(
                1_000 + NOT_READ_GRACE_MS,
                probe_vmic(svc.vmic.as_ref()),
                false
            ),
            Some(VmicHint::NotReadYet)
        );
    }

    #[test]
    fn ptt_ux_vmic_probe_unsupported_platform_makes_no_claim() {
        let svc = ptt_platform::unsupported::unsupported_services(
            ptt_platform::unsupported::empty_caps(ptt_platform::PlatformId::Linux),
        );
        assert_eq!(probe_vmic(svc.vmic.as_ref()), VmicProbe::Unsupported);
    }
}
