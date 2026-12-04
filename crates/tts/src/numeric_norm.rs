//! TTS 前的文本读法归一化（T-0032 ④、票 43，audio-pipeline §7.1 `audio.normalize_numbers`）。
//!
//! 合成引擎对 “2024年”“$1,200,000”“50%”“3rd”“https://x.com”“5kg” 这类写法的读法不稳定
//! （逐位读、漏读千分位、把年份当数量、把 URL 逐字念）。这里在合成前把它们改写成**朗读友好**的文字：
//! - `Cjk` 风格（`languages.json` 的 `number_style=cjk`）：一千二百、二零二四年、百分之五十、一百二十万美元；
//! - `Western` 风格（`number_style=western`）：one thousand two hundred、twenty twenty-four、fifty percent、
//!   one million two hundred thousand dollars、third。
//!
//! 票 43 补齐的规则（详见 [`lexicon`]）：
//! - URL 与邮箱读中性词（链接 / 邮箱），不逐字朗读；
//! - 常见缩写按读法展开（全大写 `GDP`→国内生产总值、`AI`→人工智能、`API`→接口）；
//! - 单位符号按读法给出（`kg`→千克 / kilograms，`℃`→摄氏度 / degrees Celsius），**不做换算**；
//! - 词表外英文词在中文读法下逐字母拼读（`Kubernetes`→`K U B E R N E T E S`）；
//! - 全角/半角阿拉伯数字、全角百分号、全角小数点与逗号一视同仁。
//!
//! 约束：纯函数、无依赖、不写日志、幂等（规范化结果再规范化不变）；只改写**朗读用文本**，
//! 不改字幕/确认面板里的原文；**单位换算只给提示**（[`unit_hints`]），绝不改写进朗读文本——换算数值若有误会直接说错话。
//! 保守原则：紧跟在字母后的数字（`Q3`、`GPT-4`、`H264`）原样保留；无法确定读法时宁可不改。

mod lexicon;

use lexicon::{oov_word, try_unit, try_url_or_email};

/// 读法风格，由 `LangEntry::number_style` 决定（调用方查 `LangRegistry`，本 crate 不认语言码）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadingStyle {
    Cjk,
    Western,
}

impl ReadingStyle {
    /// `languages.json` 的 `number_style` 取值；未知值回落 `Western`（保守：不产生中文读法）。
    pub fn from_number_style(s: &str) -> Self {
        if s == "cjk" {
            ReadingStyle::Cjk
        } else {
            ReadingStyle::Western
        }
    }
}

// ───────────── 基础读法 ─────────────

