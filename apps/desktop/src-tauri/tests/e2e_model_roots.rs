//! 模型根注入后的外环验收：供给、自测、设备状态必须消费同一份注入根，不再各自从
//! `data_dir` / `.cache/models` 重新解析。
//!
//! 本测试故意只给模型根一个**空**目录：若任一消费者仍自拼路径（开发机 `.cache/models` 有真模型），
//! 它会看到“模型完整”，断言转红。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use common::*;

use ptt_app::dto::SelfCheckId;
use ptt_platform::mock::MockHandles;

use serde_json::json;
use tauri::Manager;

use ptt_app::listen::fakes::wait_until;

#[tokio::test]
async fn e2e_model_roots_injected_root_drives_supply_banner_and_selftest() {
    let models = tempfile::tempdir().unwrap();
    let r = rig(Opts {
        model_root: Some(models.path().to_path_buf()),
        grant_mic: true,
        // 入口判定按四项地基取卡：系统声音也要满足，才轮到模型卡（票 22）。
        before_compose_mock: Some(std::sync::Arc::new(|m: &MockHandles| {
            m.perms.set_state(
                ptt_platform::PermKind::SystemAudio,
                ptt_platform::PermState::Granted,
            );
        })),
        patch: json!({"onboarding": {"guided": true, "done": true, "pending": ["models"]}}),
        ..Opts::default()
    })
    .await;
    let svc = r.root.state.services();

    // 注入根就是唯一模型根；供给安装目录与它同源（不再另拼 `.cache/models`）。
    assert_eq!(svc.model_root(), models.path(), "Services 未采用注入根");
    assert_eq!(
        svc.models.install_dir(),
        models.path(),
        "模型供给安装目录未采用注入根"
    );

    // 缺项横幅读注入根（空目录 = 缺模型）。
    assert!(
        wait_until(5, || r
            .root
            .state
            .tray_state()
            .banner
            .is_some_and(|b| b.kind == ptt_app::quick::BannerKind::Model))
        .await,
        "空模型根应报缺模型横幅"
    );

    // 自测解释的模型事实读注入根；开发缓存里的真模型不得冒充已就绪。
    let explain = svc.selftest.get().expect("组合根应装配自测服务").explain();
    let asr = explain
        .stages
        .iter()
        .find(|s| s.stage == "asr_tr")
        .expect("自测解释应有识别与翻译阶段");
    assert!(
        asr.evidence
            .iter()
            .any(|e| e.contains("语音模型：缺失或损坏")),
        "自测模型事实未读注入根：{:?}",
        asr.evidence
    );

    // 一键自检（设备状态同源）也读注入根。
    let app = tauri::test::mock_app();
    app.manage(r.root.state.clone());
    let items = ptt_app::ipc_settings::run_self_check(app.state())
        .await
        .expect("自检命令应有白话答复");
    let models_item = items
        .iter()
        .find(|i| i.id == SelfCheckId::Models)
        .expect("自检应含模型项");
    assert!(!models_item.ok, "自检模型项未读注入根：{:?}", models_item);

    r.shutdown();
}
