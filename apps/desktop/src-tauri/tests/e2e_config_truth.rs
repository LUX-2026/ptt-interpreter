//! 票 12：配置真值门禁（P-90…P-95）——真实 `compose()` + 临时 config + mock 平台，零网络、零真实 Key、不发声。
//!
//! 断言口径：
//! - 首启空配置走引导四步，每步把配置写回临时 `config.json`，重启读回一致；完成页判定（四项地基）
//!   与 `onboarding.done` 的写入口径一致；
//! - 中断重开 / 重看引导 / 只改一侧语言不覆盖已保存的另一侧与其它配置；
//! - 设置显示值（`get_config` 的脱敏视图）== 配置真值；改非默认值后读回 == 消费端（会话库语言、
//!   翻译路由器、确认期热键注册）；
//! - 切 `link.<dir>.scheme` 只写本方向、不改配置内容、另一方向不换腿（票 10 热切口径）。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use common::*;

use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use ptt_app::composition::cloud::ConnectorMaker;
use ptt_app::composition::config_svc::{mask_secrets, ConfigService, OnboardingUpdate};
use ptt_app::listen::fakes::wait_until;
use ptt_capability::wizard_steps::Foundations;
use ptt_link::error::LinkFailure;
use ptt_link::runtime::Connector;
use ptt_link::session::{BoxFuture, Transport, WireFrame};
use ptt_platform::{HotkeyService, PermKind, PermState, PermissionManager};
use serde_json::{json, Value};

fn get_config(r: &Rig) -> Value {
    mask_secrets(r.root.config().as_value())
}

fn disk_config(dir: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(dir.join("config.json")).unwrap()).unwrap()
}

fn get_path<'a>(v: &'a Value, path: &str) -> &'a Value {
    let mut cur = v;
    for part in path.split('.') {
        cur = &cur[part];
    }
    cur
}

fn onboard(r: &Rig, step: u8, done: bool, ai_choice: Option<&str>, done_steps: Vec<&str>) {
    r.root
        .state
        .services()
        .config
        .set_onboarding(&OnboardingUpdate {
            step,
            done,
            ai_choice: ai_choice.map(str::to_string),
            done_steps: done_steps.into_iter().map(str::to_string).collect(),
            later_steps: vec![],
            guided: Some(done),
            pending: None,
        })
        .unwrap();
}

/// 与 `lib/settings/ai/logic.ts::aiConfigured` 同口径：主后端存在，且是本地/系统翻译或已存 Key。
fn translate_configured(cfg: &ptt_core::Config) -> bool {
    let Some(name) = cfg.get_str("llm.tasks.translate.primary") else {
        return false;
    };
    let Some(backend) = cfg.get(&format!("llm.backends.{name}")) else {
        return false;
    };
    let kind = backend.get("kind").and_then(Value::as_str).unwrap_or("");
    if kind == "system_mt" || kind == "ollama" || kind == "lmstudio" {
        return true;
    }
    backend
        .get("api_key")
        .and_then(Value::as_str)
        .is_some_and(|k| !k.is_empty())
}

/// 完成页四项地基（与 `lib/wizard/flow.ts::foundationCompletion` 同一判据）。
fn foundations(r: &Rig, model_root: &Path) -> Foundations {
    let granted = |k: PermKind| {
        matches!(
            r.mock.perms.state(k),
            PermState::Granted | PermState::NotApplicable
        )
    };
    let cfg = r.root.config();
    Foundations {
        system_audio: granted(PermKind::SystemAudio),
        microphone: granted(PermKind::Microphone),
        translate: translate_configured(&cfg),
        models: !ptt_app::quick_banner::models_missing(model_root),
    }
}

fn assert_readback(dir: &Path, expected: &Value, what: &str) {
    let disk = disk_config(dir);
    assert_eq!(&disk, expected, "{what}：config.json 应已写回");
    let reopened = ConfigService::open(dir).unwrap();
    assert_eq!(
        reopened.get().as_value(),
        expected,
        "{what}：重启后从同一 config.json 读回应一致"
    );
}

// ───────────── 1. 首启空配置 → 引导四步 → 完成页 ─────────────