const CJK_DIGITS: [&str; 10] = ["零", "一", "二", "三", "四", "五", "六", "七", "八", "九"];
const EN_ONES: [&str; 20] = [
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
const EN_TENS: [&str; 10] = [
    "", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
];
const EN_ORD_ONES: [&str; 20] = [
    "zeroth",
    "first",
    "second",
    "third",
    "fourth",
    "fifth",
    "sixth",
    "seventh",
    "eighth",
    "ninth",
    "tenth",
    "eleventh",
    "twelfth",
    "thirteenth",
    "fourteenth",
    "fifteenth",
    "sixteenth",
    "seventeenth",
    "eighteenth",
    "nineteenth",
];
const EN_MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
/// 整数读法支持的最大位数（超过则逐位读）。
const MAX_INT_DIGITS: usize = 15;

fn digit_value(c: char) -> usize {
    ascii_digit(c).to_digit(10).map_or(0, |d| d as usize)
}

/// 逐位读（电话、编号、年份）。
fn digits_cjk(s: &str) -> String {
    s.chars().map(|c| CJK_DIGITS[digit_value(c)]).collect()
}

fn digits_en(s: &str) -> String {
    s.chars()
        .map(|c| EN_ONES[digit_value(c)])
        .collect::<Vec<_>>()
        .join(" ")
}

/// 0..=9999 的中文读法（不含前导“一十”处理）。`pad_zero`：高位非空时低位不足需补“零”。
fn cjk_below_10000(n: u64, pad_zero: bool) -> String {
    const UNITS: [&str; 4] = ["", "十", "百", "千"];
    let mut out = String::new();
    let mut pending_zero = false;
    for pos in (0..4).rev() {
        let d = (n / 10_u64.pow(pos)) % 10;
        if d == 0 {
            pending_zero = !out.is_empty();
            continue;
        }
        if pending_zero {
            out.push('零');
            pending_zero = false;
        }
        out.push_str(CJK_DIGITS[d as usize]);
        out.push_str(UNITS[pos as usize]);
    }
    if pad_zero && n < 1000 && !out.is_empty() {
        out.insert(0, '零');
    }
    out
}

fn int_cjk(n: u64) -> String {
    if n == 0 {
        return "零".into();
    }
    if (10..20).contains(&n) {
        // 十二，而非一十二。
        return format!(
            "十{}",
            if n.is_multiple_of(10) {
                ""
            } else {
                CJK_DIGITS[(n % 10) as usize]
            }
        );
    }
    const BIG: [&str; 4] = ["", "万", "亿", "兆"];
    let mut groups = Vec::new();
    let mut rest = n;
    while rest > 0 {
        groups.push(rest % 10_000);
        rest /= 10_000;
    }
    let mut out = String::new();
    let mut seen_nonzero = false;
    for (idx, g) in groups.iter().enumerate().rev() {
        if *g == 0 {
            continue;
        }
        // 前一个非空组之后，本组不足千位要补零（1,0005 → 十万零五）。
        let mut s = cjk_below_10000(*g, seen_nonzero);
        if !seen_nonzero {
            // 最高位组 10..19：十二万，而非一十二万。
            if let Some(rest) = s.strip_prefix("一十") {
                s = format!("十{rest}");
            }
        }
        out.push_str(&s);
        out.push_str(BIG[idx.min(3)]);
        seen_nonzero = true;
    }
    out
}

fn int_en(n: u64) -> String {
    if n < 20 {
        return EN_ONES[n as usize].to_string();
    }
    if n < 100 {
        let (t, o) = (EN_TENS[(n / 10) as usize], n % 10);
        return if o == 0 {
            t.to_string()
        } else {
            format!("{t}-{}", EN_ONES[o as usize])
        };
    }
    if n < 1000 {
        let rest = n % 100;
        let head = format!("{} hundred", EN_ONES[(n / 100) as usize]);
        return if rest == 0 {
            head
        } else {
            format!("{head} {}", int_en(rest))
        };
    }
    const SCALES: [(u64, &str); 4] = [
        (1_000_000_000_000, "trillion"),
        (1_000_000_000, "billion"),
        (1_000_000, "million"),
        (1_000, "thousand"),
    ];
    for (base, name) in SCALES {
        if n >= base {
            let head = format!("{} {name}", int_en(n / base));
            let rest = n % base;
            return if rest == 0 {
                head
            } else {
                format!("{head} {}", int_en(rest))
            };
        }
    }
    String::new()
}

fn ordinal_en(n: u64) -> String {
    if n < 20 {
        return EN_ORD_ONES[n as usize].to_string();
    }
    if n < 100 && n.is_multiple_of(10) {
        // twenty → twentieth
        let t = EN_TENS[(n / 10) as usize];
        return format!("{}ieth", t.trim_end_matches('y'));
    }
    if n < 100 {
        return format!(
            "{}-{}",
            EN_TENS[(n / 10) as usize],
            EN_ORD_ONES[(n % 10) as usize]
        );
    }
    // ≥100：整百/整千直接 +th（one hundredth）；否则高位读基数、末两位读序数（one hundred first）。
    let rest = n % 100;
    if rest == 0 {
        return format!("{}th", int_en(n));
    }
    format!("{} {}", int_en(n - rest), ordinal_en(rest))
}

/// 年份读法（西方）：2024 → twenty twenty-four，2005 → two thousand five，1900 → nineteen hundred。
fn year_en(y: u64) -> String {
    let (hi, lo) = (y / 100, y % 100);
    if (2000..2010).contains(&y) {
        return if lo == 0 {
            "two thousand".into()
        } else {
            format!("two thousand {}", int_en(lo))
        };
    }
    match lo {
        0 => format!("{} hundred", int_en(hi)),
        1..=9 => format!("{} oh {}", int_en(hi), EN_ONES[lo as usize]),
        _ => format!("{} {}", int_en(hi), int_en(lo)),
    }
}

// ───────────── 数字词法 ─────────────

#[derive(Debug, Clone)]
struct Num {
    /// 整数部分（已去千分位）。
    int: String,
    /// 小数部分。
    frac: Option<String>,
    /// 原文是否带千分位逗号（带逗号的大整数才是金额/数量；无分隔的 ≥9 位是号码，逐位读）。
    grouped: bool,
    /// 数字串（含千分位/小数点）在原文里的结束下标（不含）。
    end: usize,
}

fn is_digit_char(c: char) -> bool {
    c.is_ascii_digit() || ('０'..='９').contains(&c)
}

fn is_digit(c: Option<&char>) -> bool {
    c.is_some_and(|c| is_digit_char(*c))
}

/// 全角数字 `０-９` 转半角；其余字符原样返回。
fn ascii_digit(c: char) -> char {
    if c.is_ascii_digit() {
        c
    } else {
        char::from_u32(0x30 + (c as u32).wrapping_sub(0xFF10)).unwrap_or(c)
    }
}

fn parse_num(cs: &[char], start: usize) -> Option<Num> {
    if !is_digit(cs.get(start)) {
        return None;
    }
    let mut i = start;
    let mut int = String::new();
    while is_digit(cs.get(i)) {
        int.push(ascii_digit(cs[i]));
        i += 1;
    }
    // 千分位：首组 ≤3 位，其后每组恰好 3 位且后面不再接数字（半角 `,` 与全角 `，` 都认）。
    let mut grouped = false;
    if int.len() <= 3 {
        loop {
            let comma = matches!(cs.get(i), Some(',' | '，'));
            let ok = comma && (1..=3).all(|k| is_digit(cs.get(i + k))) && !is_digit(cs.get(i + 4));
            if !ok {
                break;
            }
            int.extend(cs[i + 1..i + 4].iter().map(|c| ascii_digit(*c)));
            grouped = true;
            i += 4;
        }
    }
    let mut frac = None;
    if matches!(cs.get(i), Some('.' | '．')) && is_digit(cs.get(i + 1)) {
        let mut f = String::new();
        i += 1;
        while is_digit(cs.get(i)) {
            f.push(ascii_digit(cs[i]));
            i += 1;
        }
        frac = Some(f);
    }
    Some(Num {
        int,
        frac,
        grouped,
        end: i,
    })
}

/// 无分隔的 ≥9 位整数是手机号/账号/编号，不是数量：逐位读。
const BARE_DIGITS_MIN: usize = 9;

fn is_bare_long(int: &str, grouped: bool) -> bool {
    !grouped && int.len() >= BARE_DIGITS_MIN
}

fn read_digits(int: &str, style: ReadingStyle) -> String {
    match style {
        ReadingStyle::Cjk => digits_cjk(int),
        ReadingStyle::Western => digits_en(int),
    }
}

/// 独立出现的整数串（范围两端等）：无分隔的 ≥9 位逐位读，其余同 [`read_int`]。
fn read_bare_int(int: &str, style: ReadingStyle) -> String {
    if is_bare_long(int, false) {
        read_digits(int, style)
    } else {
        read_int(int, style)
    }
}

/// 把整数串读出来：前导零或过长则逐位读。
fn read_int(int: &str, style: ReadingStyle) -> String {
    let plain = int.len() <= MAX_INT_DIGITS && (int.len() == 1 || !int.starts_with('0'));
    match (plain, int.parse::<u64>()) {
        (true, Ok(n)) => match style {
            ReadingStyle::Cjk => int_cjk(n),
            ReadingStyle::Western => int_en(n),
        },
        _ => match style {
            ReadingStyle::Cjk => digits_cjk(int),
            ReadingStyle::Western => digits_en(int),
        },
    }
}

fn read_num(n: &Num, style: ReadingStyle) -> String {
    read_num_with(n, style, read_int(&n.int, style))
}

fn read_num_with(n: &Num, style: ReadingStyle, head: String) -> String {
    match (&n.frac, style) {
        (None, _) => head,
        (Some(f), ReadingStyle::Cjk) => format!("{head}点{}", digits_cjk(f)),
        (Some(f), ReadingStyle::Western) => format!("{head} point {}", digits_en(f)),
    }
}

fn prev_is_ascii_letter(cs: &[char], i: usize) -> bool {
    i > 0 && cs[i - 1].is_ascii_alphabetic()
}

/// `GPT-4`、`COVID-19` 这类“字母-数字”型号：数字前是连字符且连字符前是字母。
fn is_model_suffix(cs: &[char], i: usize) -> bool {
    i >= 2 && cs[i - 1] == '-' && cs[i - 2].is_ascii_alphabetic()
}

fn word_at(cs: &[char], i: usize) -> String {
    cs[i..]
        .iter()
        .take_while(|c| c.is_ascii_alphabetic())
        .collect::<String>()
        .to_ascii_lowercase()
}

fn skip_spaces(cs: &[char], mut i: usize) -> usize {
    while cs.get(i) == Some(&' ') {
        i += 1;
    }
    i
}

/// 前一个英文单词（用于“in 2024”判年份）。
fn prev_word(cs: &[char], i: usize) -> String {
    let mut j = i;
    while j > 0 && cs[j - 1] == ' ' {
        j -= 1;
    }
    let end = j;
    while j > 0 && cs[j - 1].is_ascii_alphabetic() {
        j -= 1;
    }
    cs[j..end].iter().collect::<String>().to_ascii_lowercase()
}

/// “May 5, 2024” 里逗号后的四位数：前一个非空字符是逗号，逗号前是数字。
fn after_day_comma(cs: &[char], i: usize) -> bool {
    let mut j = i;
    while j > 0 && cs[j - 1] == ' ' {
        j -= 1;
    }
    j >= 2 && cs[j - 1] == ',' && cs[j - 2].is_ascii_digit()
}

const YEAR_CUES: [&str; 8] = [
    "in", "since", "by", "until", "from", "year", "before", "after",
];

// ───────────── 模式：日期、范围、号码 ─────────────

struct IsoDate {
    y: String,
    m: u64,
    d: u64,
    end: usize,
}

fn try_iso_date(cs: &[char], i: usize) -> Option<IsoDate> {
    let take = |from: usize, max: usize| -> (String, usize) {
        let mut s = String::new();
        let mut j = from;
        while s.len() < max && is_digit(cs.get(j)) {
            s.push(ascii_digit(cs[j]));
            j += 1;
        }
        (s, j)
    };
    let (y, j) = take(i, 4);
    if y.len() != 4 || is_digit(cs.get(j)) {
        return None;
    }
    let sep = *cs.get(j)?;
    if !matches!(sep, '-' | '/' | '－' | '／') {
        return None;
    }
    let (m, j) = take(j + 1, 2);
    if m.is_empty() || cs.get(j) != Some(&sep) {
        return None;
    }
    let (d, j) = take(j + 1, 2);
    if d.is_empty() || is_digit(cs.get(j)) {
        return None;
    }
    let (m, d) = (m.parse::<u64>().ok()?, d.parse::<u64>().ok()?);
    ((1..=12).contains(&m) && (1..=31).contains(&d)).then_some(IsoDate { y, m, d, end: j })
}

fn read_date(d: &IsoDate, style: ReadingStyle) -> String {
    match style {
        ReadingStyle::Cjk => format!("{}年{}月{}日", digits_cjk(&d.y), int_cjk(d.m), int_cjk(d.d)),
        ReadingStyle::Western => {
            let y = d.y.parse::<u64>().map_or_else(|_| digits_en(&d.y), year_en);
            format!("{} {}, {y}", EN_MONTHS[(d.m - 1) as usize], ordinal_en(d.d))
        }
    }
}

/// `555-1234`、`415-555-0100`：用 `-` 连接的多组数字，总位数 ≥7 视为号码（逐位读）；
/// 恰好两组且总位数 <7 视为范围（`3-5`）。返回 (读法, 结束下标)。
fn try_dashed(cs: &[char], i: usize, style: ReadingStyle) -> Option<(String, usize)> {
    let mut groups: Vec<String> = Vec::new();
    let mut j = i;
    loop {
        let mut g = String::new();
        while is_digit(cs.get(j)) {
            g.push(ascii_digit(cs[j]));
            j += 1;
        }
        if g.is_empty() {
            return None;
        }
        groups.push(g);
        if matches!(cs.get(j), Some('-' | '－')) && is_digit(cs.get(j + 1)) {
            j += 1;
        } else {
            break;
        }
    }
    if groups.len() < 2 || (matches!(cs.get(j), Some('.' | '．')) && is_digit(cs.get(j + 1))) {
        return None;
    }
    let lens: Vec<usize> = groups.iter().map(String::len).collect();
    let total: usize = lens.iter().sum();
    let phone_shape = matches!(
        lens.as_slice(),
        [3, 4] | [3, 3, 4] | [3, 4, 4] | [1, 3, 3, 4] | [2, 3, 4, 4]
    );
    if phone_shape || (groups.len() >= 3 && total >= 7) {
        let sep = if style == ReadingStyle::Cjk {
            "，"
        } else {
            ", "
        };
        let parts: Vec<String> = groups.iter().map(|g| read_digits(g, style)).collect();
        return Some((parts.join(sep), j));
    }
    if groups.len() != 2 {
        return None;
    }
    let (a, b) = (&groups[0], &groups[1]);
    let num = |s: &str| s.parse::<u64>().ok();
    // 年-月：`2024-10` 读成“二零二四年十月 / October twenty twenty-four”（选年月而非范围）。
    if let (4, 1 | 2, Some(y), Some(m)) = (a.len(), b.len(), num(a), num(b)) {
        if (1900..=2099).contains(&y) && (1..=12).contains(&m) {
            let s = match style {
                ReadingStyle::Cjk => format!("{}年{}月", digits_cjk(a), int_cjk(m)),
                ReadingStyle::Western => format!("{} {}", EN_MONTHS[(m - 1) as usize], year_en(y)),
            };
            return Some((s, j));
        }
    }
    let to = if style == ReadingStyle::Cjk {
        "到"
    } else {
        " to "
    };
    // 年份区间 `2020-2024年` / `1990-1999`：两端都像年份才按年读；否则是数量范围（`1000-2000`）。
    if let (4, 4, Some(x), Some(y)) = (a.len(), b.len(), num(a), num(b)) {
        let range = 1100..=2099;
        if range.contains(&x) && range.contains(&y) {
            match style {
                ReadingStyle::Cjk if cs.get(j) == Some(&'年') => {
                    return Some((format!("{}{to}{}", digits_cjk(a), digits_cjk(b)), j));
                }
                ReadingStyle::Western => {
                    return Some((format!("{}{to}{}", year_en(x), year_en(y)), j));
                }
                ReadingStyle::Cjk => {}
            }
        }
    }
    let body = format!("{}{to}{}", read_bare_int(a, style), read_bare_int(b, style));
    // `5-10kg`：范围后紧跟单位时一并读出（五到十千克 / five to ten kilograms）。
    if let Some((u, e)) = try_unit(cs, j) {
        return Some((format!("{body}{}", u.reading(style, false)), e));
    }
    Some((body, j))
}

/// `10:05`、`9:30`：小时 0–23、分钟两位 00–59，且后面不再接 `:数字`（`1:30:45` 不动）。
fn try_time(cs: &[char], i: usize, style: ReadingStyle) -> Option<(String, usize)> {
    let mut j = i;
    let mut h = String::new();
    while is_digit(cs.get(j)) && h.len() < 3 {
        h.push(ascii_digit(cs[j]));
        j += 1;
    }
    if h.len() > 2
        || !matches!(cs.get(j), Some(':' | '：'))
        || !is_digit(cs.get(j + 1))
        || !is_digit(cs.get(j + 2))
    {
        return None;
    }
    let after = cs.get(j + 3);
    if is_digit(after) || (matches!(after, Some(':' | '：')) && is_digit(cs.get(j + 4))) {
        return None;
    }
    let (hv, mv) = (
        h.parse::<u64>().ok()?,
        format!("{}{}", ascii_digit(cs[j + 1]), ascii_digit(cs[j + 2]))
            .parse::<u64>()
            .ok()?,
    );
    if hv > 23 || mv > 59 {
        return None;
    }
    let s = match style {
        ReadingStyle::Cjk => match mv {
            0 => format!("{}点", int_cjk(hv)),
            1..=9 => format!("{}点零{}分", int_cjk(hv), int_cjk(mv)),
            _ => format!("{}点{}分", int_cjk(hv), int_cjk(mv)),
        },
        ReadingStyle::Western => match mv {
            0 => format!("{} o'clock", int_en(hv)),
            1..=9 => format!("{} oh {}", int_en(hv), int_en(mv)),
            _ => format!("{} {}", int_en(hv), int_en(mv)),
        },
    };
    Some((s, j + 3))
}

// ───────────── 货币 ─────────────

struct Currency {
    zh: &'static str,
    en_plural: &'static str,
    en_singular: &'static str,
    en_cent: &'static str,
}

fn currency_of(c: char) -> Option<Currency> {
    Some(match c {
        '$' => Currency {
            zh: "美元",
            en_plural: "dollars",
            en_singular: "dollar",
            en_cent: "cents",
        },
        '€' => Currency {
            zh: "欧元",
            en_plural: "euros",
            en_singular: "euro",
            en_cent: "cents",
        },
        '£' => Currency {
            zh: "英镑",
            en_plural: "pounds",
            en_singular: "pound",
            en_cent: "pence",
        },
        '¥' | '￥' => Currency {
            zh: "元",
            en_plural: "yuan",
            en_singular: "yuan",
            en_cent: "fen",
        },
        _ => return None,
    })
}

fn magnitude_word(w: &str) -> Option<&'static str> {
    Some(match w {
        "thousand" => "thousand",
        "million" => "million",
        "billion" => "billion",
        "trillion" => "trillion",
        _ => return None,
    })
}

