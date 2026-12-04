//! URL/邮箱、单位、缩写与词表外英文词的读音规则（票 43）。
//!
//! 只被 [`super::normalize`] 调用：纯函数、无依赖、不写日志。
//! 设计原则见 [`super`] 模块文档：读法改写只作用于朗读文本，无法可靠判断时保留原文。

use super::ReadingStyle;

// ───────────── URL / 邮箱 ─────────────

/// 常见顶级域名白名单：只用于识别**裸域名**（`example.com`），避免把 `Node.js`、`e.g.`
/// 这类带点的普通词误当网址。带 `http(s)://` 或 `www.` 前缀的 URL 不依赖此表。
const TLD_WHITELIST: &[&str] = &[
    "com", "org", "net", "cn", "io", "dev", "ai", "app", "co", "uk", "de", "jp", "fr", "eu", "us",
    "ca", "info", "me", "tv", "cc", "gov", "edu", "mil", "biz", "cloud", "tech", "xyz", "site",
    "online", "store", "news", "blog", "so", "gg", "sh", "ly", "to", "fm",
];

fn url_word(style: ReadingStyle) -> &'static str {
    match style {
        ReadingStyle::Cjk => "链接",
        ReadingStyle::Western => "link",
    }
}

fn email_word(style: ReadingStyle) -> &'static str {
    match style {
        ReadingStyle::Cjk => "邮箱",
        ReadingStyle::Western => "email",
    }
}

/// URL 内允许的 ASCII 字符；遇到空白、非 ASCII（中文字符）与成对引号即结束。
fn is_url_char(c: char) -> bool {
    c.is_ascii() && !c.is_ascii_whitespace() && !matches!(c, '<' | '>' | '"' | '\'' | '`')
}

fn scan_url_end(cs: &[char], from: usize) -> usize {
    let mut j = from;
    while j < cs.len() && is_url_char(cs[j]) {
        j += 1;
    }
    // 末尾标点回退（只回退 ASCII 句读；回退后再去 CJK 标点由 trim_url_tail 处理）。
    while j > from
        && matches!(
            cs[j - 1],
            '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}'
        )
    {
        j -= 1;
    }
    j
}

fn valid_domain(domain: &str) -> bool {
    let labels: Vec<&str> = domain.split('.').collect();
    if labels.len() < 2 || labels.iter().any(|l| l.is_empty()) {
        return false;
    }
    let tld = *labels.last().unwrap_or(&"");
    TLD_WHITELIST.contains(&tld.to_ascii_lowercase().as_str())
}

/// 识别 URL / 邮箱并返回它们的**中性读法**（链接 / 邮箱）。返回 `(读法, 结束下标)`。
pub(super) fn try_url_or_email(
    cs: &[char],
    i: usize,
    style: ReadingStyle,
) -> Option<(String, usize)> {
    let c = *cs.get(i)?;
    if !c.is_ascii_alphanumeric() {
        return None;
    }
    // 必须处在词首：前一个字符不能是 ASCII 字母数字或 URL 连接符。
    if i > 0
        && (cs[i - 1].is_ascii_alphanumeric()
            || matches!(cs[i - 1], '@' | '.' | '_' | '-' | '%' | '+' | '/'))
    {
        return None;
    }
    let head: String = cs[i..cs.len().min(i + 8)]
        .iter()
        .map(char::to_ascii_lowercase)
        .collect();
    // 1) 带协议的 URL。
    if head.starts_with("http://") || head.starts_with("https://") {
        let end = scan_url_end(cs, i);
        if end > i {
            return Some((url_word(style).to_string(), end));
        }
    }
    // 2) 邮箱：local@domain.tld。
    let mut j = i;
    while j < cs.len()
        && (cs[j].is_ascii_alphanumeric() || matches!(cs[j], '.' | '_' | '%' | '+' | '-'))
    {
        j += 1;
    }
    if cs.get(j) == Some(&'@') {
        let dom_start = j + 1;
        let mut k = dom_start;
        while k < cs.len() && (cs[k].is_ascii_alphanumeric() || matches!(cs[k], '.' | '-')) {
            k += 1;
        }
        // 结尾句号不属于域名。
        while k > dom_start && cs[k - 1] == '.' {
            k -= 1;
        }
        let domain: String = cs[dom_start..k].iter().collect();
        if valid_domain(&domain) {
            return Some((email_word(style).to_string(), k));
        }
    }
    // 3) www. 或裸域名。
    let end = scan_url_end(cs, i);
    if end <= i {
        return None;
    }
    let raw: String = cs[i..end].iter().collect();
    let host = raw.split(['/', '?', '#']).next().unwrap_or("");
    if (head.starts_with("www.") || host.contains('.')) && valid_domain(host) {
        return Some((url_word(style).to_string(), end));
    }
    None
}