#[tokio::test]
async fn e2e_first_run_wizard_writes_back_and_completion_matches_config() {
    let config_dir = tempfile::tempdir().unwrap();
    let models = tempfile::tempdir().unwrap();
    std::fs::write(models.path().join("sense-voice.onnx"), b"x").unwrap();

    let r = rig(Opts {
        config_dir: Some(config_dir.path().to_path_buf()),
        model_root: Some(models.path().to_path_buf()),
        // 夹具默认写 `onboarding.done=true` 模拟“用过之后”；本用例要从空配置首启，显式覆盖回来。
        patch: json!({"onboarding": {"done": false, "step": 1, "done_steps": [], "later_steps": []}}),
        ..Opts::default()
    })
    .await;

    // 空配置首启：没完成引导，四项地基缺翻译。
    let cfg = r.root.config();
    assert!(!cfg.get_bool("onboarding.done").unwrap_or(false));
    assert!(!translate_configured(&cfg));
    assert!(!foundations(&r, models.path()).all_ok(true));
    assert_eq!(
        get_config(&r).get("onboarding").unwrap().get("step"),
        Some(&json!(1))
    );

    // 第 1 步 欢迎 → 第 2 步：当前步写回磁盘。
    onboard(&r, 2, false, None, vec![]);
    assert_readback(config_dir.path(), r.root.config().as_value(), "第 1 步");
    assert_eq!(
        disk_config(config_dir.path())["onboarding"]["step"],
        json!(2)
    );
    assert!(
        !foundations(&r, models.path()).all_ok(true),
        "第 1 步后仍缺翻译"
    );

    // 第 2 步 权限：系统声音 + 麦克风授予；只写进度，不覆盖其它配置。
    r.mock
        .perms
        .set_state(PermKind::SystemAudio, PermState::Granted);
    r.mock
        .perms
        .set_state(PermKind::Microphone, PermState::Granted);
    onboard(&r, 3, false, None, vec![]);
    assert_readback(config_dir.path(), r.root.config().as_value(), "第 2 步");
    assert!(
        !foundations(&r, models.path()).all_ok(true),
        "第 2 步后仍缺翻译"
    );

    // 第 3 步 翻译服务：写本机后端 + 路由，读回 == get_config == 消费端（本机免 Key 判据）。
    r.root
        .state
        .services()
        .config
        .set_patch(&json!({
            "llm": {
                "backends": {"wizard-local": {
                    "kind": "ollama",
                    "base_url": "http://127.0.0.1:11434/v1/",
                    "model": "qwen2.5"
                }},
                "tasks": {"translate": {"mode": "local", "primary": "wizard-local", "fallback": null}}
            }
        }))
        .unwrap();
    onboard(&r, 4, false, Some("local"), vec![]);
    r.root.state.config_changed(vec![
        "llm.tasks.translate.primary".into(),
        "onboarding.step".into(),
    ]);
    let cfg = r.root.config();
    assert!(translate_configured(&cfg));
    assert_eq!(
        get_config(&r)["llm"]["tasks"]["translate"]["primary"],
        json!("wizard-local")
    );
    assert_readback(config_dir.path(), cfg.as_value(), "第 3 步");
    let f = foundations(&r, models.path());
    assert!(f.all_ok(true), "翻译保存后四项地基应全通：{f:?}");
    assert!(
        !cfg.get_bool("onboarding.done").unwrap_or(false),
        "完成页尚未点完成，不得提前写 done"
    );

    // 第 4 步 语言对：非中英语言对写回；完成页判定仍为可开会。
    r.root
        .state
        .services()
        .config
        .set_patch(&json!({"lang": {"mine": "ja", "peer": "fr", "per_sentence": false}}))
        .unwrap();
    assert_readback(config_dir.path(), r.root.config().as_value(), "第 4 步");
    assert_eq!(get_config(&r)["lang"]["mine"], json!("ja"));
    assert_eq!(get_config(&r)["lang"]["peer"], json!("fr"));
    assert!(foundations(&r, models.path()).all_ok(true));

    // 完成：写 done=true → 重启后仍完成，采集闸放行。
    onboard(&r, 4, true, Some("local"), vec!["ai"]);
    assert_readback(config_dir.path(), r.root.config().as_value(), "完成页");
    assert!(r.root.state.services().config.onboarding_done());
    assert!(ptt_app::onboarding_runtime::released(
        &r.root.config(),
        false
    ));
    assert_eq!(get_config(&r)["onboarding"]["done"], json!(true));
    r.shutdown();
}

