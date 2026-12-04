//! “哪些数据出本机”透明面板的数据模型与勾选式数据清除的纯逻辑（T-0038；功能设计 §17「数据去向面板」、UI设计 §8.6/§8.7）。
//!
//! 不做 IO：数据去向只读 [`Config`]（`llm.backends/tasks` 与 `link.{listen,speak,cloud}`）；清除通过 [`Eraser`] 端口由 app 层实现。
//! 规则：本地方案下会议音频不出本机；当且仅当任一实时方向选为 `cloud` 且对应供应商首次告知 `consent == true` 时，`audio_leaves_device` 为 `true`。

use crate::Config;
use serde::Serialize;
use serde_json::Value;
use url::{Host, Url};

/// 三类 LLM 任务（配置键 `llm.tasks.<name>`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LlmTask {
    Translate,
    Minutes,
    Background,
}

impl LlmTask {
    pub const ALL: [LlmTask; 3] = [LlmTask::Translate, LlmTask::Minutes, LlmTask::Background];
    pub const fn key(self) -> &'static str {
        match self {
            LlmTask::Translate => "translate",
            LlmTask::Minutes => "minutes",
            LlmTask::Background => "background",
        }
    }
    /// 该任务发出的内容类型（面板“内容类型”列；界面文案由前端按此键取）。
    pub const fn content_kind(self) -> ContentKind {
        match self {
            LlmTask::Translate => ContentKind::TranslateText,
            LlmTask::Minutes => ContentKind::MinutesText,
            LlmTask::Background => ContentKind::BackgroundText,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentKind {
    /// 待翻译的识别文字（含前几句、会议背景、热词）。
    TranslateText,
    /// 纪要整理所需的转写文字。
    MinutesText,
    /// 会议背景摘要所需的转写文字。
    BackgroundText,
}

/// 后端落点：云（文字发往外部服务）/ 本机（这台电脑上运行的 AI）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Locality {
    Cloud,
    Local,
}

/// 一个目的地。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Destination {
    /// `llm.backends` 的键名。
    pub backend: String,
    /// 后端种类原值（deepseek/openai_compat/ollama…），前端据此取白话名。
    pub kind: String,
    /// 目的主机（去掉协议、端口、路径、账号）；base_url 为空时为 `None`（用服务商预置地址）。
    pub host: Option<String>,
    pub locality: Locality,
    /// 声称本地却指向非回环地址：文字将发往另一台机器（功能设计 §17：必须警告）。
    pub remote_local_warning: bool,
}

/// 某任务的数据去向。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TaskFlow {
    pub task: LlmTask,
    pub content: ContentKind,
    /// 主、备（仅 `primary_fallback`）；`cloud`/`local` 模式只有一个；后端表缺项则为空。
    pub destinations: Vec<Destination>,
    /// 该任务是否有文字离开本机（任一目的地为云或远程；`unresolved` 时保守为 true）。
    pub text_leaves_device: bool,
    /// 配置缺项（无 primary / 后端表无此项）导致无法确认去向；此时按会发往云端保守处理。
    pub unresolved: bool,
}

/// 实时同传单腿（旁听/发言）的数据去向。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RealtimeLeg {
    /// `"local"` 或 `"cloud"`
    pub scheme: String,
    /// 当且仅当 `scheme == "cloud"` 且对应供应商首次告知 `consent == true` 时为 `true`。
    pub active: bool,
    /// `scheme == "cloud"` 时的供应商（`"gemini"` / `"doubao"`）；本地为 `None`。
    pub provider: Option<String>,
    /// `scheme == "cloud"` 时的实时服务端域名；本地为 `None`。
    pub host: Option<String>,
    /// 对应供应商的首次告知状态（`link.cloud.consent.<provider>`）。
    pub consent: bool,
}

/// 实时同传双方向汇总。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RealtimeFlow {
    pub listen: RealtimeLeg,
    pub speak: RealtimeLeg,
    pub audio_leaves_device: bool,
}

/// 总览结论（面板顶部一句话的分支）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FlowSummary {
    /// 全部任务都在本机：没有任何内容离开这台电脑。
    AllOnDevice,
    /// 有文字发往云；音频仍不出本机。
    TextToCloud,
    /// 启用了已确认告知的云端实时同传：会议声音与译文相关数据会发往云端。
    AudioAndTextToCloud,
    /// 配置缺项，无法确认去向：按会发往云端处理（绝不谎称“没有内容离开电脑”）。
    Unknown,
}

