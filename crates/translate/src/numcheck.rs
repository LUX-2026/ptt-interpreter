//! 数字/日期/金额一致性校验（不一致 → 标记需确认）。
//!
//! 把原文与译文中的数值抽成多重集合再比较：覆盖阿拉伯数字（千分位、小数、百分比、万/亿/thousand/million/billion）、
//! 中文数字（一百二十三、二零二四、百分之五十）、英文数字词（twenty-five、one hundred and five）、
//! 年月日（月份英文名/“3月5日”均折算为数值）。孤立的“一”/“one”因多为代词/量词而忽略。
//! 这是启发式：只用于“提示用户确认”，不用于自动改写。

use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NumCheck {
    /// 原文有而译文没有的数值（规范化字符串）。
    pub missing: Vec<String>,
    /// 译文有而原文没有的数值。
    pub extra: Vec<String>,
}

impl NumCheck {
    pub fn is_consistent(&self) -> bool {
        self.missing.is_empty() && self.extra.is_empty()
    }
    /// 是否需要用户确认。
    pub fn needs_confirm(&self) -> bool {
        !self.is_consistent()
    }
}

/// 比较用整数键：保留 6 位小数精度（不低于 6 位）。
const KEY_SCALE: f64 = 1_000_000.0;

/// 比较键 = 规范十进制串（不再用 i64：≥9.2e12 会饱和、>2^53 会丢精度，“10万亿”与“20万亿”曾判一致）。
fn key(v: f64) -> String {
    let r = (v * KEY_SCALE).round() / KEY_SCALE;
    if !r.is_finite() {
        format!("{v}")
    } else if r == 0.0 {
        "0".into()
    } else if r.fract() == 0.0 {
        format!("{r:.0}")
    } else {
        format!("{r}")
    }
}

fn cn_digit(c: char) -> Option<u64> {
    Some(match c {
        '零' | '〇' => 0,
        '一' => 1,
        '二' | '两' => 2,
        '三' => 3,
        '四' => 4,
        '五' => 5,
        '六' => 6,
        '七' => 7,
        '八' => 8,
        '九' => 9,
        _ => return None,
    })
}

fn cn_unit(c: char) -> Option<f64> {
    Some(match c {
        '十' => 10.0,
        '百' => 100.0,
        '千' => 1_000.0,
        '万' => 10_000.0,
        '亿' => 100_000_000.0,
        _ => return None,
    })
}

fn is_cn_num(c: char) -> bool {
    cn_digit(c).is_some() || cn_unit(c).is_some()
}

fn parse_cn(run: &[char]) -> Option<f64> {
    if run.len() == 1 && run[0] == '一' {
        return None;
    }
    if run.len() >= 2 && run.iter().all(|c| cn_digit(*c).is_some()) {
        let mut v = 0f64;
        for c in run {
            v = v * 10.0 + cn_digit(*c)? as f64;
        }
        return Some(v);
    }
    let (mut total, mut section, mut num) = (0f64, 0f64, 0f64);
    for &c in run {
        if let Some(d) = cn_digit(c) {
            num = d as f64;
        } else if let Some(u) = cn_unit(c) {
            match c {
                '十' | '百' | '千' => {
                    section += if num == 0.0 { 1.0 } else { num } * u;
                    num = 0.0;
                }
                '万' => {
                    total += (section + num) * u;
                    section = 0.0;
                    num = 0.0;
                }
                _ => {
                    total = (total + section + num) * u;
                    section = 0.0;
                    num = 0.0;
                }
            }
        }
    }
    Some(total + section + num)
}