// ───────────── 2. 中断重开 / 重看引导 / 只改一侧语言 ─────────────

#[tokio::test]
async fn e2e_resume_and_one_side_language_do_not_overwrite_saved_config() {
    let config_dir = tempfile::tempdir().unwrap();
    {
        let r = rig(Opts {
            config_dir: Some(config_dir.path().to_path_buf()),
            ..Opts::default()
        })
        .await;
        r.root
            .state
            .services()
            .config
            .set_patch(&json!({
                "lang": {"mine": "ja", "peer": "fr", "per_sentence": false},
                "subtitle": {"font_size": 22},
                "hotkeys": {"confirm_send": "Ctrl+Alt+K", "confirm_discard": "Ctrl+Alt+J", "confirm_retranslate": "Ctrl+Alt+O"}
            }))
            .unwrap();
        onboard(&r, 3, false, Some("cloud"), vec!["ai"]);
        assert_readback(config_dir.path(), r.root.config().as_value(), "中断前");
        r.shutdown();
    }

    // 模拟重启：同一 config.json 重新 compose；引导进度与另一侧语言都还在。
    let r = rig(Opts {
        config_dir: Some(config_dir.path().to_path_buf()),
        ..Opts::default()
    })
    .await;
    let cfg = r.root.config();
    assert_eq!(cfg.get_str("lang.mine"), Some("ja"));
    assert_eq!(cfg.get_str("lang.peer"), Some("fr"));
    assert_eq!(cfg.get_i64("onboarding.step"), Some(3));
    assert_eq!(
        cfg.get("onboarding.done_steps")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>()),
        Some(vec!["ai"])
    );
    assert_eq!(cfg.get_i64("subtitle.font_size"), Some(22));

    // 只改「我说」：另一侧、逐句判语种、其它配置、引导进度都不得被覆盖。
    let before = r.root.config();
    r.root
        .state
        .services()
        .config
        .set_patch(&json!({"lang": {"mine": "ko"}}))
        .unwrap();
    let after = r.root.config();
    assert_eq!(after.get_str("lang.mine"), Some("ko"));
    assert_eq!(
        after.get_str("lang.peer"),
        Some("fr"),
        "只改一侧不得覆盖对方语言"
    );
    assert_eq!(after.get_bool("lang.per_sentence"), Some(false));
    assert_eq!(after.get_i64("subtitle.font_size"), Some(22));
    assert_eq!(
        after.get_str("hotkeys.confirm_send"),
        before.get_str("hotkeys.confirm_send")
    );
    assert_eq!(
        after.get_i64("onboarding.step"),
        before.get_i64("onboarding.step")
    );
    assert_readback(config_dir.path(), after.as_value(), "只改一侧语言");

    // 重看引导（设置·高级·通用）：只重置进度；不写 done=false 之外的任何语言值。
    r.root
        .state
        .services()
        .config
        .set_patch(&json!({
            "onboarding": {"step": 1, "done": false, "done_steps": [], "later_steps": []},
            "lang": {"per_sentence": true}
        }))
        .unwrap();
    let replay = r.root.config();
    assert_eq!(replay.get_str("lang.mine"), Some("ko"));
    assert_eq!(replay.get_str("lang.peer"), Some("fr"));
    assert_eq!(replay.get_bool("lang.per_sentence"), Some(true));
    assert_eq!(replay.get_i64("subtitle.font_size"), Some(22));
    assert_readback(config_dir.path(), replay.as_value(), "重看引导");
    r.shutdown();
}

// ───────────── 3. 设置显示 == get_config == 消费端 ─────────────