/// 货币符号后紧跟的缩写（$1.2M）：只在有货币符号时才认，避免把 `5m`（米）读成百万。
fn magnitude_abbrev(cs: &[char], i: usize) -> Option<(&'static str, usize)> {
    let c = *cs.get(i)?;
    if cs.get(i + 1).is_some_and(char::is_ascii_alphabetic)
        && !(c == 'b' && cs.get(i + 1) == Some(&'n'))
    {
        return None;
    }
    let (w, len) = match c {
        'k' | 'K' => ("thousand", 1),
        'm' | 'M' => ("million", 1),
        'B' => ("billion", 1),
        'b' if cs.get(i + 1) == Some(&'n') => ("billion", 2),
        _ => return None,
    };
    Some((w, i + len))
}

fn read_currency(cs: &[char], n: &Num, cur: &Currency, style: ReadingStyle) -> (String, usize) {
    let mut end = n.end;
    match style {
        ReadingStyle::Cjk => {
            let mut s = read_num(n, style);
            // 数字后紧跟 万/亿 时，货币单位放在其后。
            while matches!(cs.get(end), Some('万' | '亿' | '千' | '百')) {
                s.push(cs[end]);
                end += 1;
            }
            s.push_str(cur.zh);
            (s, end)
        }
        ReadingStyle::Western => {
            let after = skip_spaces(cs, end);
            let w = word_at(cs, after);
            let mag = magnitude_word(&w)
                .map(|m| (m, after + w.len()))
                .or_else(|| magnitude_abbrev(cs, end));
            if let Some((m, e)) = mag {
                end = e;
                let s = format!("{} {m} {}", read_num(n, style), cur.en_plural);
                return (s, end);
            }
            let cents = n.frac.as_deref().filter(|f| f.len() == 2 && *f != "00");
            if let Some(f) = cents {
                let major = read_int(&n.int, style);
                let unit = if n.int == "1" {
                    cur.en_singular
                } else {
                    cur.en_plural
                };
                let cv = f.parse::<u64>().ok();
                let c = cv.map_or_else(|| digits_en(f), int_en);
                let cent = if cv == Some(1) && cur.en_cent == "cents" {
                    "cent"
                } else {
                    cur.en_cent
                };
                return (format!("{major} {unit} {c} {cent}"), end);
            }
            let singular = n.frac.is_none() && n.int == "1";
            let unit = if singular {
                cur.en_singular
            } else {
                cur.en_plural
            };
            (format!("{} {unit}", read_num(n, style)), end)
        }
    }
}

