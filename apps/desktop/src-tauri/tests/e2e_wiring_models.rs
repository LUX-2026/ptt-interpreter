//! 组合根装配测试·模型包/横幅/首次启动：模型缺失、轻量包、会议中卸载被拦、无配置首启、全命令白话应答。夹具见 common/mod.rs。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use common::*;

/// UX-8（2026-11-11）：旁听默认关；这些 e2e 用例沿用“显式开启旁听”的旧路径。
async fn rig(opts: Opts) -> Rig {
    let mut opts = opts;
    let mut patch = opts.patch.clone();
    if let Some(obj) = patch.as_object_mut() {
        let listen = obj.entry("listen").or_insert_with(|| serde_json::json!({}));
        if let Some(l) = listen.as_object_mut() {
            l.insert("enabled".into(), serde_json::json!(true));
        }
    }
    opts.patch = patch;
    common::rig(opts).await
}

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use ptt_app::ipc::PhaseDto;
use ptt_app::listen::fakes::{wait_until, LangAsr};
use ptt_app::listen::ports::{AsrFactory, ListenAsr};
use ptt_platform::{PermKind, PermState};
use serde_json::json;

// ───────────── ④ 模型缺失：横幅 + 旁听失败给下一步 + 补齐后可开始 ─────────────
//
// 能真失败：横幅探测接线不指向 `tts.model_root` → 看不到“模型”横幅；识别引擎加载失败不上报 → 没有 E_MODEL_MISSING；
// 失败后把采集或会话卡在“进行中” → `capture.is_active()`/快照断言红；补齐后不能重新开始 → 最后一段红。

/// 按清单的可就绪判据造核心模型（VAD 单文件精确大小；ASR 目录标志文件 + 60% 体积门槛）。
/// 用 `set_len` 建稀疏文件，不真占磁盘；ONNX 头满足 `onnx_header_ok` 的最小粗检。
fn make_core_models_ready(root: &std::path::Path) {
    use std::io::Write;
    let vad = root.join("silero_vad.onnx");
    let mut f = std::fs::File::create(&vad).expect("建 VAD 占位文件");
    f.write_all(&[0x08, 0x07, 0x12, 0x00]).expect("写 ONNX 头");
    f.set_len(643_854).expect("VAD 置为清单大小");

    let asr = root.join("sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17");
    std::fs::create_dir_all(&asr).expect("建 ASR 目录");
    let mut m = std::fs::File::create(asr.join("model.int8.onnx")).expect("建 ASR 占位文件");
    m.write_all(&[0x08, 0x07, 0x12, 0x00]).expect("写 ONNX 头");
    m.set_len(100_000_000).expect("ASR 置为超过目录体积门槛");
    std::fs::write(asr.join("tokens.txt"), b"<pad>\n<unk>\n<blank>\n").expect("写 tokens.txt");
}

#[tokio::test]
async fn e2e_wiring_missing_required_model_shows_banner_and_next_step_then_works_after_fix() {
    let dir = tempfile::tempdir().unwrap();
    let present = Arc::new(AtomicBool::new(false));
    let r = rig(Opts {
        asr: Some(Arc::new(SwitchAsr {
            present: present.clone(),
        })),
        model_root: Some(dir.path().to_path_buf()),
        grant_mic: true,
        // 入口卡优先级是权限 > 模型：系统声音未授权会先报权限，盖住本用例要验的模型横幅。
        before_compose_mock: Some(Arc::new(|m| {
            m.perms.set_state(PermKind::SystemAudio, PermState::Granted);
        })),
        patch: json!({"onboarding": {"guided": true, "done": true, "pending": ["models"]}}),
        ..Opts::default()
    })
    .await;
    let banner_kind = || r.root.state.tray_state().banner.map(|b| b.kind);
    assert!(
        wait_until(5, || banner_kind()
            == Some(ptt_app::quick::BannerKind::Model))
        .await,
        "启动时模型目录为空：应有“语音模型不完整”横幅（带去设置的下一步）"
    );
    let b = r.root.state.tray_state().banner.unwrap();
    assert_eq!(b.action.cmd, "cmd.window.models");
    assert!(!b.text.starts_with("quick."), "文案不是缺失的 key");

    // 开始旁听：识别引擎加载失败 → E_MODEL_MISSING + 修复按钮；采集不启动、不卡在“进行中”
    let from = r.events().len();
    let (_, a) = r.root.state.session_start().unwrap();
    r.emit_applied(&a);
    assert!(
        wait_until(5, || r.has_error(from, "E_MODEL_MISSING")).await,
        "缺模型应报 E_MODEL_MISSING：{:?}",
        r.errors_since(from)
    );
    let e = r
        .errors_since(from)
        .into_iter()
        .find(|e| e.code == "E_MODEL_MISSING")
        .unwrap();
    assert!(!e.buttons.is_empty(), "要给“修复”之类的下一步");
    assert!(!e.user_message.contains("E_"));
    assert!(wait_until(5, || r.listen_phase() == PhaseDto::Idle).await);
    assert!(!r.mock.capture.is_active(), "模型没加载就不应开采集");
    assert_eq!(banner_kind(), Some(ptt_app::quick::BannerKind::Model));

    // 用户在设置里补齐模型：写出一份“核心模型已就绪”的目录（入口事实由四项地基重算，
    // 不再信任手工写的 `pending`）；随后权限事件走 `refresh_entry_core` → 横幅撤掉。
    make_core_models_ready(dir.path());
    present.store(true, Ordering::SeqCst);
    r.root
        .state
        .services()
        .config
        .set_patch(&json!({"onboarding": {"pending": []}}))
        .unwrap();
    // 触发一次权限事件让横幅重新探测（生产里模型批次完成也会走 refresh_entry）。
    r.mock
        .perms
        .set_state(PermKind::Microphone, PermState::Denied);
    r.mock
        .perms
        .set_state(PermKind::Microphone, PermState::Granted);
    assert!(
        wait_until(5, || banner_kind().is_none()).await,
        "补齐后横幅应撤掉"
    );
    r.emit_applied(&r.root.state.listen_start().unwrap());
    assert!(
        wait_until(8, || r.mock.capture.is_active()).await,
        "补齐模型后可以开始旁听"
    );
    r.peer_says_one_sentence().await;
    assert!(wait_until(8, || !r.listen_finals().is_empty()).await);
    r.emit_applied(&r.root.state.session_end());
    r.shutdown();
}

/// 真实 `SherpaModelPaths::from_dirs`（生产工厂的第一道闸门）+ 假引擎：只验证“模型文件闸门”，不加载真模型。
struct LocateGatedAsr {
    root: PathBuf,
}

impl AsrFactory for LocateGatedAsr {
    fn create(&self) -> Result<Box<dyn ListenAsr>, ptt_asr::AsrError> {
        let vad = self.root.join("silero_vad.onnx");
        let asr = self.root.join("sherpa-onnx-sense-voice-x-2025");
        ptt_asr::SherpaModelPaths::from_dirs(ptt_asr::SherpaModelDirs {
            vad: &vad,
            asr: &asr,
            asr_stream: None,
            punct: None,
        })?;
        Ok(Box::new(LangAsr {
            text: "Hello everyone this meeting starts now".into(),
            lang: "en",
        }))
    }
}

