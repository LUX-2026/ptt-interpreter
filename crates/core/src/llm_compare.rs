//! 两个 AI 后端的翻译对比（T-0046，“试一试对比”）。纯逻辑：入参是回归集句子与两个后端的结果，
//! 输出差异结构；真实调用走 [`CompareBackend`] trait（app 层适配 translate，core 不依赖它），测试用 [`FakeCompareBackend`]。
//!
//! 只用内置样例句（[`BUILTIN_SAMPLES`]）或用户手填的句子，**不发送会议内容**；报告里的文本是样例句与其译文，
//! 仍不得写入日志。

use serde::Serialize;

/// 一次对比最多多少句。
pub const MAX_SAMPLES: usize = 20;

/// 内置样例句（英→中方向的常见会议用语，含数字/专名，便于看出数字漏译；仅为自拟初值，待回归集 T-0018 补全）。
pub const BUILTIN_SAMPLES: &[&str] = &[
    "Let's circle back on this after the quarterly review.",
    "The deadline has moved from March 3rd to March 17th.",
    "We need roughly 250 licenses for the pilot.",
    "Could you share the slides before the call ends?",
    "I'm not sure the budget of 1.2 million covers the migration.",
    "Let me put that in the backlog and follow up by Friday.",
];

/// 单个后端对一句的结果。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BackendOutput {
    /// 成功的译文。
    pub translated: Option<String>,
    /// 失败的一句白话原因（成功为 `None`）。
    pub error: Option<String>,
    pub ms: u64,
}

impl BackendOutput {
    pub fn ok(translated: impl Into<String>, ms: u64) -> Self {
        BackendOutput {
            translated: Some(translated.into()),
            error: None,
            ms,
        }
    }
    pub fn failed(error: impl Into<String>, ms: u64) -> Self {
        BackendOutput {
            translated: None,
            error: Some(error.into()),
            ms,
        }
    }
}

