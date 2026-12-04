//! 译文清洗与异常判定（空/乱码/疑似提示泄露/过长 → E_TR_BAD）。

use crate::{TrKind, TranslateError};

const PREFIXES: [&str; 8] = [
    "译文：",
    "译文:",
    "翻译：",
    "翻译:",
    "Translation:",
    "Translated text:",
    "Here is the translation:",
    "以下是翻译：",
];
const LEAK_MARKERS: [&str; 3] = ["只输出译文", "<src>", "术语表（原词"];

fn bad(why: &str) -> TranslateError {
    TranslateError::new(TrKind::Bad).with_detail(why)
}

fn strip_wrapping_quotes(s: &str) -> &str {
    let pairs = [
        ('"', '"'),
        ('“', '”'),
        ('「', '」'),
        ('\'', '\''),
        ('‘', '’'),
        ('《', '》'),
    ];
    let t = s.trim();
    for (l, r) in pairs {
        if t.starts_with(l) && t.ends_with(r) && t.chars().count() >= 2 {
            let inner = &t[l.len_utf8()..t.len() - r.len_utf8()];
            // 内部仍含同类引号时说明不是整体包裹（如 “a” 和 “b”）。
            if !inner.contains(l) && !inner.contains(r) {
                return inner.trim();
            }
        }
    }
    t
}

/// 清洗模型输出。`src` 用于长度比校验。
pub fn clean_output(raw: &str, src: &str) -> Result<String, TranslateError> {
    // CRLF/CR 规整为 LF（Windows 风格输出不应判 Bad）。
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut t = normalized.trim();
    // 代码围栏
    if let Some(rest) = t.strip_prefix("```") {
        let rest = rest.split_once('\n').map_or(rest, |x| x.1);
        t = rest.trim_end().trim_end_matches("```").trim();
    }
    for p in PREFIXES {
        if let Some(r) = t.strip_prefix(p) {
            t = r.trim();
            break;
        }
    }
    // 去掉尾部解释行：以 注/Note/(Note 开头的最后若干行
    // 仅当原文本身不含“注/Note”字样时才视为模型附加的解释（否则可能是原文内容的译文）。
    let src_has_note = src.contains('注') || src.to_lowercase().contains("note");
    let mut lines: Vec<&str> = t.lines().collect();
    while lines.len() > 1 {
        let last = lines.last().map(|l| l.trim()).unwrap_or("");
        let note_like = last.starts_with("注：")
            || last.starts_with("注:")
            || last.starts_with("（注")
            || last.starts_with("(注")
            || last.starts_with("Note:")
            || last.starts_with("(Note");
        let is_note = last.is_empty() || (note_like && !src_has_note);
        if is_note {
            lines.pop();
        } else {
            break;
        }
    }
    let joined = lines.join("\n");
    let out = strip_wrapping_quotes(&joined).to_string();

    if out.is_empty() {
        return Err(bad("empty"));
    }
    if out.contains('\u{FFFD}') {
        return Err(bad("garbled"));
    }
    let ctrl = out
        .chars()
        .filter(|c| c.is_control() && !matches!(c, '\n' | '\t'))
        .count();
    if ctrl > 0 {
        return Err(bad("control chars"));
    }
    if !out.chars().any(|c| c.is_alphanumeric()) && src.chars().any(|c| c.is_alphanumeric()) {
        return Err(bad("no content"));
    }
    if out.chars().count() > src.chars().count().max(1) * 4 + 16 {
        return Err(bad("too long"));
    }
    if LEAK_MARKERS.iter().any(|m| out.contains(m)) && !src.contains("<src>") {
        return Err(bad("prompt leak"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(raw: &str, src: &str) -> String {
        clean_output(raw, src).unwrap()
    }

    #[test]
    fn strips_quotes_prefix_fence_notes() {
        assert_eq!(ok("“你好，世界”", "hello world"), "你好，世界");
        assert_eq!(ok("\"你好\"", "hello"), "你好");
        assert_eq!(ok("译文：你好", "hello"), "你好");
        assert_eq!(ok("Translation: 你好", "hello"), "你好");
        assert_eq!(ok("```\n你好\n```", "hello"), "你好");
        assert_eq!(ok("你好\n\n（注：直译）", "hello"), "你好");
        assert_eq!(ok("  你好  ", "hello"), "你好");
    }

    #[test]
    fn crlf_allowed_and_normalized() {
        assert_eq!(ok("你好\r\n世界\r\n", "hello\nworld"), "你好\n世界");
        assert_eq!(ok("a\rb", "a b"), "a\nb");
    }

    #[test]
    fn note_line_kept_when_source_has_note() {
        assert_eq!(
            ok("你好\n注：这是内容", "hello\nNote: this"),
            "你好\n注：这是内容"
        );
        assert_eq!(ok("你好\n注：直译", "hello"), "你好");
    }

    #[test]
    fn lone_quote_does_not_panic() {
        assert_eq!(ok("\"", "\""), "\"");
    }

    #[test]
    fn keeps_inner_quotes() {
        assert_eq!(ok("“甲”和“乙”", "a and b and c"), "“甲”和“乙”");
    }

    #[test]
    fn rejects_bad_outputs() {
        let kind = |raw: &str, src: &str| clean_output(raw, src).unwrap_err().kind;
        assert_eq!(kind("", "hi"), TrKind::Bad);
        assert_eq!(kind("   \n ", "hi"), TrKind::Bad);
        assert_eq!(kind("你\u{FFFD}\u{FFFD}好", "hi"), TrKind::Bad);
        assert_eq!(kind("\u{0}\u{1}ab", "hi"), TrKind::Bad);
        assert_eq!(kind("...", "hi"), TrKind::Bad);
        assert_eq!(kind(&"长".repeat(500), "hi"), TrKind::Bad);
        assert_eq!(kind("好的，我只输出译文，不解释", "hi"), TrKind::Bad);
    }

    #[test]
    fn symbol_only_source_allows_symbol_output() {
        assert_eq!(ok("...", "..."), "...");
    }
}