/// V2-01：轻量包只有旁听必需集（VAD + SenseVoice，没拉 asr_stream/punct）时，真实 locate 通过、旁听能起并出字幕；
/// 必需集缺文件时仍起不来（防“闸门放太松”）。真模型/真机见 README.md「已知限制」。
#[tokio::test]
async fn e2e_wiring_light_package_without_asr_stream_still_starts_listening() {
    let dir = tempfile::tempdir().unwrap();
    for f in [
        "silero_vad.onnx",
        "sherpa-onnx-sense-voice-x-2025/model.int8.onnx",
        "sherpa-onnx-sense-voice-x-2025/tokens.txt",
    ] {
        let p = dir.path().join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"x").unwrap();
    }
    let r = rig(Opts {
        asr: Some(Arc::new(LocateGatedAsr {
            root: dir.path().to_path_buf(),
        })),
        model_root: Some(dir.path().to_path_buf()),
        grant_mic: true,
        patch: json!({"onboarding": {"guided": true, "done": true}}),
        ..Opts::default()
    })
    .await;
    r.emit_applied(&r.root.state.listen_start().unwrap());
    assert!(
        wait_until(8, || r.mock.capture.is_active()).await,
        "没有 asr_stream 也应能旁听"
    );
    r.peer_says_one_sentence().await;
    assert!(wait_until(8, || !r.listen_finals().is_empty()).await);
    r.emit_applied(&r.root.state.session_end());
    r.shutdown();

    // 必需集缺 VAD：起不来，并报 E_MODEL_MISSING。
    std::fs::remove_file(dir.path().join("silero_vad.onnx")).unwrap();
    let r = rig(Opts {
        asr: Some(Arc::new(LocateGatedAsr {
            root: dir.path().to_path_buf(),
        })),
        model_root: Some(dir.path().to_path_buf()),
        grant_mic: true,
        patch: json!({"onboarding": {"guided": true, "done": true}}),
        ..Opts::default()
    })
    .await;
    let from = r.events().len();
    let (_, a) = r.root.state.session_start().unwrap();
    r.emit_applied(&a);
    assert!(wait_until(5, || r.has_error(from, "E_MODEL_MISSING")).await);
    assert!(!r.mock.capture.is_active());
    r.shutdown();
}

// ───────────── ⑤ 会议中卸载/清除/删除被拦（session_running） ─────────────
//
// 能真失败：`delete_session` 不再检查会话 → 删除成功、库里行消失；`guard_erase` 不看“会议进行中” → 放行；
// 会议结束后拦截仍不解除（把条件写死）→ 结束后的删除/清除断言红。

#[tokio::test]
async fn e2e_wiring_erase_and_delete_are_refused_while_a_meeting_runs_and_allowed_after() {
    use tauri::Manager;
    let r = rig(Opts::default()).await;
    let app = tauri::test::mock_app();
    app.manage(r.root.state.clone());
    let sid = r.start_meeting().await;
    let sid_i = i64::try_from(sid).unwrap();
    let has_session = || {
        r.root
            .state
            .services()
            .store
            .lock()
            .unwrap()
            .list_sessions()
            .iter()
            .any(|s| s.id == sid_i)
    };
    assert!(r.root.state.meeting_active());

    // 删除正在进行的会议：被拒，库里的行还在
    let err = ptt_app::ipc_settings::delete_session(app.state(), sid_i).unwrap_err();
    assert_eq!(err.detail.as_deref(), Some("session_running"));
    assert!(has_session());

    // 清历史/音色/设置：守卫按“会议是否进行中”拒绝；用量等不依赖会话的项照常放行
    use ptt_core::privacy::EraseItem as E;
    let running = r.root.state.snapshot().session_id.is_some();
    assert!(running);
    for item in [E::HistoryAndMinutes, E::Settings] {
        let e = ptt_app::ipc_settings::guard_erase(&[item], running).unwrap_err();
        assert_eq!(e.detail.as_deref(), Some("rejected:session_running"));
        assert!(!e.user_message.is_empty() && !e.user_message.contains("E_"));
    }
    assert!(ptt_app::ipc_settings::guard_erase(&[E::AudioCache, E::UsageStats], running).is_ok());
    // 真执行路径（`AppEraser` + 核心清除流程）同样拒绝，且什么都没动
    {
        let svc = r.root.state.services();
        let mut store = svc.store.lock().unwrap();
        let mut eraser = ptt_app::composition::privacy_svc::AppEraser {
            store: &mut **store,
            config: &svc.config,
            data_dir: None,
        };
        let res =
            ptt_core::privacy::run_erase(&[E::HistoryAndMinutes], "清除", running, &mut eraser);
        assert_eq!(
            res.unwrap_err(),
            ptt_core::privacy::EraseError::SessionRunning
        );
    }
    assert!(has_session(), "被拒后历史还在");

    // 结束会议后同样的操作放行
    r.emit_applied(&r.root.state.session_end());
    assert!(!r.root.state.meeting_active());
    assert!(ptt_app::ipc_settings::guard_erase(&[E::HistoryAndMinutes], false).is_ok());
    ptt_app::ipc_settings::delete_session(app.state(), sid_i).expect("会后可以删除");
    assert!(!has_session());
    r.shutdown();
}

// ───────────── ⑦ 首次启动：无配置 / 无 API key / 无模型 ─────────────
//
// 能真失败：未配置翻译时路由器/翻译句柄抛错或卡住 → 字幕不出；`ai_unconfigured` 不反映真实配置 → 托盘断言红；
// 新增一条命令却没登记到遍历表 → `registered == covered` 断言红；任一已登记命令在空环境下 panic/返回 not_ready → 红。

