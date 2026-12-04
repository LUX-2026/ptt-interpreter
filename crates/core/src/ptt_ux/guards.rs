//! §6 误操作保护清单中没有别处承载的几项（PRODUCT.md §6，T-0032）：
//! - 按错语言的**非模态提示**（只提示，绝不自动切换语言）；
//! - 实时连续（`speak.trigger=live`）+ 自动发送（`speak.confirm=false`）必须经二次确认（`speak.live_auto_ack`）才允许保存；
//! - “清空上下文”有撤销窗口。
//!
//! 其余项：撤回窗口/确认面板/紧急停声/数字校验/串音保护在 `state.rs` 与 `panic`/`crosstalk`，清除数据确认词在 `privacy`。

use crate::state::Trigger;
use crate::types::Lang;

// ───────────── 按错语言提示 ─────────────

/// 一次判断所需的最少识别字符数（太短的句子语种不可靠）。
pub const LANG_HINT_MIN_CHARS: usize = 4;
/// 同一类提示的最短间隔（ms），避免连续误触时反复弹。
pub const LANG_HINT_COOLDOWN_MS: u64 = 30_000;
/// 检测到语种不符时是否自动切换：**永远不**（只提示，由用户决定）。
pub const LANG_AUTO_SWITCH: bool = false;

/// 语种不符提示（不含文本，只含两个语言代码）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LangHint {
    pub expected: Lang,
    pub detected: Lang,
}

fn primary(l: &Lang) -> &str {
    l.0.split(['-', '_']).next().unwrap_or("")
}

/// 识别结果语种与“我说的语言”（`lang.mine`）不符时给出提示；相符/未知/文本过短返回 `None`。
pub fn check_spoken_lang(expected: &Lang, detected: &Lang, text_chars: usize) -> Option<LangHint> {
    if text_chars < LANG_HINT_MIN_CHARS {
        return None;
    }
    let (e, d) = (primary(expected), primary(detected));
    if e.is_empty() || d.is_empty() || e.eq_ignore_ascii_case(d) {
        return None;
    }
    Some(LangHint {
        expected: expected.clone(),
        detected: detected.clone(),
    })
}

/// 带冷却的提示门：同一场里 30s 内只提示一次。
#[derive(Debug, Clone, Default)]
pub struct LangHintGate {
    last_ms: Option<u64>,
}

impl LangHintGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// 返回 `true` 表示此刻应显示提示（并记下时间）。
    pub fn should_show(&mut self, now_ms: u64) -> bool {
        match self.last_ms {
            Some(t) if now_ms.saturating_sub(t) < LANG_HINT_COOLDOWN_MS => false,
            _ => {
                self.last_ms = Some(now_ms);
                true
            }
        }
    }
}

// ───────────── 实时连续 + 自动发送二次确认 ─────────────

/// 配置组合被阻止保存的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveAutoBlocked {
    /// `trigger=live` 且 `confirm=false`，但用户尚未在二次确认里勾选“我了解”。
    NeedsAck,
}

/// 校验 `speak.trigger` / `speak.confirm` / `speak.live_auto_ack` 的组合（设置页保存前调用）。
pub fn validate_live_auto(
    trigger: Trigger,
    confirm: bool,
    ack: bool,
) -> Result<(), LiveAutoBlocked> {
    if trigger == Trigger::Live && !confirm && !ack {
        Err(LiveAutoBlocked::NeedsAck)
    } else {
        Ok(())
    }
}

// ───────────── 清空上下文可撤销 ─────────────

/// 清空后可撤销的时长（ms，自拟初值）。
pub const CONTEXT_UNDO_MS: u64 = 10_000;

/// “清空上下文”的撤销记录：保存被清出上下文的句 id，窗口内可恢复。
#[derive(Debug, Clone, Default)]
pub struct ContextClearGuard {
    cleared: Option<(u64, Vec<i64>)>,
}

impl ContextClearGuard {
    pub fn new() -> Self {
        Self::default()
    }

    /// 记录一次清空（`ids` 为清空前仍在上下文里的句 id）；覆盖上一次记录。
    pub fn record_clear(&mut self, now_ms: u64, ids: Vec<i64>) {
        self.cleared = Some((now_ms, ids));
    }

    /// 窗口内可撤销吗。
    pub fn can_undo(&self, now_ms: u64) -> bool {
        self.cleared
            .as_ref()
            .is_some_and(|(t, _)| now_ms.saturating_sub(*t) <= CONTEXT_UNDO_MS)
    }

    /// 撤销：窗口内返回要恢复进上下文的句 id（只能撤销一次）；过期返回 `None`。
    pub fn undo(&mut self, now_ms: u64) -> Option<Vec<i64>> {
        let (t, ids) = self.cleared.take()?;
        (now_ms.saturating_sub(t) <= CONTEXT_UNDO_MS).then_some(ids)
    }
}