fn en_value(w: &str) -> Option<(f64, Kind)> {
    const UNITS: [&str; 20] = [
        "zero",
        "one",
        "two",
        "three",
        "four",
        "five",
        "six",
        "seven",
        "eight",
        "nine",
        "ten",
        "eleven",
        "twelve",
        "thirteen",
        "fourteen",
        "fifteen",
        "sixteen",
        "seventeen",
        "eighteen",
        "nineteen",
    ];
    const TENS: [&str; 8] = [
        "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
    ];
    if let Some(i) = UNITS.iter().position(|u| *u == w) {
        return Some((i as f64, Kind::Add));
    }
    if let Some(i) = TENS.iter().position(|u| *u == w) {
        return Some(((i as f64 + 2.0) * 10.0, Kind::Add));
    }
    Some(match w {
        "hundred" => (100.0, Kind::Hundred),
        "thousand" => (1e3, Kind::Scale),
        "million" => (1e6, Kind::Scale),
        "billion" => (1e9, Kind::Scale),
        "trillion" => (1e12, Kind::Scale),
        _ => return None,
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Add,
    Hundred,
    Scale,
}

fn month(w: &str) -> Option<f64> {
    const M: [&str; 12] = [
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
    ];
    const S: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    M.iter()
        .position(|m| *m == w)
        .or_else(|| S.iter().position(|m| *m == w))
        .map(|i| i as f64 + 1.0)
}

#[derive(Default)]
struct EnAcc {
    total: f64,
    cur: f64,
    words: u32,
    only: Option<String>,
    last: Option<(f64, Kind)>,
}

impl EnAcc {
    /// 该词能否接在当前累加之后（否则应先 flush 再另起一个数）。
    /// 例：`twenty five` 可；`three four`、`two and three` 不可。
    fn accepts(&self, v: f64, k: Kind) -> bool {
        match (self.last, k) {
            (None, _) => true,
            (Some((pv, Kind::Add)), Kind::Add) => {
                pv >= 20.0 && pv % 10.0 == 0.0 && (1.0..10.0).contains(&v)
            }
            (Some((_, Kind::Add)), _) => true,
            (Some(_), _) => true,
        }
    }
    /// `and` 仅在百/千等量级词之后才是数字内部连接词（one hundred and five）。
    fn and_continues(&self) -> bool {
        matches!(self.last, Some((_, Kind::Hundred | Kind::Scale)))
    }
    fn feed(&mut self, w: &str, v: f64, k: Kind) {
        match k {
            Kind::Add => self.cur += v,
            Kind::Hundred => self.cur = if self.cur == 0.0 { 1.0 } else { self.cur } * v,
            Kind::Scale => {
                self.total += if self.cur == 0.0 { 1.0 } else { self.cur } * v;
                self.cur = 0.0;
            }
        }
        self.words += 1;
        self.last = Some((v, k));
        if self.words == 1 {
            self.only = Some(w.to_string());
        }
    }
    fn flush(&mut self, out: &mut Vec<f64>) {
        if self.words > 0 && !(self.words == 1 && self.only.as_deref() == Some("one")) {
            out.push(self.total + self.cur);
        }
        *self = EnAcc::default();
    }
}

fn is_minus(c: char) -> bool {
    c == '-' || c == '−'
}

/// 抽取文本中的全部数值。
pub fn extract_numbers(text: &str) -> Vec<f64> {
    extract_inner(text, &mut BTreeMap::new())
}

/// 无量级后缀的整数 ≥ 此位数时，另存十进制原串（f64 超过 2^53 会丢末位，账号/订单号末位差 1 要能分辨）。
const EXACT_MIN_DIGITS: usize = 16;

/// `exact`：结果下标 → 十进制原串（仅长整数；比较时优先于 f64 键）。
fn extract_inner(text: &str, exact: &mut BTreeMap<usize, String>) -> Vec<f64> {
    let text = text.replace("百分之", "");
    let chars: Vec<char> = text
        .chars()
        .map(|c| match c {
            '０'..='９' => char::from_u32(c as u32 - '０' as u32 + '0' as u32).unwrap_or(c),
            _ => c,
        })
        .collect();
    let mut out = Vec::new();
    let mut acc = EnAcc::default();
    let n = chars.len();
    let mut i = 0;
    while i < n {
        let c = chars[i];
        if c.is_ascii_digit() {
            acc.flush(&mut out);
            // 负号：紧邻数字，且其前不是字母/数字（避免 2020-2021、Q3-5 被当负数）。
            let negative =
                i >= 1 && is_minus(chars[i - 1]) && (i < 2 || !chars[i - 2].is_alphanumeric());
            let ordinal_prefix = i >= 1 && chars[i - 1] == '第';
            let mut s = String::new();
            let mut first_group = true;
            let mut group_len = 0usize;
            let mut seen_dot = false;
            while i < n {
                let d = chars[i];
                if d.is_ascii_digit() {
                    s.push(d);
                    group_len += 1;
                    i += 1;
                } else if d == ','
                    && !seen_dot
                    && (!first_group || (1..=3).contains(&group_len))
                    && (first_group || group_len == 3)
                    && chars.len() >= i + 4
                    && chars[i + 1..i + 4].iter().all(|x| x.is_ascii_digit())
                    && !chars.get(i + 4).is_some_and(|x| x.is_ascii_digit())
                {
                    // 千分位：逗号后恰 3 位数字，且首组 1–3 位。
                    first_group = false;
                    group_len = 0;
                    i += 1;
                } else if d == '.'
                    && !seen_dot
                    && chars.get(i + 1).is_some_and(|x| x.is_ascii_digit())
                {
                    seen_dot = true;
                    s.push('.');
                    i += 1;
                } else {
                    break;
                }
            }
            let mut v: f64 = s.parse().unwrap_or(0.0);
            let mut scaled = false;
            // 中文量级后缀（3万、2百万）
            let mut j = i;
            let mut mult = 1.0;
            while j < n && matches!(chars[j], '十' | '百' | '千' | '万' | '亿') {
                mult *= cn_unit(chars[j]).unwrap_or(1.0);
                j += 1;
            }
            if j > i {
                v *= mult;
                i = j;
                scaled = true;
            } else {
                // 英文量级后缀（1.5 million）
                let mut k = i;
                while k < n && chars[k] == ' ' {
                    k += 1;
                }
                let w: String = chars[k..]
                    .iter()
                    .take_while(|x| x.is_alphabetic())
                    .collect::<String>()
                    .to_lowercase();
                if let Some((m, Kind::Scale)) = en_value(&w) {
                    v *= m;
                    i = k + w.chars().count();
                    scaled = true;
                }
            }
            // 序数（第3 / 3rd）不参与比较，避免与另一语言的序数词互报。
            let suffix: String = chars[i..]
                .iter()
                .take_while(|x| x.is_ascii_alphabetic())
                .collect::<String>()
                .to_lowercase();
            let ordinal_suffix = matches!(suffix.as_str(), "st" | "nd" | "rd" | "th");
            if ordinal_suffix {
                i += suffix.len();
            }
            if !(ordinal_prefix || ordinal_suffix) {
                if !scaled && !seen_dot && s.len() >= EXACT_MIN_DIGITS {
                    let digits = s.trim_start_matches('0');
                    let sign = if negative { "-" } else { "" };
                    exact.insert(out.len(), format!("{sign}{digits}"));
                }
                out.push(if negative { -v } else { v });
            }
        } else if is_cn_num(c) {
            acc.flush(&mut out);
            let st = i;
            while i < n && is_cn_num(chars[i]) {
                i += 1;
            }
            let run = &chars[st..i];
            let ordinal = st >= 1 && chars[st - 1] == '第';
            // 以百/千/万/亿 开头（无前置数字）的多为词语：百货、千万别、万一。
            let lead_unit = cn_digit(run[0]).is_none() && run[0] != '十';
            // “十分”（非常）：单独的“十”后跟“分”而不是“分钟”。
            let shi_fen =
                run == ['十'] && chars.get(i) == Some(&'分') && chars.get(i + 1) != Some(&'钟');
            if !(ordinal || lead_unit || shi_fen) {
                if let Some(v) = parse_cn(run) {
                    out.push(v);
                }
            }
        } else if c.is_ascii_alphabetic() {
            let st = i;
            while i < n && (chars[i].is_ascii_alphabetic() || chars[i] == '\'') {
                i += 1;
            }
            let w: String = chars[st..i].iter().collect::<String>().to_lowercase();
            if let Some((v, k)) = en_value(&w) {
                if !acc.accepts(v, k) {
                    acc.flush(&mut out);
                }
                acc.feed(&w, v, k);
            } else if w == "and" && acc.words > 0 && acc.and_continues() {
                // 暂不 flush：仅当后面还是数字词才会继续累加，否则下一个非数字词会 flush。
            } else {
                acc.flush(&mut out);
                let is_month = month(&w).filter(|_| {
                    w != "may"
                        || chars[i..]
                            .iter()
                            .find(|x| **x != ' ')
                            .is_some_and(|x| x.is_ascii_digit())
                });
                if let Some(m) = is_month {
                    out.push(m);
                }
            }
        } else if c == ' ' || c == '-' {
            i += 1;
        } else {
            acc.flush(&mut out);
            i += 1;
        }
    }
    acc.flush(&mut out);
    out
}

fn multiset(text: &str) -> BTreeMap<String, i32> {
    let mut exact = BTreeMap::new();
    let v = extract_inner(text, &mut exact);
    let mut m = BTreeMap::new();
    for (i, x) in v.iter().enumerate() {
        let k = exact.remove(&i).unwrap_or_else(|| key(*x));
        *m.entry(k).or_insert(0) += 1;
    }
    m
}

/// 大数换算提示的触发下限：中英数量级词不同（万/亿 vs thousand/million/billion）从这里开始容易算错。
pub const BIG_NUMBER_MIN: f64 = 10_000.0;
/// 单次最多给几条换算提示（控制 prompt 体积）。
pub const BIG_NUMBER_MAX_HINTS: usize = 4;
const BIG_NUMBER_MAX: f64 = 1e15;

fn trim_float(v: f64) -> String {
    let s = format!("{v:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn group_thousands(v: f64) -> String {
    let digits = format!("{}", v.round() as u64);
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// 原文里 ≥1 万的数值 → “35,000 = 3.5万 = 35 thousand” 形式的换算对照（给 prompt 用，帮模型避免万/亿与
/// thousand/million/billion 之间的数量级错误）。最多 [`BIG_NUMBER_MAX_HINTS`] 条，去重，按出现顺序。
/// 只是提示：不改写任何文本，校验仍由 [`check_numbers`] 负责。
pub fn big_number_hints(text: &str) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for v in extract_numbers(text) {
        if !v.is_finite()
            || !(BIG_NUMBER_MIN..BIG_NUMBER_MAX).contains(&v.abs())
            || v.fract() != 0.0
        {
            continue;
        }
        let k = key(v);
        if seen.contains(&k) {
            continue;
        }
        seen.push(k);
        let a = v.abs();
        let cjk = if a >= 1e8 {
            format!("{}亿", trim_float(a / 1e8))
        } else {
            format!("{}万", trim_float(a / 1e4))
        };
        let western = if a >= 1e12 {
            format!("{} trillion", trim_float(a / 1e12))
        } else if a >= 1e9 {
            format!("{} billion", trim_float(a / 1e9))
        } else if a >= 1e6 {
            format!("{} million", trim_float(a / 1e6))
        } else {
            format!("{} thousand", trim_float(a / 1e3))
        };
        let sign = if v < 0.0 { "-" } else { "" };
        out.push(format!("{sign}{} = {cjk} = {western}", group_thousands(a)));
        if out.len() >= BIG_NUMBER_MAX_HINTS {
            break;
        }
    }
    out
}

/// 比较原文与译文的数值集合。
pub fn check_numbers(src: &str, dst: &str) -> NumCheck {
    let a = multiset(src);
    let b = multiset(dst);
    let diff = |x: &BTreeMap<String, i32>, y: &BTreeMap<String, i32>| -> Vec<String> {
        let mut r = Vec::new();
        for (k, c) in x {
            let d = c - y.get(k).copied().unwrap_or(0);
            for _ in 0..d.max(0) {
                r.push(k.clone());
            }
        }
        r
    };
    NumCheck {
        missing: diff(&a, &b),
        extra: diff(&b, &a),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(a: &str, b: &str) {
        let r = check_numbers(a, b);
        assert!(r.is_consistent(), "{a:?} vs {b:?}: {r:?}");
    }
    fn bad(a: &str, b: &str) {
        assert!(
            check_numbers(a, b).needs_confirm(),
            "{a:?} vs {b:?} 应不一致"
        );
    }

    #[test]
    fn arabic_thousands_decimals() {
        assert_eq!(
            extract_numbers("1,234,567.5 和 2.75"),
            vec![1_234_567.5, 2.75]
        );
        ok("The budget is $1,200,000.", "预算是 1200000 美元。");
        bad("The budget is $1,200,000.", "预算是 120000 美元。");
    }

    #[test]
    fn cn_units_vs_en_scales() {
        ok("收入 3万 元", "revenue of 30,000 yuan");
        ok("增长了 1.5亿", "grew by 150 million");
        ok("一千二百三十四", "1,234");
        ok("twenty-five people", "25 人");
        ok("one hundred and five", "一百零五");
        ok("2 billion", "20亿");
    }

    #[test]
    fn huge_numbers_keep_distinct_keys() {
        bad("10万亿", "20 trillion");
        ok("10万亿", "10 trillion");
        bad("估值 20万亿", "valuation 10 trillion");
        // 16 位账号末位差 1 必须判不一致，相同则一致。
        bad("账号 9999999999999998", "account 9999999999999999");
        ok("账号 9999999999999999", "account 9999999999999999");
        let r = check_numbers("账号 9999999999999998", "account 9999999999999999");
        assert_eq!(r.missing, vec!["9999999999999998".to_string()]);
        assert_eq!(r.extra, vec!["9999999999999999".to_string()]);
    }

    #[test]
    fn percentages() {
        ok("增长百分之五十", "grew 50%");
        ok("up 12.5 percent", "上涨 12.5%");
        bad("增长百分之五十", "grew 15%");
    }

    #[test]
    fn dates() {
        ok("2024年3月5日", "March 5, 2024");
        ok("二零二四年三月五日", "2024 3 5");
        ok("5月20号发布", "release on May 20");
        bad("2024年3月5日", "March 6, 2024");
    }

    #[test]
    fn ignores_pronoun_one_and_lone_yi() {
        ok("one of us", "我们中的一个");
        ok("一些人", "some people");
        ok("they said may be", "他们说也许");
    }

    #[test]
    fn missing_and_extra_reported() {
        let r = check_numbers("需要 30 人，预算 500 元", "need 30 people");
        assert_eq!(r.missing, vec!["500"]);
        assert!(r.extra.is_empty());
        let r = check_numbers("需要 30 人", "need 30 or 40 people");
        assert_eq!(r.extra, vec!["40"]);
    }

    #[test]
    fn negative_sign_preserved() {
        assert_eq!(extract_numbers("温度 -5 度"), vec![-5.0]);
        assert_eq!(extract_numbers("2020-2021"), vec![2020.0, 2021.0]);
        bad("down -5%", "上涨 5%");
        ok("down -5%", "下降 -5%");
    }

    #[test]
    fn thousands_strict() {
        assert_eq!(extract_numbers("1,234"), vec![1234.0]);
        assert_eq!(extract_numbers("1,23"), vec![1.0, 23.0]);
        assert_eq!(extract_numbers("1,2345"), vec![1.0, 2345.0]);
        assert_eq!(extract_numbers("1234,567"), vec![1234.0, 567.0]);
        assert_eq!(extract_numbers("1,234,56"), vec![1234.0, 56.0]);
        assert_eq!(extract_numbers("3.5,000"), vec![3.5, 0.0]);
    }

    #[test]
    fn precision_six_decimals() {
        bad("0.000001", "0.000002");
        ok("0.1234567", "0.123457");
    }

    #[test]
    fn common_non_number_words_ignored() {
        ok("十分感谢", "thank you very much");
        ok("千万别忘了", "don't forget");
        ok("去百货商店", "go to the department store");
        ok("万一失败", "in case of failure");
        ok("十分钟后", "in 10 minutes");
    }

    #[test]
    fn ordinals_not_cross_reported() {
        ok("第三个", "the third one");
        ok("第2名", "2nd place");
        ok("3rd floor", "第三层");
        ok("the 5th", "第5");
    }

    #[test]
    fn and_between_separate_numbers_not_summed() {
        assert_eq!(extract_numbers("two and three"), vec![2.0, 3.0]);
        assert_eq!(extract_numbers("one hundred and five"), vec![105.0]);
        assert_eq!(extract_numbers("two thousand and five"), vec![2005.0]);
        ok("two and three", "二和三");
    }

    #[test]
    fn no_numbers_is_consistent() {
        ok("你好", "hello");
    }

    #[test]
    fn big_number_hints_convert_between_magnitude_words() {
        assert_eq!(
            big_number_hints("预算是3.5万，去年是2亿"),
            vec![
                "35,000 = 3.5万 = 35 thousand".to_string(),
                "200,000,000 = 2亿 = 200 million".to_string()
            ]
        );
        assert_eq!(
            big_number_hints("revenue was 1.2 million and 3 billion"),
            vec![
                "1,200,000 = 120万 = 1.2 million".to_string(),
                "3,000,000,000 = 30亿 = 3 billion".to_string()
            ]
        );
    }

    #[test]
    fn big_number_hints_skip_small_dedupe_and_cap() {
        assert!(big_number_hints("只有 9999 个，还有 3.5").is_empty());
        assert_eq!(big_number_hints("10000 and 10000 and 一万").len(), 1);
        let many = "1万 2万 3万 4万 5万 6万";
        assert_eq!(big_number_hints(many).len(), BIG_NUMBER_MAX_HINTS);
    }

    #[test]
    fn needs_confirm_highlights_values_that_differ() {
        // 数量级错一位（万→thousand）必须被校验拦下，高亮用 missing/extra。
        let r = check_numbers("预算3.5万", "The budget is 3,500.");
        assert!(r.needs_confirm());
        assert_eq!(r.missing, vec!["35000".to_string()]);
        assert_eq!(r.extra, vec!["3500".to_string()]);
    }
}
