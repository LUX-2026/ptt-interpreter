//! 诊断包白名单与日志脱敏（T-0038；spec/engineering.md §12、spec/testing.md 第 10 条、见 docs/pitfalls.md 第 11 条）。
//!
//! 设计：诊断包由 [`DiagnosticBundle`] 的**固定字段**构成（白名单 = 结构体字段本身），
//! 没有“任意文本”入口——设备只给类别、日志只给计数、配置经 [`redact_config`] 剔除密钥/热词/背景并丢弃非短 ASCII 字符串。
//! 日志行脱敏 [`redact_line`] 用于“导出前预览”与兜底，基于 `regex` crate（预编译、线性时间、无回溯），
//! URL 剥离 [`strip_url`] 基于 `url::Url`（铁律：基础库不手写）。
//! 纯逻辑、无 IO、无平台 API；`PROMPT_VERSION` 由调用方传入（常量由 T-0044 定义，此处不定义）。

use crate::error::ErrorCode;
use regex::{Captures, Regex};
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::sync::LazyLock;
use url::Url;

pub mod report;

/// 脱敏占位。
pub const REDACTED: &str = "[REDACTED]";
/// 配置里被丢弃的字符串的占位（非短 ASCII，可能是用户文本）。
pub const OMITTED: &str = "[omitted]";
/// 配置字符串保留的最大长度。
pub const CONFIG_STR_MAX: usize = 64;
/// 配置数组保留的最大元素数。
pub const CONFIG_ARRAY_MAX: usize = 32;

/// “密钥类”标识符的末段词（小写）：完整标识符按 `_`/`-` 与 camelCase 切段，末段命中即视为密钥键
/// （`deepl_api_key`、`secret_key`、`access_key`、`x-api-key`、`client_secret`、`key`、
/// `accessToken`、`clientSecret`、`secretAccessKey`、`dbPwd` 均命中；
/// `tokens`、`max_tokens`、`maxTokens`、`hotkey`、`session_id` 末段不等于这些词，不误伤）。
const SECRET_WORDS: &[&str] = &[
    "key",
    "apikey",
    "secret",
    "token",
    "password",
    "passwd",
    "pwd",
    "passphrase",
    "credential",
    "credentials",
    "auth",
    "bearer",
    "sig",
    "signature",
    "sessionid",
    "session",
    "authorization",
    "cookie",
];
/// “文本类”键名（小写，须独立成词）：识别原文/译文/提示词等，值一律脱敏。
/// 另有后缀规则 `*_text`/`*_message`/`*Text`/`*Message`（[`TEXT_SUFFIXES`]）。
///
/// 取舍：`message` 不在此列——tracing 的 JSON 行就是 `"message":"…"`，列入会让每条日志正文都变成占位（logging.rs 的
/// 测试与日志可读性都依赖正文保留）；`message` 只在“非 JSON 引号形态”（`message=…`/`message: …`）下按整行遮蔽
/// （[`BARE_TEXT_KEYS`]），正文里夹带的 `key=…`/`Bearer`/`sk-…`/`text=…` 仍由内层规则遮蔽。
/// `message_count`、`result_count`、`segments`、`inputs` 等不是独立词/后缀，不误伤。
const TEXT_KEYS: &[&str] = &[
    "text",
    "raw",
    "raw_text",
    "translated",
    "translation",
    "original",
    "source_text",
    "transcript",
    "content",
    "prompt",
    "utterance",
    "subtitle",
    "hotword",
    "background",
    "reply",
    "msg",
    "src",
    "dst",
    "input",
    "output",
    "result",
    "sentence",
    "segment",
    "ssml",
    "tts_text",
    "asr_text",
    "translated_text",
    "subtitle_text",
    "user_message",
];
/// 只在“键后直接是分隔符”（无引号）时才当文本键的词，见 [`TEXT_KEYS`] 的取舍说明。
const BARE_TEXT_KEYS: &[&str] = &["message"];
/// 文本键后缀（前须有 `_`/`-` 或 camelCase 大写起头）。
const TEXT_SUFFIXES: &[&str] = &["text", "message"];
/// 到行尾才结束的键末段（值里常含空格，如 `Authorization: Bearer xxx`）。
const WHOLE_LINE_WORDS: &[&str] = &["authorization", "cookie"];