// ───────────── 主函数 ─────────────

/// 朗读前归一化：把数字/日期/金额/百分比/序数改写成朗读友好的文字。
pub fn normalize(text: &str, style: ReadingStyle) -> String {
    let cs: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len() + 16);
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        // 货币前缀：$1,200 / ¥50
        if let (Some(cur), Some(n)) = (currency_of(c), parse_num(&cs, i + 1)) {
            let (s, end) = read_currency(&cs, &n, &cur, style);
            out.push_str(&s);
            i = end;
            continue;
        }
        if is_digit_char(c) && (prev_is_ascii_letter(&cs, i) || is_model_suffix(&cs, i)) {
            // Q3 / GPT-4 / v1.2.3：整串原样保留，不读成数量。
            while i < cs.len()
                && (is_digit_char(cs[i])
                    || (matches!(cs[i], '.' | '．') && is_digit(cs.get(i + 1))))
            {
                out.push(cs[i]);
                i += 1;
            }
            continue;
        }
        // 负号：`-5`、`-5°C`。前面是字母/数字/右括号时是连字符或范围，不当负号。
        if c == '-'
            && is_digit(cs.get(i + 1))
            && !(i > 0
                && (cs[i - 1].is_ascii_alphanumeric() || cs[i - 1] == ')' || cs[i - 1] == '-'))
        {
            out.push_str(if style == ReadingStyle::Cjk {
                "负"
            } else {
                "minus "
            });
            i += 1;
            continue;
        }
        if !is_digit_char(c) {
            // URL / 邮箱：读中性词，不逐字朗读。
            if let Some((s, end)) = try_url_or_email(&cs, i, style) {
                out.push_str(&s);
                i = end;
                continue;
            }
            // 词表外英文词：中文读法下逐字母拼读（西文交给 G2P）。
            if style == ReadingStyle::Cjk {
                if let Some((s, end)) = oov_word(&cs, i) {
                    out.push_str(&s);
                    i = end;
                    continue;
                }
            }
            out.push(c);
            i += 1;
            continue;
        }
        // 紧跟在前一数字/小数点之后的情形已被消费；这里 i 必为数字串起点。
        if let Some(d) = try_iso_date(&cs, i) {
            out.push_str(&read_date(&d, style));
            i = d.end;
            continue;
        }
        if let Some((s, end)) = try_time(&cs, i, style) {
            out.push_str(&s);
            i = end;
            continue;
        }
        if let Some((s, end)) = try_dashed(&cs, i, style) {
            out.push_str(&s);
            i = end;
            continue;
        }
        let Some(n) = parse_num(&cs, i) else {
            out.push(c);
            i += 1;
            continue;
        };
        let (s, end) = read_plain(&cs, &n, i, style);
        out.push_str(&s);
        i = end;
    }
    out
}