#[tokio::test]
async fn e2e_wiring_first_launch_without_key_or_models_still_starts_and_explains_in_plain_language()
{
    let present = Arc::new(AtomicBool::new(false));
    let r = rig(Opts {
        bare: true,
        asr: Some(Arc::new(SwitchAsr {
            present: present.clone(),
        })),
        ..Opts::default()
    })
    .await;
    // 系统翻译兜底默认开；本用例专测「没有任何可用翻译」时的白话降级，
    // 因此把 mock 系统翻译置为 unsupported 且 translate 也失败（否则本机语言包可用时字幕会兜底成功；
    // mock 的 translate 本身不看 state，需要显式 set_fail 才与真实平台一致）。
    r.mock
        .system_mt
        .set_state(ptt_platform::SystemMtState::Unsupported);
    r.mock
        .system_mt
        .set_fail(ptt_platform::PlatformError::SystemMtUnsupported);
    // 出厂配置：没有任何后端 Key；托盘知道“AI 未配置”
    assert!(r.root.state.tray_state().ai_unconfigured);
    let cfg_text = r.root.config().as_value().to_string();
    assert!(!cfg_text.contains("sk-"), "出厂配置里不应有密钥");

    // 向导：不填 Key（选“稍后配置”）也能走完——试听给白话失败而不是挂起；写入完成标记
    use tauri::Manager;
    let app = tauri::test::mock_app();
    app.manage(r.root.state.clone());
    let t = ptt_app::ipc_wizard::translate_test(app.state(), None)
        .await
        .expect("试听不是命令级错误");
    assert!(!t.ok);
    let te = t.error.expect("失败要带标准错误");
    // 试听按方向 scheme 选直连探测分支（评审 P2-10）：出厂 `link.listen.scheme=local` 且
    // `llm.local.primary` 为空 → 纯本地分支就是系统翻译；mock 已置 unsupported → 该机不支持
    // 系统翻译的专属码（仍要求白话文案与出口按钮，不是命令级失败）。
    assert_eq!(te.code, "E_TR_SYSMT_UNSUPPORTED");
    assert!(!te.user_message.is_empty() && !te.buttons.is_empty());
    r.root
        .state
        .services()
        .config
        .set_onboarding(&ptt_app::composition::config_svc::OnboardingUpdate {
            step: 4,
            done: true,
            ai_choice: Some("later".into()),
            done_steps: vec![],
            later_steps: vec![],
            guided: None,
            pending: None,
        })
        .unwrap();
    assert!(r.root.state.services().config.onboarding_done());

    // 没装模型：开始旁听 → 白话错误 + 不卡死；补上后（工厂可用）可以直接开始
    let from = r.events().len();
    let (_, a) = r.root.state.session_start().unwrap();
    r.emit_applied(&a);
    assert!(wait_until(5, || r.has_error(from, "E_MODEL_MISSING")).await);
    assert!(!r.mock.capture.is_active());
    r.emit_applied(&r.root.state.session_end());
    present.store(true, Ordering::SeqCst);

    // 没有 Key 但模型齐：能开始，字幕只出原文，并给「换翻译方式」的下一步。
    // 出厂默认 `link.listen.scheme=local` → 空 `llm.local.primary` 直选系统翻译；mock 已置 unsupported，
    // 因此终态是 E_TR_SYSMT_UNSUPPORTED（票 19：核心必须为它发横幅，而不是无声失败）。
    let from = r.events().len();
    // 允许丢弃：等待后台任务/线程结束，结果不参与断言
    let _ = r.start_meeting().await;
    r.peer_says_one_sentence().await;
    assert!(wait_until(8, || !r.listen_finals().is_empty()).await);
    assert!(r.listen_finals()[0].translated.is_none());
    assert!(
        wait_until(5, || r.has_error(from, "E_TR_SYSMT_UNSUPPORTED")).await,
        "{:?}",
        r.errors_since(from)
    );
    let e = r
        .errors_since(from)
        .into_iter()
        .find(|e| e.code == "E_TR_SYSMT_UNSUPPORTED")
        .unwrap();
    assert!(!e.buttons.is_empty());
    // 发言侧同理：不弹确认面板、不出声、回到空闲
    tokio::time::sleep(Duration::from_millis(400)).await;
    r.hold_and_speak(500).await;
    assert!(wait_until(8, || r.speak_phase_now() == PhaseDto::Idle).await);
    assert!(r.confirm_requests().is_empty());
    assert_eq!(r.writer.samples.load(Ordering::SeqCst), 0);
    r.emit_applied(&r.root.state.session_end());
    r.shutdown();
}

/// 从 `ipc.rs` 的 `collect_commands![...]` 里读出已注册命令名（保证新增命令必须登记到遍历表）。
fn registered_commands() -> Vec<String> {
    let src = include_str!("../src/ipc.rs");
    let start =
        src.find("collect_commands![").expect("找不到命令注册表") + "collect_commands![".len();
    let end = start + src[start..].find("])").expect("命令注册表未闭合");
    let mut v: Vec<String> = src[start..end]
        .split(',')
        .map(|s| s.trim().rsplit("::").next().unwrap_or("").to_string())
        .filter(|s| !s.is_empty())
        .collect();
    v.sort();
    v
}