/// 标识符末段（小写）：先按 `_`/`-` 切，再在末段内按 camelCase 切（`accessToken`→`token`、`APIKey`→`key`、
/// 全大写/全小写不切）。
fn last_segment(ident: &str) -> String {
    let tail = ident.rsplit(['_', '-']).next().unwrap_or(ident);
    let chars: Vec<char> = tail.chars().collect();
    let mut start = 0;
    for i in 1..chars.len() {
        let (p, c) = (chars[i - 1], chars[i]);
        let next_lower = chars.get(i + 1).is_some_and(char::is_ascii_lowercase);
        if c.is_ascii_uppercase()
            && (p.is_ascii_lowercase()
                || p.is_ascii_digit()
                || (p.is_ascii_uppercase() && next_lower))
        {
            start = i;
        }
    }
    chars[start..]
        .iter()
        .collect::<String>()
        .to_ascii_lowercase()
}

/// 完整标识符是否为密钥键（大小写保留传入，camelCase 靠它切词）。
fn is_secret_ident(ident: &str) -> bool {
    SECRET_WORDS.contains(&last_segment(ident).as_str())
}
/// 配置中整棵丢弃的键。
const DROPPED_CONFIG_KEYS: &[&str] = &["hotwords", "glossary", "background", "terms", "phrases"];

// ---- 脱敏正则（regex crate，启动后首次使用时预编译一次）----
//
// 安全性：regex crate 以有限自动机匹配，时间 O(模式大小 × 输入长度)，**无回溯**，
// 不存在灾难性回溯（ReDoS），超长日志行也是线性耗时。
// 大小写：关键字一律 `(?i-u:…)`（仅 ASCII 大小写折叠，不让 Unicode 折叠如 KELVIN SIGN 参与）。
// “词字符”不用 `\b`（那是 Unicode 词边界，对中文紧邻会失效），而是显式 `[A-Za-z0-9_-]`；
// 键前须是行首或非词字符（中文、引号、标点均算边界，故 `识别text=…` 仍命中）。
// 编译不可能失败（模式为常量且有单测覆盖）；万一失败则 [`redact_line`] 整行替换为占位（失败即关闭）。

/// 词字符（标识符组成）：`[A-Za-z0-9_-]`；键前边界 = 行首或非词字符。
const RE_PRE: &str = r"(?:^|[^A-Za-z0-9_-])";
/// 键后到值前：可带闭合引号（含 JSON 转义 `\"`）、空格/制表符、`=`/`:`/全角 `＝`/`：`、空格/制表符。
const RE_SEP: &str = r#"\\?["']?[ \t]*[=:＝：][ \t]*"#;
/// 无引号形态的分隔符（键后必须直接跟分隔符，不允许闭合引号）。
const RE_SEP_BARE: &str = r"[ \t]*[=:＝：][ \t]*";
/// 双引号值体（支持 `\x` 转义；未闭合则到行尾；至少 1 字符）。
const RE_DQ_BODY: &str = r#"(?:(?:\\.|[^"\\])+\\?|\\)"#;
/// 单引号值体。
const RE_SQ_BODY: &str = r#"(?:(?:\\.|[^'\\])+\\?|\\)"#;
/// 无引号值（普通键）：到空白/分隔符/引号/括号为止。
const RE_PLAIN_VAL: &str = r#"[^ \t,;&})"']+"#;
/// 无引号值（整行键）：到行尾；首字符不得是空格、制表符或引号。
const RE_WHOLE_VAL: &str = r#"[^"' \t].*"#;

/// 值部分（三分支：双引号 / 单引号 / 无引号），`p` 为捕获组名前缀。
fn value_alts(p: &str, unquoted: &str) -> String {
    format!(
        r#"(?:(?:\\"|")(?P<{p}dq>{RE_DQ_BODY})|'(?P<{p}sq>{RE_SQ_BODY})|(?P<{p}pl>{unquoted}))"#
    )
}

