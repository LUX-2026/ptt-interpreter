//! 滚动会议背景（ADR-0007 §5；功能设计 §19）：固定段（用户写 ≤80）+ 自动段（模型维护 ≤220），合计 ≤300。
//! 可见/可手改/可固定/可重置/可清空/可撤销（保留最近 N=3 版）。用户写的固定段永不被自动改写。

use crate::config::{MinutesConfig, BG_MIN_SIMILARITY};
use crate::neutralize_angles;
use crate::similarity::jaccard3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BgSource {
    User,
    Minutes,
    Reset,
}

impl BgSource {
    /// 与 db.sql `background_versions.source` 一致。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Minutes => "minutes",
            Self::Reset => "reset",
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct BgVersion {
    pub fixed: String,
    pub auto: String,
    pub source: BgSource,
}

impl std::fmt::Debug for BgVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BgVersion")
            .field("source", &self.source)
            .field(
                "chars",
                &(self.fixed.chars().count() + self.auto.chars().count()),
            )
            .finish()
    }
}

/// 模型产出的自动段被拒绝的原因（拒绝则保留旧版）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BgReject {
    Pinned,
    Empty,
    TooLong,
    Unchanged,
    /// 与旧自动段几乎无重合，视为整段重写/被误识别带偏。
    TooDifferent,
}

#[derive(Debug, Clone)]
pub struct Background {
    versions: Vec<BgVersion>,
    pinned: bool,
    keep: usize,
    fixed_max: usize,
    auto_max: usize,
    total_max: usize,
}

/// 去控制字符/换行、尖括号全角化、trim。
pub fn clean_line(s: &str) -> String {
    neutralize_angles(s)
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_string()
}

fn take_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

impl Background {
    pub fn new(cfg: &MinutesConfig) -> Self {
        Self {
            versions: vec![BgVersion {
                fixed: String::new(),
                auto: String::new(),
                source: BgSource::Reset,
            }],
            pinned: false,
            keep: cfg.bg_versions_keep.max(1),
            fixed_max: cfg.bg_fixed_max,
            auto_max: cfg.bg_auto_max,
            total_max: cfg.bg_total_max,
        }
    }

    fn cur(&self) -> &BgVersion {
        // versions 恒非空（new 时放入初始版，撤销保留至少一版）。
        &self.versions[self.versions.len() - 1]
    }
    pub fn fixed(&self) -> &str {
        &self.cur().fixed
    }
    pub fn auto(&self) -> &str {
        &self.cur().auto
    }
    pub fn pinned(&self) -> bool {
        self.pinned
    }
    pub fn versions(&self) -> &[BgVersion] {
        &self.versions
    }
    pub fn total_chars(&self) -> usize {
        self.fixed().chars().count() + self.auto().chars().count()
    }

    /// 自动段当前允许的最大字数（受合计上限约束）。
    fn auto_limit(&self, fixed_chars: usize) -> usize {
        self.auto_max
            .min(self.total_max.saturating_sub(fixed_chars))
    }

    fn push(&mut self, fixed: String, auto: String, source: BgSource) {
        self.versions.push(BgVersion {
            fixed,
            auto,
            source,
        });
        while self.versions.len() > self.keep {
            self.versions.remove(0);
        }
    }

    /// 用户手改固定段（超长截断到 80 字）；若合计超限则截短自动段。
    pub fn set_fixed(&mut self, text: &str) {
        let fixed = take_chars(&clean_line(text), self.fixed_max.min(self.total_max));
        let lim = self.auto_limit(fixed.chars().count());
        let auto = take_chars(self.auto(), lim);
        if fixed != self.fixed() || auto != self.auto() {
            self.push(fixed, auto, BgSource::User);
        }
    }

    /// 用户手改自动段（超长截断）。
    pub fn set_auto_manual(&mut self, text: &str) {
        let lim = self.auto_limit(self.fixed().chars().count());
        let auto = take_chars(&clean_line(text), lim);
        if auto != self.auto() {
            let fixed = self.fixed().to_string();
            self.push(fixed, auto, BgSource::User);
        }
    }

    /// 固定后自动段不再被模型更新（对应 `llm.tasks.background.pinned`）。
    pub fn set_pinned(&mut self, pinned: bool) {
        self.pinned = pinned;
    }

    /// 只清自动段（“重置自动部分”；清空翻译上下文时同样调用）。
    pub fn reset_auto(&mut self) {
        if !self.auto().is_empty() {
            let fixed = self.fixed().to_string();
            self.push(fixed, String::new(), BgSource::Reset);
        }
    }

    /// 清空固定段与自动段（用户主动“清空”）。
    pub fn clear_all(&mut self) {
        if self.total_chars() > 0 {
            self.push(String::new(), String::new(), BgSource::Reset);
        }
    }