// 命令遍历表按“一行一个命令”排版，便于核对是否漏登记，所以整张表不让 rustfmt 重排。
#[rustfmt::skip]
#[tokio::test]
async fn e2e_wiring_every_registered_command_answers_plainly_on_a_fresh_install() {
    use ptt_app::ipc::AppErrorDto;
    use tauri::Manager;
    let r = rig(Opts {
        bare: true,
        asr: Some(Arc::new(SwitchAsr {
            present: Arc::new(AtomicBool::new(false)),
        })),
        ..Opts::default()
    })
    .await;
    let app = tauri::test::mock_app();
    app.manage(r.root.state.clone());
    let state = &r.root.state;

    let mut covered: Vec<&'static str> = Vec::new();
    let mut bad: Vec<String> = Vec::new();
    // 命令级失败必须是白话（有文案、无错误码）且不能是“还没接线”（not_ready）。
    fn judge<T>(name: &'static str, res: Result<T, AppErrorDto>, bad: &mut Vec<String>) {
        if let Err(e) = res {
            let d = e.detail.clone().unwrap_or_default();
            if d.starts_with("not_ready:") {
                bad.push(format!("{name}: 返回 not_ready（{d}）"));
            }
            if e.user_message.trim().is_empty() {
                bad.push(format!("{name}: 文案为空"));
            }
            if e.user_message.contains("E_") {
                bad.push(format!("{name}: 文案里带错误码 {}", e.user_message));
            }
        }
    }
    macro_rules! call {
        ($name:literal, $res:expr) => {{
            covered.push($name);
            judge($name, $res, &mut bad);
        }};
    }
    // 取 AppHandle<Wry> 的命令无法在无窗口的测试里直接调用：登记原因，并尽量调用它们转发的 `AppState` 方法。
    macro_rules! via_state {
        ($name:literal, $res:expr) => {{
            covered.push($name);
            judge($name, $res.map_err(AppErrorDto::from), &mut bad);
        }};
    }
    macro_rules! skip {
        ($name:literal, $why:literal) => {{
            let _: &str = $why;
            covered.push($name);
        }};
    }

    // —— 只读/快照 ——
    call!("get_snapshot", ptt_app::ipc::get_snapshot(app.state()));
    call!("passthrough_state_get", ptt_app::ipc::passthrough_state_get(app.state()));
    skip!("levels_watch", "tauri::Window（按窗口 label 计数）；订阅/节流/退订逻辑见 levels.rs 单测与 e2e_wiring_levels");
    call!("speak_mode_get", ptt_app::ipc::speak_mode_get(app.state()));
    call!("ui_state_get", ptt_app::ipc_settings::ui_state_get(app.state()));
    call!(
        "ui_state_set",
        ptt_app::ipc_settings::ui_state_set(app.state(), serde_json::json!({"settings_tab": "keys"}))
    );
    call!("get_platform_caps", ptt_app::ipc::get_platform_caps());
    // 平台只读事实（卡 05 / 06）：读不到是成功返回的降级（readable=false），不是错误。
    call!("mic_routing_facts", ptt_app::ipc_auto::mic_routing_facts().await);
    call!("system_audio_apps", ptt_app::ipc_auto::system_audio_apps().await);
    // AC-01：声道探测是只读事实；未打开采集时 `Unprobed` 也是成功返回。
    call!("get_tap_caps", ptt_app::ipc_auto::get_tap_caps());
    // AC-01：`probe_tap_caps` 读进程级 `platform::services()`，macOS 下会创建真实临时 CoreAudio tap，
    // 违反 spec/engineering.md §7（测试不得碰真实设备）；命令体只是 spawn_blocking + DTO 转换。
    // 探测语义（轻量探测、设备变更后重探）由 crates/platform-macos 的 Fake backend 用例覆盖。
    skip!(
        "probe_tap_caps",
        "读进程级 services() 会创建真实临时 CoreAudio tap（spec/engineering.md §7）；命令体仅为 spawn_blocking + DTO 转换，探测语义见 crates/platform-macos 的 Fake backend 用例"
    );
    call!("tray_state_get", ptt_app::ipc::tray_state_get(app.state()));
    // 同网络看字幕（ADR-0022，票 07）：只读命令可直接调；开关命令核心由专用装配用例覆盖。
    call!(
        "lan_captions_status",
        ptt_app::ipc_lan_captions::lan_captions_status(app.state())
    );
    skip!(
        "lan_captions_set",
        "AppHandle<Wry>；命令核心 lan_captions_switch 由 e2e_wiring_lan_captions 覆盖（真实 compose 启停/失败重试）"
    );
    call!("scene_list", ptt_app::ipc::scene_list(app.state()));
    call!("record_state_get", ptt_app::ipc::record_state_get(app.state()));
    via_state!(
        "quit_request",
        Ok::<_, ptt_core::AppError>(state.quit_request())
    );
    // AppHandle 命令：真正被调用时 AppHandle 只用于「confirm 时打开主窗口 + 广播事件」，语义在 AppState 方法里。
    skip!("quit_save", "AppHandle<Wry>：保存握手由 AppState::quit_save 覆盖（含 D8 重试用例）");
    call!("recovery_abnormal_get", ptt_app::ipc::recovery_abnormal_get(app.state()));
    call!("recovery_abnormal_dismiss", ptt_app::ipc::recovery_abnormal_dismiss(app.state()));
    call!("unsaved_subtitle_has_content", ptt_app::ipc::unsaved_subtitle_has_content(app.state()));
    skip!("quit_now", "AppHandle<Wry>：真正结束应用；判定与保存握手由 quit_request/quit_save 覆盖");
    call!("quick_open_pending", ptt_app::ipc::quick_open_pending());
    call!("wizard_open_pending", ptt_app::ipc::wizard_open_pending());
    // —— 会话/链路（AppHandle 命令：调同一个 AppState 方法） ——
    via_state!("session_start", state.session_start());
    via_state!("listen_pause", state.listen_pause());
    via_state!("listen_resume", state.listen_resume());
    via_state!("speak_cancel", Ok::<_, ptt_core::AppError>(state.speak_cancel()));
    via_state!("speak_mode_set", state.speak_mode_set(ptt_core::SpeakMode::Hold).map(|_| ()));
    via_state!("panic_stop", Ok::<_, ptt_core::AppError>(state.panic_stop()));
    via_state!("session_end", Ok::<_, ptt_core::AppError>(state.session_end()));
    via_state!("record_set", state.record_set(true).map(|_| ()));
    via_state!("panic_resume", Ok::<_, ptt_core::AppError>(state.panic_resume().1));
    via_state!("quick_run", Ok::<_, ptt_core::AppError>(state.quick_run("cmd.session.start", None).result.ok));
    state.session_end();
    skip!("open_window", "AppHandle<Wry>：需要真实窗口宿主，见 windows.rs 的单测");
    skip!("overlay_handle_state", "AppHandle<Wry>；逻辑在 overlay_rt 的 OverlayCore/OverlayRuntime 单测（overlay_rt/tests.rs）");
    skip!("close_window", "AppHandle<Wry>");
    skip!("quick_open_main", "AppHandle<Wry>");
    skip!("licenses_open", "AppHandle<Wry>：需要真实资源目录并打开系统查看器；缺失判定见 ipc_settings 单测");
    skip!("scene_save", "AppHandle<Wry>；同一执行器由 quick_run 覆盖");
    skip!("scene_update", "AppHandle<Wry>");
    skip!("scene_delete", "AppHandle<Wry>");
    skip!("scene_apply", "AppHandle<Wry>；同一执行器由 quick_run 覆盖");
    skip!("lang_swap", "AppHandle<Wry>；同一执行器由 quick_run 覆盖");
    skip!("quick_undo", "AppHandle<Wry>");
    // —— 发言命令（发言运行时已装配；无模型/无 Key 也不得 not_ready） ——
    call!("speak_press", ptt_app::ipc::speak_press(app.state()));
    call!("speak_release", ptt_app::ipc::speak_release(app.state()));
    call!("speak_toggle", ptt_app::ipc::speak_toggle(app.state()));
    call!("stop_playback", ptt_app::ipc::stop_playback(app.state()));
    call!("speak_preview", ptt_app::ipc::speak_preview(app.state(), 1, None));
    // 声音页「当前音色」：无模型也要返回真实降级（engine=system/reason=model_missing），不是错误。
    call!(
        "voice_effective_get",
        ptt_app::ipc::voice_effective_get(app.state())
    );
    call!(
        "voice_preview",
        ptt_app::ipc::voice_preview(app.state(), "zh".into(), "melo".into(), None, None)
    );
    // 设置页「播放测试音」（真实出声）：无模型/无 Key 也必须给白话答复。
    call!("voice_test_tone", ptt_app::ipc::voice_test_tone(app.state()).await);
    call!("speak_retry", ptt_app::ipc::speak_retry(app.state(), 1, None, None));
    skip!("speak_off_choice", "AppHandle<Wry>：关闭态三选一由 speak/tests/off_prompt.rs 与 OverlayMine.test.ts 覆盖");
    call!(
        "confirm_send",
        ptt_app::ipc::confirm_send(
            app.state(),
            ptt_app::ipc::ConfirmSendArgs {
                utt_id: 1,
                raw: None,
                translated: None,
                voice: None,
                rate: None
            }
        )
    );
    call!("confirm_rerecord", ptt_app::ipc::confirm_rerecord(app.state(), 1));
    call!(
        "confirm_backtranslate",
        ptt_app::ipc::confirm_backtranslate(app.state(), 1, "hello".into())
    );
    call!("confirm_discard", ptt_app::ipc::confirm_discard(app.state(), 1));
    call!("retranslate", ptt_app::ipc::retranslate(app.state(), 1, "x".into()));
    call!("speak_phrase", ptt_app::ipc::speak_phrase(app.state(), "nope".into()));
    call!("speak_undo", ptt_app::ipc::speak_undo(app.state()));
    call!("replay_last", ptt_app::ipc::replay_last(app.state()));
    call!("tts_replay", ptt_app::ipc::tts_replay(app.state(), 1));
    // —— 离线回放（票 135）：不存在的路径 / 运行 id → 结构化拒绝，不起线程、不落盘 ——
    call!(
        "replay_probe",
        ptt_app::ipc_replay::replay_probe(
            app.state(),
            "/nonexistent/ptt-replay.wav".into(),
            "recognize_translate".into(),
            None
        )
    );
    call!(
        "replay_start",
        ptt_app::ipc_replay::replay_start(
            app.state(),
            "/nonexistent/ptt-replay.wav".into(),
            "recognize_translate".into(),
            None
        )
    );
    // 入口三种字只读这一条：没有运行记录时如实回答「没有」，不是错误。
    call!("replay_current", ptt_app::ipc_replay::replay_current(app.state()));
    call!(
        "replay_status",
        ptt_app::ipc_replay::replay_status(app.state(), "no-such-run".into())
    );
    call!(
        "replay_cancel",
        ptt_app::ipc_replay::replay_cancel(app.state(), "no-such-run".into())
    );
    call!(
        "replay_resume",
        ptt_app::ipc_replay::replay_resume(app.state(), "no-such-run".into())
    );
    call!(
        "replay_discard",
        ptt_app::ipc_replay::replay_discard(app.state(), "no-such-run".into())
    );
    call!(
        "replay_abandon",
        ptt_app::ipc_replay::replay_abandon(app.state(), "no-such-run".into())
    );
    skip!(
        "replay_pick_wav",
        "AppHandle<Wry>：打开系统文件框并等用户选择，禁止在测试里调用；只做路径转交，不探活不写文件"
    );
    call!(
        "subtitle_listen",
        ptt_app::ipc::subtitle_listen(app.state(), 1, "listen".into(), "你好".into())
    );
    // —— 未念缓冲（票 20：N/回放/暂停原因全程走 listen actor） ——
    call!("listen_unread_count", ptt_app::ipc::listen_unread_count(app.state()));
    call!(
        "listen_replay_unread",
        ptt_app::ipc::listen_replay_unread(app.state(), None)
    );
    call!("listen_voice_pause", ptt_app::ipc::listen_voice_pause(app.state()));
    call!(
        "listen_voice_resume",
        ptt_app::ipc::listen_voice_resume(app.state())
    );
    call!("disclosure_answer", ptt_app::ipc::disclosure_answer(app.state(), false));
    call!("speak_mute", ptt_app::ipc::speak_mute(app.state(), true));
    call!("speak_mute", ptt_app::ipc::speak_mute(app.state(), false));
    // —— 声音包 / 设置 / 向导 / 模型 / 历史 ——
    call!(
        "local_llm_probe",
        ptt_app::ipc_settings::local_llm_probe("ollama".into(), Some("http://127.0.0.1:9".into())).await
    );
    // 模型列表（票 01）：出厂配置的 deepseek 没有 Key → `no_key`，不发请求。
    let listed = ptt_app::ipc_settings::llm_list_models(app.state(), "deepseek".into()).await;
    assert!(
        matches!(&listed, Ok(m) if m.state == "no_key" && m.models.is_empty()),
        "出厂配置的 deepseek 没有 Key：应返回 no_key 且不发请求"
    );
    covered.push("llm_list_models");
    judge("llm_list_models", listed, &mut bad);
    call!("llm_test", ptt_app::ipc_settings::llm_test(app.state(), "deepseek".into()).await);
    call!("translate_test", ptt_app::ipc_wizard::translate_test(app.state(), None).await);
    skip!("bench_run", "AppHandle<Wry>（发 bench_step 事件）；实现体 run_bench_command 由 e2e_wiring_bench 覆盖");
    call!("bench_cancel", ptt_app::ipc_wizard::bench_cancel(app.state()).await);
    call!("capability_report", ptt_app::ipc_auto::capability_report(app.state()).await);
    call!("audio_devices_list", ptt_app::ipc_auto::audio_devices_list(app.state()).await);
    call!("translate_route_reset", ptt_app::ipc_auto::translate_route_reset(app.state()));
    skip!("driver_status", "直接读宿主虚拟声卡，不可 mock（真机项见 README.md「已知限制」）");
    skip!("driver_install", "会真的安装驱动，禁止在测试里调用");
    skip!("driver_repair", "会真的改驱动，禁止在测试里调用");
    skip!("driver_loopback_test", "真实声卡回路，真机项");
    call!(
        "models_disk_check",
        ptt_app::ipc_wizard::models_disk_check(app.state(), Vec::new()).await
    );
    call!("models_status", ptt_app::ipc_models::models_status(app.state()).await);
    skip!("open_storage_settings", "会真的拉起系统「存储」设置，禁止在测试里调用");
    call!("models_leftovers", ptt_app::ipc_models::models_leftovers(app.state()).await);
    call!("pack_status", ptt_app::ipc_models::pack_status(app.state()));
    call!("pack_plan_get", ptt_app::ipc_diag::pack_plan_get(app.state()));
    call!(
        "models_verify",
        ptt_app::ipc_models::models_verify(app.state(), None).await
    );
    skip!("models_repair", "AppHandle<Wry>（要开后台下载任务）；由 ipc_models/models_svc 单测覆盖");
    skip!("models_download", "会真的联网下载模型，禁止在测试里调用；由 models_svc 单测覆盖");
    skip!("models_cancel", "与下载配套；由 models_svc 单测覆盖");
    skip!("models_delete", "会真的删模型文件，禁止在测试里调用；由 models_svc 单测覆盖");
    skip!("models_delete_leftover", "会真的删用户旧副本，禁止在测试里调用；由 ipc_models 单测覆盖");
    skip!("models_set_preference", "写用户偏好（models.preferences 与 voice.<lang>_engine）；由 ipc_models 单测覆盖");
    skip!("models_set_plan", "AppHandle<Wry>（成功后后台重算入口）；由 composition::plan_svc 与 ipc_models 单测覆盖");
    call!("uninstall_plan", ptt_app::ipc_models::uninstall_plan(app.state()).await);
    skip!("uninstall_run", "AppHandle<Wry>；会议中拦截见 e2e_wiring_erase_and_delete_are_refused_*");
    call!("get_config", ptt_app::ipc_settings::get_config(app.state()));
    skip!("set_config", "AppHandle<Wry>");
    skip!("apply_preset", "AppHandle<Wry>");
    skip!("restore_recommended", "AppHandle<Wry>");
    call!("config_export", ptt_app::ipc_settings::config_export(app.state()));
    skip!("config_import", "AppHandle<Wry>");
    skip!("onboarding_set", "AppHandle<Wry>；其后端 set_onboarding 见首次启动用例");
    call!("perms_check", ptt_app::ipc_settings::perms_check(app.state(), "microphone".into()).await);
    skip!("perms_request", "会触发一次系统授权请求（真机弹窗），禁止在测试里调用；语义由 ipc_settings 单测覆盖");
    call!(
        "perms_open_settings",
        ptt_app::ipc_settings::perms_open_settings(app.state(), "microphone".into())
    );
    call!(
        "notify_permission_denied",
        Ok::<_, ptt_app::ipc::AppErrorDto>(ptt_app::ipc_settings::notify_permission_denied())
    );
    skip!("virtual_mic_status", "直接读宿主音频设备，不可 mock；四态映射由 ipc_vmic 单测覆盖");
    skip!("virtual_mic_set_target", "写配置并同步平台目标；uid/名称解析与物理输出拦截由 ipc_vmic 单测覆盖");
    skip!("virtual_mic_acknowledge", "写配置 ack；一次性确认语义由 ipc_vmic 单测覆盖");
    skip!("virtual_mic_open_installer", "会打开系统浏览器，禁止在测试里调用；官方 URL 解析由 ipc_vmic 单测覆盖");
    call!("pack_plan_get", ptt_app::ipc_diag::pack_plan_get(app.state()));
    call!(
        "app_version",
        Ok::<_, ptt_app::ipc::AppErrorDto>(ptt_app::ipc_settings::app_version())
    );
    call!(
        "build_info",
        Ok::<_, ptt_app::ipc::AppErrorDto>(ptt_app::build_info::build_info())
    );
    skip!("app_restart", "会重启进程，禁止在测试里调用");
    skip!("hotkeys_check", "参数为整张键位表；由 ipc_settings 单测覆盖");
    skip!("hotkey_test", "AppHandle<Wry>");
    call!("hotkeys_suspend", ptt_app::ipc_hotkey_test::hotkeys_suspend(app.state(), true));
    // 允许丢弃：测试装配返回值不参与断言
    let _ = ptt_app::ipc_hotkey_test::hotkeys_suspend(app.state(), false);
    skip!("hotwords_set", "AppHandle<Wry>");
    skip!("hotword_add", "AppHandle<Wry>");
    call!("hotword_pinyin", ptt_app::ipc_settings::hotword_pinyin("同传".into()));
    call!("glossary_list", ptt_app::ipc_settings::glossary_list(app.state()));
    skip!("glossary_create", "AppHandle<Wry>");
    skip!("glossary_rename", "AppHandle<Wry>");
    skip!("glossary_set_enabled", "AppHandle<Wry>");
    skip!("glossary_add_word", "AppHandle<Wry>");
    skip!("glossary_update_word", "AppHandle<Wry>");
    skip!("glossary_set_word", "AppHandle<Wry>");
    skip!("glossary_remove_word", "AppHandle<Wry>");
    skip!("glossary_delete", "AppHandle<Wry>");
    skip!("rehearsal_set", "AppHandle<Wry>");
    call!("get_data_flow", ptt_app::ipc_settings::get_data_flow(app.state()));
    // 最近发出内容（N-363）：空环境返回空列表；清空是幂等空操作。
    call!("get_outbound_log", ptt_app::ipc_settings::get_outbound_log(app.state()));
    call!("clear_outbound_log", ptt_app::ipc_settings::clear_outbound_log(app.state()));
    // 当前外联：没有翻译外发时返回空数组（界面写「现在没有联网」），不是 not_ready。
    call!("get_network_peers", ptt_app::ipc_settings::get_network_peers(app.state()));
    skip!("run_erase", "AppHandle<Wry>；守卫见会议中拦截用例");
    call!("run_self_check", ptt_app::ipc_settings::run_self_check(app.state()).await);
    skip!("fix_check", "触发系统设置/权限弹窗等宿主动作");
    skip!("export_diagnostics", "AppHandle<Wry>；装配/隐私红线由 composition::diag_svc 单测覆盖，真导出见 README.md「已知限制」");
    skip!("health_check", "AppHandle<Wry>；各检查项复用 preflight/selftest/models，映射由 ipc_diag 单测覆盖");
    skip!("diagnostics_reveal", "AppHandle<Wry>；路径白名单由 ipc_diag::is_own_export 单测覆盖");
    call!("diag_metrics", ptt_app::ipc_diag::diag_metrics(app.state()).await);
    skip!("selftest_explain", "需自测服务装配（RealEnv）；由 selftest::tests::explain_* 覆盖");
    skip!("usage_get", "参数为枚举区间；由 usage 模块单测覆盖");
    call!("cloud_status", Ok(ptt_app::ipc_settings::cloud_status(app.state())));
    skip!("cloud_usage_get", "参数为枚举区间；由 usage 模块（summarize_cloud）单测覆盖");
    skip!("clear_usage", "AppHandle<Wry>");
    call!("list_sessions", ptt_app::ipc_settings::list_sessions(app.state(), None, None));
    call!("delete_session", ptt_app::ipc_settings::delete_session(app.state(), 9_999));
    call!("history_disk_usage", ptt_app::ipc_settings::history_disk_usage(app.state()));
    call!("history_scrub", ptt_app::ipc_settings::history_scrub(app.state()).await);
    call!("rename_session", ptt_app::ipc_settings::rename_session(app.state(), 9_999, Some("x".into())));
    call!("clear_history", ptt_app::ipc_settings::clear_history(app.state()));
    call!("get_session", ptt_app::ipc_history::get_session(app.state(), 9_999));
    // 句不存在 → `not_found:utterance`，不写库、不外联（票 11）。
    call!(
        "history_edit_translation",
        ptt_app::ipc_history::history_edit_translation(app.state(), 9_999, "x".into())
    );
    // 撤销号不存在 → `not_found:history_op`；内存日志为空，不碰库（票 12）。
    call!("history_undo", ptt_app::ipc_history::history_undo(app.state(), 9_999));
    // 场次不存在 → `not_found:session`，预览不写库、替换不产生撤销号（票 13）。
    call!(
        "history_replace_preview",
        ptt_app::ipc_history::history_replace_preview(app.state(), 9_999, "x".into(), "y".into())
    );
    call!(
        "history_replace",
        ptt_app::ipc_history::history_replace(app.state(), 9_999, "x".into(), "y".into())
    );
    // 会话不存在 → `not_found:session`，在调模型前就返回，不会外联。
    call!(
        "session_summary_generate",
        ptt_app::ipc_history::session_summary_generate(app.state(), 9_999, None).await
    );
    call!("search_history", ptt_app::ipc_history::search_history(app.state(), "你好".into(), 5));
    call!("minutes_get", ptt_app::ipc_history::minutes_get(app.state(), None));
    call!("minutes_refresh", ptt_app::ipc_history::minutes_refresh(app.state()));
    call!("minutes_item_edit", ptt_app::ipc_history::minutes_item_edit(app.state(), 9_999, "x".into()));
    call!("minutes_item_pin", ptt_app::ipc_history::minutes_item_pin(app.state(), 9_999, true));
    call!("minutes_item_delete", ptt_app::ipc_history::minutes_item_delete(app.state(), 9_999));
    call!("minutes_topic_rename", ptt_app::ipc_history::minutes_topic_rename(app.state(), 9_999, 1, "改".into()));
    call!("minutes_topic_delete", ptt_app::ipc_history::minutes_topic_delete(app.state(), 9_999, 1));
    skip!("minutes_export", "参数含导出格式枚举；由 history_svc 单测覆盖");
    // 场次不存在 → `not_found:session`，在碰剪贴板前就返回（真实写入见 e2e_wiring_minutes_copy）。
    call!("minutes_copy", ptt_app::ipc_history::minutes_copy(app.state(), 9_999));
    // N-701：中断片段列表（无筛选=全部历史；空库返回空列表，不是错误）。
    call!("list_interruptions", ptt_app::ipc_history::list_interruptions(app.state(), None));
    // N-360：翻译路由状态是只读快照；未选路由时返回未路由事实，不是 not_ready。
    call!("translate_route_status", ptt_app::ipc_auto::translate_route_status(app.state()));
    call!("speakers_view", ptt_app::ipc_history::speakers_view(app.state(), 9_999));
    call!("speakers_known", Ok(ptt_app::ipc_history::speakers_known(app.state())));
    // 不存在说话人 → `not_found:speaker`，在写库前就返回；真实改名/账本装配见
    // `e2e_speakers_rename_writes_store_and_syncs_the_shared_ledger`（N-1286）。
    call!("speakers_rename", ptt_app::ipc_history::speakers_rename(app.state(), 9_999, Some("x".into())));
    call!("speakers_merge", ptt_app::ipc_history::speakers_merge(app.state(), 9_998, 9_999));
    skip!("speakers_reassign", "参数含句子列表；由 history_svc 单测覆盖");
    call!("speakers_split", ptt_app::ipc_history::speakers_split(app.state(), vec![9_999], None));
    call!("utt_edit_translation", ptt_app::ipc_history::utt_edit_translation(app.state(), 9_999, "x".into()));
    call!("asr_retry", ptt_app::ipc_history::asr_retry(app.state(), 9_999));
    call!("utt_store_id", ptt_app::ipc_history::utt_store_id(app.state(), 9_999));
    call!("backfill_undo", ptt_app::ipc_history::backfill_undo(app.state(), 9_999));
    call!(
        "backfill_recent",
        ptt_app::ipc_history::backfill_recent(app.state(), None, None)
    );
    call!("preflight_run", ptt_app::ipc_preflight::preflight_run(app.state()).await);
    call!("preflight_loopback", ptt_app::ipc_preflight::preflight_loopback(app.state(), false, Some(false)).await);
    call!("selftest_start", ptt_app::ipc_selftest::selftest_start(app.state(), "manual".into()));
    call!("selftest_cancel", ptt_app::ipc_selftest::selftest_cancel(app.state(), "none".into()));
    call!("selftest_last_get", ptt_app::ipc_selftest::selftest_last_get(app.state()));
    call!("output_device_get", ptt_app::ipc_selftest::output_device_get());
    call!("selftest_device_revert", ptt_app::ipc_selftest::selftest_device_revert(app.state()));
    call!("diagnostics_preview", ptt_app::ipc_settings::diagnostics_preview());
    skip!("window_request_key", "AppHandle<Wry>；逻辑见 window_key 单测与 e2e_wiring_overlay 的取键装配用例");
    skip!("window_release_key", "AppHandle<Wry>");
    skip!("overlay_set_interactive_regions", "AppHandle<Wry>；区域逻辑见 overlay 单测与 e2e_wiring_overlay");
    skip!("overlay_persist_size", "AppHandle<Wry>；尺寸折算/夹紧见 overlay::size_for_config 单测，持久化见 ipc_window 空操作用例");
    skip!("system_mt_status", "三态映射由 ipc_sysmt 单测覆盖；此处不触真实系统翻译 helper");
    skip!("system_mt_prepare", "四结果映射与重入拒绝由 ipc_sysmt 单测覆盖；此处不弹系统下载窗");
    // 出厂无会话 → rejected:not_in_session + 白话文案，不是 not_ready（票 19 系统翻译横幅的「重试」入口）。
    call!("retry_system_mt", ptt_app::ipc_sysmt::retry_system_mt(app.state(), "listen".into(), None).await);

    assert!(bad.is_empty(), "空配置/无模型/无 Key 下命令表现异常：\n{}", bad.join("\n"));

    // 注册表与遍历表必须一致：新增命令不登记到这里，本用例变红。
    let mut covered_sorted: Vec<String> = covered.iter().map(|s| (*s).to_string()).collect();
    covered_sorted.sort();
    covered_sorted.dedup();
    let registered = registered_commands();
    let missing: Vec<&String> = registered.iter().filter(|c| !covered_sorted.contains(c)).collect();
    let extra: Vec<&String> = covered_sorted.iter().filter(|c| !registered.contains(c)).collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "命令注册表与遍历表不一致：未登记 {missing:?}；多余 {extra:?}"
    );
    r.shutdown();
}