/// 无货币前缀的数字：百分比、年份、序数、普通数。
fn read_plain(cs: &[char], n: &Num, start: usize, style: ReadingStyle) -> (String, usize) {
    let end = n.end;
    let four = n.int.len() == 4 && n.frac.is_none() && end - start == 4;
    match style {
        ReadingStyle::Cjk => {
            if matches!(cs.get(end), Some('%' | '％')) {
                return (format!("百分之{}", read_num(n, style)), end + 1);
            }
            if four && cs.get(end) == Some(&'年') {
                return (digits_cjk(&n.int), end);
            }
        }
        ReadingStyle::Western => {
            if matches!(cs.get(end), Some('%' | '％')) {
                return (format!("{} percent", read_num(n, style)), end + 1);
            }
            if n.frac.is_none() {
                let w = word_at(cs, end);
                if matches!(w.as_str(), "st" | "nd" | "rd" | "th")
                    && !cs.get(end + 2).is_some_and(char::is_ascii_alphabetic)
                {
                    if let Ok(v) = n.int.parse::<u64>() {
                        return (ordinal_en(v), end + 2);
                    }
                }
            }
            if four
                && n.int
                    .parse::<u64>()
                    .is_ok_and(|y| (1100..=2099).contains(&y))
            {
                let pw = prev_word(cs, start);
                let cue = YEAR_CUES.contains(&pw.as_str())
                    || EN_MONTHS.iter().any(|m| m.eq_ignore_ascii_case(&pw))
                    || after_day_comma(cs, start);
                if cue {
                    if let Ok(y) = n.int.parse::<u64>() {
                        return (year_en(y), end);
                    }
                }
            }
        }
    }
    let mut s = if is_bare_long(&n.int, n.grouped) {
        read_num_with(n, style, read_digits(&n.int, style))
    } else {
        read_num(n, style)
    };
    // 单位符号读音（只读符号、不换算）：5kg → 五千克 / five kilograms。
    if let Some((u, unit_end)) = try_unit(cs, end) {
        let singular = n.frac.is_none() && n.int == "1";
        s.push_str(&u.reading(style, singular));
        return (s, unit_end);
    }
    if style == ReadingStyle::Western && cs.get(end).is_some_and(char::is_ascii_alphabetic) {
        s.push(' '); // 5m → five m，不能粘成 fivem
    }
    (s, end)
}