/// 键值脱敏模式：普通密钥键（`key`/`token`/…，值到分隔符）与整行键（`authorization`/`cookie`/文本类，值到行尾）。
fn keyed_pattern() -> String {
    let plain_words: Vec<&str> = SECRET_WORDS
        .iter()
        .copied()
        .filter(|w| !WHOLE_LINE_WORDS.contains(w))
        .collect();
    let plain_key = format!(
        r"(?:(?:[A-Za-z0-9_-]*[_-])?(?i-u:(?:{}))|[A-Za-z0-9_-]+(?:{}))",
        plain_words.join("|"),
        camel_alt(&plain_words)
    );
    // 整行键：授权/Cookie 类（含 camelCase）、独立词文本键、`*_text`/`*_message`/`*Text`/`*Message` 后缀。
    let whole_key = format!(
        r"(?:(?:[A-Za-z0-9_-]*[_-])?(?i-u:(?:{wl}))|[A-Za-z0-9_-]+(?:{wl_camel})|(?i-u:(?:{text}))|[A-Za-z0-9_-]*[_-](?i-u:(?:{suf}))|[A-Za-z0-9_-]+(?:{suf_camel}))",
        wl = WHOLE_LINE_WORDS.join("|"),
        wl_camel = camel_alt(WHOLE_LINE_WORDS),
        text = TEXT_KEYS.join("|"),
        suf = TEXT_SUFFIXES.join("|"),
        suf_camel = camel_alt(TEXT_SUFFIXES),
    );
    let bare_key = format!("(?i-u:(?:{}))", BARE_TEXT_KEYS.join("|"));
    format!(
        "(?s){RE_PRE}(?:{whole_key}{RE_SEP}{w}|{bare_key}{RE_SEP_BARE}{wb}|{plain_key}{RE_SEP}{q})",
        w = value_alts("w", RE_WHOLE_VAL),
        wb = value_alts("b", RE_WHOLE_VAL),
        q = value_alts("p", RE_PLAIN_VAL),
    )
}

/// camelCase 词尾备选：每个词首字母大写（区分大小写）、其余 ASCII 大小写不敏感。
/// 前面必须还有标识符前缀（由调用处的 `[A-Za-z0-9_-]+` 提供），故 `accessToken` 命中而 `monkey` 不命中。
fn camel_alt(words: &[&str]) -> String {
    words
        .iter()
        .filter_map(|w| {
            let mut cs = w.chars();
            let first = cs.next()?.to_ascii_uppercase();
            Some(format!("{first}(?i-u:{})", cs.as_str()))
        })
        .collect::<Vec<_>>()
        .join("|")
}

static KEYED_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(&keyed_pattern()).ok());
/// `Bearer xxx`（不要求前置边界，与旧版一致）；`bearer` 与值之间可有多个空格/制表符；值到分隔符。
static BEARER_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#"(?P<h>(?i-u:bearer)[ \t]+)(?P<v>[^ \t,;})"']+)"#).ok());
/// `sk-` 后 ≥8 个密钥字符（含 `.+/=`，覆盖 `sk-proj-…`、`sk-ant-…` 与 base64 样式）的密钥形态
/// （`sk-` 区分大小写，前须为边界）。
static SK_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?P<pre>^|[^A-Za-z0-9_-])sk-[A-Za-z0-9_.+/=-]{8,}").ok());
/// userinfo 段的右边界：空白后紧跟另一个 `scheme://`（两个 URL 并列时分别处理）。
static NEXT_URL_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"[ \t][A-Za-z][A-Za-z0-9+.-]*://").ok());