// ───────────── N-1286：speakers_rename 的命令级真实装配 ─────────────
//
// 能真失败：命令只写库不同步内存账本 → `speakers_known` 读不到新名；只同步账本不写库 →
// 重开场次后从库回读还是旧称呼；命令拿错 label（库行 label 与账本 key 不一致）→ 账本静默不改。
// 后续句的名字解析由前端 `windows/overlay/rowOps.ts` 每行读 `speakers_known`（`NameSource.test.ts` 覆盖），
// 这里锁住它依赖的后端半边：同一个账本既能被 `speakers_rename` 写、也能被 `speakers_known` 读。
#[tokio::test]
async fn e2e_speakers_rename_writes_store_and_syncs_the_shared_ledger() {
    use ptt_store::{ChainKind, NewSession, NewUtterance, Tier};
    use tauri::Manager;

    let r = rig(Opts::default()).await;
    let app = tauri::test::mock_app();
    app.manage(r.root.state.clone());

    // 库是真相：一场 + 说话人 spk0 + 一句旁听。
    let (session_id, speaker_id) = {
        let mut s = r.root.state.services().store.lock().unwrap();
        let session = s
            .create_session(NewSession {
                started_at: 1,
                preset: "careful".into(),
                tier: Tier::B,
                peer_lang: "en".into(),
                my_lang: "zh".into(),
                title: None,
                no_save: false,
            })
            .unwrap();
        let spk = s.upsert_speaker(session, "spk0").unwrap();
        let mut u = NewUtterance::new(session, ChainKind::Listen, "hello", 2);
        u.speaker_id = Some(spk);
        s.add_utterance(u).unwrap();
        // 记录中的场次不开放改名（票 08）：这里先结束，命令层仍按真实路径写库+同步账本。
        s.end_session(session, 3).unwrap();
        (session, spk)
    };

    // 生产 `lib.rs::compose_root` 把同一个 DiarTagger 同时交给旁听 actor 与 `services.tagger`；
    // 测试夹具的 Engines.tagger 为 None，这里用真实 DiarTagger 复现命令层这一半的接线。
    let tagger: std::sync::Arc<dyn ptt_app::listen::ports::SpeakerTagger> =
        std::sync::Arc::new(ptt_app::listen::diar::DiarTagger::new(
            ptt_diar::Diarizer::new(
                ptt_diar::DiarConfig::for_level(ptt_diar::DiarLevel::Off),
                None,
            )
            .unwrap(),
        ));
    assert!(
        r.root.state.services().tagger.set(tagger).is_ok(),
        "夹具里账本只装一次"
    );

    // 改名：回执是 rename，库写成功，同一个账本读回新名（后续句按 label 查它显示）。
    let rcpt =
        ptt_app::ipc_history::speakers_rename(app.state(), speaker_id, Some("王经理".into()))
            .unwrap();
    assert_eq!(rcpt.op, "rename");
    assert_eq!(rcpt.updated_count, 1);
    let known = ptt_app::ipc_history::speakers_known(app.state());
    assert_eq!(
        known
            .iter()
            .map(|k| (k.label.as_str(), k.name.as_str(), k.source.as_str()))
            .collect::<Vec<_>>(),
        vec![("spk0", "王经理", "user")],
        "账本必须带新名，后续句才显示得出来"
    );

    // 重开场次（真实命令）后，从库回读旧场次仍带新名。
    r.root.state.session_start().unwrap();
    r.root.state.session_end();
    let view = ptt_app::ipc_history::speakers_view(app.state(), session_id).unwrap();
    let sp = view
        .speakers
        .iter()
        .find(|s| s.id == speaker_id)
        .expect("旧场次的说话人还在");
    assert_eq!(sp.label, "spk0");
    assert_eq!(sp.display_name.as_deref(), Some("王经理"));

    // 恢复默认称呼：账本同步清掉，不再把旧名带回后续句子。
    ptt_app::ipc_history::speakers_rename(app.state(), speaker_id, None).unwrap();
    assert!(ptt_app::ipc_history::speakers_known(app.state()).is_empty());
    r.shutdown();
}