// ───────────── 单位读音 ─────────────

/// 一个单位的读法（只读符号，**不做换算**；换算提示见 [`super::unit_hints`]）。
pub(super) struct Unit {
    cjk: &'static str,
    en_one: &'static str,
    en_many: &'static str,
}

impl Unit {
    /// 生成拼到数字后面的读法：中文直接相连（五千克），西文带前导空格（five kilograms）。
    pub(super) fn reading(&self, style: ReadingStyle, singular: bool) -> String {
        match style {
            ReadingStyle::Cjk => self.cjk.to_string(),
            ReadingStyle::Western => {
                format!(" {}", if singular { self.en_one } else { self.en_many })
            }
        }
    }
}

/// 符号 → 读法。只收无歧义、票面点名的符号；裸 `m`/`g` 有歧义（米/克 vs 型号/5G），不收。
/// 顺序按长度降序，保证 `km/h` 先于 `km`、`°C` 与 `℃` 等价。
const UNIT_TABLE: &[(&str, Unit)] = &[
    (
        "km/h",
        Unit {
            cjk: "公里每小时",
            en_one: "kilometer per hour",
            en_many: "kilometers per hour",
        },
    ),
    (
        "mph",
        Unit {
            cjk: "英里每小时",
            en_one: "mile per hour",
            en_many: "miles per hour",
        },
    ),
    (
        "kph",
        Unit {
            cjk: "公里每小时",
            en_one: "kilometer per hour",
            en_many: "kilometers per hour",
        },
    ),
    (
        "km",
        Unit {
            cjk: "公里",
            en_one: "kilometer",
            en_many: "kilometers",
        },
    ),
    (
        "kg",
        Unit {
            cjk: "千克",
            en_one: "kilogram",
            en_many: "kilograms",
        },
    ),
    (
        "cm",
        Unit {
            cjk: "厘米",
            en_one: "centimeter",
            en_many: "centimeters",
        },
    ),
    (
        "mm",
        Unit {
            cjk: "毫米",
            en_one: "millimeter",
            en_many: "millimeters",
        },
    ),
    (
        "mg",
        Unit {
            cjk: "毫克",
            en_one: "milligram",
            en_many: "milligrams",
        },
    ),
    (
        "ml",
        Unit {
            cjk: "毫升",
            en_one: "milliliter",
            en_many: "milliliters",
        },
    ),
    (
        "mL",
        Unit {
            cjk: "毫升",
            en_one: "milliliter",
            en_many: "milliliters",
        },
    ),
    (
        "°C",
        Unit {
            cjk: "摄氏度",
            en_one: "degree Celsius",
            en_many: "degrees Celsius",
        },
    ),
    (
        "℃",
        Unit {
            cjk: "摄氏度",
            en_one: "degree Celsius",
            en_many: "degrees Celsius",
        },
    ),
    (
        "°F",
        Unit {
            cjk: "华氏度",
            en_one: "degree Fahrenheit",
            en_many: "degrees Fahrenheit",
        },
    ),
    (
        "℉",
        Unit {
            cjk: "华氏度",
            en_one: "degree Fahrenheit",
            en_many: "degrees Fahrenheit",
        },
    ),
];

/// 从 `i` 起（允许前导空格）匹配单位符号；要求后接非字母数字（避免 `kgs`、`kmh`）。
pub(super) fn try_unit(cs: &[char], i: usize) -> Option<(&'static Unit, usize)> {
    let mut start = i;
    while cs.get(start) == Some(&' ') {
        start += 1;
    }
    for (sym, unit) in UNIT_TABLE {
        let sym_chars: Vec<char> = sym.chars().collect();
        if start + sym_chars.len() > cs.len() {
            continue;
        }
        if cs[start..start + sym_chars.len()] != sym_chars[..] {
            continue;
        }
        let next = cs.get(start + sym_chars.len());
        if next.is_some_and(|c| c.is_ascii_alphanumeric()) {
            continue;
        }
        return Some((unit, start + sym_chars.len()));
    }
    None
}