/// 逐行脱敏：`key=value` / `key: value` / `"key":"value"`（密钥类与文本类键）、
/// `Bearer xxx`、`sk-…` 形态密钥、URL 里的 `user:pass@`。输出不含原值。
pub fn redact_line(line: &str) -> String {
    let (Some(keyed), Some(bearer), Some(sk), Some(next_url)) = (
        KEYED_RE.as_ref(),
        BEARER_RE.as_ref(),
        SK_RE.as_ref(),
        NEXT_URL_RE.as_ref(),
    ) else {
        return REDACTED.to_string();
    };
    // Bearer 先于键值：`token=Bearer X` 时键值只会遮蔽 `Bearer` 一词，X 须已被 Bearer 规则处理。
    let s = bearer
        .replace_all(line, |c: &Captures<'_>| {
            if &c["v"] == REDACTED {
                c[0].to_string()
            } else {
                format!("{}{REDACTED}", &c["h"])
            }
        })
        .into_owned();
    let s = redact_keyed(keyed, &s);
    let s = sk
        .replace_all(&s, |c: &Captures<'_>| format!("{}{REDACTED}", &c["pre"]))
        .into_owned();
    redact_userinfo(next_url, &s)
}

/// URL 账号遮蔽：对每个 `://`，其后（到下一个“空白 + scheme://”或行尾为止的一段）里**最后一个** `@` 之前的内容
/// 一律遮蔽——密码可含空格、引号、`/`、`@`，不能靠“遇到 `/`/空格止”判断权限段。
/// 代价：同一段内后面若还有别的 `@`（如邮箱）也会被一并遮蔽（失败即关闭，宁多勿漏）。
/// 每段只处理一次（无 `@` 的段整段跳过），耗时线性。
fn redact_userinfo(next_url: &Regex, s: &str) -> String {
    let bounds: Vec<usize> = next_url.find_iter(s).map(|m| m.start()).collect();
    let mut out = String::with_capacity(s.len());
    let mut pos = 0usize;
    while let Some(rel) = s[pos..].find("://") {
        let hs = pos + rel + 3;
        let bi = bounds.partition_point(|&b| b < hs);
        let end = bounds.get(bi).copied().unwrap_or(s.len());
        match s[hs..end].rfind('@') {
            Some(a) => {
                out.push_str(&s[pos..hs]);
                out.push_str(REDACTED);
                out.push('@');
                pos = hs + a + 1;
            }
            None => {
                // 本段内之后的 `://` 也不会有 `@`，整段原样带过。
                out.push_str(&s[pos..end]);
                pos = end;
            }
        }
    }
    out.push_str(&s[pos..]);
    out
}

/// 把键值模式命中的**值**替换为占位（保留键、分隔符与值的开引号/闭引号）。
fn redact_keyed(re: &Regex, line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut copied = 0usize;
    for c in re.captures_iter(line) {
        let value = [
            "wdq", "wsq", "wpl", "bdq", "bsq", "bpl", "pdq", "psq", "ppl",
        ]
        .iter()
        .find_map(|g| c.name(g));
        if let Some(v) = value {
            if v.start() >= copied {
                out.push_str(&line[copied..v.start()]);
                out.push_str(REDACTED);
                copied = v.end();
            }
        }
    }
    out.push_str(&line[copied..]);
    out
}

/// 日志级别统计与脱敏命中数（诊断包只带这些计数，不带日志行）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct LogStats {
    pub total_lines: u64,
    pub error: u64,
    pub warn: u64,
    pub info: u64,
    pub debug: u64,
    /// 经脱敏后发生改变的行数（>0 说明有行含疑似敏感键/密钥，已被遮蔽）。
    pub redacted_lines: u64,
}

fn level_of(line: &str) -> Option<&'static str> {
    let head: String = line.chars().take(80).collect();
    for w in head.split(|c: char| !c.is_ascii_alphanumeric()) {
        match w {
            "ERROR" | "error" => return Some("error"),
            "WARN" | "warn" | "WARNING" => return Some("warn"),
            "INFO" | "info" => return Some("info"),
            "DEBUG" | "TRACE" | "debug" | "trace" => return Some("debug"),
            _ => {}
        }
    }
    None
}

/// 统计日志行（先脱敏再统计；不保留任何行内容）。
pub fn log_stats<S: AsRef<str>>(lines: &[S]) -> LogStats {
    let mut st = LogStats::default();
    for l in lines {
        let l = l.as_ref();
        st.total_lines += 1;
        if redact_line(l) != l {
            st.redacted_lines += 1;
        }
        match level_of(l) {
            Some("error") => st.error += 1,
            Some("warn") => st.warn += 1,
            Some("info") => st.info += 1,
            Some("debug") => st.debug += 1,
            _ => {}
        }
    }
    st
}