#[tokio::test]
async fn e2e_settings_readback_and_consumers_use_the_saved_values() {
    let config_dir = tempfile::tempdir().unwrap();
    let r = rig(Opts {
        config_dir: Some(config_dir.path().to_path_buf()),
        ..Opts::default()
    })
    .await;
    let keys = vec![
        "lang.mine".to_string(),
        "lang.peer".to_string(),
        "lang.per_sentence".to_string(),
        "link.listen.scheme".to_string(),
        "link.speak.scheme".to_string(),
        "link.cloud.provider".to_string(),
        "llm.tasks.translate.primary".to_string(),
        "llm.tasks.translate.mode".to_string(),
        "llm.tasks.translate.fallback".to_string(),
        "onboarding.step".to_string(),
        "onboarding.done".to_string(),
        "onboarding.ai_choice".to_string(),
        "hotkeys.confirm_send".to_string(),
        "hotkeys.confirm_discard".to_string(),
        "hotkeys.confirm_retranslate".to_string(),
    ];
    r.root
        .state
        .services()
        .config
        .set_patch(&json!({
            "lang": {"mine": "ja", "peer": "fr", "per_sentence": false, "uncertain": "keep_source"},
            "link": {
                "listen": {"scheme": "text"},
                "speak": {"scheme": "local"},
                "cloud": {
                    "provider": "doubao",
                    "fallback_local": false,
                    "consent": {"doubao": true},
                    "doubao": {"api_key": "sk-test-not-a-real-key", "app_key": "app-x", "access_key": "acc-x"}
                }
            },
            "llm": {
                "backends": {"mock2": {
                    "kind": "ollama",
                    "base_url": "http://127.0.0.1:11434/v1/",
                    "model": "qwen2.5"
                }},
                "tasks": {"translate": {"mode": "local", "primary": "mock2", "fallback": null}}
            },
            "onboarding": {"step": 4, "done": true, "ai_choice": "cloud", "done_steps": ["ai"], "later_steps": []},
            "hotkeys": {"confirm_send": "Ctrl+Alt+K", "confirm_discard": "Ctrl+Alt+J", "confirm_retranslate": "Ctrl+Alt+O"}
        }))
        .unwrap();
    r.root.state.config_changed(keys.clone());

    // 设置页显示读的就是 get_config：逐个键与真值一致（密钥另行脱敏）。
    let cfg = r.root.config();
    let view = get_config(&r);
    for key in &keys {
        let raw = get_path(cfg.as_value(), key);
        let shown = get_path(&view, key);
        assert_eq!(shown, raw, "设置显示值必须等于 get_config 真值：{key}");
    }
    assert_eq!(get_config(&r)["lang"]["peer"], json!("fr"));
    assert_eq!(get_config(&r)["link"]["cloud"]["provider"], json!("doubao"));
    assert_eq!(get_config(&r)["onboarding"]["ai_choice"], json!("cloud"));
    assert_eq!(
        get_config(&r)["hotkeys"]["confirm_send"],
        json!("Ctrl+Alt+K")
    );
    // 密钥只以脱敏形式回传，不能把真 Key 回显给设置页。
    assert_ne!(
        view["link"]["cloud"]["doubao"]["api_key"],
        json!("sk-test-not-a-real-key")
    );

    // 消费端 1：翻译路由器按新配置重建，装配期无配置问题。
    assert_eq!(r.root.llm.config_problem(), None);
    assert!(
        wait_until(8, || r
            .root
            .llm
            .route_status()
            .is_some_and(|s| s.primary == "mock2" && s.active == "mock2"))
        .await,
        "翻译路由器应读到 llm.tasks.translate.primary=mock2：{:?}",
        r.root.llm.route_status()
    );

    // 消费端 2：新会话行按 lang.* 落库（会话库是旁听/记录的消费者）。
    let (sid, applied) = r.root.state.session_start().unwrap();
    r.emit_applied(&applied);
    let sess = r
        .root
        .state
        .services()
        .store
        .lock()
        .unwrap()
        .get_session(i64::try_from(sid).unwrap())
        .unwrap();
    assert_eq!(sess.peer_lang, "fr");
    assert_eq!(sess.my_lang, "ja");

    // 消费端 3：确认期热键真的按 hotkeys.confirm_* 注册；改键后跟着换。
    let mut host = ptt_app::meeting_ux::ConfirmKeyHost::from_config(
        r.mock.hotkey.clone() as Arc<dyn HotkeyService>,
        &cfg,
    )
    .unwrap();
    let failures = host.set_active(true);
    assert!(failures.is_empty(), "三条确认键应都能注册：{failures:?}");
    let old = r
        .mock
        .hotkey
        .combo(ptt_app::meeting_ux::HK_CONFIRM_SEND)
        .expect("confirm_send 应已注册");
    r.root
        .state
        .services()
        .config
        .set_patch(&json!({"hotkeys": {"confirm_send": "Ctrl+Alt+U"}}))
        .unwrap();
    host.reload(&r.root.config());
    let new = r
        .mock
        .hotkey
        .combo(ptt_app::meeting_ux::HK_CONFIRM_SEND)
        .expect("改键后 confirm_send 应仍注册");
    assert_ne!(old, new, "hotkeys.confirm_send 改动后消费者应换键");
    assert_eq!(
        get_config(&r)["hotkeys"]["confirm_send"],
        json!("Ctrl+Alt+U")
    );
    r.shutdown();
}

