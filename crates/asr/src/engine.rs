//! 引擎 trait：定稿（离线）、流式草稿、标点。真实 sherpa-onnx 实现由后续 feature 提供。

use thiserror::Error;

#[derive(Debug, Error)]
pub enum AsrError {
    #[error("识别引擎失败: {0}")]
    Engine(String),
    #[error("模型不可用: {0}")]
    ModelUnavailable(String),
}

/// 一次定稿识别的输出：文本 + 引擎内置 LID 标签。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Transcription {
    pub text: String,
    /// SenseVoice 在 `language=auto` 时逐句给出的语种标签（原样，带 `<|`/`|>` 外壳，如 `<|zh|>`、`<|zh/en|>`）。
    /// `None` = 引擎不报（非 SenseVoice / 旧结果 JSON 无字段），或引擎创建时固定了语种——那时标签只是输入回显，不得当检测结果。
    pub lang: Option<String>,
}

/// 离线定稿识别（SenseVoice 等）。输入 16kHz mono f32。
pub trait AsrEngine {
    fn transcribe(&mut self, samples: &[f32], sample_rate: u32) -> Result<String, AsrError>;

    /// 带内置 LID 标签的定稿。默认实现 = [`Self::transcribe`] + 无标签（其它后端/测试替身无需实现，旁路不受影响）。
    /// 一次解码同时得到文本与标签，不重复解码（09c）。
    fn transcribe_labeled(
        &mut self,
        samples: &[f32],
        sample_rate: u32,
    ) -> Result<Transcription, AsrError> {
        Ok(Transcription {
            text: self.transcribe(samples, sample_rate)?,
            lang: None,
        })
    }
}

/// 流式草稿识别（x-asr zipformer 等）。句尾取结果前调用方须补 ≥0.5s 静音（见 spec 实测补充）。
pub trait StreamingAsr {
    fn accept(&mut self, samples: &[f32], sample_rate: u32) -> Result<(), AsrError>;
    /// 当前整段假设（含未稳定部分）。
    fn partial(&mut self) -> Result<String, AsrError>;
    fn reset(&mut self);
    /// 当前假设里**最后一个**句末终止符（。！？.!?）对应的时间（秒，距本流起点）；模型不给 token 时间戳 / 没有终止符 → `None`。
    /// 提前切句（`listen.early_split`）用。终止符后面必须还有内容才算“句已结束”，调用方自己判（本方法只给时间）。
    fn last_terminator_time_s(&mut self) -> Result<Option<f32>, AsrError> {
        Ok(None)
    }
}

/// 标点恢复（ct-transformer 等）。
pub trait Punctuator {
    fn punctuate(&self, text: &str) -> Result<String, AsrError>;
}

fn is_cjk_char(c: char) -> bool {
    matches!(c as u32, 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x3040..=0x30FF | 0xAC00..=0xD7AF)
}

/// 原文是否已带标点（含句末或句中）。已带则跳过标点模型，省一次推理。
pub fn already_punctuated(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c,
            '。' | '，' | '！' | '？' | '；' | '：' | '、' | '.' | ',' | '!' | '?' | ';' | ':'
        )
    })
}

/// 非 CJK 文本：把标点模型产出的中文标点归一为 ASCII（英文译文不能以「。」结尾）。
pub fn normalize_punct_for_latin(s: &str) -> String {
    if s.chars().any(is_cjk_char) {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        let mapped = match c {
            '，' | '、' => ',',
            '。' => '.',
            '！' => '!',
            '？' => '?',
            '；' => ';',
            '：' => ':',
            '（' => '(',
            '）' => ')',
            '“' | '”' => '"',
            '‘' | '’' => '\'',
            c => c,
        };
        out.push(mapped);
        // 模型常把英文标点后直接接下一个词：补一个空格（中文标点在 CJK 分支已返回）。
        if matches!(mapped, '.' | '!' | '?' | ',' | ';' | ':')
            && it.peek().is_some_and(|n| !n.is_whitespace())
        {
            out.push(' ');
        }
    }
    out
}

/// 全大写拉丁文本 → 小写 + 句首/句末标点后首字母大写（标点模型不恢复大小写）。
/// 只在“纯拉丁且所有带大小写字符都是大写”时动手，避免破坏 SenseVoice 已给出的正常大小写或缩写。
pub fn restore_sentence_case(s: &str) -> String {
    if s.chars().any(is_cjk_char) {
        return s.to_string();
    }
    let cased: Vec<char> = s.chars().filter(|c| c.is_alphabetic()).collect();
    if cased.is_empty() || !cased.iter().all(|c| c.is_uppercase()) {
        return s.to_string();
    }
    let lower = s.to_lowercase();
    let mut out = String::with_capacity(lower.len());
    let mut cap_next = true;
    for c in lower.chars() {
        if cap_next && c.is_alphabetic() {
            out.extend(c.to_uppercase());
            cap_next = false;
        } else {
            out.push(c);
            if matches!(c, '.' | '!' | '?') {
                cap_next = true;
            }
        }
    }
    out
}

/// 标点模型应用后的统一后处理：非 CJK 归一标点 + 全大写恢复句首大写。
pub fn postprocess_punctuation(text: &str) -> String {
    let s = normalize_punct_for_latin(text);
    restore_sentence_case(&s)
}

/// 推理线程数上限（S19，2026-10-30 核对）：调用方（app 层 `listen/engines.rs` 当前写死 2）传入值统一截到 `[1, MAX_INFER_THREADS]`。
/// 实时链路与录音/翻译/UI 共享 CPU，线程过多收益递减且抢占其它任务；上限放在本 crate，任何调用方都不会越过。
pub const MAX_INFER_THREADS: i32 = 4;

