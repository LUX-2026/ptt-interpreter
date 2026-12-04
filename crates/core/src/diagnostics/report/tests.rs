use super::*;
use serde_json::json;

const ASR_TEXT: &str = "我们下周三下午三点和客户讨论报价";
const TR_TEXT: &str = "Let us discuss the quotation with the client on Wednesday";
const API_KEY: &str = "sk-abcdef1234567890ZZZZ";
const BEARER: &str = "tok_live_9f8e7d6c5b4a";
const HOTWORD: &str = "超级机密热词";
const USER: &str = "zhangsan-secret-name";

fn line(level: &str, ts: &str, fields: &str) -> String {
    format!(r#"{{"timestamp":"{ts}","level":"{level}","fields":{fields},"target":"ptt::speak"}}"#)
}

fn lat(ts: &str, stage: &str, utt: u64, ms: u64) -> String {
    line(
        "INFO",
        ts,
        &format!(r#"{{"message":"latency","stage":"{stage}","utt":{utt},"ms":{ms}}}"#),
    )
}

#[test]
fn digest_computes_percentiles_probe_errors_and_timeline() {
    let mut lines = Vec::new();
    for (i, ms) in [100u64, 200, 300, 400, 500, 600, 700, 800, 900, 1000]
        .iter()
        .enumerate()
    {
        lines.push(lat(
            &format!("2026-11-06T10:00:{i:02}Z"),
            "latency_translate",
            i as u64,
            *ms,
        ));
    }
    lines.push(line(
        "INFO",
        "2026-11-06T10:01:00Z",
        r#"{"message":"translate_test","event":"fail","ms":8000,"code":"E_TR_TIMEOUT","source":"settings"}"#,
    ));
    lines.push(line(
        "ERROR",
        "2026-11-06T10:02:00Z",
        r#"{"message":"asr failed","code":"E_ASR_FAIL"}"#,
    ));
    lines.push(line(
        "ERROR",
        "2026-11-06T10:03:00Z",
        r#"{"message":"asr failed","code":"E_ASR_FAIL"}"#,
    ));
    lines.push(line(
        "ERROR",
        "2026-11-06T10:04:00Z",
        r#"{"message":"panic","location":"/Users/zhangsan-secret-name/x/src/a.rs:10"}"#,
    ));
    lines.push("not json at all".into());
    let d = digest_logs(&lines);
    assert_eq!(d.lines, 15);
    assert_eq!(d.parsed, 14);
    let st = &d.stats[0];
    assert_eq!((st.n, st.p50, st.p95, st.max), (10, 500, 1000, 1000));
    let p = d.translate_probe.as_ref().expect("probe");
    assert!(!p.ok);
    assert_eq!(p.code.as_deref(), Some("E_TR_TIMEOUT"));
    assert_eq!(d.error_total, 3);
    assert_eq!(d.errors[0].what, "E_ASR_FAIL");
    assert_eq!(d.errors[0].count, 2);
    assert_eq!(d.panics.len(), 1);
    assert!(!d.panics[0].contains(USER), "{:?}", d.panics);
    assert!(d.timeline.len() <= 60 && d.timeline.last().is_some());
    let f = assess_digest(&d);
    assert!(f
        .iter()
        .any(|f| f.id == "translate_probe" && f.level == Level::Bad));
    assert!(f.iter().any(|f| f.id == "panic" && f.level == Level::Bad));
}

#[test]
fn no_probe_is_unknown_not_ok() {
    let d = digest_logs::<String>(&[]);
    let f = assess_digest(&d);
    assert_eq!(f[0].level, Level::Unknown);
}

#[test]
fn slow_stage_is_flagged_only_with_enough_samples() {
    let few: Vec<String> = (0..2)
        .map(|i| lat("2026-11-06T10:00:00Z", "latency_translate", i, 9000))
        .collect();
    assert!(assess_digest(&digest_logs(&few))
        .iter()
        .all(|f| !f.id.starts_with("slow:")));
    let many: Vec<String> = (0..5)
        .map(|i| lat("2026-11-06T10:00:00Z", "latency_translate", i, 9000))
        .collect();
    assert!(assess_digest(&digest_logs(&many))
        .iter()
        .any(|f| f.id == "slow:latency_translate"));
}

#[test]
fn count_dropped_reports_counts_only() {
    let cfg = json!({
        "hotwords": { "mine": [HOTWORD, "b"] },
        "quick": { "phrases": [{"text": ASR_TEXT}] },
        "meeting": { "background": "x" }
    });
    let c = count_dropped(&cfg);
    assert!(c.contains(&("hotwords".to_string(), 1)), "{c:?}");
    assert!(c.contains(&("quick.phrases".to_string(), 1)), "{c:?}");
    assert!(c.contains(&("meeting.background".to_string(), 1)), "{c:?}");
    let dump = format!("{c:?}");
    assert!(!dump.contains(HOTWORD) && !dump.contains(ASR_TEXT));
}

/// 隐私红线：假密钥/假识别文本/假用户名从任何入口进来，渲染结果都不得出现。
#[test]
fn rendered_markdown_never_contains_secrets_text_or_user_names() {
    let mut lines = vec![
        // 白名单外的字段（真实运行时在日志层就会被丢弃；这里模拟漏网：出口脱敏必须兜住）
        line(
            "INFO",
            "2026-11-06T10:00:00Z",
            &format!(
                r#"{{"message":"x","text":"{ASR_TEXT}","translated":"{TR_TEXT}","api_key":"{API_KEY}"}}"#
            ),
        ),
        // message 里夹带密钥形态
        line(
            "ERROR",
            "2026-11-06T10:00:01Z",
            &format!(
                r#"{{"message":"upstream said Authorization: Bearer {BEARER} and {API_KEY}"}}"#
            ),
        ),
        line(
            "WARN",
            "2026-11-06T10:00:02Z",
            &format!(r#"{{"message":"open /Users/{USER}/Library/x failed key={API_KEY}"}}"#),
        ),
        line(
            "ERROR",
            "2026-11-06T10:00:03Z",
            &format!(r#"{{"message":"panic","location":"/Users/{USER}/src/a.rs:1"}}"#),
        ),
    ];
    lines.push(lat("2026-11-06T10:00:04Z", "latency_asr_infer", 1, 50));
    let d = digest_logs(&lines);
    let mut findings = assess_digest(&d);
    // 调用方塞进来的自由文本（如设备名拼接失误）也要在出口被抹掉。
    findings.push(Finding::new(
        "x",
        Level::Warn,
        "t",
        &format!("text={ASR_TEXT} api_key={API_KEY} /Users/{USER}/a"),
        None,
    ));
    let cfg =
        json!({ "hotwords": [HOTWORD], "llm": { "backends": { "x": { "api_key": API_KEY } } } });
    let dropped = count_dropped(&cfg);
    let mut sec = Section::new("环境");
    sec.row("路径", format!("/Users/{USER}/Library"));
    let md = render_markdown(&Report {
        generated_at: "2026-11-06 10:00:00",
        app_version: "0.1.0",
        findings: &findings,
        sections: &[sec],
        digest: &d,
        dropped: &dropped,
    });
    for bad in [
        ASR_TEXT,
        TR_TEXT,
        API_KEY,
        BEARER,
        "abcdef1234567890",
        HOTWORD,
        USER,
    ] {
        assert!(!md.contains(bad), "泄露 {bad:?}：\n{md}");
    }
    assert!(md.contains("诊断摘要") && md.contains("疑似问题"));
}

#[test]
fn markdown_puts_problems_first_and_uses_text_tags() {
    let findings = vec![
        Finding::new("a", Level::Ok, "麦克风权限", "已授权", None),
        Finding::new("b", Level::Bad, "虚拟麦克风", "未安装", Some("去向导安装")),
    ];
    let d = LogDigest::default();
    let md = render_markdown(&Report {
        generated_at: "t",
        app_version: "0.1.0",
        findings: &findings,
        sections: &[],
        digest: &d,
        dropped: &[],
    });
    let head: Vec<&str> = md.lines().take(12).collect();
    assert!(
        head.iter()
            .any(|l| l.contains("[问题]") && l.contains("虚拟麦克风")),
        "{head:?}"
    );
    assert!(md.contains("建议：去向导安装"));
    assert_eq!(overall(&findings), Level::Bad);
}