// ───────────── 缩写与 OOV 英文词 ─────────────

/// 常见英文缩写 → 中文读法。**只在原文全大写时展开**，避免把普通英文词 `it` 当成 `IT`。
const ABBREV: &[(&str, &str)] = &[
    ("ai", "人工智能"),
    ("api", "接口"),
    ("gdp", "国内生产总值"),
    ("gnp", "国民生产总值"),
    ("ceo", "首席执行官"),
    ("cfo", "首席财务官"),
    ("cto", "首席技术官"),
    ("coo", "首席运营官"),
    ("cpu", "中央处理器"),
    ("gpu", "图形处理器"),
    ("it", "信息技术"),
    ("vip", "贵宾"),
    ("faq", "常见问题"),
    ("app", "应用"),
    ("url", "网址"),
    ("hr", "人力资源"),
    ("pr", "公关"),
    ("kpi", "关键指标"),
];

/// 词表：这些英文词交给 Kokoro 的 G2P 就能正常读，不做逐字母拼读。
const COMMON_WORDS: &[&str] = &[
    "a",
    "about",
    "and",
    "apple",
    "audio",
    "beta",
    "bug",
    "by",
    "call",
    "chatgpt",
    "cloud",
    "code",
    "data",
    "demo",
    "email",
    "excel",
    "feedback",
    "github",
    "gitlab",
    "google",
    "good",
    "hello",
    "hi",
    "iaas",
    "ios",
    "ipad",
    "iphone",
    "linux",
    "mac",
    "macbook",
    "mail",
    "meeting",
    "meta",
    "microsoft",
    "morning",
    "no",
    "offline",
    "ok",
    "online",
    "openai",
    "paas",
    "pdf",
    "please",
    "ppt",
    "saas",
    "server",
    "slack",
    "sorry",
    "teams",
    "test",
    "thanks",
    "thank",
    "the",
    "to",
    "update",
    "video",
    "web",
    "wechat",
    "wifi",
    "windows",
    "word",
    "world",
    "yes",
    "you",
    "zoom",
];

fn abbrev_of(word: &str) -> Option<&'static str> {
    let lower = word.to_ascii_lowercase();
    ABBREV.iter().find(|(k, _)| *k == lower).map(|(_, v)| *v)
}

fn is_common_word(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    COMMON_WORDS.contains(&lower.as_str())
}

/// 词表外英文词：中文读法下逐字母拼读（`Kubernetes` → `K U B E R N E T E S`）。
///
/// 以下情形返回 `None`（保留原文）：
/// - 单字母词（`A`、`I`，本身就是字母）；
/// - 紧邻数字/版本号（`Q3`、`GPT-4`、`v1.2.3`、`H264`）——型号与代码不拆；
/// - 在 [`COMMON_WORDS`] 词表内；
/// - 缩写表命中但原文不是全大写。
pub(super) fn oov_word(cs: &[char], i: usize) -> Option<(String, usize)> {
    // 必须处在词首（前一个字符不是字母），否则会在词中间反复命中。
    if i > 0 && cs[i - 1].is_ascii_alphabetic() {
        return None;
    }
    let mut j = i;
    while j < cs.len() && cs[j].is_ascii_alphabetic() {
        j += 1;
    }
    let word: String = cs[i..j].iter().collect();
    if word.chars().count() < 2 {
        return None;
    }
    // 型号/代码：紧跟数字、`-数字`、`.数字`。
    if cs.get(j).is_some_and(|c| c.is_ascii_digit())
        || (cs.get(j) == Some(&'-') && cs.get(j + 1).is_some_and(|c| c.is_ascii_digit()))
        || (cs.get(j) == Some(&'.') && cs.get(j + 1).is_some_and(|c| c.is_ascii_digit()))
    {
        return None;
    }
    let all_caps = word.chars().all(|c| c.is_ascii_uppercase());
    if all_caps {
        if let Some(expand) = abbrev_of(&word) {
            return Some((expand.to_string(), j));
        }
        if is_common_word(&word) {
            return None;
        }
        return Some((spell_out(&word), j));
    }
    if is_common_word(&word) {
        return None;
    }
    Some((spell_out(&word), j))
}

fn spell_out(word: &str) -> String {
    word.chars()
        .map(|c| c.to_ascii_uppercase().to_string())
        .collect::<Vec<_>>()
        .join(" ")
}