/// 已知明确非密钥的枚举/状态配置路径（虽末段命中 [`SECRET_WORDS`]，但取值仅是枚举如 `"adc"|"api_key"`）。
const NON_SECRET_PATHS: &[&str] = &["link.cloud.gemini.auth"];

/// 键名是否像密钥（配置剔除/导出/诊断/界面回传脱敏共用的唯一谓词，P3-v2-09-1）。
pub fn is_secret_key(k: &str) -> bool {
    // 大小写保留传入：camelCase（`accessToken`）靠大小写切词。
    is_secret_ident(k) || k.to_ascii_lowercase().starts_with("api_key")
}

/// 带点分配置路径的密钥判定：枚举白名单路径返回 `false`，其余沿用 [`is_secret_key`]。
pub fn is_secret_path(path: &str) -> bool {
    if NON_SECRET_PATHS.contains(&path) {
        return false;
    }
    let leaf = path.rsplit('.').next().unwrap_or(path);
    is_secret_key(leaf)
}

/// URL 字符串去掉 userinfo 与 query/fragment（base_url 常带 `?key=...`）。不含 `://` 的非 URL 原样返回。
///
/// 正常路径用 `url::Url`（WHATWG 解析，输出会规范化：host 小写、空路径补 `/`、去默认端口）。
/// 含 `://` 但 `Url::parse` 失败（端口非法、“前缀文字 + URL”、密码含 `/`/`?`/`#` 等）时**不尝试挽救**
/// （任何“截一截再返回”的兜底都会把密码的一部分放出去），整串换 [`REDACTED`]（失败即关闭）。
/// 解析成功、剥离后路径里仍有 `@`（如 `u:1/pw@h` 被解析成 host=u、port=1、路径 `/pw@h`）同样整串占位。
pub(crate) fn strip_url(s: &str) -> String {
    if !s.contains("://") {
        return s.to_string();
    }
    let Ok(mut u) = Url::parse(s) else {
        return REDACTED.to_string();
    };
    // 无 host 的 URL（如 file:///x）不可设 userinfo，也本就没有，忽略 Err。
    let _ = u.set_username("");
    let _ = u.set_password(None);
    u.set_query(None);
    u.set_fragment(None);
    let out = u.to_string();
    if out.contains('@') {
        return REDACTED.to_string();
    }
    out
}

fn safe_str(s: &str) -> bool {
    s.len() <= CONFIG_STR_MAX
        && s.is_ascii()
        && s.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
}

/// 配置对象的键也要脱敏：用户自定义后端名/键是自由文本（可能含 `sk-…`、中日文、账号）。
/// 短 ASCII 键过 [`redact_line`]，其余换 [`OMITTED`]；重名时加 `#n` 序号，不丢条目。
fn safe_key(out: &Map<String, Value>, k: &str) -> String {
    let base = if safe_str(k) {
        redact_line(k)
    } else {
        OMITTED.to_string()
    };
    if !out.contains_key(&base) {
        return base;
    }
    (2u64..)
        .map(|n| format!("{base}#{n}"))
        .find(|c| !out.contains_key(c))
        .unwrap_or(base)
}

/// 配置白名单化：丢弃密钥类键与 [`DROPPED_CONFIG_KEYS`] 整棵；字符串仅保留短 ASCII 且经 [`redact_line`]
/// （热键、模型名、域名等），其余换 [`OMITTED`]；数组最多保留 [`CONFIG_ARRAY_MAX`] 项。数字/布尔/null 原样。
pub fn redact_config(v: &Value) -> Value {
    redact_config_at(v, "")
}

