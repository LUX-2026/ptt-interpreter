//! 首启入口补齐（工单 07 / spec §6.10）：由四项地基重算 `onboarding.pending` 与 `done`。
//!
//! 前端负责收集实况（权限、翻译配置、核心模型是否就绪），这里只做纯判定与合并写；
//! 启动与模型批次完成时调用。`guided`（流程层）与 `done`（地基层）不互相冒充：
//! - 自动开向导只看 `guided`（`ConfigService::onboarding_guided`）。
//! - `done` 每次重算后写回；环境退化会如实反映，不依赖用户重走向导。

use ptt_capability::wizard_steps::Foundations;
use ptt_core::AppError;

use crate::composition::config_svc::ConfigService;

/// 未满足项按固定顺序输出（与 `Foundations::missing()` 一致）。
pub const PENDING_ORDER: [&str; 4] = ["system_audio", "microphone", "translate", "models"];

/// 四项地基 → `pending` 枚举（未知值不在此产生）。
pub fn pending_of(f: Foundations) -> Vec<String> {
    let pairs = [
        ("system_audio", f.system_audio),
        ("microphone", f.microphone),
        ("translate", f.translate),
        ("models", f.models),
    ];
    pairs
        .into_iter()
        .filter(|&(_, ok)| !ok)
        .map(|(k, _)| k.to_string())
        .collect()
}

/// 重算并写回 `onboarding.pending` / `onboarding.done`。只读配置不写；返回是否有变化。
pub fn refresh(config: &ConfigService, facts: Foundations) -> Result<bool, AppError> {
    if config.notes().read_only.is_some() {
        return Ok(false);
    }
    let pending = pending_of(facts);
    let done = pending.is_empty();
    let before_pending = config.onboarding_pending();
    let before_done = config.get().get_bool("onboarding.done").unwrap_or(false);
    if before_pending == pending && before_done == done {
        return Ok(false);
    }
    config.set_patch(&serde_json::json!({
        "onboarding": { "pending": pending, "done": done }
    }))?;
    Ok(true)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use std::fs;

    fn all_ok() -> Foundations {
        Foundations {
            system_audio: true,
            microphone: true,
            translate: true,
            models: true,
        }
    }

    fn open(contents: &[u8]) -> (tempfile::TempDir, ConfigService) {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("config.json"), contents).unwrap();
        let s = ConfigService::open(d.path()).unwrap();
        (d, s)
    }

    /// 验收 13/25/32：`pending` 固定顺序，未知/乱序输入不改变顺序。
    #[test]
    fn pending_uses_fixed_order() {
        let f = Foundations {
            system_audio: false,
            microphone: true,
            translate: false,
            models: false,
        };
        assert_eq!(pending_of(f), vec!["system_audio", "translate", "models"]);
        assert!(pending_of(all_ok()).is_empty());
    }

    /// 验收 25/36：模型补齐后重算 → pending 清空、done 写回；重复调用无副作用。
    #[test]
    fn refresh_writes_pending_and_done_idempotently() {
        let (_d, s) = open(br#"{"schema_version": 6}"#);
        let missing_models = Foundations {
            models: false,
            ..all_ok()
        };
        assert!(refresh(&s, missing_models).unwrap());
        assert_eq!(s.onboarding_pending(), vec!["models".to_string()]);
        assert!(!s.onboarding_done());
        assert!(!refresh(&s, missing_models).unwrap(), "重复调用不重复写");

        assert!(refresh(&s, all_ok()).unwrap());
        assert!(s.onboarding_pending().is_empty());
        assert!(s.onboarding_done(), "四项全通 → done=true");
        assert!(!refresh(&s, all_ok()).unwrap());
    }

    /// 只读配置：不写 pending/done，也不改原文件。
    #[test]
    fn refresh_never_writes_read_only() {
        let (d, s) = open(br#"{"schema_version": 99}"#);
        let original = fs::read(d.path().join("config.json")).unwrap();
        assert!(!refresh(&s, Foundations::default()).unwrap());
        assert_eq!(fs::read(d.path().join("config.json")).unwrap(), original);
    }
}