// ───────────── 单位换算提示（只提示，不改写） ─────────────

/// 一条换算提示：界面自行本地化文案（“约 8 公里”）。数值为近似，**只用于提示**。
#[derive(Debug, Clone, PartialEq)]
pub struct UnitHint {
    pub from_value: f64,
    pub from_unit: &'static str,
    pub to_value: f64,
    pub to_unit: &'static str,
}

impl UnitHint {
    /// 例：`≈8.05 km`（保留 2 位有效小数，去尾零）。
    pub fn approx_text(&self) -> String {
        let v = format!("{:.2}", self.to_value);
        let v = v.trim_end_matches('0').trim_end_matches('.');
        format!("≈{v} {}", self.to_unit)
    }
}

/// (词, 规范来源单位, 目标单位, 系数)；温度单独处理。
const UNIT_TABLE: &[(&str, &str, &str, f64)] = &[
    ("miles", "mi", "km", 1.609_344),
    ("mile", "mi", "km", 1.609_344),
    ("mi", "mi", "km", 1.609_344),
    ("km", "km", "mi", 0.621_371),
    ("kilometers", "km", "mi", 0.621_371),
    ("kilometres", "km", "mi", 0.621_371),
    ("kilometer", "km", "mi", 0.621_371),
    ("feet", "ft", "m", 0.304_8),
    ("foot", "ft", "m", 0.304_8),
    ("ft", "ft", "m", 0.304_8),
    ("inches", "in", "cm", 2.54),
    ("inch", "in", "cm", 2.54),
    ("cm", "cm", "in", 0.393_701),
    ("pounds", "lb", "kg", 0.453_592_37),
    ("pound", "lb", "kg", 0.453_592_37),
    ("lbs", "lb", "kg", 0.453_592_37),
    ("lb", "lb", "kg", 0.453_592_37),
    ("kg", "kg", "lb", 2.204_623),
    ("ounces", "oz", "g", 28.349_5),
    ("ounce", "oz", "g", 28.349_5),
    ("oz", "oz", "g", 28.349_5),
    ("gallons", "gal", "L", 3.785_41),
    ("gallon", "gal", "L", 3.785_41),
    ("mph", "mph", "km/h", 1.609_344),
];

