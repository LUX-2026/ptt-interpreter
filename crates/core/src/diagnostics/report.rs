//! 诊断摘要（`诊断摘要.md`）的纯逻辑：日志摘要（延迟分位/错误时间线/管线事件时序/翻译探测）、结论条目、Markdown 渲染。
//!
//! 设计与隐私（spec/engineering.md §12、SECURITY.md）：
//! - 输入只有三类：**枚举/数字/受控标签**（调用方构造的 [`Section`] 行、[`Finding`]）、**已过字段白名单的日志行**、**配置对象**；
//! - 日志只取 `stage/ms/code/event/utt/level/target/timestamp` 等**白名单字段**，标签用 [`tag`] 校验（`[A-Za-z0-9_.:-]{1,48}`），
//!   `message` 只在 WARN/ERROR 行里出现，且先过 [`scrub_line`]（`redact_line` + 用户目录路径抹除）再截断；
//! - 渲染出口 [`render_markdown`] 对每个自由文本值再过一遍 [`scrub_line`]（失败即关闭，宁多勿漏）；
//! - 配置里被整棵丢弃的内容（热词/短语/会议背景等）只给**条数**（[`count_dropped`]）。
//!
//! 纯计算、无 IO、无平台 API。

use super::{redact_line, safe_str, DROPPED_CONFIG_KEYS, OMITTED};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::LazyLock;

/// 结论级别。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Ok,
    Warn,
    Bad,
    /// 探测不到：如实说“不知道”，不冒充通过。
    Unknown,
}

impl Level {
    /// 渲染用的文字标记（文件里不用颜色/图标字符，AI 与人都能读）。
    pub fn tag(self) -> &'static str {
        match self {
            Level::Ok => "[正常]",
            Level::Warn => "[注意]",
            Level::Bad => "[问题]",
            Level::Unknown => "[未知]",
        }
    }
    fn rank(self) -> u8 {
        match self {
            Level::Bad => 0,
            Level::Warn => 1,
            Level::Unknown => 2,
            Level::Ok => 3,
        }
    }
}

/// 一条体检结论。`title/detail/next` 由调用方用固定白话文案拼出，不含用户内容。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub id: String,
    pub level: Level,
    pub title: String,
    pub detail: String,
    /// 建议的下一步（白话）；正常项为空。
    pub next: Option<String>,
}

impl Finding {
    pub fn new(id: &str, level: Level, title: &str, detail: &str, next: Option<&str>) -> Self {
        Finding {
            id: id.into(),
            level,
            title: title.into(),
            detail: detail.into(),
            next: next.map(str::to_string),
        }
    }
}

/// 总评：有问题 = Bad；有注意/未知 = Warn；否则 Ok。
pub fn overall(findings: &[Finding]) -> Level {
    if findings.iter().any(|f| f.level == Level::Bad) {
        Level::Bad
    } else if findings
        .iter()
        .any(|f| matches!(f.level, Level::Warn | Level::Unknown))
    {
        Level::Warn
    } else {
        Level::Ok
    }
}

// ───────────── 抹除 ─────────────

/// 把用户目录路径里的用户名抹掉（`/Users/<名>/…`、`/home/<名>/…`、`C:\Users\<名>\…`）。
fn scrub_paths(s: &str) -> String {
    static RE: LazyLock<Option<regex::Regex>> = LazyLock::new(|| {
        regex::Regex::new(r"(?i)(/Users/|/home/|[A-Za-z]:\\Users\\)[^/\\\s\x22']+").ok()
    });
    match RE.as_ref() {
        Some(re) => re.replace_all(s, "${1}<user>").into_owned(),
        None => crate::diagnostics::REDACTED.to_string(),
    }
}

/// 日志行/自由文本的统一抹除：键值与密钥形态（`redact_line`）+ 用户名路径。
pub fn scrub_line(s: &str) -> String {
    scrub_paths(&redact_line(s))
}

/// 受控标签：`[A-Za-z0-9_.:-]{1,48}`，否则丢弃。
fn tag(s: &str) -> Option<String> {
    let ok = !s.is_empty()
        && s.len() <= 48
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'));
    ok.then(|| s.to_string())
}

/// 自由文本（仅 WARN/ERROR 的 `message`）：抹除后截断到 80 字符。
fn short_msg(s: &str) -> String {
    let t: String = scrub_line(s).chars().take(80).collect();
    t.replace(['\n', '\r', '|'], " ")
}

// ───────────── 日志摘要 ─────────────