// ───────────── 声音列表试听：显式来源只写本机耳机，不写虚拟麦 ─────────────
//
// 能真失败：`voice_preview` 把显式来源当正式发送（写到虚拟麦）→ vmic 样本数变化；不检查结果就当作成功 →
// 耳机端始终没有样本。
#[tokio::test]
async fn e2e_voice_preview_explicit_source_writes_only_headphone() {
    use tauri::Manager;
    let r = rig(Opts::default()).await;
    let app = tauri::test::mock_app();
    app.manage(r.root.state.clone());
    let cfg_before = r.root.config();

    // 系统声音恒可用（不依赖本地模型），用它验证出口。
    ptt_app::ipc::voice_preview(app.state(), "zh".into(), "system".into(), None, None)
        .expect("系统声音试听应受理");

    let hp = r.hp_writer.samples.load(Ordering::SeqCst);
    let vmic = r.writer.samples.load(Ordering::SeqCst);
    assert!(
        wait_until(5, || r.hp_writer.samples.load(Ordering::SeqCst) > hp).await,
        "试听应写入本机耳机/系统输出"
    );
    assert_eq!(
        r.writer.samples.load(Ordering::SeqCst),
        vmic,
        "声音列表试听绝不写虚拟麦"
    );
    assert_eq!(r.root.config(), cfg_before, "试听 ≠ 选用：不得改任何配置");
    r.shutdown();
}

