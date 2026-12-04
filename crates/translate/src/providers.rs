//! 供应商预设表（数据结构，不含密钥）。kind 取值与 spec/config.schema.json llm.backends.kind 一致。

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderPreset {
    pub id: &'static str,
    pub kind: &'static str,
    pub display: &'static str,
    pub base_url: &'static str,
    pub default_model: &'static str,
    /// 本地配置里该后端 API Key 的默认存取 id（Key 由用户在设置页填写，预设仅作默认值）；本地后端无。
    pub secret_ref: Option<&'static str>,
    pub local: bool,
}

pub const DEFAULT_PROVIDER_ID: &str = "deepseek";

/// 预设表。`default_model` 与 lmstudio 等项均为**可编辑默认值，由用户在设置页填写/确认**（模型名易过期，
/// 实现者未做厂商侧核实；本地后端 `default_model` 为空，必须由用户选择已加载的模型）。
///
/// base_url 约定（对应 rust-genai 0.7 的适配器实现，见其 `adapter/adapters/all_adapters.rs` 与
/// `{openai,anthropic,gemini,ollama}/adapter_impl.rs` 中 `default_endpoint` 及 URL 拼接处）：
/// 适配器用 `format!("{base_url}chat/completions")` 等**纯字符串拼接**（无 URL join），所以 base_url 必须
/// 以 `/` 结尾，且路径前缀按适配器自带约定：
/// - OpenAI 兼容类（openai/deepseek/aliyun/bigmodel/lmstudio）含版本段，如 `.../v1/`、`.../v4/`；
/// - anthropic 为 `https://api.anthropic.com/v1/`（拼 `messages`）；
/// - gemini 为 `.../v1beta/`（拼 `models/{m}:generateContent`）；
/// - ollama 走原生协议，只有主机 `http://host:11434/`（拼 `api/chat`，不带 /v1）。
///
/// 用户填写的 URL 一律先经 [`normalize_base_url`] 规范化（规则见 spec/core-api.md §4 与 ADR-0012）。
pub const PRESETS: &[ProviderPreset] = &[
    ProviderPreset {
        id: "deepseek",
        kind: "deepseek",
        display: "DeepSeek",
        base_url: "https://api.deepseek.com/v1/",
        default_model: "deepseek-chat",
        secret_ref: Some("llm_deepseek"),
        local: false,
    },
    ProviderPreset {
        id: "openai",
        kind: "openai_compat",
        display: "OpenAI",
        base_url: "https://api.openai.com/v1/",
        default_model: "gpt-4o-mini",
        secret_ref: Some("llm_openai"),
        local: false,
    },
    ProviderPreset {
        id: "anthropic",
        kind: "anthropic",
        display: "Anthropic",
        base_url: "https://api.anthropic.com/v1/",
        default_model: "claude-haiku-4-5",
        secret_ref: Some("llm_anthropic"),
        local: false,
    },
    ProviderPreset {
        id: "gemini",
        kind: "gemini",
        display: "Google Gemini",
        base_url: "https://generativelanguage.googleapis.com/v1beta/",
        default_model: "gemini-2.0-flash",
        secret_ref: Some("llm_gemini"),
        local: false,
    },
    ProviderPreset {
        id: "bigmodel",
        kind: "bigmodel",
        display: "智谱 BigModel",
        base_url: "https://open.bigmodel.cn/api/paas/v4/",
        default_model: "glm-4-flash",
        secret_ref: Some("llm_bigmodel"),
        local: false,
    },
    ProviderPreset {
        id: "aliyun",
        kind: "aliyun",
        display: "阿里云百炼",
        base_url: "https://dashscope.aliyuncs.com/compatible-mode/v1/",
        default_model: "qwen-plus",
        secret_ref: Some("llm_aliyun"),
        local: false,
    },
    ProviderPreset {
        id: "ollama",
        kind: "ollama",
        display: "Ollama（本地）",
        base_url: "http://127.0.0.1:11434/",
        default_model: "",
        secret_ref: None,
        local: true,
    },
    ProviderPreset {
        id: "lmstudio",
        kind: "lmstudio",
        display: "LM Studio（本地）",
        base_url: "http://127.0.0.1:1234/v1/",
        default_model: "",
        secret_ref: None,
        local: true,
    },
];

/// 规范化用户填写的 base_url，使其适配 genai 的字符串拼接约定（ADR-0012）：
/// 1. 去首尾空白；
/// 2. 路径中的连续 `/` 折叠为一个（`scheme://` 不动）；
/// 3. 相同版本段连续重复（`/v1/v1/`）折叠为一个；
/// 4. 补结尾 `/`；
/// 5. 路径为空时补该 `kind` 预设的默认路径前缀（如 deepseek → `v1/`），避免用户只填主机名导致 404；
/// 6. ollama 为原生协议，末尾的 `/v1/` 去掉（不重复、不误加）。
///
/// 无 `scheme://` 的输入原样返回（仅 trim），交由调用方的校验报错。
pub fn normalize_base_url(kind: &str, url: &str) -> String {
    let url = url.trim();
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_string();
    };
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let mut segs: Vec<&str> = Vec::new();
    for seg in path.split('/').filter(|x| !x.is_empty()) {
        if is_version_seg(seg) && segs.last() == Some(&seg) {
            continue;
        }
        segs.push(seg);
    }
    if kind == "ollama" && segs.last().is_some_and(|x| *x == "v1") {
        segs.pop();
    }
    let mut out = format!("{scheme}://{host}/");
    if segs.is_empty() && kind != "ollama" {
        if let Some(p) = PRESETS.iter().find(|p| p.kind == kind) {
            let default_path = p
                .base_url
                .split_once("://")
                .map_or("", |(_, r)| r.split_once('/').map_or("", |(_, path)| path));
            out.push_str(default_path);
        }
        return out;
    }
    for seg in segs {
        out.push_str(seg);
        out.push('/');
    }
    out
}

