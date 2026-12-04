//! 日志元数据：只含长度/ID/语言/后端等，不含文本与密钥（见 docs/pitfalls.md 第 11 条）。

use std::fmt;

use crate::TranslateRequest;

#[derive(Clone)]
pub struct RequestMeta {
    pub id: u64,
    pub chain: &'static str,
    pub src_lang: String,
    pub dst_lang: String,
    pub text_chars: usize,
    pub context_turns: usize,
    pub max_tokens: u32,
}

impl RequestMeta {
    pub fn of(req: &TranslateRequest) -> Self {
        Self {
            id: req.id.0,
            chain: match req.chain {
                ptt_core::Chain::Speak => "speak",
                ptt_core::Chain::Listen => "listen",
            },
            src_lang: req.src_lang.0.to_string(),
            dst_lang: req.dst_lang.0.to_string(),
            text_chars: req.text.chars().count(),
            context_turns: req.context.len(),
            max_tokens: req.max_tokens,
        }
    }
}

impl fmt::Display for RequestMeta {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "id={} chain={} {}->{} chars={} ctx={} max_tokens={}",
            self.id,
            self.chain,
            self.src_lang,
            self.dst_lang,
            self.text_chars,
            self.context_turns,
            self.max_tokens
        )
    }
}

impl fmt::Debug for RequestMeta {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ContextTurn, TranslateResponse};
    use ptt_core::{Chain, Lang, UtteranceId};

    const SECRET: &str = "SECRET-SRC-9f3a";
    const SECRET_CTX: &str = "SECRET-CTX-77bd";
    const SECRET_SYS: &str = "SECRET-SYS-1c2e";

    #[test]
    fn meta_and_debug_never_contain_text() {
        let req = TranslateRequest {
            id: UtteranceId(9),
            chain: Chain::Speak,
            src_lang: Lang::new("zh"),
            dst_lang: Lang::new("en"),
            text: SECRET.into(),
            speaker: Some("我".into()),
            context: vec![ContextTurn {
                speaker: None,
                src: SECRET_CTX.into(),
                dst: SECRET_CTX.into(),
            }],
            system: SECRET_SYS.into(),
            max_tokens: 64,
            fixes: false,
        };
        let resp = TranslateResponse {
            text: SECRET.into(),
            backend: "b".into(),
            model: "m".into(),
            engine: None,
            fixes: Vec::new(),
        };
        let m = RequestMeta::of(&req);
        let all = format!("{m} {m:?} {req:?} {resp:?}");
        for s in [SECRET, SECRET_CTX, SECRET_SYS] {
            assert!(!all.contains(s), "日志描述泄露文本: {s}");
        }
        assert!(all.contains("chars=15"));
        assert!(all.contains("id=9"));
    }
}
