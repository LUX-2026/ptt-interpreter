use std::io::Read as _;

use ptt_core::diagnostics::ErrorCounts;
use ptt_core::{Config, ErrorCode};
use serde_json::json;

use super::*;
use crate::composition::privacy_svc::{build_diagnostics, DiagContext};

const ASR_TEXT: &str = "我们下周三下午三点和客户讨论报价";
const TR_TEXT: &str = "Let us discuss the quotation with the client on Wednesday";
const API_KEY: &str = "sk-DIAG-SECRET-abcdef123456";
const HOTWORD: &str = "机密词汇XYZ";
const PHRASE: &str = "常用语里的私密句子";
const BG: &str = "会议背景里的商业机密";
const USER: &str = "zhangsan-secret-name";
const DEVICE: &str = "张三的AirPods Pro";

fn log(level: &str, ts: &str, fields: &str) -> String {
    format!(r#"{{"timestamp":"{ts}","level":"{level}","fields":{fields},"target":"ptt::speak"}}"#)
}

/// 构造一份“处处有泄露诱饵”的采集结果：配置、日志（含白名单外字段/message 夹带）、采集侧自由文本。
fn hostile() -> Collected {
    let mut v = Config::default().as_value().clone();
    v["llm"]["backends"]["deepseek"]["api_key"] = json!(API_KEY);
    v["hotwords"]["peer"] = json!([{ "term": HOTWORD }]);
    v["background"]["fixed"] = json!(BG);
    v["speak"]["phrases"] = json!([{ "id": "p1", "label": "l", "text": PHRASE }]);
    let cfg = Config::from_value(v).expect("cfg");
    let mut counts = ErrorCounts::default();
    counts.record(ErrorCode::TrTimeout);
    let lines = vec![
        log(
            "INFO",
            "2026-11-06T10:00:00Z",
            &format!(r#"{{"message":"m","text":"{ASR_TEXT}","translated":"{TR_TEXT}"}}"#),
        ),
        log(
            "WARN",
            "2026-11-06T10:00:01Z",
            &format!(r#"{{"message":"open /Users/{USER}/x failed api_key={API_KEY}"}}"#),
        ),
        log(
            "INFO",
            "2026-11-06T10:00:02Z",
            r#"{"message":"latency","stage":"latency_translate","utt":1,"ms":321}"#,
        ),
    ];
    let bundle = build_diagnostics(
        &cfg,
        DiagContext {
            app_version: "0.1.0",
            prompt_version: 1,
            memory_gb: 16,
            apple_silicon: true,
            tier: Some("B"),
            devices: &[],
            virtual_mic_present: true,
            error_counts: counts,
            log_lines: &lines,
        },
    );
    let mut sec = Section::new("音频设备");
    sec.row("默认输入", format!("{DEVICE} /Users/{USER}/a"));
    Collected {
        generated_at: "2026-11-06 10:00:00".into(),
        app_version: "0.1.0".into(),
        findings: vec![Finding::new(
            "x",
            Level::Bad,
            "测试项",
            &format!("text={ASR_TEXT}"),
            Some("下一步"),
        )],
        sections: vec![sec],
        bundle,
        config: cfg.as_value().clone(),
        // 最新在前
        log_lines_newest_first: lines.into_iter().rev().collect(),
        pack_plan: None,
    }
}

fn read_zip(path: &Path) -> Vec<(String, String)> {
    let f = std::fs::File::open(path).expect("open zip");
    let mut z = zip::ZipArchive::new(f).expect("zip");
    (0..z.len())
        .map(|i| {
            let mut e = z.by_index(i).expect("entry");
            let mut s = String::new();
            e.read_to_string(&mut s).expect("utf8");
            (e.name().map(|n| n.into_owned()).unwrap_or_default(), s)
        })
        .collect()
}

#[test]
fn package_files_exist_and_zip_roundtrips() {
    let d = tempfile::tempdir().expect("tmp");
    let p = assemble(hostile());
    let names: Vec<&str> = p.files.iter().map(|(n, _)| n.as_str()).collect();
    for must in ["诊断摘要.md", "bundle.json", "日志.txt", "体检结论.json"] {
        assert!(names.contains(&must), "缺 {must}: {names:?}");
    }
    let path = write_zip(d.path(), &p.files, "0.1.0", "20261106-100000", false).expect("zip");
    assert!(path
        .to_string_lossy()
        .ends_with("同传箱诊断包-v0.1.0-20261106-100000.zip"));
    let back = read_zip(&path);
    assert_eq!(back.len(), 4);
    let md = &back.iter().find(|(n, _)| n == "诊断摘要.md").expect("md").1;
    assert!(md.starts_with("# 同传箱 诊断摘要"), "{md}");
    assert!(md.contains("latency_translate"), "延迟表应含翻译阶段：{md}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "诊断包权限须为 0600");
    }
}

/// 隐私红线（任务书）：假密钥/假识别文本/假热词/假用户名从任何入口进来，zip 内任何文件都不得含有。
#[test]
fn zip_never_contains_secrets_recognized_text_hotwords_or_user_names() {
    let d = tempfile::tempdir().expect("tmp");
    let p = assemble(hostile());
    let path = write_zip(d.path(), &p.files, "0.1.0", "t", false).expect("zip");
    for (name, text) in read_zip(&path) {
        for bad in [
            API_KEY,
            "DIAG-SECRET",
            ASR_TEXT,
            TR_TEXT,
            HOTWORD,
            PHRASE,
            BG,
            USER,
        ] {
            assert!(!text.contains(bad), "{name} 泄露 {bad:?}：\n{text}");
        }
    }
    // 摘要里只留“条数”。
    let md = String::from_utf8(p.files[0].1.clone()).expect("utf8");
    assert!(
        md.contains("已省略的内容") && md.contains("hotwords"),
        "{md}"
    );
}

#[test]
fn old_zips_are_pruned_to_keep_limit() {
    let d = tempfile::tempdir().expect("tmp");
    let p = assemble(hostile());
    let dir = d.path().join(DIAG_DIR);
    for i in 0..(KEEP_ZIPS + 3) {
        write_zip(&dir, &p.files, "0.1.0", &format!("2026110{i}-000000"), true).expect("zip");
    }
    let n = std::fs::read_dir(&dir).expect("dir").count();
    assert_eq!(n, KEEP_ZIPS);
}

#[test]
fn user_visible_dir_is_never_pruned_and_fallback_is_private_dir() {
    let d = tempfile::tempdir().expect("tmp");
    let dl = tempfile::tempdir().expect("dl");
    let p = assemble(hostile());
    for i in 0..(KEEP_ZIPS + 3) {
        write_zip(dl.path(), &p.files, "0.1.0", &format!("2026110{i}"), false).expect("zip");
    }
    assert_eq!(
        std::fs::read_dir(dl.path()).expect("dir").count(),
        KEEP_ZIPS + 3
    );
    let (dir, fallback) = pick_export_dir(Some(dl.path().to_path_buf()), d.path());
    assert!(!fallback && dir == dl.path());
    let (dir, fallback) = pick_export_dir(None, d.path());
    assert!(fallback && dir.ends_with(DIAG_DIR));
    let (_, fallback) = pick_export_dir(Some(d.path().join("nope")), d.path());
    assert!(fallback, "不存在的下载目录回落");
}

#[test]
fn findings_are_sorted_problems_first_and_overall_is_worst() {
    let p = assemble(hostile());
    assert_eq!(p.overall, Level::Bad);
    assert_eq!(p.findings[0].level, Level::Bad);
}