/// 扫描文本中的“数 + 单位”，给出换算提示（英制 ↔ 公制、℉ ↔ ℃）。只提示，不改写朗读文本。
pub fn unit_hints(text: &str) -> Vec<UnitHint> {
    let cs: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < cs.len() {
        if !is_digit_char(cs[i]) || prev_is_ascii_letter(&cs, i) {
            i += 1;
            continue;
        }
        let Some(n) = parse_num(&cs, i) else {
            i += 1;
            continue;
        };
        i = n.end;
        let value = format!(
            "{}{}",
            n.int,
            n.frac.as_ref().map_or(String::new(), |f| format!(".{f}"))
        )
        .parse::<f64>()
        .ok();
        let Some(v) = value else { continue };
        let after = skip_spaces(&cs, n.end);
        // 温度：°F / °C
        if cs.get(after) == Some(&'°') {
            match cs.get(after + 1).map(char::to_ascii_uppercase) {
                Some('F') => out.push(UnitHint {
                    from_value: v,
                    from_unit: "°F",
                    to_value: (v - 32.0) * 5.0 / 9.0,
                    to_unit: "°C",
                }),
                Some('C') => out.push(UnitHint {
                    from_value: v,
                    from_unit: "°C",
                    to_value: v * 9.0 / 5.0 + 32.0,
                    to_unit: "°F",
                }),
                _ => {}
            }
            continue;
        }
        let w = word_at(&cs, after);
        if let Some((_, from, to, k)) = UNIT_TABLE.iter().find(|(name, ..)| *name == w) {
            out.push(UnitHint {
                from_value: v,
                from_unit: from,
                to_value: v * k,
                to_unit: to,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests;
