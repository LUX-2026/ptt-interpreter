//! 组合根装配测试·诊断包：真实装配的 `AppState`（真实配置服务/自测服务/模型供给）+ 本机真实平台服务（权限/设备/磁盘）
//! 采集 → 装配 → 打 zip。断言：包里有结论、各阶段依据；任何文件都不含配置里的假密钥/假热词。
//! 设 `PTT_DIAG_OUT=<目录>` 时把这份真实导出的 zip 留在该目录（人工真机验证取证用）。夹具见 common/mod.rs。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use common::*;

use std::io::Read as _;

use ptt_app::composition::diag_svc::{assemble, write_zip};
use serde_json::json;

const FAKE_KEY: &str = "sk-E2E-DIAG-SECRET-0123456789";
const FAKE_HOTWORD: &str = "端到端机密热词";

#[tokio::test]
async fn e2e_wiring_diagnostics_export_is_useful_and_leaks_nothing() {
    let r = rig(Opts {
        patch: json!({
            "llm": { "backends": { "deepseek": { "api_key": FAKE_KEY } } },
            "hotwords": { "peer": [{ "term": FAKE_HOTWORD }] }
        }),
        ..Opts::default()
    })
    .await;
    let app = tauri::test::mock_app();
    let state = r.root.state.clone();
    let collected = {
        let handle = app.handle().clone();
        tokio::task::spawn_blocking(move || {
            ptt_app::ipc_diag::collect_blocking(&handle, &state, "unavailable")
        })
        .await
        .unwrap()
        .unwrap()
    };
    let pkg = assemble(collected);
    let out = std::env::var("PTT_DIAG_OUT")
        .ok()
        .map(std::path::PathBuf::from);
    let tmp = tempfile::tempdir().unwrap();
    let dir = out.as_deref().unwrap_or(tmp.path());
    let path = write_zip(dir, &pkg.files, env!("CARGO_PKG_VERSION"), "e2e", false).unwrap();

    let mut z = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    let mut md = String::new();
    for i in 0..z.len() {
        let mut e = z.by_index(i).unwrap();
        let mut s = String::new();
        e.read_to_string(&mut s).unwrap();
        let name = e.name().unwrap().into_owned();
        for bad in [FAKE_KEY, "E2E-DIAG-SECRET", FAKE_HOTWORD] {
            assert!(!s.contains(bad), "{name} 泄露 {bad}");
        }
        if name == "诊断摘要.md" {
            md = s;
        }
    }
    assert!(md.starts_with("# 同传箱 诊断摘要"), "{md}");
    for must in [
        "## 结论 / 疑似问题",
        "## 全部检查项",
        "系统与应用",
        "运行状态",
        "窗口与开关",
        "音频设备",
        "语音模型",
        "安装包与模型计划",
        "自测五阶段",
        "各阶段延迟",
        "错误与告警",
        "最近管线事件时序",
        "已省略的内容",
    ] {
        assert!(md.contains(must), "摘要缺 {must}：\n{md}");
    }
    // 自测还没跑过：必须如实写“还没测”，并给出怎么做，不冒充通过。
    assert!(md.contains("还没测"), "{md}");

    // 验收 41：诊断报告要说明包型、计划与每槽来源；这一节只放清单 id / 固定枚举，不放绝对路径。
    let section = md
        .split("## 安装包与模型计划")
        .nth(1)
        .and_then(|s| s.split("\n## ").next())
        .unwrap_or_else(|| panic!("摘要缺「安装包与模型计划」一节：\n{md}"));
    for must in ["安装包类型", "模型计划", "来源", "状态"] {
        assert!(section.contains(must), "包/计划节缺 {must}：\n{section}");
    }
    assert!(
        section.contains("bundled") || section.contains("user"),
        "每槽必须给出 bundled/user 来源：\n{section}"
    );
    assert!(
        !section.contains('/') && !section.contains('\\'),
        "包/计划节不得出现绝对路径：\n{section}"
    );
}

/// 20b：诊断走 `plan_svc::effective`，最小包的持久化计划决定 `pack_plan` 的计划名与槽。
#[tokio::test]
async fn e2e_diag_pack_plan_follows_persisted_minimal_plan() {
    let r = rig(Opts {
        patch: json!({ "models": { "plan": "minimal" } }),
        ..Opts::default()
    })
    .await;
    let app = tauri::test::mock_app();
    let state = r.root.state.clone();
    let collected = {
        let handle = app.handle().clone();
        tokio::task::spawn_blocking(move || {
            ptt_app::ipc_diag::collect_blocking(&handle, &state, "unavailable")
        })
        .await
        .unwrap()
        .unwrap()
    };
    let plan = collected.pack_plan.expect("应有 pack_plan");
    assert_eq!(plan.plan, ptt_app::dto::PlanNameDto::Minimal);
    let slots: Vec<&str> = plan.slots.iter().map(|s| s.slot.as_str()).collect();
    assert_eq!(slots.len(), 4, "最小计划应为 4 槽：{slots:?}");
    for must in ["vad", "asr", "punct", "speaker"] {
        assert!(slots.contains(&must), "最小计划缺 {must}：{slots:?}");
    }
    for absent in ["asr_stream", "tts_zh", "tts_en"] {
        assert!(
            !slots.contains(&absent),
            "最小计划不应含 {absent}：{slots:?}"
        );
    }
}