fn is_version_seg(seg: &str) -> bool {
    seg.len() >= 2 && seg.starts_with('v') && seg[1..].starts_with(|c: char| c.is_ascii_digit())
}

pub fn preset(id: &str) -> Option<&'static ProviderPreset> {
    PRESETS.iter().find(|p| p.id == id)
}

pub fn default_preset() -> &'static ProviderPreset {
    &PRESETS[0]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_base_url_rules() {
        let n = normalize_base_url;
        // 补尾斜杠
        assert_eq!(
            n("deepseek", "https://api.deepseek.com/v1"),
            "https://api.deepseek.com/v1/"
        );
        // 只填主机：补该 kind 的默认路径
        assert_eq!(
            n("deepseek", "https://api.deepseek.com"),
            "https://api.deepseek.com/v1/"
        );
        assert_eq!(
            n("openai_compat", " https://api.openai.com "),
            "https://api.openai.com/v1/"
        );
        // 不重复 /v1，折叠重复斜杠
        assert_eq!(
            n("deepseek", "https://api.deepseek.com/v1/v1/"),
            "https://api.deepseek.com/v1/"
        );
        assert_eq!(
            n("openai_compat", "https://x.example//v1//"),
            "https://x.example/v1/"
        );
        // 已规范的输入幂等
        for p in PRESETS {
            assert_eq!(n(p.kind, p.base_url), p.base_url, "{}", p.id);
        }
        // 自定义路径前缀保留
        assert_eq!(
            n("openai_compat", "https://gw.example/proxy/openai"),
            "https://gw.example/proxy/openai/"
        );
        // ollama 原生协议不带 /v1
        assert_eq!(
            n("ollama", "http://127.0.0.1:11434/v1"),
            "http://127.0.0.1:11434/"
        );
        assert_eq!(
            n("ollama", "http://127.0.0.1:11434"),
            "http://127.0.0.1:11434/"
        );
        // 无 scheme：只 trim
        assert_eq!(n("deepseek", " localhost:1 "), "localhost:1");
    }

    /// schema 里 deepseek 默认 base_url 必须与预设一致（规范化后相等）。
    #[test]
    fn schema_default_deepseek_url_matches_preset() {
        let schema: serde_json::Value =
            serde_json::from_str(include_str!("../../../spec/config.schema.json")).unwrap();
        let url = schema
            .pointer("/properties/llm/properties/backends/default/deepseek/base_url")
            .and_then(|v| v.as_str())
            .unwrap();
        assert_eq!(url, preset("deepseek").unwrap().base_url);
        assert_eq!(normalize_base_url("deepseek", url), url);
    }

    #[test]
    fn default_is_deepseek() {
        assert_eq!(default_preset().id, DEFAULT_PROVIDER_ID);
        assert_eq!(default_preset().default_model, "deepseek-chat");
    }

    #[test]
    fn ids_unique_and_local_rules() {
        for (i, p) in PRESETS.iter().enumerate() {
            assert!(PRESETS[i + 1..].iter().all(|q| q.id != p.id));
            assert_eq!(p.local, p.secret_ref.is_none());
            if p.local {
                assert!(p.base_url.contains("127.0.0.1"));
            } else {
                assert!(p.base_url.starts_with("https://"));
                assert!(!p.default_model.is_empty());
            }
        }
        assert!(preset("nope").is_none());
    }

    /// base_url 约定（对齐 genai 字符串拼接）：以 `/` 结尾、无 `//` 重复、无重复版本段，
    /// 且 ollama 为原生协议不带 /v1。
    #[test]
    fn base_url_follows_genai_convention() {
        for p in PRESETS {
            assert!(p.base_url.ends_with('/'), "{} 缺结尾斜杠", p.id);
            let path = p.base_url.split_once("://").unwrap().1;
            assert!(!path.contains("//"), "{} 含重复斜杠", p.id);
            let versions = path
                .split('/')
                .filter(|seg| {
                    seg.len() >= 2
                        && seg.starts_with('v')
                        && seg[1..].chars().next().is_some_and(|c| c.is_ascii_digit())
                })
                .count();
            assert!(versions <= 1, "{} 重复版本段", p.id);
        }
        assert!(!preset("ollama").unwrap().base_url.contains("/v1"));
        assert!(preset("anthropic").unwrap().base_url.ends_with("/v1/"));
        assert!(preset("gemini").unwrap().base_url.ends_with("/v1beta/"));
    }

    /// 每个预设的 kind 必须在 spec/config.schema.json 的 llm.backends.kind 枚举内。
    #[test]
    fn kinds_are_in_schema_enum() {
        let schema = include_str!("../../../spec/config.schema.json");
        let backends = schema.find("\"backends\"").expect("backends");
        let kind = backends + schema[backends..].find("\"kind\"").expect("kind");
        let en = kind + schema[kind..].find("\"enum\"").expect("enum");
        let open = en + schema[en..].find('[').expect("[");
        let close = open + schema[open..].find(']').expect("]");
        let allowed: Vec<&str> = schema[open + 1..close]
            .split('"')
            .enumerate()
            .filter(|(i, _)| i % 2 == 1)
            .map(|(_, v)| v)
            .collect();
        assert!(
            allowed.contains(&"deepseek") && allowed.len() >= 8,
            "{allowed:?}"
        );
        for p in PRESETS {
            assert!(allowed.contains(&p.kind), "{} kind {}", p.id, p.kind);
        }
    }
}
