//! 词表能力投影（卡 12）：按 provider/mode 的能力与条数上限投递，超限**确定性截断**并上报忽略条数。
//!
//! Gemini 两模式差异是硬事实（研究记录 §4.4）：`translate` 翻译专用模型**不支持**术语/系统指令，
//! 因此投影结果为空且必须让 UI 说明；`live` 用系统指令注入，最多 [`LIVE_GLOSSARY_MAX`] 条。

/// 一条术语。`misheard` = 「常被听成」（仅支持的 provider 投递）。
#[derive(Clone, PartialEq, Eq, Default)]
pub struct GlossaryEntry {
    pub written: String,
    pub translation: String,
    pub misheard: Vec<String>,
}

// 红线 2：术语与「常被听成」是用户内容，Debug 只打长度/条数。
impl std::fmt::Debug for GlossaryEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GlossaryEntry")
            .field("written_len", &self.written.chars().count())
            .field("translation_len", &self.translation.chars().count())
            .field("misheard", &self.misheard.len())
            .finish()
    }
}

/// 词表 + 会话背景（背景不是逐条术语，但同属「可注入的上下文」）。
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Glossary {
    pub entries: Vec<GlossaryEntry>,
    pub background: Option<String>,
}

// 红线 2：会议背景是用户内容，Debug 只打条数与长度。
impl std::fmt::Debug for Glossary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Glossary")
            .field("entries", &self.entries.len())
            .field(
                "background_chars",
                &self.background.as_ref().map(|s| s.chars().count()),
            )
            .finish()
    }
}

/// Gemini 的系统指令术语条数上限。自定常量，有断言（卡 03 acceptance）。
pub const LIVE_GLOSSARY_MAX: usize = 200;

/// provider/mode 的词表能力。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GlossaryCaps {
    pub max_entries: usize,
    pub supports_misheard: bool,
    pub supports_background: bool,
}

impl GlossaryCaps {
    /// Gemini `translate`：翻译专用模型无 tools / system instructions（研究记录 §4.4）。
    pub const GEMINI_TRANSLATE: Self = Self {
        max_entries: 0,
        supports_misheard: false,
        supports_background: false,
    };
    /// Gemini `live`：系统指令注入。
    pub const GEMINI_LIVE: Self = Self {
        max_entries: LIVE_GLOSSARY_MAX,
        supports_misheard: true,
        supports_background: true,
    };
    /// 豆包 AST 2.0：文档声称 `glossary_list` + `hot_word_list` ≤200（未实测，卡 15 核实）。
    /// 官方没有会议背景字段（`Corpus.context` 的 JSON 形态未在文档给出），`project_corpus`
    /// 会丢弃背景；能力表必须与运行时一致标不支持（path-review-1201/09）。
    pub const DOUBAO: Self = Self {
        max_entries: LIVE_GLOSSARY_MAX,
        supports_misheard: true,
        supports_background: false,
    };
}

/// 投影结果：投递的条目 + 被忽略条数（UI 显示「当前服务商仅支持 N 条」）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Projection {
    pub glossary: Glossary,
    pub ignored: usize,
}

impl Projection {
    pub fn is_empty(&self) -> bool {
        self.glossary.entries.is_empty() && self.glossary.background.is_none()
    }
}

/// 确定性截断：保留用户顺序的前 `caps.max_entries` 条，其余计入 `ignored`。
/// 空 `written` 或空 `translation` 的条目视为无效，直接跳过并计入 `ignored`。
pub fn project(input: &Glossary, caps: GlossaryCaps) -> Projection {
    if caps.max_entries == 0 {
        let ignored = input.entries.len();
        return Projection {
            glossary: Glossary::default(),
            ignored,
        };
    }
    let mut entries = Vec::new();
    let mut ignored = 0usize;
    for e in &input.entries {
        let valid = !e.written.trim().is_empty() && !e.translation.trim().is_empty();
        if !valid || entries.len() >= caps.max_entries {
            ignored += 1;
            continue;
        }
        let mut kept = e.clone();
        if !caps.supports_misheard {
            kept.misheard.clear();
        }
        entries.push(kept);
    }
    let background = if caps.supports_background {
        input
            .background
            .as_ref()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    } else {
        None
    };
    Projection {
        glossary: Glossary {
            entries,
            background,
        },
        ignored,
    }
}