// ───────────── 4. 切 link.<dir>.scheme：只写本方向、另一方向不换腿 ─────────────

struct PendingTransport;

impl Transport for PendingTransport {
    fn send_frame(&mut self, _frame: WireFrame) -> BoxFuture<'_, Result<(), LinkFailure>> {
        Box::pin(async { Ok(()) })
    }
    fn recv_frame(&mut self) -> BoxFuture<'_, Result<Option<WireFrame>, LinkFailure>> {
        Box::pin(async { std::future::pending().await })
    }
}

struct PendingConnector;

impl Connector for PendingConnector {
    fn connect(&mut self, _now_ms: u64) -> BoxFuture<'_, Result<Box<dyn Transport>, LinkFailure>> {
        Box::pin(async { Ok(Box::new(PendingTransport) as Box<dyn Transport>) })
    }
}

fn pending_maker() -> ConnectorMaker {
    Arc::new(|_dir| Box::new(PendingConnector) as Box<dyn Connector>)
}

#[tokio::test]
async fn e2e_scheme_switch_writes_one_direction_and_only_rebuilds_its_leg() {
    let config_dir = tempfile::tempdir().unwrap();
    let r = rig(Opts {
        config_dir: Some(config_dir.path().to_path_buf()),
        cloud_connector: Some(pending_maker()),
        ..Opts::default()
    })
    .await;
    r.root
        .state
        .services()
        .config
        .set_patch(&json!({"link": {"cloud": {
            "fallback_local": true,
            "consent": {"gemini": true},
            "gemini": {"project": "ptt-test"}
        }}}))
        .unwrap();
    let project_before = get_config(&r)["link"]["cloud"]["gemini"]["project"].clone();
    assert!(r.root.cloud.current().is_none());
    assert!(r.root.cloud_speak.current().is_none());

    // 只切发言方向：只写 link.speak.scheme；旁听仍是 local、不建腿；配置内容不动。
    r.root
        .state
        .services()
        .config
        .set_patch(&json!({"link": {"speak": {"scheme": "cloud"}}}))
        .unwrap();
    r.root
        .state
        .config_changed(vec!["link.speak.scheme".into()]);
    assert!(
        wait_until(8, || r.root.cloud_speak.current().is_some()).await,
        "发言方向切云端应按需建腿"
    );
    assert!(r.root.cloud.current().is_none(), "旁听方向不得跟着建腿");
    assert_eq!(get_config(&r)["link"]["listen"]["scheme"], json!("local"));
    assert_eq!(get_config(&r)["link"]["speak"]["scheme"], json!("cloud"));
    assert_eq!(
        get_config(&r)["link"]["cloud"]["gemini"]["project"],
        project_before
    );
    assert_readback(
        config_dir.path(),
        r.root.config().as_value(),
        "只切发言方向",
    );

    // 切回本地：发言腿停用，配置内容仍不变。
    r.root
        .state
        .services()
        .config
        .set_patch(&json!({"link": {"speak": {"scheme": "local"}}}))
        .unwrap();
    r.root
        .state
        .config_changed(vec!["link.speak.scheme".into()]);
    assert!(
        wait_until(8, || r.root.cloud_speak.current().is_none()).await,
        "切回本地后发言云腿应停用"
    );
    assert_eq!(
        get_config(&r)["link"]["cloud"]["gemini"]["project"],
        project_before
    );

    // 旁听切云端 → 建腿；再切发言（cloud→local）不得重建旁听腿。
    r.root
        .state
        .services()
        .config
        .set_patch(&json!({"link": {"listen": {"scheme": "cloud"}}}))
        .unwrap();
    r.root
        .state
        .config_changed(vec!["link.listen.scheme".into()]);
    assert!(
        wait_until(8, || r.root.cloud.current().is_some()).await,
        "旁听切云端应按需建腿"
    );
    let listen_leg = r.root.cloud.current().unwrap();
    r.root
        .state
        .services()
        .config
        .set_patch(&json!({"link": {"speak": {"scheme": "cloud"}}}))
        .unwrap();
    r.root
        .state
        .config_changed(vec!["link.speak.scheme".into()]);
    assert!(wait_until(8, || r.root.cloud_speak.current().is_some()).await);
    r.root
        .state
        .services()
        .config
        .set_patch(&json!({"link": {"speak": {"scheme": "local"}}}))
        .unwrap();
    r.root
        .state
        .config_changed(vec!["link.speak.scheme".into()]);
    assert!(wait_until(8, || r.root.cloud_speak.current().is_none()).await);
    let listen_after = r.root.cloud.current().expect("旁听腿应保留");
    assert!(
        Arc::ptr_eq(&listen_leg, &listen_after),
        "只切发言方向不得重建旁听云腿"
    );
    assert_eq!(get_config(&r)["link"]["listen"]["scheme"], json!("cloud"));
    assert_eq!(get_config(&r)["link"]["speak"]["scheme"], json!("local"));
    r.shutdown();
}