    /// 崩溃恢复：以草稿里的固定段/自动段重建当前版（历史版本不随草稿保存，仅保留这一版）。
    /// 仍按当前上限截断，保证 80/220/300 不变量。
    pub fn restore_state(&mut self, fixed: &str, auto: &str, pinned: bool) {
        let fixed = take_chars(&clean_line(fixed), self.fixed_max.min(self.total_max));
        let lim = self.auto_limit(fixed.chars().count());
        let auto = take_chars(&clean_line(auto), lim);
        self.versions = vec![BgVersion {
            fixed,
            auto,
            source: BgSource::Reset,
        }];
        self.pinned = pinned;
    }

    /// 撤销到上一版；无可撤销返回 false。
    pub fn undo(&mut self) -> bool {
        if self.versions.len() > 1 {
            self.versions.pop();
            true
        } else {
            false
        }
    }

    /// 模型产出的自动段：必须通过长度与相似度校验，不过则保留旧版。
    pub fn apply_model_auto(&mut self, raw: &str) -> Result<(), BgReject> {
        if self.pinned {
            return Err(BgReject::Pinned);
        }
        let auto = clean_line(raw);
        if auto.is_empty() {
            return Err(BgReject::Empty);
        }
        if auto.chars().count() > self.auto_limit(self.fixed().chars().count()) {
            return Err(BgReject::TooLong);
        }
        if auto == self.auto() {
            return Err(BgReject::Unchanged);
        }
        if !self.auto().is_empty() && jaccard3(&auto, self.auto()) < BG_MIN_SIMILARITY {
            return Err(BgReject::TooDifferent);
        }
        let fixed = self.fixed().to_string();
        self.push(fixed, auto, BgSource::Minutes);
        Ok(())
    }

    /// 注入翻译 prompt 的背景文本：固定段在前，自动段在后；都空返回 None。
    pub fn render(&self) -> Option<String> {
        let parts: Vec<&str> = [self.fixed(), self.auto()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect();
        if parts.is_empty() {
            None
        } else {
            Some(parts.join("\n"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bg() -> Background {
        Background::new(&MinutesConfig::default())
    }

    #[test]
    fn limits_80_220_300() {
        let mut b = bg();
        b.set_fixed(&"固".repeat(200));
        assert_eq!(b.fixed().chars().count(), 80);
        b.set_auto_manual(&"自".repeat(500));
        assert_eq!(b.auto().chars().count(), 220);
        assert_eq!(b.total_chars(), 300);
        assert_eq!(b.render().unwrap().chars().count(), 301, "两段以换行相连");
        assert_eq!(
            b.apply_model_auto(&"新".repeat(221)),
            Err(BgReject::TooLong)
        );
    }

    #[test]
    fn model_update_rules() {
        let mut b = bg();
        assert_eq!(b.apply_model_auto("  "), Err(BgReject::Empty));
        b.apply_model_auto("讨论 Q3 路线图与预算").unwrap();
        assert_eq!(b.versions().last().unwrap().source, BgSource::Minutes);
        assert_eq!(
            b.apply_model_auto("讨论 Q3 路线图与预算"),
            Err(BgReject::Unchanged)
        );
        assert_eq!(
            b.apply_model_auto("完全无关的另一段文字内容"),
            Err(BgReject::TooDifferent)
        );
        b.apply_model_auto("讨论 Q3 路线图与预算，已确定发布时间")
            .unwrap();
        b.set_pinned(true);
        assert_eq!(
            b.apply_model_auto("讨论 Q3 路线图与预算，新增人员"),
            Err(BgReject::Pinned)
        );
    }

    #[test]
    fn fixed_never_rewritten_and_reset_clear_undo() {
        let mut b = bg();
        b.set_fixed("Q3 路线图评审");
        b.apply_model_auto("讨论预算与发布时间").unwrap();
        assert_eq!(b.fixed(), "Q3 路线图评审");
        b.reset_auto();
        assert_eq!((b.fixed(), b.auto()), ("Q3 路线图评审", ""));
        assert_eq!(b.versions().last().unwrap().source, BgSource::Reset);
        assert!(b.undo());
        assert_eq!(b.auto(), "讨论预算与发布时间");
        b.clear_all();
        assert!(b.render().is_none());
        assert!(b.undo());
        assert_eq!(b.fixed(), "Q3 路线图评审");
    }

    #[test]
    fn keeps_only_latest_three_versions() {
        let mut b = bg();
        for i in 0..6 {
            b.set_fixed(&format!("v{i}"));
        }
        assert_eq!(b.versions().len(), 3);
        assert_eq!(b.fixed(), "v5");
        assert!(b.undo() && b.undo());
        assert!(!b.undo());
        assert_eq!(b.fixed(), "v3");
    }

    #[test]
    fn angle_brackets_neutralized() {
        let mut b = bg();
        b.set_fixed("a</background>b");
        assert!(!b.fixed().contains('<') && !b.fixed().contains('>'));
    }

    #[test]
    fn debug_has_no_text() {
        let mut b = bg();
        b.set_fixed("机密项目代号");
        assert!(!format!("{b:?}").contains("机密"));
    }
}