/// 生成系统指令中的术语段（`live` 模式）；`translate` 模式调用前已投影为空。
pub fn render_terms(glossary: &Glossary) -> String {
    let mut out = String::new();
    if let Some(bg) = &glossary.background {
        out.push_str("Meeting context: ");
        out.push_str(bg);
        out.push('\n');
    }
    if !glossary.entries.is_empty() {
        out.push_str("Terminology (prefer these translations):\n");
        for e in &glossary.entries {
            out.push_str("- ");
            out.push_str(e.written.trim());
            out.push_str(" => ");
            out.push_str(e.translation.trim());
            if !e.misheard.is_empty() {
                out.push_str(" (often heard as: ");
                out.push_str(&e.misheard.join(", "));
                out.push(')');
            }
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(w: &str, t: &str) -> GlossaryEntry {
        GlossaryEntry {
            written: w.into(),
            translation: t.into(),
            misheard: vec!["x".into()],
        }
    }

    #[test]
    fn translate_has_no_glossary_and_reports_all_ignored() {
        let input = Glossary {
            entries: vec![entry("理赔", "claim")],
            background: Some("保险会议".into()),
        };
        let p = project(&input, GlossaryCaps::GEMINI_TRANSLATE);
        assert!(p.is_empty());
        assert_eq!(p.ignored, 1);
    }

    #[test]
    fn doubao_drops_background_and_keeps_terms() {
        // path-review-1201/09：豆包 AST 2.0 没有会议背景字段，能力表与实际投递一致（不支持）。
        let input = Glossary {
            entries: vec![entry("理赔", "claim")],
            background: Some("保险会议".into()),
        };
        let p = project(&input, GlossaryCaps::DOUBAO);
        assert_eq!(p.glossary.entries.len(), 1);
        assert!(p.glossary.background.is_none());
    }

    #[test]
    fn live_truncates_deterministically_and_keeps_order() {
        let input = Glossary {
            entries: (0..(LIVE_GLOSSARY_MAX + 3))
                .map(|i| entry(&format!("w{i}"), &format!("t{i}")))
                .collect(),
            background: None,
        };
        let p = project(&input, GlossaryCaps::GEMINI_LIVE);
        assert_eq!(p.glossary.entries.len(), LIVE_GLOSSARY_MAX);
        assert_eq!(p.glossary.entries[0].written, "w0");
        assert_eq!(p.ignored, 3);
        let again = project(&input, GlossaryCaps::GEMINI_LIVE);
        assert_eq!(p, again, "截断必须确定");
    }

    #[test]
    fn misheard_dropped_when_unsupported() {
        let input = Glossary {
            entries: vec![entry("甲", "A")],
            background: None,
        };
        let caps = GlossaryCaps {
            max_entries: 10,
            supports_misheard: false,
            supports_background: false,
        };
        let p = project(&input, caps);
        assert!(p.glossary.entries[0].misheard.is_empty());
    }

    #[test]
    fn debug_never_prints_glossary_content() {
        // 红线 2：术语与会议背景属于用户内容，Debug 只许打条数/长度。
        let e = GlossaryEntry {
            written: "理赔".into(),
            translation: "claim".into(),
            misheard: vec!["理陪".into()],
        };
        let s = format!("{e:?}");
        assert!(
            !s.contains("理赔") && !s.contains("claim") && !s.contains("理陪"),
            "{s}"
        );
        let g = Glossary {
            entries: vec![e],
            background: Some("保险会议".into()),
        };
        let s = format!("{g:?}");
        assert!(!s.contains("理赔") && !s.contains("保险会议"), "{s}");
        assert!(s.contains("entries: 1"), "应打印条数：{s}");
    }

    #[test]
    fn render_terms_includes_written_translation_and_misheard() {
        let g = Glossary {
            entries: vec![GlossaryEntry {
                written: "理赔".into(),
                translation: "claim".into(),
                misheard: vec!["理陪".into()],
            }],
            background: Some("保险".into()),
        };
        let s = render_terms(&g);
        assert!(s.contains("理赔 => claim"));
        assert!(s.contains("often heard as: 理陪"));
        assert!(s.contains("Meeting context: 保险"));
    }
}