/// 一条解析后的日志事件（只含白名单字段）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEvent {
    pub ts: String,
    pub level: String,
    pub target: String,
    pub message: String,
    pub stage: Option<String>,
    pub ms: Option<u64>,
    pub code: Option<String>,
    pub event: Option<String>,
    pub source: Option<String>,
    pub utt: Option<u64>,
    pub location: Option<String>,
}

/// 解析 tracing 的 JSON 行；非 JSON/缺字段 → `None`。
pub fn parse_log_line(line: &str) -> Option<LogEvent> {
    let v: Value = serde_json::from_str(line.trim()).ok()?;
    let f = v.get("fields")?;
    let s = |o: &Value, k: &str| o.get(k).and_then(Value::as_str).map(str::to_string);
    let n = |k: &str| f.get(k).and_then(Value::as_u64);
    Some(LogEvent {
        ts: s(&v, "timestamp")
            .unwrap_or_default()
            .chars()
            .take(26)
            .collect(),
        level: s(&v, "level").unwrap_or_default().to_ascii_uppercase(),
        target: s(&v, "target").and_then(|t| tag(&t)).unwrap_or_default(),
        message: s(f, "message").unwrap_or_default(),
        stage: s(f, "stage").and_then(|t| tag(&t)),
        ms: n("ms"),
        code: s(f, "code").and_then(|t| tag(&t)),
        event: s(f, "event").and_then(|t| tag(&t)),
        source: s(f, "source").and_then(|t| tag(&t)),
        utt: n("utt"),
        location: s(f, "location").map(|l| scrub_paths(&l).chars().take(120).collect()),
    })
}

/// 单个阶段的延迟统计（毫秒，最近邻分位）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StageStat {
    pub stage: String,
    pub n: usize,
    pub p50: u64,
    pub p95: u64,
    pub max: u64,
}

/// 错误/告警聚合行。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ErrorRow {
    pub level: String,
    /// 错误码（有则用码），否则为抹除后的短消息。
    pub what: String,
    pub count: usize,
    pub first_ts: String,
    pub last_ts: String,
}

/// 管线事件时序的一行（只有名字/耗时/错误码/序号，无文本）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TimelineRow {
    pub ts: String,
    pub level: String,
    pub name: String,
    pub utt: Option<u64>,
    pub ms: Option<u64>,
    pub code: Option<String>,
}

/// 最近一次翻译连接测试（日志里的 `translate_test` 事件）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProbeRow {
    pub ok: bool,
    pub ms: Option<u64>,
    pub code: Option<String>,
    pub ts: String,
}

/// 日志摘要。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct LogDigest {
    pub lines: usize,
    pub parsed: usize,
    pub first_ts: String,
    pub last_ts: String,
    pub error_total: usize,
    pub warn_total: usize,
    pub stats: Vec<StageStat>,
    pub errors: Vec<ErrorRow>,
    pub timeline: Vec<TimelineRow>,
    pub translate_probe: Option<ProbeRow>,
    pub panics: Vec<String>,
}

/// 最近邻分位（`sorted` 升序非空）。
fn pct(sorted: &[u64], p: usize) -> u64 {
    let idx = (sorted.len() * p).div_ceil(100).saturating_sub(1);
    sorted.get(idx).or(sorted.last()).copied().unwrap_or(0)
}

const TIMELINE_MAX: usize = 60;
const ERROR_ROWS_MAX: usize = 20;