/// 真实调用端口（app 层适配；同步签名，app 自行在线程/运行时里驱动）。
pub trait CompareBackend {
    fn translate(&self, backend: &str, text: &str) -> BackendOutput;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Same,
    Different,
    AFailed,
    BFailed,
    BothFailed,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CompareRow {
    pub index: usize,
    pub source: String,
    pub a: BackendOutput,
    pub b: BackendOutput,
    pub verdict: Verdict,
    /// 两个译文里的数字序列不一致（提示人工核对；任一方失败时为 false）。
    pub numbers_differ: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CompareSummary {
    pub same: usize,
    pub different: usize,
    pub a_failed: usize,
    pub b_failed: usize,
    pub numbers_differ: usize,
    /// 成功句的平均耗时（毫秒）；没有成功句为 `None`。
    pub a_avg_ms: Option<u64>,
    pub b_avg_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CompareReport {
    pub backend_a: String,
    pub backend_b: String,
    pub rows: Vec<CompareRow>,
    pub summary: CompareSummary,
}

/// 译文是否“实质相同”：忽略空白、标点与大小写。
fn normalize(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// 抽出文本中的数字串（连续数字，小数点与千分位逗号并入）。
fn numbers(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = s.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        let next_digit = chars.get(i + 1).is_some_and(char::is_ascii_digit);
        if c.is_ascii_digit() || ((c == '.' || c == ',') && !cur.is_empty() && next_digit) {
            if c != ',' {
                cur.push(c);
            }
        } else if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn avg(xs: &[u64]) -> Option<u64> {
    if xs.is_empty() {
        None
    } else {
        Some(xs.iter().sum::<u64>() / xs.len() as u64)
    }
}

/// 由两个后端的结果算差异。`a`/`b` 与 `sources` 按下标对齐；较短者缺的句按“失败”处理。
pub fn compare_results(
    backend_a: &str,
    backend_b: &str,
    sources: &[String],
    a: &[BackendOutput],
    b: &[BackendOutput],
) -> CompareReport {
    let missing = || BackendOutput::failed("没有返回结果", 0);
    let mut rows = Vec::with_capacity(sources.len());
    for (i, src) in sources.iter().enumerate() {
        let ra = a.get(i).cloned().unwrap_or_else(missing);
        let rb = b.get(i).cloned().unwrap_or_else(missing);
        let (verdict, numbers_differ) = match (&ra.translated, &rb.translated) {
            (Some(x), Some(y)) => {
                let same = normalize(x) == normalize(y);
                (
                    if same {
                        Verdict::Same
                    } else {
                        Verdict::Different
                    },
                    numbers(x) != numbers(y),
                )
            }
            (None, Some(_)) => (Verdict::AFailed, false),
            (Some(_), None) => (Verdict::BFailed, false),
            (None, None) => (Verdict::BothFailed, false),
        };
        rows.push(CompareRow {
            index: i,
            source: src.clone(),
            a: ra,
            b: rb,
            verdict,
            numbers_differ,
        });
    }
    let count = |v: Verdict| rows.iter().filter(|r| r.verdict == v).count();
    let ms_of = |side: fn(&CompareRow) -> &BackendOutput| -> Vec<u64> {
        rows.iter()
            .map(side)
            .filter(|o| o.translated.is_some())
            .map(|o| o.ms)
            .collect()
    };
    let summary = CompareSummary {
        same: count(Verdict::Same),
        different: count(Verdict::Different),
        a_failed: count(Verdict::AFailed) + count(Verdict::BothFailed),
        b_failed: count(Verdict::BFailed) + count(Verdict::BothFailed),
        numbers_differ: rows.iter().filter(|r| r.numbers_differ).count(),
        a_avg_ms: avg(&ms_of(|r| &r.a)),
        b_avg_ms: avg(&ms_of(|r| &r.b)),
    };
    CompareReport {
        backend_a: backend_a.to_string(),
        backend_b: backend_b.to_string(),
        rows,
        summary,
    }
}

/// 用真实（或假）后端跑一遍：每句各调两个后端，最多 [`MAX_SAMPLES`] 句，空白句跳过。
pub fn run_compare(
    backend: &dyn CompareBackend,
    backend_a: &str,
    backend_b: &str,
    texts: &[String],
) -> CompareReport {
    let sources: Vec<String> = texts
        .iter()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .take(MAX_SAMPLES)
        .collect();
    let a: Vec<BackendOutput> = sources
        .iter()
        .map(|s| backend.translate(backend_a, s))
        .collect();
    let b: Vec<BackendOutput> = sources
        .iter()
        .map(|s| backend.translate(backend_b, s))
        .collect();
    compare_results(backend_a, backend_b, &sources, &a, &b)
}

/// 内置样例句（owned）。
pub fn builtin_samples() -> Vec<String> {
    BUILTIN_SAMPLES.iter().map(|s| (*s).to_string()).collect()
}

/// 测试/演示用假后端：按“后端名 + 原句”查表，查不到则失败。
#[derive(Debug, Default)]
pub struct FakeCompareBackend {
    table: Vec<(String, String, BackendOutput)>,
}

impl FakeCompareBackend {
    pub fn with(mut self, backend: &str, source: &str, out: BackendOutput) -> Self {
        self.table
            .push((backend.to_string(), source.to_string(), out));
        self
    }
}

impl CompareBackend for FakeCompareBackend {
    fn translate(&self, backend: &str, text: &str) -> BackendOutput {
        self.table
            .iter()
            .find(|(b, s, _)| b == backend && s == text)
            .map(|(_, _, o)| o.clone())
            .unwrap_or_else(|| BackendOutput::failed("没有准备好的结果", 0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn srcs(n: &[&str]) -> Vec<String> {
        n.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn llm_compare_verdicts_and_summary() {
        let s = srcs(&["s0", "s1", "s2", "s3"]);
        let a = vec![
            BackendOutput::ok("你好，世界！", 100),
            BackendOutput::ok("截止日期是3月17日", 300),
            BackendOutput::failed("超时", 0),
            BackendOutput::failed("超时", 0),
        ];
        let b = vec![
            BackendOutput::ok("你好 世界", 200),
            BackendOutput::ok("截止日期是3月3日", 500),
            BackendOutput::ok("好的", 400),
            BackendOutput::failed("限流", 0),
        ];
        let r = compare_results("cloud", "local", &s, &a, &b);
        let v: Vec<Verdict> = r.rows.iter().map(|x| x.verdict).collect();
        assert_eq!(
            v,
            vec![
                Verdict::Same,
                Verdict::Different,
                Verdict::AFailed,
                Verdict::BothFailed
            ]
        );
        assert!(!r.rows[0].numbers_differ);
        assert!(r.rows[1].numbers_differ, "17 与 3 应判数字不一致");
        assert_eq!(r.summary.same, 1);
        assert_eq!(r.summary.different, 1);
        assert_eq!(r.summary.a_failed, 2);
        assert_eq!(r.summary.b_failed, 1);
        assert_eq!(r.summary.numbers_differ, 1);
        assert_eq!(r.summary.a_avg_ms, Some(200)); // 只算成功句
        assert_eq!(r.summary.b_avg_ms, Some(366));
    }

    #[test]
    fn llm_compare_number_extraction_handles_decimals_and_thousands() {
        assert_eq!(numbers("预算1,200,000元，增长3.5%"), vec!["1200000", "3.5"]);
        assert_eq!(numbers("第3页。然后4,"), vec!["3", "4"]);
        assert!(numbers("没有数字").is_empty());
    }

    #[test]
    fn llm_compare_missing_results_count_as_failed() {
        let r = compare_results(
            "a",
            "b",
            &srcs(&["x", "y"]),
            &[BackendOutput::ok("甲", 1)],
            &[],
        );
        assert_eq!(r.rows[0].verdict, Verdict::BFailed);
        assert_eq!(r.rows[1].verdict, Verdict::BothFailed);
    }

    #[test]
    fn llm_compare_run_with_fake_backend_caps_and_skips_blank() {
        let fake = FakeCompareBackend::default()
            .with("cloud", "hello", BackendOutput::ok("你好", 120))
            .with("local", "hello", BackendOutput::ok("你好。", 900));
        let mut texts = srcs(&["hello", "  ", ""]);
        let r = run_compare(&fake, "cloud", "local", &texts);
        assert_eq!(r.rows.len(), 1);
        assert_eq!(r.rows[0].verdict, Verdict::Same);
        assert_eq!(r.summary.b_avg_ms, Some(900));
        texts = (0..MAX_SAMPLES + 5).map(|i| format!("t{i}")).collect();
        assert_eq!(
            run_compare(&fake, "cloud", "local", &texts).rows.len(),
            MAX_SAMPLES
        );
    }

    #[test]
    fn llm_compare_builtin_samples_within_cap() {
        assert!(!BUILTIN_SAMPLES.is_empty() && BUILTIN_SAMPLES.len() <= MAX_SAMPLES);
        let r = run_compare(&FakeCompareBackend::default(), "a", "b", &builtin_samples());
        assert_eq!(r.rows.len(), BUILTIN_SAMPLES.len());
        assert_eq!(r.summary.a_failed, BUILTIN_SAMPLES.len());
    }
}
