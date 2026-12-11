//! 本地 LLM 后端（Ollama / LM Studio）五态检测（T-0029，ADR-0007）。
//!
//! 只检测与引导，不下载模型。探测 HTTP 与“是否已安装”通过 [`LocalBackendProbe`] 注入，
//! 测试用 mock，不真联网。日志/错误只含状态与原因，不含文本与密钥。

use crate::{BoxFuture, TrKind, TranslateError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalKind {
    Ollama,
    LmStudio,
}

impl LocalKind {
    /// 对应 `llm.backends.*.kind`；非本地 kind 返回 None。
    pub fn from_kind(kind: &str) -> Option<Self> {
        match kind {
            "ollama" => Some(Self::Ollama),
            "lmstudio" => Some(Self::LmStudio),
            _ => None,
        }
    }
}

/// 五态：未安装 / 未运行 / 无模型 / 加载中 / 就绪。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalState {
    NotInstalled,
    NotRunning,
    NoModel,
    Loading,
    Ready,
}

impl LocalState {
    /// E_TR_LOCAL_DOWN 的 detail.reason（与 spec/errors.md 一致）。
    pub fn reason(self) -> Option<&'static str> {
        match self {
            Self::NotInstalled => Some("not_installed"),
            Self::NotRunning => Some("not_running"),
            Self::NoModel => Some("no_model"),
            Self::Loading => Some("loading"),
            Self::Ready => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelLoad {
    Loaded,
    Loading,
    /// 已下载未常驻（按需加载，首句偏慢，应预热）。
    Unloaded,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LocalModel {
    pub name: String,
    /// 参数量（十亿），未知为 None。
    pub size_b: Option<f32>,
    pub load: ModelLoad,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeError {
    /// 连接被拒绝（端口无人监听）。
    Refused,
    Timeout,
    Other,
}

/// 探测抽象：真实实现在 app 层（HTTP GET 列模型 + 检查应用是否存在）。
pub trait LocalBackendProbe: Send + Sync {
    fn installed(&self, kind: LocalKind) -> bool;
    fn list_models<'a>(
        &'a self,
        kind: LocalKind,
        base_url: &'a str,
    ) -> BoxFuture<'a, Result<Vec<LocalModel>, ProbeError>>;
}

#[derive(Debug, Clone, PartialEq)]
pub struct LocalStatus {
    pub state: LocalState,
    pub models: Vec<LocalModel>,
    /// 模型存在但未常驻：会前应预热。
    pub needs_warmup: bool,
    /// base_url 非回环地址：被拒绝探测（spec：本地后端只允许回环）。
    pub remote_blocked: bool,
}

impl LocalStatus {
    fn of(state: LocalState) -> Self {
        Self {
            state,
            models: Vec::new(),
            needs_warmup: false,
            remote_blocked: false,
        }
    }

    /// 非就绪时的 E_TR_LOCAL_DOWN（detail.reason 见 errors.md）。
    pub fn to_error(&self) -> Option<TranslateError> {
        let reason = if self.remote_blocked {
            "not_running"
        } else {
            self.state.reason()?
        };
        Some(TranslateError::new(TrKind::LocalDown).with_detail(format!("reason={reason}")))
    }
}

/// 回环地址判定：用成熟的 `url::Url`（WHATWG 解析）取 host——域名必须精确等于 `localhost`（忽略大小写），
/// IP 字面量按 `IpAddr::is_loopback()`（127.0.0.0/8、::1）。只认 http/https；带 userinfo、解析失败、无 host 一律拒绝。
/// 以解析结果为准（`http://2130706433/` 归一化为 127.0.0.1，同样是回环）。
pub fn is_loopback(raw: &str) -> bool {
    let Ok(u) = url::Url::parse(raw.trim()) else {
        return false;
    };
    if !matches!(u.scheme(), "http" | "https") || !u.username().is_empty() || u.password().is_some()
    {
        return false;
    }
    match u.host() {
        Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// Ollama 模型名比较：缺省 tag 即 `:latest`（`qwen3` 与 `qwen3:latest` 视为同一）。
fn model_name_eq(a: &str, b: &str) -> bool {
    fn norm(n: &str) -> String {
        let n = n.trim().to_ascii_lowercase();
        match n.strip_suffix(":latest") {
            Some(base) => base.to_string(),
            None => n,
        }
    }
    norm(a) == norm(b)
}

/// 检测本地后端状态。`wanted_model` 为配置里的模型名（None 则任意模型即可）。
pub async fn detect(
    probe: &dyn LocalBackendProbe,
    kind: LocalKind,
    base_url: &str,
    wanted_model: Option<&str>,
) -> LocalStatus {
    if !is_loopback(base_url) {
        let mut s = LocalStatus::of(LocalState::NotRunning);
        s.remote_blocked = true;
        return s;
    }
    let models = match probe.list_models(kind, base_url).await {
        Ok(m) => m,
        Err(ProbeError::Refused) if !probe.installed(kind) => {
            return LocalStatus::of(LocalState::NotInstalled)
        }
        Err(_) => return LocalStatus::of(LocalState::NotRunning),
    };
    let wanted = wanted_model.filter(|w| !w.is_empty());
    let target = match wanted {
        Some(w) => models.iter().find(|m| model_name_eq(&m.name, w)),
        None => models
            .iter()
            .find(|m| m.load == ModelLoad::Loading)
            .or_else(|| models.first()),
    };
    let (state, needs_warmup) = match target {
        None => (LocalState::NoModel, false),
        Some(m) if m.load == ModelLoad::Loading => (LocalState::Loading, false),
        Some(m) => (LocalState::Ready, m.load == ModelLoad::Unloaded),
    };
    LocalStatus {
        state,
        models,
        needs_warmup,
        remote_blocked: false,
    }
}

/// 设备档位（本模块自带，避免依赖 capability crate）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalTier {
    A,
    B,
    C,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SizeAdvice {
    Ok,
    /// 超出该档位建议上限（界面红色“不推荐”+ 一键建议）。
    TooLarge {
        max_b: f32,
    },
    /// C 档不推荐本地 LLM。
    NotRecommended,
}

/// 16GB 机器提示（ADR-0007 §7）：A 档开克隆→本地≤4B，B 档≤8B，C 档不推荐。
/// 未知参数量按 Ok（无法判断，不误报）。A 档未开克隆不设上限（ADR 未规定，待确认）。
pub fn size_advice(tier: LocalTier, clone_on: bool, size_b: Option<f32>) -> SizeAdvice {
    let limit = match tier {
        LocalTier::C => return SizeAdvice::NotRecommended,
        LocalTier::A if clone_on => 4.0,
        LocalTier::A => return SizeAdvice::Ok,
        LocalTier::B => 8.0,
    };
    match size_b {
        Some(s) if s > limit => SizeAdvice::TooLarge { max_b: limit },
        _ => SizeAdvice::Ok,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::block_on;

    pub struct MockProbe {
        pub installed: bool,
        pub result: Result<Vec<LocalModel>, ProbeError>,
    }
    impl LocalBackendProbe for MockProbe {
        fn installed(&self, _: LocalKind) -> bool {
            self.installed
        }
        fn list_models<'a>(
            &'a self,
            _: LocalKind,
            _: &'a str,
        ) -> BoxFuture<'a, Result<Vec<LocalModel>, ProbeError>> {
            let r = self.result.clone();
            Box::pin(async move { r })
        }
    }

    fn m(name: &str, load: ModelLoad, size: Option<f32>) -> LocalModel {
        LocalModel {
            name: name.into(),
            size_b: size,
            load,
        }
    }
    const URL: &str = "http://127.0.0.1:11434/";

    fn run(p: MockProbe, want: Option<&str>) -> LocalStatus {
        block_on(detect(&p, LocalKind::Ollama, URL, want))
    }

    #[test]
    fn five_states() {
        let s = run(
            MockProbe {
                installed: false,
                result: Err(ProbeError::Refused),
            },
            None,
        );
        assert_eq!(s.state, LocalState::NotInstalled);
        let s = run(
            MockProbe {
                installed: true,
                result: Err(ProbeError::Refused),
            },
            None,
        );
        assert_eq!(s.state, LocalState::NotRunning);
        let s = run(
            MockProbe {
                installed: false,
                result: Err(ProbeError::Timeout),
            },
            None,
        );
        assert_eq!(s.state, LocalState::NotRunning, "超时不判未安装");
        let s = run(
            MockProbe {
                installed: true,
                result: Ok(vec![]),
            },
            None,
        );
        assert_eq!(s.state, LocalState::NoModel);
        let s = run(
            MockProbe {
                installed: true,
                result: Ok(vec![m("a", ModelLoad::Loaded, None)]),
            },
            Some("b"),
        );
        assert_eq!(s.state, LocalState::NoModel, "配置的模型不存在");
        let s = run(
            MockProbe {
                installed: true,
                result: Ok(vec![m("a", ModelLoad::Loading, None)]),
            },
            Some("a"),
        );
        assert_eq!(s.state, LocalState::Loading);
        let s = run(
            MockProbe {
                installed: true,
                result: Ok(vec![m("a", ModelLoad::Unloaded, Some(3.0))]),
            },
            Some("a"),
        );
        assert_eq!((s.state, s.needs_warmup), (LocalState::Ready, true));
        assert!(s.to_error().is_none());
    }

    #[test]
    fn model_name_tolerates_ollama_latest_tag() {
        for (have, want) in [
            ("qwen3:latest", "qwen3"),
            ("qwen3", "qwen3:latest"),
            ("Qwen3:latest", "qwen3:LATEST"),
        ] {
            let s = run(
                MockProbe {
                    installed: true,
                    result: Ok(vec![m(have, ModelLoad::Loaded, None)]),
                },
                Some(want),
            );
            assert_eq!(s.state, LocalState::Ready, "{have} vs {want}");
        }
        let s = run(
            MockProbe {
                installed: true,
                result: Ok(vec![m("qwen3:4b", ModelLoad::Loaded, None)]),
            },
            Some("qwen3"),
        );
        assert_eq!(s.state, LocalState::NoModel, "不同 tag 不等同");
    }

    #[test]
    fn errors_carry_spec_reasons() {
        let e = LocalStatus::of(LocalState::NoModel).to_error().unwrap();
        assert_eq!(e.kind, TrKind::LocalDown);
        assert_eq!(e.detail.as_deref(), Some("reason=no_model"));
    }

    /// 评审 P2 #6：回环判定基于 `url::Url` 的解析结果（host + IpAddr::is_loopback），不再手写切字符串。
    #[test]
    fn loopback_check_uses_real_url_parsing() {
        // 回环
        for ok in [
            "http://127.0.0.1:1234/v1/",
            "http://LOCALHOST:11434",
            "http://[::1]:11434/",
            "https://127.0.0.1/",
            "http://127.0.0.2:80/", // 127/8 同属回环
        ] {
            assert!(is_loopback(ok), "{ok}");
        }
        // 非回环 / 带 userinfo / 非 http(s) / 解析不了 / 以回环为子域前缀 / 十进制整数形式的外部地址
        for bad in [
            "http://localhost.evil.com/",
            "http://127.0.0.1.evil.com/",
            "http://user:pw@127.0.0.1/",
            "http://127.0.0.1@evil.com/",
            "ftp://127.0.0.1/",
            "file:///etc/passwd",
            "127.0.0.1:11434",
            "",
            "http://",
            "http://0.0.0.0:11434/",
            "http://[::ffff:8.8.8.8]/",
            "http://2130706433.evil.com/",
            "http://localhost./",
        ] {
            assert!(!is_loopback(bad), "{bad}");
        }
        // WHATWG 归一化：十进制/十六进制写法的 127.0.0.1 解析后就是回环，应放行（以解析结果为准）。
        assert!(is_loopback("http://2130706433/"));
        assert!(is_loopback("http://0x7f.0.0.1/"));
    }

    #[test]
    fn remote_url_is_never_probed() {
        assert!(is_loopback("http://127.0.0.1:1234/v1/"));
        assert!(is_loopback("http://localhost:11434/"));
        assert!(is_loopback("http://[::1]:11434/"));
        assert!(!is_loopback("http://localhost.evil.com/"));
        assert!(!is_loopback("http://127.0.0.1@evil.com/"));
        assert!(!is_loopback("http://evil.com\\@127.0.0.1/"));
        assert!(!is_loopback("http://evil.com\\@127.0.0.1:11434"));
        assert!(!is_loopback("http://localhost@127.0.0.1/"));
        // WHATWG：反斜杠结束 authority，host 就是 127.0.0.1（reqwest 用同一个解析器，实际连接目标与这里的判定一致）。
        assert!(is_loopback("http://127.0.0.1\\.evil.com/"));
        assert!(!is_loopback("http://192.168.1.5:11434/"));
        // mock 若被调用会返回 Ready；远程地址必须在探测前被拒。
        let p = MockProbe {
            installed: true,
            result: Ok(vec![m("a", ModelLoad::Loaded, None)]),
        };
        let s = block_on(detect(
            &p,
            LocalKind::Ollama,
            "http://10.0.0.2:11434/",
            None,
        ));
        assert!(s.remote_blocked);
        assert_ne!(s.state, LocalState::Ready);
        assert!(s.to_error().is_some());
    }

    #[test]
    fn size_advice_by_tier() {
        use SizeAdvice::*;
        assert_eq!(size_advice(LocalTier::A, true, Some(3.8)), Ok);
        assert_eq!(
            size_advice(LocalTier::A, true, Some(7.0)),
            TooLarge { max_b: 4.0 }
        );
        assert_eq!(size_advice(LocalTier::B, false, Some(8.0)), Ok);
        assert_eq!(
            size_advice(LocalTier::B, false, Some(14.0)),
            TooLarge { max_b: 8.0 }
        );
        assert_eq!(size_advice(LocalTier::C, false, Some(1.0)), NotRecommended);
        assert_eq!(size_advice(LocalTier::B, false, None), Ok);
    }
}