fn redact_config_at(v: &Value, prefix: &str) -> Value {
    match v {
        Value::Object(m) => {
            let mut out = Map::new();
            for (k, val) in m {
                let path = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                let lk = k.to_ascii_lowercase();
                // 布尔值不可能携带密钥（如 `no_save_session: true`），保留；其余类型的密钥键整条丢弃。
                if (is_secret_path(&path) && !val.is_boolean())
                    || DROPPED_CONFIG_KEYS.contains(&lk.as_str())
                {
                    continue;
                }
                let key = safe_key(&out, k);
                out.insert(key, redact_config_at(val, &path));
            }
            Value::Object(out)
        }
        Value::Array(a) => Value::Array(
            a.iter()
                .take(CONFIG_ARRAY_MAX)
                .map(|x| redact_config_at(x, prefix))
                .collect(),
        ),
        Value::String(s) => {
            let s = strip_url(s);
            if safe_str(&s) {
                Value::String(redact_line(&s))
            } else {
                Value::String(OMITTED.into())
            }
        }
        other => other.clone(),
    }
}

/// 设备类别（只给类别，不给设备名——设备名可能含用户姓名）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceKind {
    BuiltIn,
    Bluetooth,
    Usb,
    Virtual,
    Other,
    None,
}

/// 机器档位摘要（内部 A/B/C 仅在诊断包里出现，界面用“充裕/够用/吃力”）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum TierSummary {
    A,
    B,
    C,
    Unknown,
}

/// 设备/档位摘要，全部为枚举或数字。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeviceSummary {
    pub tier: TierSummary,
    pub apple_silicon: bool,
    pub memory_gb: u32,
    pub input_kind: DeviceKind,
    pub output_kind: DeviceKind,
    pub virtual_mic_present: bool,
}

/// 错误码计数（键为码字符串，如 `E_TR_TIMEOUT`）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct ErrorCounts(BTreeMap<String, u64>);

impl ErrorCounts {
    pub fn record(&mut self, code: ErrorCode) {
        *self.0.entry(code.as_str().to_string()).or_insert(0) += 1;
    }
    pub fn get(&self, code: ErrorCode) -> u64 {
        self.0.get(code.as_str()).copied().unwrap_or(0)
    }
    pub fn total(&self) -> u64 {
        self.0.values().sum()
    }
}

/// 构造诊断包所需输入。
pub struct DiagnosticInput<'a> {
    pub app_version: &'a str,
    /// 提示词版本号（spec/prompts-and-clustering.md；常量由 T-0044 定义，调用方传入）。
    pub prompt_version: u32,
    pub config_schema_version: u32,
    pub device: DeviceSummary,
    pub error_counts: ErrorCounts,
    pub config: &'a Value,
    pub log_lines: &'a [String],
}

/// 诊断包（白名单即字段）。**不得新增任何承载文本/路径/设备名/密钥的字段**；新增字段须过评审并补脱敏测试。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DiagnosticBundle {
    pub bundle_version: u32,
    pub app_version: String,
    pub prompt_version: u32,
    pub config_schema_version: u32,
    pub device: DeviceSummary,
    pub error_counts: ErrorCounts,
    pub config: Value,
    pub log_stats: LogStats,
}

/// 诊断包结构版本。
pub const BUNDLE_VERSION: u32 = 1;

/// 版本号字符串：仅保留 `[0-9A-Za-z.+_-]` 且 ≤32 字符，否则 `invalid`。
fn clean_version(v: &str) -> String {
    let ok = !v.is_empty()
        && v.len() <= 32
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'_' | b'-'));
    if ok {
        v.to_string()
    } else {
        "invalid".into()
    }
}

impl DiagnosticBundle {
    pub fn build(input: DiagnosticInput<'_>) -> Self {
        DiagnosticBundle {
            bundle_version: BUNDLE_VERSION,
            app_version: clean_version(input.app_version),
            prompt_version: input.prompt_version,
            config_schema_version: input.config_schema_version,
            device: input.device,
            error_counts: input.error_counts,
            config: redact_config(input.config),
            log_stats: log_stats(input.log_lines),
        }
    }

    /// 序列化为带缩进 JSON（序列化不会失败，失败时退回空对象）。
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".into())
    }

    /// 导出前预览清单：顶层字段名（界面据此向用户逐项展示“将包含什么”）。
    pub fn manifest() -> &'static [&'static str] {
        &[
            "bundle_version",
            "app_version",
            "prompt_version",
            "config_schema_version",
            "device",
            "error_counts",
            "config",
            "log_stats",
        ]
    }
}

#[cfg(test)]
mod tests;