/// 数据去向报告。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DataFlowReport {
    /// 当且仅当任一实时方向选为云端且对应供应商已确认告知时为 `true`（与 `realtime.audio_leaves_device` 一致）。
    pub audio_leaves_device: bool,
    pub realtime: RealtimeFlow,
    pub summary: FlowSummary,
    pub tasks: Vec<TaskFlow>,
    /// 去重后的云目的地主机（含激活的云端实时主机与 LLM 云主机）。
    pub cloud_hosts: Vec<String>,
    /// 有任意“本地却远程”的目的地。
    pub has_remote_local_warning: bool,
}

/// 从 base_url 取主机，按 WHATWG 规则（`url::Url`）解析：去协议/账号/端口/路径/查询，主机小写、
/// 去尾点；IPv6 去方括号；`127.1`、`2130706433` 等短写会被规范化成点分四段。
/// 无 `://` 时补 `http://` 再解析。解析失败或无主机返回 `None`（调用方须按“非回环”保守处理）。
pub fn host_of(base_url: &str) -> Option<String> {
    let s = base_url.trim();
    if s.is_empty() {
        return None;
    }
    let parsed = if s.contains("://") {
        Url::parse(s)
    } else {
        Url::parse(&format!("http://{s}"))
    }
    .ok()?;
    let host = match parsed.host()? {
        Host::Domain(d) => d.trim_end_matches('.').to_ascii_lowercase(),
        Host::Ipv4(ip) => ip.to_string(),
        Host::Ipv6(ip) => ip.to_string(),
    };
    if host.is_empty() {
        None
    } else {
        Some(host)
    }
}

/// 回环主机：`localhost`（容忍尾点）、127.0.0.0/8、`::1`。`0.0.0.0` 与其它一律不算回环。
/// （spec/config.schema.json 只列 127.0.0.1/localhost/::1；127/8 同属回环，此处放宽。）
pub fn is_loopback_host(host: &str) -> bool {
    let h = host.trim_end_matches('.');
    if h.eq_ignore_ascii_case("localhost") {
        return true;
    }
    h.parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

/// 文字不出本机的后端：本地 LLM（回环）与 macOS 系统翻译（完全离线，spec/translation-system-mt.md）。
fn is_local_kind(kind: &str) -> bool {
    matches!(kind, "ollama" | "lmstudio" | "system_mt")
}

/// 按点分路径取值（对 `Config::get` 的同语义小封装，便于对“未经校验的配置值”做防御性测试）。
fn path_get<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.').try_fold(root, |v, k| v.get(k))
}

fn destination(root: &Value, name: &str) -> Option<Destination> {
    let b = path_get(root, &format!("llm.backends.{name}"))?;
    let kind = b
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let host = b.get("base_url").and_then(Value::as_str).and_then(host_of);
    let locality = if is_local_kind(&kind) {
        Locality::Local
    } else {
        Locality::Cloud
    };
    // 失败即保守：本地型后端配了非空 base_url 却解析不出主机，也按“指向远程”告警。
    let has_url = b
        .get("base_url")
        .and_then(Value::as_str)
        .is_some_and(|u| !u.trim().is_empty());
    let remote_local_warning = locality == Locality::Local
        && match host.as_deref() {
            Some(h) => !is_loopback_host(h),
            None => has_url,
        };
    Some(Destination {
        backend: name.to_string(),
        kind,
        host,
        locality,
        remote_local_warning,
    })
}

/// 该目的地是否让文字离开这台电脑。
fn leaves(d: &Destination) -> bool {
    d.locality == Locality::Cloud || d.remote_local_warning
}

/// 根据配置生成数据去向报告。配置缺项（无 primary、或后端表无该项）时标记 `unresolved`，
/// 按会发往云端保守处理（`text_leaves_device = true`、总览 `Unknown`），不 panic。
pub fn data_flow(cfg: &Config) -> DataFlowReport {
    data_flow_value(cfg.as_value())
}