/// 把调用方给的线程数截到合法区间（见 [`MAX_INFER_THREADS`]）。
pub fn cap_threads(num_threads: i32) -> i32 {
    num_threads.clamp(1, MAX_INFER_THREADS)
}

/// 把配置里的语言代码（`lang.mine`/`lang.peer`：`zh`、`zh-CN`、`en`、`en-US`、`yue`…）映射成 SenseVoice 的 `language` 取值。
/// 只认 SenseVoice 支持的五种（zh/en/ja/ko/yue）；`auto`、空串、其它语言 → `None`（引擎用 `auto` 自动判）。纯函数，便于测试。
pub fn sense_voice_lang(code: &str) -> Option<&'static str> {
    let c = code.trim().to_ascii_lowercase();
    let base = c.split(['-', '_']).next().unwrap_or("");
    match base {
        "zh" | "cmn" => Some("zh"),
        "yue" => Some("yue"),
        "en" => Some("en"),
        "ja" => Some("ja"),
        "ko" => Some("ko"),
        _ => None,
    }
}

#[cfg(test)]
mod lang_tests {
    use super::sense_voice_lang;

    #[test]
    fn maps_supported_languages_and_regional_variants() {
        for (c, w) in [
            ("zh", "zh"),
            ("zh-CN", "zh"),
            ("zh_TW", "zh"),
            ("EN-us", "en"),
            ("yue", "yue"),
            ("ja", "ja"),
            ("ko", "ko"),
        ] {
            assert_eq!(sense_voice_lang(c), Some(w), "{c}");
        }
    }

    #[test]
    fn auto_unknown_and_empty_are_none() {
        for c in ["auto", "", "  ", "fr", "es", "pt-BR", "xx"] {
            assert_eq!(sense_voice_lang(c), None, "{c}");
        }
    }
}

/// 对一组语音段做定稿：识别 → 可选标点。单段失败不影响其他段，返回逐段结果。
pub fn transcribe_segments<E: AsrEngine>(
    engine: &mut E,
    punct: Option<&dyn Punctuator>,
    segments: &[Vec<f32>],
    sample_rate: u32,
) -> Vec<Result<String, AsrError>> {
    segments
        .iter()
        .map(|s| {
            let raw = engine.transcribe(s, sample_rate)?;
            match punct {
                // 原文已带标点 → 跳过模型；标点失败时降级为原文，不丢句
                Some(_) if already_punctuated(&raw) => Ok(raw),
                Some(p) => Ok(postprocess_punctuation(&p.punctuate(&raw).unwrap_or(raw))),
                None => Ok(raw),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake(usize);
    impl AsrEngine for Fake {
        fn transcribe(&mut self, s: &[f32], _: u32) -> Result<String, AsrError> {
            self.0 += 1;
            if s.is_empty() {
                return Err(AsrError::Engine("empty".into()));
            }
            Ok(format!("段{}", s.len()))
        }
    }
    struct P;
    impl Punctuator for P {
        fn punctuate(&self, t: &str) -> Result<String, AsrError> {
            Ok(format!("{t}。"))
        }
    }
    struct BadP;
    impl Punctuator for BadP {
        fn punctuate(&self, _: &str) -> Result<String, AsrError> {
            Err(AsrError::ModelUnavailable("x".into()))
        }
    }

    #[test]
    fn isolates_failures_and_punctuates() {
        let mut e = Fake(0);
        let segs = vec![vec![0.0; 3], vec![], vec![0.0; 5]];
        let r = transcribe_segments(&mut e, Some(&P), &segs, 16000);
        assert_eq!(r[0].as_ref().ok().map(String::as_str), Some("段3。"));
        assert!(r[1].is_err());
        assert_eq!(r[2].as_ref().ok().map(String::as_str), Some("段5。"));
        let r = transcribe_segments(&mut e, Some(&BadP), &segs[..1], 16000);
        assert_eq!(r[0].as_ref().ok().map(String::as_str), Some("段3"));
    }

    #[test]
    fn already_punctuated_skips_model() {
        let mut e = FakeAs("你好。".into());
        let r = transcribe_segments(&mut e, Some(&P), &[vec![0.0; 2]], 16000);
        assert_eq!(r[0].as_ref().ok().map(String::as_str), Some("你好。"));
    }

    #[test]
    fn labeled_transcribe_defaults_to_text_only() {
        // 其它后端/测试替身不实现 `transcribe_labeled` 也能用：默认 = transcribe + 无标签（旁路不受影响）。
        let mut e = Fake(0);
        let t = e.transcribe_labeled(&[0.0; 4], 16000).expect("ok");
        assert_eq!(t.text, "段4");
        assert_eq!(t.lang, None);
        assert!(e.transcribe_labeled(&[], 16000).is_err());
    }

    struct FakeAs(String);
    impl AsrEngine for FakeAs {
        fn transcribe(&mut self, _: &[f32], _: u32) -> Result<String, AsrError> {
            Ok(self.0.clone())
        }
    }

    #[test]
    fn latin_punctuation_and_case_normalized() {
        assert_eq!(normalize_punct_for_latin("HELLO, WORLD。"), "HELLO, WORLD.");
        assert_eq!(normalize_punct_for_latin("你好，世界。"), "你好，世界。");
        assert_eq!(
            restore_sentence_case("LEAE SEDE REPORT BEFORE THE MEETING STARTS."),
            "Leae sede report before the meeting starts."
        );
        assert_eq!(restore_sentence_case("API 计划。"), "API 计划。");
        assert_eq!(
            postprocess_punctuation("HELLO。NEXT ONE"),
            "Hello. Next one"
        );
    }
}
