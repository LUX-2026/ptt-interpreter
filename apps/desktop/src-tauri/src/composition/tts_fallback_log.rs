//! TTS 引擎回退链的结构化日志（Kokoro → 系统朗读）。
//!
//! 每次回退打一行：`event=tts_fallback`、`source`=起引擎、`state`=目标引擎、`reason`=不可用原因。
//! 四个字段都在 `logging::ALLOWED_FIELDS` 白名单内（否则整条会被丢弃）；不带合成文本。

use ptt_tts::engine::Degrade;

/// 把 `drain_degrades` 取到的每条降级各记一行。字段值是枚举的 Debug 名（`Clone`/`Kokoro`/`System`、
/// `ModelMissing`/`LoadFailed`/`Timeout`/`Failing`/`LangUnsupported`），与 spec 一致。
pub fn log_degrades(degrades: &[Degrade]) {
    for d in degrades {
        tracing::info!(
            target: "ptt::app",
            event = "tts_fallback",
            source = ?d.from,
            state = ?d.to,
            reason = ?d.reason,
            "tts fallback"
        );
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn fallback_log_fields_are_whitelisted() {
        for f in ["event", "source", "state", "reason"] {
            assert!(
                crate::logging::ALLOWED_FIELDS.contains(&f),
                "日志字段 `{f}` 不在白名单"
            );
        }
    }
}