/// 从日志行（**最旧在前**）生成摘要。
pub fn digest_logs<S: AsRef<str>>(lines: &[S]) -> LogDigest {
    let mut d = LogDigest {
        lines: lines.len(),
        ..LogDigest::default()
    };
    let mut by_stage: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    let mut errs: BTreeMap<(String, String), ErrorRow> = BTreeMap::new();
    let mut timeline: Vec<TimelineRow> = Vec::new();
    for l in lines {
        let Some(e) = parse_log_line(l.as_ref()) else {
            continue;
        };
        d.parsed += 1;
        if d.first_ts.is_empty() {
            d.first_ts.clone_from(&e.ts);
        }
        d.last_ts.clone_from(&e.ts);
        let bad = matches!(e.level.as_str(), "ERROR" | "WARN");
        if e.message == "panic" {
            d.panics.push(format!(
                "{} {}",
                e.ts,
                e.location.clone().unwrap_or_else(|| "unknown".into())
            ));
        }
        if let (Some(stage), Some(ms)) = (&e.stage, e.ms) {
            if stage.starts_with("latency") {
                by_stage.entry(stage.clone()).or_default().push(ms);
            }
        }
        if e.message == "translate_test" {
            d.translate_probe = Some(ProbeRow {
                ok: e.event.as_deref() == Some("ok"),
                ms: e.ms,
                code: e.code.clone(),
                ts: e.ts.clone(),
            });
        }
        if bad {
            if e.level == "ERROR" {
                d.error_total += 1;
            } else {
                d.warn_total += 1;
            }
            let what = e.code.clone().unwrap_or_else(|| short_msg(&e.message));
            let row = errs
                .entry((e.level.clone(), what.clone()))
                .or_insert_with(|| ErrorRow {
                    level: e.level.clone(),
                    what,
                    count: 0,
                    first_ts: e.ts.clone(),
                    last_ts: e.ts.clone(),
                });
            row.count += 1;
            row.last_ts.clone_from(&e.ts);
        }
        if e.stage.is_some() || bad {
            let name = match (&e.stage, bad) {
                (Some(s), _) => s.clone(),
                (None, _) => short_msg(&e.message),
            };
            timeline.push(TimelineRow {
                ts: e.ts.clone(),
                level: e.level.clone(),
                name,
                utt: e.utt,
                ms: e.ms,
                code: e.code.clone(),
            });
        }
    }
    d.stats = by_stage
        .into_iter()
        .map(|(stage, mut v)| {
            v.sort_unstable();
            StageStat {
                stage,
                n: v.len(),
                p50: pct(&v, 50),
                p95: pct(&v, 95),
                max: v.last().copied().unwrap_or(0),
            }
        })
        .collect();
    let mut rows: Vec<ErrorRow> = errs.into_values().collect();
    rows.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| b.last_ts.cmp(&a.last_ts))
    });
    rows.truncate(ERROR_ROWS_MAX);
    d.errors = rows;
    let skip = timeline.len().saturating_sub(TIMELINE_MAX);
    d.timeline = timeline.split_off(skip);
    d
}

/// 阶段白话名；未登记的原样返回标签。
pub fn stage_label(stage: &str) -> String {
    let l = match stage {
        "latency_asr_infer" => "旁听识别耗时",
        "latency_translate" => "旁听翻译耗时",
        "latency_vad_sentence_end" => "旁听一句话时长(VAD)",
        "latency_draft_first" => "旁听草稿首次出现",
        "latency_draft_shown" => "旁听草稿上屏(自句末起)",
        "latency_final_shown" => "旁听定稿上屏(自句末起)",
        "latency_asr_start" => "旁听识别排队等待",
        "latency_asr_lock_wait" => "旁听识别锁等待",
        "latency_diar_tag" => "说话人标注",
        "latency_speak_asr_infer" => "发言识别耗时",
        "latency_speak_translate" => "发言翻译耗时",
        "latency_speak_translate_first_delta" => "发言翻译首字",
        "latency_speak_translate_retry" => "发言翻译重试",
        "latency_speak_synth" => "发言合成耗时",
        "latency_speak_synth_first_chunk" => "发言合成首块",
        "latency_speak_prebuffer" => "发言预缓冲",
        "latency_speak_vmic_first_write" => "发言首次写入虚拟麦",
        "latency_speak_mic_first_block" => "麦克风首个采样块",
        "latency_speak_release" => "发言键按住时长",
        "latency_speak_warm" => "发言链路预热",
        _ => return stage.to_string(),
    };
    format!("{l} ({stage})")
}