// 字幕行内「听」的入口校验：非法链路 / 空译文 / 0 号句 → `rejected:subtitle_listen_invalid`（白话，无错误码）。
// 这些拒绝发生在取发言运行时之前，所以全新装配也能直接验证；真正的“只写耳机”在 speak actor 用例（N-1121）里。
#[tokio::test]
async fn e2e_subtitle_listen_rejects_invalid_chain_empty_text_and_zero_id() {
    use tauri::Manager;
    let r = rig(Opts::default()).await;
    let app = tauri::test::mock_app();
    app.manage(r.root.state.clone());

    for (utt_id, chain, text) in [
        (1u32, "nope", "你好"),
        (1, "listen", "   "),
        (0, "listen", "你好"),
    ] {
        let e = ptt_app::ipc::subtitle_listen(app.state(), utt_id, chain.into(), text.into())
            .unwrap_err();
        assert_eq!(
            e.detail.as_deref(),
            Some("rejected:subtitle_listen_invalid"),
            "{utt_id}/{chain}/{text:?}"
        );
        assert!(!e.user_message.contains("E_"), "拒绝理由必须白话");
        assert!(!e.user_message.trim().is_empty());
    }
    r.shutdown();
}

// 声音列表试听的两种拒绝：模型缺失 → `rejected:voice_unavailable`；非法语言/来源 → `rejected:voice_preview_invalid`。
#[tokio::test]
async fn e2e_voice_preview_rejects_unavailable_model_and_invalid_args() {
    use tauri::Manager;
    // 夹具的模型根统一注入（默认与生产同源，开发机会看到 `.cache/models`）；
    // 本用例要测“模型缺失”，显式给一个空根。
    let models = tempfile::tempdir().unwrap();
    let r = rig(Opts {
        model_root: Some(models.path().to_path_buf()),
        ..Opts::default()
    })
    .await;
    let app = tauri::test::mock_app();
    app.manage(r.root.state.clone());

    // 模型根目录为空：Kokoro 未下载 → 不可用（不能悄悄换成系统声音）。
    let e = ptt_app::ipc::voice_preview(
        app.state(),
        "zh".into(),
        "kokoro".into(),
        Some("46".into()),
        None,
    )
    .unwrap_err();
    assert_eq!(e.detail.as_deref(), Some("rejected:voice_unavailable"));

    for (lang, engine) in [("fr", "system"), ("zh", "nope")] {
        let e = ptt_app::ipc::voice_preview(app.state(), lang.into(), engine.into(), None, None)
            .unwrap_err();
        assert_eq!(
            e.detail.as_deref(),
            Some("rejected:voice_preview_invalid"),
            "{lang}/{engine}"
        );
    }
    r.shutdown();
}