fn realtime_cloud_target(root: &Value) -> (&'static str, String, bool) {
    let get_str = |p: &str| path_get(root, p).and_then(Value::as_str);
    let provider = match get_str("link.cloud.provider") {
        Some("doubao") => "doubao",
        _ => "gemini",
    };
    let host = match provider {
        "doubao" => "openspeech.bytedance.com".to_string(),
        _ => {
            let loc = get_str("link.cloud.gemini.location")
                .unwrap_or("global")
                .trim();
            if loc.is_empty() || loc == "global" {
                "aiplatform.googleapis.com".to_string()
            } else {
                format!("{loc}-aiplatform.googleapis.com")
            }
        }
    };
    let consent = path_get(root, &format!("link.cloud.consent.{provider}"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    (provider, host, consent)
}

fn realtime_leg(
    root: &Value,
    dir_key: &str,
    provider: &str,
    host: &str,
    consent: bool,
) -> RealtimeLeg {
    let scheme = path_get(root, dir_key)
        .and_then(Value::as_str)
        .unwrap_or("local");
    if scheme == "cloud" {
        RealtimeLeg {
            scheme: "cloud".to_string(),
            active: consent,
            provider: Some(provider.to_string()),
            host: Some(host.to_string()),
            consent,
        }
    } else {
        RealtimeLeg {
            scheme: "local".to_string(),
            active: false,
            provider: None,
            host: None,
            consent: false,
        }
    }
}

/// [`data_flow`] 的实现：直接读配置值。已校验配置各键必存在，本函数对缺项仍保守处理（见上）。
fn data_flow_value(root: &Value) -> DataFlowReport {
    let get_str = |p: &str| path_get(root, p).and_then(Value::as_str);
    let (provider, rt_host, consent) = realtime_cloud_target(root);
    let rt_listen = realtime_leg(root, "link.listen.scheme", provider, &rt_host, consent);
    let rt_speak = realtime_leg(root, "link.speak.scheme", provider, &rt_host, consent);
    let audio_leaves_device = rt_listen.active || rt_speak.active;
    let realtime = RealtimeFlow {
        listen: rt_listen,
        speak: rt_speak,
        audio_leaves_device,
    };

    let mut tasks = Vec::new();
    for t in LlmTask::ALL {
        let base = format!("llm.tasks.{}", t.key());
        let mode = get_str(&format!("{base}.mode")).unwrap_or("cloud");
        let primary = get_str(&format!("{base}.primary"));
        let fallback = get_str(&format!("{base}.fallback"));
        let mut names: Vec<&str> = Vec::new();
        if let Some(p) = primary {
            names.push(p);
        }
        if mode == "primary_fallback" {
            if let Some(f) = fallback {
                if !names.contains(&f) {
                    names.push(f);
                }
            }
        }
        let wanted = names.len();
        let destinations: Vec<Destination> = names
            .into_iter()
            .filter_map(|n| destination(root, n))
            .collect();
        let unresolved = primary.is_none() || destinations.len() < wanted;
        let text_leaves_device = unresolved || destinations.iter().any(leaves);
        tasks.push(TaskFlow {
            task: t,
            content: t.content_kind(),
            destinations,
            text_leaves_device,
            unresolved,
        });
    }
    let mut cloud_hosts: Vec<String> = Vec::new();
    for leg in [&realtime.listen, &realtime.speak] {
        if leg.active {
            if let Some(h) = &leg.host {
                if !cloud_hosts.contains(h) {
                    cloud_hosts.push(h.clone());
                }
            }
        }
    }
    for d in tasks
        .iter()
        .flat_map(|t| t.destinations.iter())
        .filter(|d| leaves(d))
    {
        let label = d.host.clone().unwrap_or_else(|| d.kind.clone());
        if !cloud_hosts.contains(&label) {
            cloud_hosts.push(label);
        }
    }
    let any = tasks.iter().any(|t| t.text_leaves_device);
    let has_remote_local_warning = tasks
        .iter()
        .flat_map(|t| t.destinations.iter())
        .any(|d| d.remote_local_warning);
    DataFlowReport {
        audio_leaves_device,
        realtime,
        summary: if tasks.iter().any(|t| t.unresolved) {
            FlowSummary::Unknown
        } else if audio_leaves_device {
            FlowSummary::AudioAndTextToCloud
        } else if any {
            FlowSummary::TextToCloud
        } else {
            FlowSummary::AllOnDevice
        },
        tasks,
        cloud_hosts,
        has_remote_local_warning,
    }
}

/// 把“当前外联域名”（`get_network_peers`）与数据去向里的预期主机比对，返回表外域名（面板标红）。
/// `mirror_hosts` 为模型镜像下载域名（来自清单，由调用方传入）。比较不区分大小写。
pub fn unlisted_hosts(
    report: &DataFlowReport,
    mirror_hosts: &[String],
    peers: &[String],
) -> Vec<String> {
    let mut known: Vec<String> = Vec::new();
    for leg in [&report.realtime.listen, &report.realtime.speak] {
        if leg.active {
            if let Some(h) = &leg.host {
                known.push(h.to_ascii_lowercase());
            }
        }
    }
    for t in &report.tasks {
        for d in &t.destinations {
            if let Some(h) = &d.host {
                known.push(h.to_ascii_lowercase());
            }
        }
    }
    known.extend(mirror_hosts.iter().map(|h| h.to_ascii_lowercase()));
    let mut out: Vec<String> = Vec::new();
    for p in peers {
        let lp = p.to_ascii_lowercase();
        if !known.contains(&lp) && !is_loopback_host(&lp) && !out.contains(&lp) {
            out.push(lp);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 勾选式数据清除
// ---------------------------------------------------------------------------

/// 可清除项（功能设计 §7“隐私与数据”：历史与纪要 / 设置 / 音频缓存 / 用量统计）。
/// 声明顺序 = 执行顺序（先小后大、设置最后）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EraseItem {
    AudioCache,
    UsageStats,
    HistoryAndMinutes,
    Settings,
}

impl EraseItem {
    pub const ALL: [EraseItem; 4] = [
        EraseItem::AudioCache,
        EraseItem::UsageStats,
        EraseItem::HistoryAndMinutes,
        EraseItem::Settings,
    ];
    /// 清除后无法找回、需输入确认词的项（音频缓存与用量统计可再生，不需要）。
    pub const fn irreversible(self) -> bool {
        matches!(self, EraseItem::HistoryAndMinutes | EraseItem::Settings)
    }
}

/// 确认词（UI设计 §8.6：输入“清除”二字才可点确认）。
pub const CONFIRM_WORD: &str = "清除";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EraseError {
    NothingSelected,
    /// 含不可恢复项但确认词不对。
    ConfirmWordMismatch,
    /// 有会话正在进行时不得清除“历史与纪要”（对齐 `session::retention::plan_clear` 的 `blocked_by_running`）。
    SessionRunning,
}

/// 单项失败：残留描述由 eraser 给出（相对位置/类别，不含用户文本）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EraseFailure {
    pub item: EraseItem,
    pub residual: Vec<String>,
}

/// 清除端口，由 app 层实现（删库表/文件/配置）。
pub trait Eraser {
    fn erase(&mut self, item: EraseItem) -> Result<(), Vec<String>>;
}

/// 清除结果：成功项与失败项（失败项列出残留，界面据此提示“这些没清掉”）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EraseReport {
    pub cleared: Vec<EraseItem>,
    pub failed: Vec<EraseFailure>,
}

impl EraseReport {
    pub fn all_cleared(&self) -> bool {
        self.failed.is_empty()
    }
    /// 全部残留描述（扁平）。
    pub fn residuals(&self) -> Vec<&str> {
        self.failed
            .iter()
            .flat_map(|f| f.residual.iter().map(String::as_str))
            .collect()
    }
}

/// 所选项中是否需要确认词。
pub fn needs_confirm_word(selected: &[EraseItem]) -> bool {
    selected.iter().any(|i| i.irreversible())
}

/// 执行清除：去重、按 [`EraseItem`] 顺序；某项失败不影响后续项；全部尝试后汇总。
/// 含不可恢复项时必须传入正确确认词，否则不执行任何清除。
/// `running`：当前是否有进行中的会话（由 app 层给出）；选中 [`EraseItem::HistoryAndMinutes`] 且 `running`
/// 时返回 [`EraseError::SessionRunning`]，不执行任何清除。
pub fn run_erase(
    selected: &[EraseItem],
    confirm_text: &str,
    running: bool,
    eraser: &mut dyn Eraser,
) -> Result<EraseReport, EraseError> {
    if selected.is_empty() {
        return Err(EraseError::NothingSelected);
    }
    if running && selected.contains(&EraseItem::HistoryAndMinutes) {
        return Err(EraseError::SessionRunning);
    }
    if needs_confirm_word(selected) && confirm_text.trim() != CONFIRM_WORD {
        return Err(EraseError::ConfirmWordMismatch);
    }
    let mut items: Vec<EraseItem> = selected.to_vec();
    items.sort();
    items.dedup();
    let mut rep = EraseReport::default();
    for item in items {
        match eraser.erase(item) {
            Ok(()) => rep.cleared.push(item),
            Err(residual) => rep.failed.push(EraseFailure { item, residual }),
        }
    }
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cfg_with(patch: impl FnOnce(&mut Value)) -> Config {
        let mut v = Config::default().as_value().clone();
        patch(&mut v);
        Config::from_value(v).unwrap()
    }

    #[test]
    fn privacy_host_parsing() {
        assert_eq!(
            host_of("https://api.deepseek.com/v1/").as_deref(),
            Some("api.deepseek.com")
        );
        assert_eq!(
            host_of("http://U:p@Example.com:8080/x?k=1").as_deref(),
            Some("example.com")
        );
        assert_eq!(host_of("http://[::1]:11434/v1").as_deref(), Some("::1"));
        assert_eq!(host_of(""), None);
    }

    /// 本地型后端 `base_url` 是否触发“本地却远程”告警（经 data_flow 全链路）。
    fn remote_warn(base_url: &str) -> bool {
        // 直接改原始值、不经 schema 校验：本测试要覆盖“未经校验的配置值”。
        let mut root = Config::default().as_value().clone();
        root["llm"]["backends"]["ollama_x"] =
            json!({"kind": "ollama", "base_url": base_url, "model": "m"});
        destination(&root, "ollama_x").unwrap().remote_local_warning
    }

    #[test]
    fn privacy_host_of_whatwg_edge_cases() {
        let h = |s: &str| host_of(s);
        // 反斜杠/制表符/userinfo 绕过：以 WHATWG 为准，主机是 evil.com
        assert_eq!(
            h("http://evil.com\\@localhost").as_deref(),
            Some("evil.com")
        );
        assert_eq!(
            h("http://evil.com\\@localhost:11434/v1").as_deref(),
            Some("evil.com")
        );
        assert_eq!(h("http://user@evil.com").as_deref(), Some("evil.com"));
        assert_eq!(h("http://localhost@evil.com").as_deref(), Some("evil.com"));
        assert_eq!(
            h("http://local\thost.evil.com").as_deref(),
            Some("localhost.evil.com")
        );
        assert_eq!(
            h("http://localhost\t.evil.com").as_deref(),
            Some("localhost.evil.com")
        );
        // 无协议补 http://
        assert_eq!(h("localhost:11434/v1").as_deref(), Some("localhost"));
        assert_eq!(h("EXAMPLE.com").as_deref(), Some("example.com"));
        // 尾点、短写
        assert_eq!(h("http://localhost./v1").as_deref(), Some("localhost"));
        assert_eq!(h("http://127.1:11434").as_deref(), Some("127.0.0.1"));
        assert_eq!(h("http://2130706433/").as_deref(), Some("127.0.0.1"));
        // IPv6
        assert_eq!(h("http://[::1]/").as_deref(), Some("::1"));
        assert_eq!(h("[::1]:11434").as_deref(), Some("::1"));
        // 解析失败 -> None
        assert_eq!(h("http://"), None);
        assert_eq!(h("http://[::1"), None);
        assert_eq!(h("   "), None);
    }

    #[test]
    fn privacy_loopback_classification() {
        for ok in ["127.0.0.1", "127.1.2.3", "localhost", "localhost.", "::1"] {
            assert!(is_loopback_host(ok), "{ok}");
        }
        for bad in [
            "0.0.0.0",
            "evil.com",
            "localhost.evil.com",
            "128.0.0.1",
            "10.0.0.1",
            "::",
            "",
        ] {
            assert!(!is_loopback_host(bad), "{bad}");
        }
    }

    #[test]
    fn privacy_remote_local_warning_not_bypassed() {
        // 必须告警（远程或无法确认）
        for bad in [
            "http://evil.com\\@localhost",
            "http://evil.com\\@127.0.0.1:11434/v1",
            "http://localhost@evil.com",
            "http://localhost.evil.com:11434",
            "http://0.0.0.0:11434",
            "http://192.168.1.5:11434",
            "http://[::2]/",
            "http://",
            "http://[::1",
        ] {
            assert!(remote_warn(bad), "应告警: {bad}");
        }
        // 不告警（回环）
        for ok in [
            "http://localhost:11434/v1",
            "http://LOCALHOST./v1",
            "localhost:1234",
            "http://127.0.0.1:11434",
            "http://127.1:11434",
            "http://127.9.9.9",
            "http://[::1]:11434/v1",
            "http://u:p@localhost:11434",
        ] {
            assert!(!remote_warn(ok), "不应告警: {ok}");
        }
    }

    #[test]
    fn privacy_default_is_cloud_text_only_audio_stays() {
        let r = data_flow(&Config::default());
        assert!(!r.audio_leaves_device);
        assert_eq!(r.summary, FlowSummary::TextToCloud);
        assert_eq!(r.cloud_hosts, vec!["api.deepseek.com".to_string()]);
        let tr = r
            .tasks
            .iter()
            .find(|t| t.task == LlmTask::Translate)
            .unwrap();
        assert!(tr.text_leaves_device);
        assert_eq!(tr.destinations[0].locality, Locality::Cloud);
    }

    #[test]
    fn privacy_all_local_means_nothing_leaves() {
        let cfg = cfg_with(|v| {
            v["llm"]["backends"]["ollama"] = json!({"kind":"ollama","base_url":"http://127.0.0.1:11434/v1/","model":"qwen","api_key":""});
            for t in ["translate", "minutes", "background"] {
                v["llm"]["tasks"][t]["mode"] = json!("local");
                v["llm"]["tasks"][t]["primary"] = json!("ollama");
                v["llm"]["tasks"][t]["fallback"] = json!(null);
            }
        });
        let r = data_flow(&cfg);
        assert_eq!(r.summary, FlowSummary::AllOnDevice);
        assert!(r.cloud_hosts.is_empty());
        assert!(!r.audio_leaves_device);
        assert!(r.tasks.iter().all(|t| !t.text_leaves_device));
    }

    #[test]
    fn privacy_split_routing_marks_only_cloud_tasks() {
        let cfg = cfg_with(|v| {
            v["llm"]["backends"]["ollama"] = json!({"kind":"ollama","base_url":"http://localhost:11434/v1/","model":"q","api_key":""});
            for t in ["minutes", "background"] {
                v["llm"]["tasks"][t]["mode"] = json!("local");
                v["llm"]["tasks"][t]["primary"] = json!("ollama");
            }
        });
        let r = data_flow(&cfg);
        assert_eq!(r.summary, FlowSummary::TextToCloud);
        let by = |t| r.tasks.iter().find(|x| x.task == t).unwrap();
        assert!(by(LlmTask::Translate).text_leaves_device);
        assert!(!by(LlmTask::Minutes).text_leaves_device);
        assert!(!by(LlmTask::Background).text_leaves_device);
    }

    #[test]
    fn privacy_primary_fallback_lists_both_and_cloud_fallback_counts() {
        let cfg = cfg_with(|v| {
            v["llm"]["backends"]["ollama"] = json!({"kind":"ollama","base_url":"http://127.0.0.1:11434/v1/","model":"q","api_key":""});
            v["llm"]["tasks"]["translate"]["mode"] = json!("primary_fallback");
            v["llm"]["tasks"]["translate"]["primary"] = json!("ollama");
            v["llm"]["tasks"]["translate"]["fallback"] = json!("deepseek");
        });
        let r = data_flow(&cfg);
        let tr = r
            .tasks
            .iter()
            .find(|t| t.task == LlmTask::Translate)
            .unwrap();
        assert_eq!(tr.destinations.len(), 2);
        assert!(tr.text_leaves_device, "云兜底也算会外发");
    }

    #[test]
    fn privacy_local_pointing_to_remote_machine_warns() {
        let cfg = cfg_with(|v| {
            v["llm"]["backends"]["ollama"] = json!({"kind":"ollama","base_url":"http://192.168.1.20:11434/v1/","model":"q","api_key":""});
            v["llm"]["tasks"]["translate"]["mode"] = json!("local");
            v["llm"]["tasks"]["translate"]["primary"] = json!("ollama");
        });
        let r = data_flow(&cfg);
        assert!(r.has_remote_local_warning);
        let tr = r
            .tasks
            .iter()
            .find(|t| t.task == LlmTask::Translate)
            .unwrap();
        assert!(tr.text_leaves_device);
    }

    #[test]
    fn privacy_unlisted_hosts_flagged() {
        let r = data_flow(&Config::default());
        let peers = vec![
            "API.deepseek.com".to_string(),
            "hf-mirror.com".to_string(),
            "evil.example.net".to_string(),
            "127.0.0.1".to_string(),
        ];
        let out = unlisted_hosts(&r, &["hf-mirror.com".to_string()], &peers);
        assert_eq!(out, vec!["evil.example.net".to_string()]);
    }

    #[derive(Default)]
    struct FakeEraser {
        calls: Vec<EraseItem>,
        fail: Vec<(EraseItem, Vec<String>)>,
    }
    impl Eraser for FakeEraser {
        fn erase(&mut self, item: EraseItem) -> Result<(), Vec<String>> {
            self.calls.push(item);
            match self.fail.iter().find(|(i, _)| *i == item) {
                Some((_, r)) => Err(r.clone()),
                None => Ok(()),
            }
        }
    }

    #[test]
    fn privacy_erase_requires_selection_and_confirm_for_irreversible() {
        let mut e = FakeEraser::default();
        assert_eq!(
            run_erase(&[], "", false, &mut e),
            Err(EraseError::NothingSelected)
        );
        assert_eq!(
            run_erase(&[EraseItem::HistoryAndMinutes], "", false, &mut e),
            Err(EraseError::ConfirmWordMismatch)
        );
        assert!(e.calls.is_empty(), "确认词不对时不得执行任何清除");
        // 可再生项无需确认词
        let r = run_erase(
            &[EraseItem::AudioCache, EraseItem::UsageStats],
            "",
            false,
            &mut e,
        )
        .unwrap();
        assert!(r.all_cleared());
        assert_eq!(
            r.cleared,
            vec![EraseItem::AudioCache, EraseItem::UsageStats]
        );
    }

    #[test]
    fn privacy_erase_history_blocked_while_session_running() {
        let mut e = FakeEraser::default();
        let sel = [EraseItem::AudioCache, EraseItem::HistoryAndMinutes];
        assert_eq!(
            run_erase(&sel, "清除", true, &mut e),
            Err(EraseError::SessionRunning)
        );
        assert!(e.calls.is_empty(), "护栏拦下时不得执行任何清除（含其余项）");
        // 运行中清其余项不受影响
        let r = run_erase(&[EraseItem::AudioCache], "", true, &mut e).unwrap();
        assert_eq!(r.cleared, vec![EraseItem::AudioCache]);
        // 未运行时放行
        assert!(run_erase(&sel, "清除", false, &mut e).is_ok());
    }

    #[test]
    fn privacy_unresolved_config_is_not_reported_all_on_device() {
        // 已校验配置不会缺项，故对原始值做防御性测试。
        let base = || Config::default().as_value().clone();
        // 缺 primary
        let mut v = base();
        v["llm"]["tasks"]["minutes"] = json!({"mode": "local"});
        let r = data_flow_value(&v);
        assert_eq!(r.summary, FlowSummary::Unknown);
        let m = r.tasks.iter().find(|t| t.task == LlmTask::Minutes).unwrap();
        assert!(m.unresolved && m.text_leaves_device);
        // primary 指向不存在的后端
        let mut v = base();
        for t in ["translate", "minutes", "background"] {
            v["llm"]["tasks"][t]["mode"] = json!("local");
            v["llm"]["tasks"][t]["primary"] = json!("ghost");
        }
        let r = data_flow_value(&v);
        assert_eq!(r.summary, FlowSummary::Unknown);
        assert!(r.tasks.iter().all(|t| t.unresolved && t.text_leaves_device));
        // 整个 llm 缺失
        let r = data_flow_value(&json!({}));
        assert_eq!(r.summary, FlowSummary::Unknown);
        assert!(!r.audio_leaves_device);
        // 完整的默认配置不受影响
        assert!(!data_flow(&Config::default())
            .tasks
            .iter()
            .any(|t| t.unresolved));
    }

    #[test]
    fn privacy_cloud_listen_requires_consent_to_mark_audio_leaves() {
        let pending = cfg_with(|v| {
            v["link"]["listen"]["scheme"] = json!("cloud");
            v["link"]["cloud"]["provider"] = json!("gemini");
            v["link"]["cloud"]["consent"]["gemini"] = json!(false);
        });
        let r = data_flow(&pending);
        assert!(!r.audio_leaves_device, "未确认首次告知时音频尚未外发");
        assert!(!r.realtime.audio_leaves_device);
        assert_eq!(r.realtime.listen.scheme, "cloud");
        assert!(!r.realtime.listen.active);
        assert!(!r.realtime.listen.consent);
        assert_eq!(
            r.realtime.listen.host.as_deref(),
            Some("aiplatform.googleapis.com")
        );
        assert_eq!(r.realtime.speak.scheme, "local");
        assert!(!r
            .cloud_hosts
            .contains(&"aiplatform.googleapis.com".to_string()));
        assert_eq!(
            unlisted_hosts(&r, &[], &["aiplatform.googleapis.com".to_string()]),
            vec!["aiplatform.googleapis.com".to_string()],
            "未确认告知不得连出，若连出仍应被表外域名告警"
        );

        let consented = cfg_with(|v| {
            v["link"]["listen"]["scheme"] = json!("cloud");
            v["link"]["cloud"]["provider"] = json!("gemini");
            v["link"]["cloud"]["consent"]["gemini"] = json!(true);
        });
        let r2 = data_flow(&consented);
        assert!(r2.audio_leaves_device);
        assert!(r2.realtime.audio_leaves_device);
        assert!(r2.realtime.listen.active);
        assert!(r2.realtime.listen.consent);
        assert!(!r2.realtime.speak.active);
        assert_eq!(r2.summary, FlowSummary::AudioAndTextToCloud);
        assert!(r2
            .cloud_hosts
            .contains(&"aiplatform.googleapis.com".to_string()));
        assert!(unlisted_hosts(&r2, &[], &["aiplatform.googleapis.com".to_string()]).is_empty());
    }

    #[test]
    fn privacy_cloud_mixed_directions_and_providers_resolve_hosts() {
        // 仅发言开云端 + 非 global Gemini location + 本地 LLM 全在本地
        let gem_speak = cfg_with(|v| {
            v["llm"]["backends"]["ollama"] = json!({"kind":"ollama","base_url":"http://127.0.0.1:11434/v1/","model":"qwen","api_key":""});
            for t in ["translate", "minutes", "background"] {
                v["llm"]["tasks"][t]["mode"] = json!("local");
                v["llm"]["tasks"][t]["primary"] = json!("ollama");
                v["llm"]["tasks"][t]["fallback"] = json!(null);
            }
            v["link"]["listen"]["scheme"] = json!("local");
            v["link"]["speak"]["scheme"] = json!("cloud");
            v["link"]["cloud"]["provider"] = json!("gemini");
            v["link"]["cloud"]["gemini"]["location"] = json!("us-central1");
            v["link"]["cloud"]["consent"]["gemini"] = json!(true);
        });
        let r = data_flow(&gem_speak);
        assert!(r.audio_leaves_device);
        assert!(!r.realtime.listen.active);
        assert!(r.realtime.speak.active);
        assert_eq!(
            r.realtime.speak.host.as_deref(),
            Some("us-central1-aiplatform.googleapis.com")
        );
        assert_eq!(r.summary, FlowSummary::AudioAndTextToCloud);
        assert_eq!(
            r.cloud_hosts,
            vec!["us-central1-aiplatform.googleapis.com".to_string()]
        );
        assert!(unlisted_hosts(
            &r,
            &[],
            &["us-central1-aiplatform.googleapis.com".to_string()]
        )
        .is_empty());

        // 豆包双方向 + 已告知
        let doubao_both = cfg_with(|v| {
            v["link"]["listen"]["scheme"] = json!("cloud");
            v["link"]["speak"]["scheme"] = json!("cloud");
            v["link"]["cloud"]["provider"] = json!("doubao");
            v["link"]["cloud"]["consent"]["doubao"] = json!(true);
        });
        let r2 = data_flow(&doubao_both);
        assert!(r2.audio_leaves_device);
        assert_eq!(r2.realtime.listen.provider.as_deref(), Some("doubao"));
        assert_eq!(
            r2.realtime.listen.host.as_deref(),
            Some("openspeech.bytedance.com")
        );
        assert_eq!(
            r2.cloud_hosts
                .iter()
                .filter(|h| h.as_str() == "openspeech.bytedance.com")
                .count(),
            1,
            "双方向同主机应去重"
        );
        assert!(unlisted_hosts(&r2, &[], &["openspeech.bytedance.com".to_string()]).is_empty());
    }

    #[test]
    fn privacy_erase_dedup_order_and_partial_failure_lists_residual() {
        let mut e = FakeEraser {
            fail: vec![(
                EraseItem::HistoryAndMinutes,
                vec!["history:db_failed".into()],
            )],
            ..Default::default()
        };
        let sel = [
            EraseItem::Settings,
            EraseItem::HistoryAndMinutes,
            EraseItem::AudioCache,
            EraseItem::HistoryAndMinutes,
        ];
        let r = run_erase(&sel, "清除", false, &mut e).unwrap();
        assert_eq!(
            e.calls,
            vec![
                EraseItem::AudioCache,
                EraseItem::HistoryAndMinutes,
                EraseItem::Settings
            ],
            "去重、设置最后、失败不阻断后续"
        );
        assert_eq!(r.cleared, vec![EraseItem::AudioCache, EraseItem::Settings]);
        assert!(!r.all_cleared());
        assert_eq!(r.residuals(), vec!["history:db_failed"]);
        assert_eq!(r.failed[0].item, EraseItem::HistoryAndMinutes);
    }
}