/// 基于日志摘要的结论（翻译探测、错误、崩溃、延迟）。
pub fn assess_digest(d: &LogDigest) -> Vec<Finding> {
    let mut out = Vec::new();
    match &d.translate_probe {
        None => out.push(Finding::new(
            "translate_probe",
            Level::Unknown,
            "翻译连接测试",
            "最近的日志里没有“测试连接”记录。",
            Some("到 设置 → AI 服务 点“测试连接”，再回来重新体检。"),
        )),
        Some(p) if p.ok => out.push(Finding::new(
            "translate_probe",
            Level::Ok,
            "翻译连接测试",
            &format!("最近一次测试成功{}。", ms_text(p.ms)),
            None,
        )),
        Some(p) => out.push(Finding::new(
            "translate_probe",
            Level::Bad,
            "翻译连接测试",
            &format!(
                "最近一次测试失败（错误码 {}）{}。",
                p.code.as_deref().unwrap_or("未知"),
                ms_text(p.ms)
            ),
            Some("到 设置 → AI 服务 检查 Key 与网络后重新“测试连接”。"),
        )),
    }
    if !d.panics.is_empty() {
        out.push(Finding::new(
            "panic",
            Level::Bad,
            "程序崩溃记录",
            &format!(
                "日志里有 {} 次崩溃记录（见下方“崩溃记录”）。",
                d.panics.len()
            ),
            Some("请把这个诊断包发给开发者。"),
        ));
    }
    if d.error_total > 0 {
        let top = d.errors.iter().find(|e| e.level == "ERROR");
        out.push(Finding::new(
            "log_errors",
            Level::Warn,
            "日志中的错误",
            &format!(
                "最近日志有 {} 条错误、{} 条告警；最多的错误：{}。",
                d.error_total,
                d.warn_total,
                top.map_or("（无）".into(), |e| format!(
                    "{}（{} 次）",
                    e.what, e.count
                ))
            ),
            Some("见下方“错误与告警”时间线。"),
        ));
    }
    // 延迟阈值（p95，毫秒）：超过则提示“偏慢”。
    for (stage, limit) in [
        ("latency_asr_infer", 3000u64),
        ("latency_translate", 4000),
        ("latency_speak_translate", 4000),
        ("latency_speak_synth", 3000),
    ] {
        if let Some(s) = d.stats.iter().find(|s| s.stage == stage) {
            if s.n >= 3 && s.p95 > limit {
                out.push(Finding::new(
                    &format!("slow:{stage}"),
                    Level::Warn,
                    &format!("{}偏慢", stage_label(stage)),
                    &format!(
                        "p50={}ms，p95={}ms（{} 次采样，阈值 {}ms）。",
                        s.p50, s.p95, s.n, limit
                    ),
                    Some("看下方延迟表定位是识别、翻译还是合成慢；翻译慢先换更快的模型/检查网络。"),
                ));
            }
        }
    }
    out
}

fn ms_text(ms: Option<u64>) -> String {
    ms.map_or(String::new(), |m| format!("，耗时 {m}ms"))
}

// ───────────── 配置里被省略的内容 ─────────────

