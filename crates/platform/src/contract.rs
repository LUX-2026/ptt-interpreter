//! 平台实现契约套件（spec/platform-abstraction.md §4、ADR-0010、T-0044）。
//!
//! 任何 `PlatformServices` 实现（mock、各平台 crate、`unsupported`）都应通过 [`check_services`]：
//! 返回的违规列表为空即合格。套件只做同步、无副作用的检查（不抓音频、不弹权限、不写密钥）。
//! 新增平台 crate 时，在其测试里 `assert!(check_services(&services()).is_empty())` 即可接入。

use crate::{HotkeyBackend, PResult, PermState, PlatformCaps, PlatformError, PlatformServices};
use std::collections::HashSet;

/// 返回全部违规描述；空 = 通过。
pub fn check_services(s: &PlatformServices) -> Vec<String> {
    let mut v = Vec::new();
    check_caps(&s.caps, &mut v);

    // 能力与实现一致
    if s.caps.can_exclude_self_audio != s.capture.capabilities().exclude_self {
        v.push("caps.can_exclude_self_audio 与 capture.capabilities().exclude_self 不一致".into());
    }
    if s.caps.can_per_app_audio != s.capture.capabilities().per_app {
        v.push("caps.can_per_app_audio 与 capture.capabilities().per_app 不一致".into());
    }
    for k in &s.caps.permissions_required {
        if s.perms.state(*k) == PermState::NotApplicable {
            v.push(format!(
                "permissions_required 含 {k:?}，但 perms.state 为 NotApplicable"
            ));
        }
    }
    if s.caps.virtual_mic_in_use {
        let r: PResult<bool> = s.vmic.virtual_mic_in_use();
        if r == Err(PlatformError::Unsupported) {
            v.push("caps.virtual_mic_in_use=true 但 virtual_mic_in_use() 返回 Unsupported".into());
        }
    }
    if s.caps.needs_virtual_mic_driver && s.vmic.display_name().is_empty() {
        v.push("needs_virtual_mic_driver=true 但 vmic.display_name() 为空".into());
    }

    // 密钥存储：声明了名称才应可用；未声明必须明确 Unsupported
    let secret_unsupported = s.secrets.get("__contract_probe__") == Err(PlatformError::Unsupported);
    if s.caps.secret_store_name.is_empty() != secret_unsupported {
        v.push("secret_store_name 为空 当且仅当 secrets.get 返回 Unsupported".into());
    }

    // 目录：要么全空（未实现），要么全非空且互不相同
    let dirs = [
        s.dirs.data_dir(),
        s.dirs.cache_dir(),
        s.dirs.log_dir(),
        s.dirs.voices_dir(),
    ];
    let empties = dirs.iter().filter(|p| p.as_os_str().is_empty()).count();
    if empties != 0 && empties != dirs.len() {
        v.push("AppDirs 部分为空：须全空（未实现）或全部非空".into());
    }
    if empties == 0 && dirs.iter().collect::<HashSet<_>>().len() != dirs.len() {
        v.push("AppDirs 的 data/cache/log/voices 目录须互不相同".into());
    }

    // 热键后端唯一（adopted R-09/R-13）
    match s.hotkey.backend() {
        HotkeyBackend::Native => {}
        // 占位实现不得发 Native 文凭：只能声明 Unavailable，且 register 必须真的失败（P3-v2-12-1）
        HotkeyBackend::Unavailable => {
            let probe = crate::KeyCombo {
                ctrl: true,
                alt: true,
                shift: false,
                cmd: false,
                key: "F19".into(),
            };
            if s.hotkey.register(crate::HotkeyId(u32::MAX), probe).is_ok() {
                let _ = s.hotkey.unregister(crate::HotkeyId(u32::MAX));
                v.push("hotkey.backend()=Unavailable 但 register 成功了".into());
            }
        }
    }
    v
}

fn check_caps(c: &PlatformCaps, v: &mut Vec<String>) {
    if c.modifier_labels.ctrl_alt.is_empty() {
        v.push("modifier_labels.ctrl_alt 为空".into());
    }
    let mut seen = HashSet::new();
    for p in &c.permissions_required {
        if !seen.insert(*p) {
            v.push(format!("permissions_required 重复：{p:?}"));
        }
    }
}