// ───────────── 5. 会中改 perf.asr_share：下一场会议生效，不换识别槽 ─────────────

/// 记录每次创建识别器的角色（真模型内存要真机，这里只断言选了哪个槽）。
struct RoleAsr {
    roles: Arc<Mutex<Vec<ptt_app::listen::ports::AsrRole>>>,
    n: AtomicU32,
}

struct RoleEng;

impl ptt_app::listen::ports::ListenAsr for RoleEng {
    fn transcribe(
        &mut self,
        _: &[f32],
        _: u32,
    ) -> Result<ptt_app::listen::ports::AsrOut, ptt_asr::AsrError> {
        Ok(ptt_app::listen::ports::AsrOut {
            text: "大家好我们开始开会".into(),
            lang: Some("<|zh|>".into()),
        })
    }
}

impl ptt_app::listen::ports::AsrFactory for RoleAsr {
    fn create(&self) -> Result<Box<dyn ptt_app::listen::ports::ListenAsr>, ptt_asr::AsrError> {
        self.create_for(ptt_app::listen::ports::AsrRole::Listen)
    }
    fn create_for(
        &self,
        role: ptt_app::listen::ports::AsrRole,
    ) -> Result<Box<dyn ptt_app::listen::ports::ListenAsr>, ptt_asr::AsrError> {
        self.roles.lock().unwrap().push(role);
        self.n.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(RoleEng))
    }
}

#[tokio::test]
async fn e2e_mid_session_perf_change_does_not_switch_asr_slot() {
    use ptt_app::listen::fakes::wait_until;
    use ptt_app::listen::ports::AsrRole;
    use ptt_app::speak::commands as cmds;

    let roles = Arc::new(Mutex::new(Vec::new()));
    let r = rig(Opts {
        asr: Some(Arc::new(RoleAsr {
            roles: Arc::clone(&roles),
            n: AtomicU32::new(0),
        })),
        patch: json!({
            "listen": {"enabled": true},
            "perf": {"asr_share": "off", "idle_unload_min": 10},
        }),
        ..Opts::default()
    })
    .await;

    // 开始会议：把本场性能参数快照为 asr_share=off。
    let (_sid, applied) = r.root.state.session_start().unwrap();
    r.emit_applied(&applied);
    assert!(wait_until(5, || r.mock.capture.is_active()).await);

    // 第一句：建立独立发言识别槽。
    r.hold_and_speak(600).await;
    assert!(wait_until(8, || !r.confirm_requests().is_empty()).await);
    let rt = r.root.speak.as_ref().expect("发言运行时应已启动").clone();
    cmds::confirm_discard(&rt, None);
    r.settle_idle().await;
    let before = roles.lock().unwrap().clone();
    assert!(
        !before.contains(&AsrRole::Shared),
        "asr_share=off 时不得有共享识别器：{before:?}"
    );

    // 会中改「省内存模式 · 开」：界面承诺「下一场会议生效」。
    r.root
        .state
        .services()
        .config
        .set_patch(&json!({"perf": {"asr_share": "on"}}))
        .unwrap();
    r.root.state.config_changed(vec!["perf.asr_share".into()]);

    // 第二句仍用会话开始时的槽：不得新建共享识别器、不得换槽。
    r.hold_and_speak(600).await;
    assert!(wait_until(8, || r.confirm_requests().len() >= 2).await);
    let during = roles.lock().unwrap().clone();
    assert_eq!(
        during, before,
        "会中改 perf.asr_share 不得换槽或新建识别器（下一场会议生效）：{during:?}"
    );

    // 结束会议 → 下一场才按新值换到共享槽。
    cmds::confirm_discard(&rt, None);
    r.settle_idle().await;
    let applied = r.root.state.session_end();
    r.emit_applied(&applied);
    r.hold_and_speak(600).await;
    assert!(wait_until(8, || r.confirm_requests().len() >= 3).await);
    let after_end = roles.lock().unwrap().clone();
    assert!(
        after_end.contains(&AsrRole::Shared),
        "结束会议后下一场应按 asr_share=on 使用共享槽：{after_end:?}"
    );
    cmds::confirm_discard(&rt, None);
    r.shutdown();
}