/// 配置中被 `redact_config` 整棵丢弃的内容的**条数**（热词/短语/术语/会议背景…）。键路径过 [`safe_str`] 与抹除。
pub fn count_dropped(v: &Value) -> Vec<(String, usize)> {
    fn walk(v: &Value, path: &str, out: &mut Vec<(String, usize)>) {
        let Value::Object(m) = v else { return };
        for (k, val) in m {
            let seg = if safe_str(k) {
                redact_line(k)
            } else {
                OMITTED.to_string()
            };
            let p = if path.is_empty() {
                seg
            } else {
                format!("{path}.{seg}")
            };
            if DROPPED_CONFIG_KEYS.contains(&k.to_ascii_lowercase().as_str()) {
                let n = match val {
                    Value::Array(a) => a.len(),
                    Value::Object(o) => o.len(),
                    Value::String(s) => usize::from(!s.trim().is_empty()),
                    Value::Null => 0,
                    _ => 1,
                };
                out.push((p, n));
            } else {
                walk(val, &p, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(v, "", &mut out);
    out.sort();
    out
}

// ───────────── 渲染 ─────────────

/// 一节“键: 值”事实。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Section {
    pub title: String,
    pub rows: Vec<(String, String)>,
}

impl Section {
    pub fn new(title: &str) -> Self {
        Section {
            title: title.into(),
            rows: Vec::new(),
        }
    }
    pub fn row(&mut self, k: &str, v: impl Into<String>) -> &mut Self {
        self.rows.push((k.into(), v.into()));
        self
    }
}

/// 摘要内容。
pub struct Report<'a> {
    pub generated_at: &'a str,
    pub app_version: &'a str,
    pub findings: &'a [Finding],
    pub sections: &'a [Section],
    pub digest: &'a LogDigest,
    pub dropped: &'a [(String, usize)],
}

fn cell(s: &str) -> String {
    scrub_line(s).replace(['\n', '\r', '|'], " ")
}

/// 渲染 `诊断摘要.md`：顶部总评与“疑似问题”，其后全部检查项、事实、延迟、错误时间线、事件时序、崩溃、省略说明。
pub fn render_markdown(r: &Report<'_>) -> String {
    let mut s = String::new();
    let all = overall(r.findings);
    let _ = writeln!(s, "# 同传箱 诊断摘要\n");
    let _ = writeln!(
        s,
        "- 生成时间：{}\n- 软件版本：{}\n- 总评：{} {}\n",
        cell(r.generated_at),
        cell(r.app_version),
        all.tag(),
        match all {
            Level::Ok => "各项检查正常",
            Level::Warn => "有需要注意或无法确认的项目",
            Level::Bad => "发现问题，见下方“疑似问题”",
            Level::Unknown => "无法确认",
        }
    );
    let mut sorted: Vec<&Finding> = r.findings.iter().collect();
    sorted.sort_by_key(|f| f.level.rank());
    let _ = writeln!(s, "## 结论 / 疑似问题\n");
    let issues: Vec<&&Finding> = sorted.iter().filter(|f| f.level != Level::Ok).collect();
    if issues.is_empty() {
        let _ = writeln!(s, "没有发现问题。\n");
    }
    for f in issues {
        let _ = writeln!(
            s,
            "- {} **{}**：{}",
            f.level.tag(),
            cell(&f.title),
            cell(&f.detail)
        );
        if let Some(n) = &f.next {
            let _ = writeln!(s, "  - 建议：{}", cell(n));
        }
    }
    let _ = writeln!(s, "\n## 全部检查项\n");
    for f in &sorted {
        let _ = writeln!(
            s,
            "- {} {}：{}",
            f.level.tag(),
            cell(&f.title),
            cell(&f.detail)
        );
    }
    for sec in r.sections {
        let _ = writeln!(s, "\n## {}\n", cell(&sec.title));
        for (k, v) in &sec.rows {
            let _ = writeln!(s, "- {}：{}", cell(k), cell(v));
        }
    }
    let _ = writeln!(s, "\n## 各阶段延迟（毫秒，来自最近日志）\n");
    if r.digest.stats.is_empty() {
        let _ = writeln!(s, "最近日志里没有延迟记录（还没有开过会/说过话）。");
    } else {
        let _ = writeln!(
            s,
            "| 阶段 | 次数 | p50 | p95 | 最大 |\n|---|---|---|---|---|"
        );
        for st in &r.digest.stats {
            let _ = writeln!(
                s,
                "| {} | {} | {} | {} | {} |",
                cell(&stage_label(&st.stage)),
                st.n,
                st.p50,
                st.p95,
                st.max
            );
        }
    }
    let window = if r.digest.first_ts.is_empty() {
        "没有日志".to_string()
    } else {
        format!("{} ~ {}", cell(&r.digest.first_ts), cell(&r.digest.last_ts))
    };
    let _ = writeln!(
        s,
        "\n## 错误与告警（日志窗口 {window}，共 {} 条错误 / {} 条告警）\n",
        r.digest.error_total, r.digest.warn_total
    );
    if r.digest.errors.is_empty() {
        let _ = writeln!(s, "没有错误或告警。");
    }
    for e in &r.digest.errors {
        let _ = writeln!(
            s,
            "- {} {} ×{}（首次 {}，最近 {}）",
            e.level,
            cell(&e.what),
            e.count,
            cell(&e.first_ts),
            cell(&e.last_ts)
        );
    }
    let _ = writeln!(s, "\n## 崩溃记录\n");
    if r.digest.panics.is_empty() {
        let _ = writeln!(s, "没有。");
    }
    for p in &r.digest.panics {
        let _ = writeln!(s, "- {}", cell(p));
    }
    let _ = writeln!(
        s,
        "\n## 最近管线事件时序（仅事件名/耗时/错误码，不含任何文字内容；最多 {TIMELINE_MAX} 条）\n"
    );
    if r.digest.timeline.is_empty() {
        let _ = writeln!(s, "没有记录。");
    }
    for t in &r.digest.timeline {
        let _ = writeln!(
            s,
            "- {} {} {}{}{}{}",
            cell(&t.ts),
            t.level,
            cell(&t.name),
            t.utt.map_or(String::new(), |u| format!(" utt={u}")),
            t.ms.map_or(String::new(), |m| format!(" {m}ms")),
            t.code
                .as_deref()
                .map_or(String::new(), |c| format!(" code={}", cell(c))),
        );
    }
    let _ = writeln!(s, "\n## 已省略的内容（只给条数）\n");
    if r.dropped.is_empty() {
        let _ = writeln!(s, "无。");
    }
    for (k, n) in r.dropped {
        let _ = writeln!(s, "- {}：{} 条（内容未导出）", cell(k), n);
    }
    let _ = writeln!(
        s,
        "\n---\n隐私：本文件不含识别/翻译文字、音频、密钥、设备名与会议内容；日志只含白名单字段且已脱敏。"
    );
    s
}

#[cfg(test)]
mod tests;
