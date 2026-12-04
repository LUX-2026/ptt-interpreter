use super::*;

#[test]
fn diagnostics_strip_url_behaviour() {
    // 非 URL 原样
    assert_eq!(strip_url("not a url"), "not a url");
    assert_eq!(strip_url("localhost:11434/v1"), "localhost:11434/v1");
    assert_eq!(
        strip_url("https://u:pw@api.example.com/v1?key=abc#f"),
        "https://api.example.com/v1"
    );
    assert_eq!(
        strip_url("http://[::1]:11434/v1?x=1"),
        "http://[::1]:11434/v1"
    );
    // Url 规范化：空路径补 `/`（语义等价）
    assert_eq!(
        strip_url("https://api.example.com"),
        "https://api.example.com/"
    );
    // 幂等
    let once = strip_url("https://U:pw@API.example.com:443/a/../v1/?k=1");
    assert_eq!(strip_url(&once), once);
    assert!(!once.contains("pw") && !once.contains("k=1"));
}

#[test]
fn diagnostics_strip_url_unparsable_falls_back_closed() {
    // 含 "://" 但 Url::parse 失败：不得原样放过 userinfo/query
    let out = strip_url("see x://u:pw@h.example.com/p?key=abc#f");
    // 安全评审后更严：不再“挽救”（旧兜底会放过 `u:p/w@h` 一类），整串占位；仍满足本条“不放过 userinfo/query”。
    assert_eq!(out, REDACTED);
    assert!(!out.contains("pw") && !out.contains("key=abc"));
    let out = strip_url("http://user@/x?k=secret");
    assert!(!out.contains("secret") && !out.contains("user"), "{out}");
}

// ---- 安全评审修复（旧版即有的脱敏漏洞）：先红后绿 ----

#[test]
fn diagnostics_redaction_strip_url_unparsable_never_salvages() {
    // Url::parse 失败（端口非法等）：不尝试挽救，整串占位。
    for s in [
        "https://u:PWONE/PWTWO@h/v1",
        "https://u:pa?PWTWO@h/v1",
        "https://u:pa#PWTWO@h/v1",
        "see https://x/?a=PWONE then",
    ] {
        let out = strip_url(s);
        assert_eq!(out, REDACTED, "{s}");
    }
    // 解析成功但路径里仍带 `@`（`u:1/PWTWO@h` 被当成 host=u port=1）：同样不放过。
    let out = strip_url("https://u:1/PWTWO@h/v1");
    assert!(!out.contains("PWTWO"), "{out}");
    // 幂等
    assert_eq!(strip_url(&out), out);
    // 诊断包 config 同受益
    let v = json!({"base_url": "https://u:PWONE/PWTWO@h/v1"});
    let s = redact_config(&v).to_string();
    assert!(!s.contains("PWONE") && !s.contains("PWTWO"), "{s}");
}

#[test]
fn diagnostics_redaction_userinfo_with_space_quote_slash() {
    for l in [
        "GET https://u:SEKR ET@h/ ok",
        "GET https://u:SEKR\"ET@h/ ok",
        "GET https://u:SEKRET/x@h/ ok",
        "GET https://u:SE'KR ET@h/ ok",
        "GET https://u:a@b:c@h/ ok",
        "GET https://u:SE://KRET@h/ ok",
    ] {
        let out = redact_line(l);
        for bad in ["SEKR", "ET@", "KRET", "SE'", "a@b", "SE:"] {
            assert!(!out.contains(bad), "泄露 {bad:?}：{out:?} <- {l:?}");
        }
        assert!(out.contains("://[REDACTED]@h/"), "{out:?}");
    }
    // 既有行为：两个 URL 分别遮蔽
    assert_eq!(
        redact_line("a http://u:p@h1/x and ftp://c:d@h2/y"),
        "a http://[REDACTED]@h1/x and ftp://[REDACTED]@h2/y"
    );
    // 无 userinfo 的 URL 不变
    assert_eq!(
        redact_line("GET https://api.example.com/v1/chat ok"),
        "GET https://api.example.com/v1/chat ok"
    );
}