// ───────────── ⑤ 离线回放：组合根真接线（票 135） ─────────────
//
// 能真失败：把 `services.replay` 的装配删掉 → `replay_probe` 返回 `unavailable:replay`、
// `enabled=false`；配置里的 `ctx_turns` 没进到翻译请求 → 第二条请求里能看到上一条的译文。

fn write_bursts_wav(path: &std::path::Path, parts: &[(f32, u32)]) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 16_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec).expect("create wav");
    let mut idx: u64 = 0;
    for &(amp, ms) in parts {
        for _ in 0..ms * 16 {
            let x = amp * (2.0 * std::f32::consts::PI * 300.0 * idx as f32 / 16_000.0).sin();
            w.write_sample((x * 32767.0).round() as i16).expect("write");
            idx += 1;
        }
    }
    w.finalize().expect("finalize");
}

#[tokio::test]
async fn e2e_wiring_offline_replay_uses_composed_services_and_config() {
    use tauri::Manager;
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("meeting.wav");
    write_bursts_wav(&wav, &[(0.3, 800), (0.0, 1200), (0.3, 800), (0.0, 1200)]);
    // `ctx_turns=0` 是合法配置（schema 下限 0）：第二句的请求里不该再出现第一句的译文。
    let r = rig(Opts {
        patch: json!({"llm": {"tasks": {"translate": {"ctx_turns": 0}}}}),
        ..Opts::default()
    })
    .await;
    let app = tauri::test::mock_app();
    app.manage(r.root.state.clone());
    let path = wav.display().to_string();

    // ① 组合根真接上了 `services.replay`（否则这里就是 unavailable:replay）。
    let probe = ptt_app::ipc_replay::replay_probe(
        app.state(),
        path.clone(),
        "recognize_translate".into(),
        None,
    )
    .expect("probe");
    assert!(probe.enabled, "组合根里回放要可用: {:?}", probe.reason);
    assert_eq!(probe.sample_rate, 16_000);
    assert!(probe.duration_ms >= 3_000, "WAV 头读得出时长");

    // ② 真跑：ASR → 翻译（假 LLM 接口）→ 逐句回到 status。
    let run = ptt_app::ipc_replay::replay_start(
        app.state(),
        path.clone(),
        "recognize_translate".into(),
        None,
    )
    .expect("start");
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let st = loop {
        let st =
            ptt_app::ipc_replay::replay_status(app.state(), run.run_id.clone()).expect("status");
        if st.state != "running" || std::time::Instant::now() > deadline {
            break st;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(st.state, "complete", "回放要跑完");
    assert!(st.done >= 2, "两段语音至少两句，实际 {}", st.done);
    let last = st.lines.last().expect("有逐句结果");
    assert_eq!(
        last.translated, "Translated text",
        "真实翻译路由的译文要回到逐句结果"
    );

    // ③ 输入侧：配置（ctx_turns=0）真的到达了翻译请求。
    let reqs = r.srv.received_requests().await.unwrap_or_default();
    assert!(reqs.len() >= 2, "两句各发一次翻译请求");
    let second = String::from_utf8_lossy(&reqs[1].body);
    assert!(
        !second.contains("Translated text"),
        "ctx_turns=0 时第二句不带上一句译文: {second}"
    );

    ptt_app::ipc_replay::replay_discard(app.state(), run.run_id).expect("discard");
    r.shutdown();
}
