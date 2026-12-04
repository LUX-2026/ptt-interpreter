use super::*;

#[test]
fn diagnostics_redaction_line_keyed_values() {
    let lines = [
        format!("INFO asr done text={ASR_TEXT}"),
        format!(r#"INFO {{"translated":"{TR_TEXT}","ms":120}}"#),
        format!("WARN request failed Authorization: Bearer {BEARER}"),
        format!("DEBUG header authorization=Bearer {BEARER} retry=1"),
        format!("INFO cfg api_key={API_KEY} model=deepseek-chat"),
        format!(r#"INFO {{"api_key": "{API_KEY}"}}"#),
        format!("ERROR upstream said sk-{} bad", "Q".repeat(20)),
        format!("INFO url https://user:{BEARER}@api.example.com/v1/chat"),
        format!("INFO prompt: {ASR_TEXT} -> {TR_TEXT}"),
        format!(r#"INFO {{\"raw\":\"{ASR_TEXT}\"}}"#),
    ];
    for l in &lines {
        let out = redact_line(l);
        assert_clean(&out);
        assert!(out.contains(REDACTED), "应有占位：{out:?}");
        assert!(!out.contains(&"Q".repeat(20)));
    }
}

#[test]
fn diagnostics_redaction_keeps_harmless_context() {
    let out =
        redact_line("INFO asr done ms=120 tokens=35 max_tokens=1024 context=4 model=deepseek-chat");
    assert_eq!(
        out,
        "INFO asr done ms=120 tokens=35 max_tokens=1024 context=4 model=deepseek-chat"
    );
    let out = redact_line(r#"INFO {"text":"hello","ms":5}"#);
    assert_eq!(out, r#"INFO {"text":"[REDACTED]","ms":5}"#);
    // 前后含中文也不应越界 panic
    let out = redact_line("识别text=中文内容");
    assert!(!out.contains("中文内容"));
}

#[test]
fn diagnostics_redaction_prefixed_secret_keys_and_query() {
    let cases = [
        "INFO deepl_api_key=abc123XYZ ok",
        "INFO secret_key=abc123XYZ ok",
        "INFO access_key=abc123XYZ ok",
        r#"INFO {"deepl_api_key":"abc123XYZ"}"#,
        "GET https://api.example.com/v1/translate?key=abc123XYZ&lang=en",
        "GET https://api.example.com/v1?lang=en&access_token=abc123XYZ",
        "INFO X-Api-Key: abc123XYZ",
    ];
    for c in cases {
        let out = redact_line(c);
        assert!(!out.contains("abc123XYZ"), "泄露：{out:?}");
        assert!(out.contains(REDACTED), "应有占位：{out:?}");
    }
    // 查询参数里的非密钥参数保留
    assert_eq!(
        redact_line("GET https://a.com/v1?key=abc123XYZ&lang=en"),
        "GET https://a.com/v1?key=[REDACTED]&lang=en"
    );
}

#[test]
fn diagnostics_redaction_no_false_positive_on_token_counts() {
    let l = "INFO tokens=35 max_tokens=1024 hotkey=Ctrl+K keys=3 monkey=1";
    assert_eq!(redact_line(l), l);
}

#[test]
fn diagnostics_redaction_config_url_strips_query_and_userinfo() {
    let v = json!({
        "base_url": "https://u:pw@api.example.com/v1?key=abc123XYZ&x=1#frag",
        "other": "https://api.example.com/v2",
        "deepl_api_key": "abc123XYZ",
        "secret_key": "abc123XYZ",
        "access_key": "abc123XYZ",
        "max_tokens": 1024
    });
    let out = redact_config(&v);
    let s = out.to_string();
    for bad in ["abc123XYZ", "pw@", "?key", "frag"] {
        assert!(!s.contains(bad), "泄露 {bad:?}：{s}");
    }
    assert_eq!(out["base_url"], json!("https://api.example.com/v1"));
    assert_eq!(out["other"], json!("https://api.example.com/v2"));
    assert_eq!(out["max_tokens"], json!(1024));
    assert!(out.get("deepl_api_key").is_none());
    assert!(out.get("secret_key").is_none());
    assert!(out.get("access_key").is_none());
}

#[test]
fn diagnostics_redaction_short_sk_not_masked() {
    assert_eq!(redact_line("task-1 sk-1 ok"), "task-1 sk-1 ok");
}

#[test]
fn diagnostics_redaction_log_stats_counts_levels_and_redactions() {
    let lines = vec![
        "2026-01-01 INFO started".to_string(),
        format!("2026-01-01 WARN retry text={ASR_TEXT}"),
        "2026-01-01 ERROR E_TR_TIMEOUT".to_string(),
        "2026-01-01 DEBUG tick".to_string(),
    ];
    let st = log_stats(&lines);
    assert_eq!(
        st,
        LogStats {
            total_lines: 4,
            error: 1,
            warn: 1,
            info: 1,
            debug: 1,
            redacted_lines: 1
        }
    );
}

fn cfg_with_secrets() -> Value {
    let mut v = Config::default().as_value().clone();
    v["llm"]["backends"]["deepseek"]["api_key"] = json!(API_KEY);
    v["llm"]["backends"]["extra"] = json!({
        "kind": "openai_compat",
        "base_url": format!("https://user:{BEARER}@api.example.com/v1/"),
        "model": "m",
        "api_key": API_KEY,
    });
    v["hotwords"] = json!({"me": [{"src": ASR_TEXT, "dst": TR_TEXT}], "peer": []});
    v["background"] = json!({"pinned": ASR_TEXT, "auto": TR_TEXT});
    v["custom_note"] = json!(ASR_TEXT);
    v
}

#[test]
fn diagnostics_redaction_config_strips_secrets_and_text() {
    let v = cfg_with_secrets();
    let out = redact_config(&v);
    let s = out.to_string();
    assert_clean(&s);
    assert!(!s.contains("api_key"), "密钥键应被剥掉：{s}");
    assert!(out.get("hotwords").is_none());
    assert!(out.get("background").is_none());
    assert_eq!(out["custom_note"], json!(OMITTED));
    // 非敏感键保留
    assert!(out.get("listen").is_some());
    assert_eq!(
        out["llm"]["backends"]["deepseek"]["kind"],
        json!("deepseek")
    );
}

fn sample_input<'a>(cfg: &'a Value, logs: &'a [String]) -> DiagnosticInput<'a> {
    let mut ec = ErrorCounts::default();
    ec.record(ErrorCode::TrTimeout);
    ec.record(ErrorCode::TrTimeout);
    DiagnosticInput {
        app_version: "0.1.0",
        prompt_version: 3,
        config_schema_version: 2,
        device: DeviceSummary {
            tier: TierSummary::B,
            apple_silicon: true,
            memory_gb: 16,
            input_kind: DeviceKind::BuiltIn,
            output_kind: DeviceKind::Bluetooth,
            virtual_mic_present: true,
        },
        error_counts: ec,
        config: cfg,
        log_lines: logs,
    }
}

#[test]
fn diagnostics_redaction_bundle_has_no_text_or_secret() {
    let cfg = cfg_with_secrets();
    let logs = vec![
        format!("INFO text={ASR_TEXT}"),
        format!("INFO translated={TR_TEXT}"),
        format!("WARN Authorization: Bearer {BEARER}"),
        format!("INFO api_key={API_KEY}"),
    ];
    let b = DiagnosticBundle::build(sample_input(&cfg, &logs));
    let json = b.to_json();
    assert_clean(&json);
    assert!(json.contains("\"prompt_version\": 3"));
    assert!(json.contains("E_TR_TIMEOUT"));
    assert_eq!(b.error_counts.get(ErrorCode::TrTimeout), 2);
    assert_eq!(b.log_stats.redacted_lines, 4);
    // 顶层字段恰为清单
    let v: Value = serde_json::from_str(&json).unwrap();
    let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    let mut want = DiagnosticBundle::manifest().to_vec();
    want.sort_unstable();
    assert_eq!(keys, want);
}

#[test]
fn diagnostics_redaction_version_sanitized() {
    let cfg = json!({});
    let logs: Vec<String> = vec![];
    let mut i = sample_input(&cfg, &logs);
    i.app_version = "1.0 我的名字是张三";
    assert_eq!(DiagnosticBundle::build(i).app_version, "invalid");
}

// ---- regex/url 化后补充的边界用例（既有用例一条未改）----

#[test]
fn diagnostics_redaction_regexes_all_compile() {
    // 编译失败时 redact_line 会整行遮蔽（失败即关闭）；这里保证常量模式必然可编译。
    assert!(KEYED_RE.is_some());
    assert!(BEARER_RE.is_some());
    assert!(SK_RE.is_some());
    assert!(NEXT_URL_RE.is_some());
}

#[test]
fn diagnostics_redaction_case_insensitive_keys_and_bearer() {
    assert_eq!(
        redact_line("API_KEY=abc123XYZ x BEARER tok123"),
        "API_KEY=[REDACTED] x BEARER [REDACTED]"
    );
    assert_eq!(redact_line("Api-Key: abc123XYZ"), "Api-Key: [REDACTED]");
    assert_eq!(redact_line("COOKIE: a=b; c=d"), "COOKIE: [REDACTED]");
    // sk- 区分大小写（与旧版一致）
    assert_eq!(redact_line("SK-abcdefgh1234"), "SK-abcdefgh1234");
    // 仅 ASCII 大小写折叠：KELVIN SIGN 不当作 k
    let l = "\u{212A}EY=abc";
    assert_eq!(redact_line(l), l);
}

#[test]
fn diagnostics_redaction_cjk_adjacent_boundaries() {
    // 键、sk- 紧邻中文：中文算非词字符，仍是合法边界
    assert_eq!(redact_line("识别key=abc密码 ok"), "识别key=[REDACTED] ok");
    assert_eq!(redact_line("密钥sk-abcdefgh1234 ok"), "密钥[REDACTED] ok");
    assert!(!redact_line("文本：text=你好世界").contains("你好世界"));
    // 词内不算边界
    assert_eq!(
        redact_line("monkey=1 xsk-abcdefgh1234"),
        "monkey=1 xsk-abcdefgh1234"
    );
}

#[test]
fn diagnostics_redaction_overlapping_and_adjacent_matches() {
    assert_eq!(
        redact_line("token=abc token=def"),
        "token=[REDACTED] token=[REDACTED]"
    );
    assert_eq!(
        redact_line("authorization=Bearer x token=y"),
        "authorization=[REDACTED]"
    );
    assert_eq!(
        redact_line(r#"text="a" key=b"#),
        r#"text="[REDACTED]" key=[REDACTED]"#
    );
    assert_eq!(
        redact_line("sk-aaaaaaaa sk-bbbbbbbb"),
        "[REDACTED] [REDACTED]"
    );
    assert_eq!(
        redact_line("a http://u:p@h1/x and ftp://c:d@h2/y"),
        "a http://[REDACTED]@h1/x and ftp://[REDACTED]@h2/y"
    );
}

#[test]
fn diagnostics_redaction_empty_values_untouched() {
    assert_eq!(redact_line(r#"text="" ms=5"#), r#"text="" ms=5"#);
    assert_eq!(redact_line("key= "), "key= ");
    assert_eq!(redact_line("key="), "key=");
}