#[test]
fn diagnostics_redaction_camel_case_and_new_secret_words() {
    for k in [
        "accessToken",
        "clientSecret",
        "secretAccessKey",
        "apiKey",
        "APIKey",
        "refreshToken",
        "myCredentials",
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
        "db_pwd",
        "x-auth",
        "aws_session",
    ] {
        assert!(is_secret_key(k), "is_secret_key 应命中 {k}");
    }
    for k in [
        "sessionId",
        "maxTokens",
        "tokenCount",
        "hotkeys",
        "monkey",
        "session_id",
    ] {
        assert!(!is_secret_key(k), "不应误伤 {k}");
    }
    assert!(!is_secret_path("link.cloud.gemini.auth"));
    assert!(is_secret_path("auth"));
    assert!(is_secret_path("link.cloud.gemini.api_key"));
    assert!(is_secret_path("link.cloud.doubao.app_key"));
    assert!(is_secret_path("link.cloud.doubao.access_key"));
    let cfg_red = redact_config(&json!({
        "link": {
            "cloud": {
                "gemini": { "auth": "api_key", "api_key": "gem-secret-xyz" },
                "doubao": { "api_key": "db-api", "app_key": "db-app", "access_key": "db-acc" }
            }
        }
    }));
    assert_eq!(cfg_red["link"]["cloud"]["gemini"]["auth"], json!("api_key"));
    assert!(cfg_red["link"]["cloud"]["gemini"].get("api_key").is_none());
    assert!(cfg_red["link"]["cloud"]["doubao"].get("api_key").is_none());
    assert!(cfg_red["link"]["cloud"]["doubao"].get("app_key").is_none());
    assert!(cfg_red["link"]["cloud"]["doubao"]
        .get("access_key")
        .is_none());
    for k in [
        "accessToken",
        "clientSecret",
        "secretAccessKey",
        "pwd",
        "passphrase",
        "credential",
        "credentials",
        "auth",
        "sig",
        "signature",
        "sessionid",
        "session",
        "myCredentials",
        "dbPwd",
    ] {
        for l in [
            format!("INFO {k}=VALUEXYZ1 ok"),
            format!(r#"INFO {{"{k}":"VALUEXYZ1"}}"#),
            format!("INFO {k}: VALUEXYZ1"),
        ] {
            let out = redact_line(&l);
            assert!(!out.contains("VALUEXYZ1"), "泄露：{out:?}");
        }
    }
    // 误伤保护：计数/普通词不动
    let l = "INFO tokens=35 maxTokens=1024 tokenCount=3 hotkeys=2 monkey=1 sessions=2 session_id=ab123 authors=3";
    assert_eq!(redact_line(l), l);
    // 配置：camelCase 密钥键被剔除
    let v = json!({"accessToken": "VALUEXYZ1", "clientSecret": "VALUEXYZ1",
        "secretAccessKey": "VALUEXYZ1", "max_tokens": 5, "sessionCount": 2});
    let out = redact_config(&v);
    assert!(!out.to_string().contains("VALUEXYZ1"), "{out}");
    assert_eq!(out["max_tokens"], json!(5));
    assert_eq!(out["sessionCount"], json!(2));
}

#[test]
fn diagnostics_redaction_secret_bool_flag_kept_in_config() {
    // `no_save_session` 末段是 session（密钥词），但布尔值不可能携带密钥，诊断包保留它。
    let v = json!({"privacy": {"no_save_session": true, "session": "VALUEXYZ1"}});
    let out = redact_config(&v);
    assert_eq!(out["privacy"]["no_save_session"], json!(true));
    assert!(out["privacy"].get("session").is_none());
}

#[test]
fn diagnostics_redaction_more_text_keys_and_suffix_rules() {
    let secretish = "你好 世界 hello world";
    for k in [
        "msg",
        "message",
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
        // 后缀规则
        "foo_text",
        "bar_message",
        "error-text",
        "userMessage",
        "asrText",
    ] {
        let out = redact_line(&format!("INFO {k}={secretish}"));
        assert!(
            !out.contains("hello") && !out.contains("世界"),
            "泄露 {k}：{out:?}"
        );
        let out = redact_line(&format!(r#"INFO {{"{k}":"{secretish}"}}"#));
        // JSON 形态下 `message` 键故意不当文本键（见下），其余必须遮蔽
        if k != "message" {
            assert!(!out.contains("hello"), "泄露 {k}（JSON）：{out:?}");
        }
    }
    // 取舍：不误伤合理的普通字段名
    let l = "INFO message_count=3 result_count=2 segments=4 inputs=1 outputs=2 texts=5 mic_segment_max_s=30 context=4";
    assert_eq!(redact_line(l), l);
    // tracing JSON 的 `"message":"…"` 正文必须保留（logging.rs 依赖），正文里的密钥形态仍被内层规则遮蔽
    let l = r#"{"fields":{"message":"tray action failed"},"target":"ptt::app"}"#;
    assert_eq!(redact_line(l), l);
    let out = redact_line(
        r#"{"fields":{"message":"got sk-abcdefghijkl and Bearer tokVALUE1 and text=你好 世界"}}"#,
    );
    for bad in ["abcdefghijkl", "tokVALUE1", "你好", "世界"] {
        assert!(!out.contains(bad), "{out}");
    }
    // 非 JSON 的 `message=…` 整行遮蔽
    assert!(!redact_line("WARN message=hello world again").contains("again"));
}

#[test]
fn diagnostics_redaction_fullwidth_and_tab_separators() {
    for l in [
        "INFO API_KEY\t=VALUEXYZ1",
        "INFO API_KEY =\tVALUEXYZ1",
        "INFO api_key：VALUEXYZ1",
        "INFO api_key＝VALUEXYZ1",
        "INFO api_key ： VALUEXYZ1",
        "INFO token\t:\tVALUEXYZ1 ok",
    ] {
        let out = redact_line(l);
        assert!(!out.contains("VALUEXYZ1"), "泄露：{out:?} <- {l:?}");
    }
    for l in [
        "INFO text:\thello world",
        "INFO text：hello world",
        "INFO text＝hello world",
        "INFO text\t=\thello world",
        "INFO text=\thello world",
    ] {
        let out = redact_line(l);
        assert!(!out.contains("hello"), "泄露：{out:?} <- {l:?}");
    }
    // 整行键值首字符排除含 tab：`text=\t` 后面不是空值
    assert_eq!(redact_line("INFO text=\t"), "INFO text=\t");
}

#[test]
fn diagnostics_redaction_bearer_variants() {
    for l in [
        "H Bearer\tVALUEXYZ1 ok",
        "H Bearer  VALUEXYZ1 ok",
        "H bearer \t VALUEXYZ1 ok",
        "H token=Bearer VALUEXYZ1 ok",
        "H api_key=Bearer  VALUEXYZ1 ok",
        r#"H {"x":"Bearer VALUEXYZ1"}"#,
        "H Authorization: Bearer\tVALUEXYZ1",
        "H password=Bearer\tVALUEXYZ1",
    ] {
        let out = redact_line(l);
        assert!(!out.contains("VALUEXYZ1"), "泄露：{out:?} <- {l:?}");
    }
    // 既有：整串占位不重复叠加
    assert_eq!(redact_line("Bearer [REDACTED] x"), "Bearer [REDACTED] x");
}

#[test]
fn diagnostics_redaction_sk_wider_charset() {
    for l in [
        "k sk-proj-abc.XYZ.QRS ok",
        "k sk-abcd+EFGH1234 ok",
        "k sk-abcd/EFGH=1234== ok",
        "k sk-ant-api03-AbC_dEf.gHi+jKl/mNo= ok",
    ] {
        let out = redact_line(l);
        assert_eq!(out, "k [REDACTED] ok", "{l:?}");
    }
    assert_eq!(redact_line("task-1 sk-1 ok"), "task-1 sk-1 ok");
}

#[test]
fn diagnostics_redaction_tracing_json_message_bodies() {
    // logging.rs 的行形态：tracing JSON，`fields.message` 是自由文本。正文里的密钥形态必须被遮蔽，
    // 无敏感内容的正文保持可读。
    let wrap = |m: &str| {
        format!(
            r#"{{"timestamp":"2026-10-27T00:00:00Z","level":"WARN","fields":{{"message":"{m}"}},"target":"ptt::app"}}"#
        )
    };
    for (m, bad) in [
        (
            "request failed Authorization: Bearer abcdef123456",
            "abcdef123456",
        ),
        ("url https://user:hunter2@example.com/v1", "hunter2"),
        (r#"url https://u:SEKR\"ET@h/v1"#, "SEKR"),
        ("url https://u:SEKR ET@h/v1", "SEKR"),
        ("got sk-proj-abc.DEF.ghijk in message", "abc.DEF"),
        ("retry token=Bearer  hunter2 now", "hunter2"),
        ("cfg accessToken=hunter2 ok", "hunter2"),
        ("cfg api_key：hunter2 ok", "hunter2"),
        ("asr text=你好 世界 完了", "世界"),
        ("asr text:\t你好 世界 完了", "世界"),
        ("cfg x_text=你好 世界 完了", "世界"),
    ] {
        let out = redact_line(&wrap(m));
        assert!(!out.contains(bad), "泄露 {bad:?}：{out}");
        assert!(out.contains(REDACTED), "{out}");
    }
    let plain = wrap("tray action failed");
    assert_eq!(redact_line(&plain), plain);
}
#[test]
fn diagnostics_redaction_config_keys_are_sanitized_too() {
    let secret_name = "sk-abcdefghij1234";
    let mut backends = Map::new();
    for name in [
        secret_name,
        "我的后端",
        "我的后端2",
        &"a".repeat(100),
        "ok_name",
        "https://u:PWONE@h/",
    ] {
        backends.insert(name.to_string(), json!({"kind": "openai_compat"}));
    }
    let v = json!({"llm": {"backends": Value::Object(backends)}});
    let out = redact_config(&v);
    let s = out.to_string();
    for bad in [secret_name, "abcdefghij1234", "我的后端", "PWONE"] {
        assert!(!s.contains(bad), "泄露 {bad:?}：{s}");
    }
    let be = out["llm"]["backends"].as_object().expect("obj");
    assert!(be.contains_key("ok_name"));
    // 冲突不丢条目：两个非 ASCII 名都保留（带序号区分）
    assert_eq!(be.len(), 6, "{be:?}");
}