// ───────────── 6. 纯本地保存不覆盖云端文字路由，且消费端读 llm.local.primary ─────────────

#[tokio::test]
async fn e2e_pure_local_save_keeps_cloud_text_route_and_routes_text_locally() {
    use ptt_core::{Chain, Lang, UtteranceId};
    use ptt_translate::{TranslateRequest, Translator};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    // 另一个「本机 Ollama」接口：纯本地消费端应读 llm.local.primary 打到它。
    let local = MockServer::start().await;
    let body = json!({
        "model": "qwen3:4b",
        "created_at": "2026-01-01T00:00:00Z",
        "message": {"role": "assistant", "content": "纯本地译文"},
        "done": true,
        "done_reason": "stop",
        "prompt_eval_count": 3,
        "eval_count": 2
    })
    .to_string();
    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(body.into_bytes(), "application/json"),
        )
        .mount(&local)
        .await;

    // 本用例验证「纯本地」消费端，须显式选 local（wiring 公共夹具默认 text，验证云端文字路由）。
    let r = rig(Opts {
        patch: json!({"link": {"listen": {"scheme": "local"}}}),
        ..Opts::default()
    })
    .await;
    let tasks_before = get_config(&r)["llm"]["tasks"]["translate"].clone();
    let cloud_before = r.srv.received_requests().await.unwrap().len();
    assert_eq!(get_config(&r)["link"]["listen"]["scheme"], json!("local"));

    // 模拟「纯本地配置」弹框保存：只写 llm.local.* 与本机后端；不碰 llm.tasks.translate。
    r.root
        .state
        .services()
        .config
        .set_patch(&json!({
            "llm": {
                "backends": {"local-x": {
                    "kind": "ollama",
                    "base_url": format!("{}/", local.uri()),
                    "model": "qwen3:4b"
                }},
                "local": {"primary": "local-x", "system_mt_fallback": true}
            }
        }))
        .unwrap();
    r.root.state.config_changed(vec![
        "llm.backends.local-x".into(),
        "llm.local.primary".into(),
        "llm.local.system_mt_fallback".into(),
    ]);

    // 云端文字路由原样保留（纯本地保存不覆盖）。
    assert_eq!(
        get_config(&r)["llm"]["tasks"]["translate"],
        tasks_before,
        "保存纯本地方案不得改写 llm.tasks.translate"
    );

    // 消费端：旁听方向 scheme=local 时，下一句按 llm.local.primary 走本机后端；重建在后台完成，轮询等待。
    let translator = r.root.state.services().translator.clone();
    let req = TranslateRequest {
        id: UtteranceId(1),
        chain: Chain::Listen,
        src_lang: Lang::new("en"),
        dst_lang: Lang::new("zh"),
        text: "Hello everyone".into(),
        speaker: None,
        context: Vec::new(),
        system: String::new(),
        max_tokens: 64,
        fixes: false,
    };
    let mut got = None;
    for _ in 0..400 {
        if let Ok(res) = translator.translate(&req).await {
            if res.backend == "local-x" {
                got = Some(res);
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let got = got.expect("纯本地消费端应在重建后读 llm.local.primary=local-x");
    assert_eq!(got.text, "纯本地译文");
    assert_eq!(got.backend, "local-x");
    assert_eq!(
        r.srv.received_requests().await.unwrap().len(),
        cloud_before,
        "纯本地方向不得触达云端翻译接口"
    );
    r.shutdown();
}
