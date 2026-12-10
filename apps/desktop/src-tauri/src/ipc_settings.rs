//! 配置 / 向导 / 设置子页 / 诊断隐私 / 用量命令（W1）。薄转发：业务在 `composition::*`，DTO 在 `dto.rs`。
//! 需要真机/平台能力的命令（权限、驱动、设备、模型下载…）不在这里，见 spec/ipc.md「实现状态」表。

use std::sync::{Arc, PoisonError};

use ptt_core::preset::TierLetter;
use ptt_core::privacy::{self, run_erase as core_run_erase};
use ptt_core::{AppError, Config, ErrorCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use specta::Type;
use tauri::{AppHandle, State};

use crate::composition::config_svc::{changed_keys, mask_secrets};
use crate::composition::outbound::OutboundEntry;
use crate::composition::privacy_svc::{self, erase_error, AppEraser, Probe, SelfCheckEnv};
use crate::composition::translate_probe_svc::TranslateProbe;
use crate::composition::usage::{cloud_usage_lines, usage_lines, RangeArg};
use crate::dto::{
    CloudProviderStatusDto, CloudStatusDto, CloudUsageLine, ConfigExport, ConfigImportArgs,
    DataFlowReport, EraseItem, EraseReport, HotkeyIssue, HotkeyIssueKind, HotkeyMap, Hotword,
    HotwordSide, ImportOutcome, LlmModelDto, LlmModelsResult, LlmTestResult, LocalLlmProbe,
    LocalModelDto, Persisted, PinyinPreview, PresetApplied, PresetId, SelfCheckId, SelfCheckItem,
    SessionSummary, UsageLine, UsageRangeArg,
};
use crate::ipc::{emit_applied, AppErrorDto, AppState, ChainTag, Res};

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

/// 配置变化后的统一收尾：把变化的键喂给两条链路的状态机（`devices.*` 在采集中会触发 RebuildDevices），
/// 并刷新托盘（`onboarding.done` 会改变菜单文案）。
pub(crate) fn after_change(app: &AppHandle, state: &AppState, old: &Config, new: &Config) {
    let keys = changed_keys(old.as_value(), new.as_value());
    // N-1145：翻译接口身份变了（换服务商/路由、改任一后端的协议/地址/模型/Key），旧首 token 实测不再代表
    // 现在的接口：清空，报告回到“还没测过”（与测试失败同语义），等用户重测。
    invalidate_translate_probe(&state.services().translate_probe, &keys);
    // 用户显式切换“登录时自动启动”才改系统登录项（不在启动时用配置对账，见 integration::set_autostart）。
    if let Some(want) = autostart_change(&keys, new) {
        if let Err(e) =
            crate::integration::set_autostart(&crate::platform::TauriAutostart(app.clone()), want)
        {
            tracing::warn!(target: "ptt::app", err = %e, "set autostart failed");
            // W-07：系统登录项没改成功时给一行白话（设置页开关已翻过去，别让用户以为生效了）。
            crate::ipc::emit_outbound(
                app,
                &crate::ipc::Outbound::QuickToast(crate::quick::toast_for(
                    "autostart_failed",
                    None,
                )),
            );
        }
    }
    // N-044：让字幕窗等其它窗口即时重读配置（只带路径，不带值）。
    emit_config_changed(app, &keys);
    // P2-2：设置里把“显示字幕”打开 → 立即显示字幕窗（与 ⌃⌥S 一致；不等第一句字幕）。无焦点显示。
    if subtitle_switch_turned_on(&keys, old, new)
        && !crate::overlay_auto::cached_visible()
        && crate::overlay_auto::show_without_focus(app)
    {
        crate::overlay_visibility_changed(app);
    }
    // 票 58：及时总结整窗模式。打开时把字幕窗带出并广播显式事件（08 册：前后端不得用窗口 visible 反推模式）；
    // 关闭时字幕开关开着 → 留在窗口回字幕模式，关着 → 窗口消失（不留下无主字幕窗）。
    if let Some(on) = minutes_mode_transition(old, new) {
        crate::ipc::emit_outbound(app, &state.overlay_minutes_mode_out(on));
        if on {
            if !crate::overlay_auto::cached_visible()
                && crate::overlay_auto::show_without_focus(app)
            {
                crate::overlay_visibility_changed(app);
            }
        } else if new.get_bool("subtitle.enabled") != Some(true) {
            if let Some(w) = tauri::Manager::get_webview_window(
                app,
                crate::windows::WindowKind::Overlay.spec().label,
            ) {
                if w.is_visible().unwrap_or(false) && w.hide().is_ok() {
                    crate::overlay_visibility_changed(app);
                }
            }
        }
    }
    // F1：设置里把“显示字幕”关了 → 正在显示的字幕窗随之收起（持久选择，开关即真相）。
    if keys.iter().any(|k| k == "subtitle.enabled")
        && !new.get_bool("subtitle.enabled").unwrap_or(false)
    {
        if let Some(w) = tauri::Manager::get_webview_window(
            app,
            crate::windows::WindowKind::Overlay.spec().label,
        ) {
            if w.is_visible().unwrap_or(false) && w.hide().is_ok() {
                crate::overlay_visibility_changed(app);
            }
        }
    }
    let restart_hint = restart_notice(&keys);
    if keys
        .iter()
        .any(|k| k == "privacy.log_max_mb" || k == "privacy.log_keep_days")
    {
        crate::apply_log_policy(app, new);
    }
    let lan_captions_changed = keys.iter().any(|k| k.starts_with("lan_captions."));
    let mut applied = if keys.is_empty() {
        state.dispatch_none()
    } else {
        state.config_changed(keys)
    };
    // 同网络看字幕（ADR-0022，票 07）：通用 `set_config` 写开关/端口时走与专用命令同一条应用逻辑。
    if lan_captions_changed {
        applied.events.extend(state.lan_captions_apply().events);
    }
    // 设置里改了白名单键会让“当前场景”变成“已改动”（或改回）：状态变了才发 `scene_changed`（T-0048）。
    if let Some(o) = state.scene_changed_outbound(None) {
        applied.events.push(o);
    }
    emit_applied(app, &applied);
    // WB-2（票 28）：及时总结开关变化时同步“无记录也落库”的总结记录；记录开关本身不变。
    if minutes_mode_transition(old, new).is_some() {
        state.minutes_capture_sync();
    }
    // V2-11 / M9：启动时才读一次的键（运行态不重建）统一给一行「重开应用后生效」提示，别让用户以为改了就生效。
    if let Some(toast) = restart_hint {
        crate::ipc::emit_outbound(app, &crate::ipc::Outbound::QuickToast(toast));
    }
}

/// `subtitle.enabled` 这次由关（或缺省）变开（纯决策，可单测）：设置页开关要立即显示窗口（P2-2）。
pub fn subtitle_switch_turned_on(keys: &[String], old: &Config, new: &Config) -> bool {
    keys.iter().any(|k| k == "subtitle.enabled")
        && new.get_bool("subtitle.enabled") == Some(true)
        && old.get_bool("subtitle.enabled") != Some(true)
}

/// 及时总结开关这次是否真的切换了（纯决策，可单测）：返回 `Some(新值)` 表示要切字幕窗内容模式。
pub fn minutes_mode_transition(old: &Config, new: &Config) -> Option<bool> {
    let was = old.get_bool("llm.tasks.minutes.enabled").unwrap_or(false);
    let now = new.get_bool("llm.tasks.minutes.enabled").unwrap_or(false);
    (was != now).then_some(now)
}

/// 只在应用启动时读取、运行中改了不会重建对应组件的配置键（前缀匹配）。
/// - `perf.diarization`：说话人区分档位（`lib.rs::compose_root` 启动时建 Diarizer）；
/// - `perf.tier_override`：启动时判定档位。
///
/// 票 10（2026-12-03 用户裁定「切换也要支持热切」）：`link.*` 已全部移出本清单——云端腿由
/// `CloudLifecycle::configure` 按配置指纹热重建（先停旧腿、再按新 scheme/provider/凭据建新腿），
/// 运行中切换不再要求重开应用。可热更的 `link.listen.voice` / `link.cloud.fallback_local` /
/// `link.cloud.consent.*` 原本就由各腿 `configure` 即时读取。
///
/// 其余键（发言/TTS/翻译/旁听/热键/设备/保留期等）经 `PipelineHandle::configure` 即时生效。
pub(crate) const NEXT_START_KEYS: &[&str] = &["perf.diarization", "perf.tier_override"];

pub(crate) fn needs_restart(keys: &[String]) -> bool {
    keys.iter().any(|k| {
        NEXT_START_KEYS
            .iter()
            .any(|p| k == p || k.starts_with(&format!("{p}.")))
    })
}

/// 保存了「重开应用才生效」的键 → 给一行白话（纯决策，可单测）。
/// 会话中与非会话中都用这一句：真实语义都是重开进程，结束会话不生效。
pub(crate) fn restart_notice(keys: &[String]) -> Option<crate::quick::QuickToast> {
    needs_restart(keys).then(|| crate::quick::toast_for("next_start_notice", None))
}

/// 这些配置键变化会改变“翻译接口身份”（N-1145）：换路由（`llm.tasks.translate.*`），或任一后端的
/// 协议/地址/模型/Key（`llm.backends.<后端>.*`）。变化后上一次首 token 实测已不代表现在的接口，须清空。
pub(crate) fn translation_identity_changed(keys: &[String]) -> bool {
    keys.iter().any(|k| {
        matches!(
            k.as_str(),
            "llm.tasks.translate.primary"
                | "llm.tasks.translate.fallback"
                | "llm.tasks.translate.mode"
        ) || (k.starts_with("llm.backends.")
            && [".kind", ".base_url", ".model", ".api_key"]
                .iter()
                .any(|f| k.ends_with(f)))
    })
}

/// 配置写入后按变化键清空旧首 token 实测（与“测试失败”同语义：报告省略两个字段）。
fn invalidate_translate_probe(probe: &TranslateProbe, keys: &[String]) {
    if translation_identity_changed(keys) {
        probe.clear();
    }
}

/// 前端事件 `config://changed` 的名字（N-044）：设置改动后广播给所有窗口（字幕窗据此重读配置）。
pub(crate) const CONFIG_CHANGED_EVENT: &str = "config://changed";

/// `config://changed` 的载荷：本次变化的点分路径（不含值）；无变化不发。
pub(crate) fn config_changed_payload(keys: &[String]) -> Option<Value> {
    (!keys.is_empty()).then(|| json!({ "paths": keys }))
}

/// 广播 `config://changed`（只带路径，不带值）。`lan_captions_set` 与通用 `set_config` 共用。
pub(crate) fn emit_config_changed<R: tauri::Runtime>(app: &AppHandle<R>, keys: &[String]) {
    if let Some(p) = config_changed_payload(keys) {
        if let Err(e) = tauri::Emitter::emit(app, CONFIG_CHANGED_EVENT, p) {
            tracing::warn!(target: "ptt::app", err = %e, "config_changed emit failed");
        }
    }
}

/// 配置写入后的标准通知：广播 `config://changed` 并把变化键喂给两条链路。
/// `after_change` 对只涉及模型/声音键的命令走同一组原语；运行时无关，便于 mock 验收。
pub(crate) fn notify_config_change<R: tauri::Runtime>(
    app: &AppHandle<R>,
    state: &AppState,
    old: &Config,
    new: &Config,
) -> crate::ipc::Applied {
    let keys = changed_keys(old.as_value(), new.as_value());
    emit_config_changed(app, &keys);
    if keys.is_empty() {
        state.dispatch_none()
    } else {
        state.config_changed(keys)
    }
}

/// 本次变化是否包含 `general.autostart`；是则返回新取值。
pub(crate) fn autostart_change(keys: &[String], new: &Config) -> Option<bool> {
    keys.iter()
        .any(|k| k == "general.autostart")
        .then(|| new.get_bool("general.autostart").unwrap_or(false))
}

// ───────────── 本地 LLM 探测 ─────────────

/// 本地后端状态探测（只检测与引导，不下载模型）：`kind` = `ollama` | `lmstudio`；`base_url` 缺省用各自默认地址，
/// 且只允许回环地址（`ptt_translate::local::detect` 内校验，非回环按“未运行”处理并提示）。
#[tauri::command]
#[specta::specta]
pub async fn local_llm_probe(kind: String, base_url: Option<String>) -> Res<LocalLlmProbe> {
    use crate::composition::llm::{default_local_url, local_hint, local_state_str, probe_local};
    use ptt_translate::local::{LocalKind, LocalState};
    let Some(k) = LocalKind::from_kind(&kind) else {
        return Err(AppErrorDto::rejected(
            "local_kind",
            "只支持检测 Ollama 或 LM Studio",
        ));
    };
    let url = base_url
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| default_local_url(k).to_string());
    let installed: ptt_translate::http::InstalledCheck =
        std::sync::Arc::new(crate::platform::local_llm_installed);
    let st = probe_local(k, &url, installed)
        .await
        .ok_or_else(|| AppError::internal("local_probe_client"))?;
    Ok(LocalLlmProbe {
        reachable: !matches!(st.state, LocalState::NotInstalled | LocalState::NotRunning),
        state: local_state_str(st.state).to_string(),
        hint: local_hint(k, &st).to_string(),
        models: st
            .models
            .iter()
            .map(|m| LocalModelDto {
                name: m.name.clone(),
                size_b: m.size_b,
                load: match m.load {
                    ptt_translate::local::ModelLoad::Loaded => "loaded",
                    ptt_translate::local::ModelLoad::Loading => "loading",
                    ptt_translate::local::ModelLoad::Unloaded => "unloaded",
                }
                .to_string(),
            })
            .collect(),
    })
}

// ───────────── 模型列表（票 01，`llm_list_models`） ─────────────

/// `llm_list_models` 的核心：只读**已保存配置**（`llm.backends.<backend>` 的 kind / base_url / api_key），
/// 绝不接受调用方传入地址或 Key。本机 kind 复用 `local_llm_probe` 的探测；OpenAI 兼容 kind 查
/// `GET {base_url}models`；其它 kind 不发请求、返回 `unsupported`。语义见 spec/ipc/02a。
pub(crate) async fn llm_models_of(
    cfg: &Config,
    backend: &str,
    installed: ptt_translate::http::InstalledCheck,
) -> LlmModelsResult {
    use crate::composition::llm::{default_local_url, local_hint, probe_local};
    use ptt_translate::local::{LocalKind, LocalState, ModelLoad};

    let Some(saved) = cfg
        .as_value()
        .get("llm")
        .and_then(|v| v.get("backends"))
        .and_then(|v| v.get(backend))
    else {
        return models_result("unsupported", Vec::new());
    };
    let kind = saved.get("kind").and_then(Value::as_str).unwrap_or("");
    let base_url = saved
        .get("base_url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let api_key = saved.get("api_key").and_then(Value::as_str).unwrap_or("");

    if let Some(k) = LocalKind::from_kind(kind) {
        let url = if base_url.is_empty() {
            default_local_url(k).to_string()
        } else {
            base_url.to_string()
        };
        let Some(st) = probe_local(k, &url, installed).await else {
            return models_result("unreachable", Vec::new());
        };
        let unreachable = st.remote_blocked
            || matches!(st.state, LocalState::NotInstalled | LocalState::NotRunning);
        let mut models: Vec<LlmModelDto> = st
            .models
            .iter()
            .map(|m| LlmModelDto {
                id: m.name.clone(),
                load: Some(
                    match m.load {
                        ModelLoad::Loaded => "loaded",
                        ModelLoad::Loading => "loading",
                        ModelLoad::Unloaded => "unloaded",
                    }
                    .to_string(),
                ),
            })
            .collect();
        models.sort_by(|a, b| a.id.cmp(&b.id));
        models.dedup_by(|a, b| a.id == b.id);
        models.truncate(ptt_translate::model_list::MAX_MODELS);
        let state = if unreachable {
            "unreachable"
        } else if models.is_empty() {
            "empty"
        } else {
            "ok"
        };
        let mut out = models_result(state, models);
        out.hint = local_hint(k, &st).to_string();
        return out;
    }

    if !ptt_translate::model_list::is_openai_compatible(kind) {
        return models_result("unsupported", Vec::new());
    }
    let found = ptt_translate::model_list::fetch_openai_models(base_url, api_key).await;
    models_result(
        found.state.as_str(),
        found
            .models
            .into_iter()
            .map(|id| LlmModelDto { id, load: None })
            .collect(),
    )
}

/// 结果 + 对应状态的白话兜底（界面已知状态用自己的逐字文案；这里只保证任何状态都有一句话）。
fn models_result(state: &str, models: Vec<LlmModelDto>) -> LlmModelsResult {
    LlmModelsResult {
        state: state.to_string(),
        models,
        hint: llm_models_hint(state).to_string(),
    }
}

fn llm_models_hint(state: &str) -> &'static str {
    match state {
        "ok" => "已获取模型列表",
        "empty" => "服务商没有返回模型。也可以直接填写模型名。",
        "unsupported" => "这个翻译服务不能自动获取模型。请直接填写模型名。",
        "no_key" => "先填写并保存 Key，再获取模型列表。也可以直接填写模型名。",
        "unauthorized" => "Key 没通过验证。也可以直接填写模型名。",
        "unreachable" => "连不上服务商，检查地址和网络。也可以直接填写模型名。",
        "http_error" => "服务商暂时没有回应。也可以直接填写模型名。",
        "bad_response" => "没看懂服务商返回的模型列表。也可以直接填写模型名。",
        _ => "请直接填写模型名。",
    }
}

/// 设置页「选择模型」的只读模型列表（`llm_list_models`）：只读已保存配置，绝不接受前端传入的地址或 Key。
#[tauri::command]
#[specta::specta]
pub async fn llm_list_models(state: State<'_, AppState>, backend: String) -> Res<LlmModelsResult> {
    let cfg = state.services().config.get();
    let installed: ptt_translate::http::InstalledCheck =
        std::sync::Arc::new(crate::platform::local_llm_installed);
    let out = llm_models_of(&cfg, &backend, installed).await;
    // 日志只记 backend / state / 数量；不记 URL、Key、响应体（红线）。
    tracing::info!(
        target: "ptt::app",
        backend = %backend,
        state = %out.state,
        count = out.models.len(),
        "llm list models"
    );
    Ok(out)
}

/// 设置页“测试连接”：用指定后端真翻一句固定样例句（不含用户内容）。语义见 spec/ipc.md `llm_test`。
/// 失败不是命令级错误：返回 `ok=false` + 标准错误（`E_TR_AUTH` 等，不含 URL/响应体/Key）。
#[tauri::command]
#[specta::specta]
pub async fn llm_test(state: State<'_, AppState>, backend: String) -> Res<LlmTestResult> {
    let services = state.services();
    // 不可达（用户可达性核对）：`composition/root.rs` 的 compose 末尾无条件 `services.llm.set`，命令只在装配完成后才可能被调用。
    let Some(hub) = services.llm.get().cloned() else {
        return Err(AppErrorDto::not_ready("llm_test"));
    };
    let cfg = services.config.get();
    let outcome = hub.test_backend(&cfg, &backend).await;
    // N-1119：只有测的是当前默认翻译后端时，才把首 token 计入能力报告；失败清空旧值。
    if cfg.get_str("llm.tasks.translate.primary") == Some(backend.as_str()) {
        match (outcome.ok, outcome.first_token_ms) {
            (true, Some(ms)) => services.translate_probe.record(ms),
            _ => services.translate_probe.clear(),
        }
    }
    Ok(LlmTestResult::from_outcome(&outcome, &cfg))
}

// ───────────── 配置 ─────────────

/// 读配置（密钥以占位回传，见 `config_svc::SECRET_MASK`）。
#[tauri::command]
#[specta::specta]
pub fn get_config(state: State<'_, AppState>) -> Res<Value> {
    Ok(mask_secrets(state.services().config.get().as_value()))
}

/// 界面记忆状态（`state.json.ui`，V2 G05；不进 config、不进导出）：设置页上次停留标签、关闭提示是否看过、
/// 上次看到的版本、已看过的一次性提示、麦克风提示是否折叠。
#[tauri::command]
#[specta::specta]
pub fn ui_state_get(state: State<'_, AppState>) -> Res<crate::dto::UiState> {
    Ok(state.services().ui_state.get().into())
}

/// 合并修改界面记忆状态（**白名单键**：`close_hint_seen`/`wizard_close_hint_seen`/`last_seen_version`/`hints_seen`/`settings_tab`/
/// `mic_hint_collapsed`）。未知键 → 错误 `detail=invalid_key:<键>`，取值不对 → `invalid_value:<键>`；失败时一个字都不生效。
#[tauri::command]
#[specta::specta]
pub fn ui_state_set(state: State<'_, AppState>, patch: Value) -> Res<crate::dto::UiState> {
    Ok(state.services().ui_state.set(&patch)?.into())
}

/// 合并修改（JSON merge patch；占位密钥视为不改）。校验 config.schema.json；改预设涉及的开关自动重判 `preset`。
#[tauri::command]
#[specta::specta]
pub fn set_config(app: AppHandle, state: State<'_, AppState>, patch: Value) -> Res<Value> {
    let svc = &state.services().config;
    let old = svc.get();
    let new = set_patch_with_hotkey_preflight(state.services(), &patch)?;
    after_change(&app, &state, &old, &new);
    Ok(mask_secrets(new.as_value()))
}

/// 发言热键自动开运行（`hotkeys.auto_open_run=true`，票 10 / U-36）：与 `set_config` 同一条落盘 + 广播路径
/// （写 `run.enabled=true`，发 `config://changed`，喂两条链路并刷新托盘）。返回 false = 没写成。
pub(crate) fn set_run_enabled(app: &AppHandle, state: &AppState) -> bool {
    let svc = &state.services().config;
    let old = svc.get();
    if old.get_bool("run.enabled").unwrap_or(true) {
        return true;
    }
    let patch = json!({"run": {"enabled": true}});
    let Ok(new) = set_patch_with_hotkey_preflight(state.services(), &patch) else {
        return false;
    };
    after_change(app, state, &old, &new);
    true
}

/// `set_config` 的落盘路径：热键变化先预检（规格/冲突/向系统试注册），成功才保存；失败返回
/// `E_HOTKEY_CONFLICT`（`detail=hotkey:<键名>:<原因>`），配置不变、旧键保持（T-0051，见 `meeting_ux::preflight_hotkeys`）。
/// 平台热键服务未装配（测试/降级）时只做规格与冲突检查。
pub(crate) fn set_patch_with_hotkey_preflight(
    services: &crate::composition::Services,
    patch: &Value,
) -> Result<Config, AppError> {
    services.config.set_patch_checked(patch, |old, new| {
        crate::meeting_ux::preflight_hotkeys(services.hotkey.get().map(|s| s.as_ref()), old, new)?;
        // 自听（N-1166）：只在「关 → 开」时校验实际输出是不是耳机类；外放拒绝开启（会把自己的译音再收回来）。
        // 泵未装配（单测/降级）时跳过，实际出声仍受 `GatedOutput` 的设备守卫约束。
        let turning_on = !old.get_bool("speak.self_monitor").unwrap_or(true)
            && new.get_bool("speak.self_monitor").unwrap_or(true);
        if turning_on {
            if let Some(pump) = services.pump.get() {
                if let Err(block) = pump.self_monitor_guard() {
                    return Err(AppError::with_detail(
                        ErrorCode::DeviceSame,
                        format!("self_monitor:{}", block.code()),
                    ));
                }
            }
        }
        Ok(())
    })
}

#[tauri::command]
#[specta::specta]
pub fn apply_preset(
    app: AppHandle,
    state: State<'_, AppState>,
    id: PresetId,
) -> Res<PresetApplied> {
    let svc = &state.services().config;
    let old = svc.get();
    let applied = svc.apply_preset(id.into())?;
    after_change(&app, &state, &old, &applied.config);
    Ok(applied.into())
}

/// 恢复推荐设置：按当前生效档位（手动覆盖优先，否则检测档位；都没有 = schema 默认）；
/// 不清除 `perf.tier_override`（V2-08/09）。
#[tauri::command]
#[specta::specta]
pub fn restore_recommended(app: AppHandle, state: State<'_, AppState>) -> Res<Value> {
    let svc = &state.services().config;
    let old = svc.get();
    let tier: Option<TierLetter> =
        crate::ipc_auto::effective_tier(&old, state.services().bench.cached().as_ref())
            .as_deref()
            .and_then(TierLetter::parse);
    let new = svc.restore_recommended(tier)?;
    after_change(&app, &state, &old, &new);
    Ok(mask_secrets(new.as_value()))
}

/// 导出配置（剥除全部密钥）。
#[tauri::command]
#[specta::specta]
pub fn config_export(state: State<'_, AppState>) -> Res<ConfigExport> {
    Ok(ConfigExport {
        text: state.services().config.export(),
    })
}

/// `config_import` 的来源：`text` 与 `path` 严格二选一（P3-v2-09-2：两个都给以前静默取 `text`，现在拒绝）。
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ImportSource {
    Text(String),
    Path(String),
}

pub(crate) fn import_source(args: ConfigImportArgs) -> Result<ImportSource, AppError> {
    match (args.text, args.path) {
        (Some(t), None) => Ok(ImportSource::Text(t)),
        (None, Some(p)) => Ok(ImportSource::Path(p)),
        (Some(_), Some(_)) => Err(AppError::internal("config_import_both_sources")),
        (None, None) => Err(AppError::internal("config_import_no_source")),
    }
}

/// 导入配置（`text` 与 `path` 二选一，两个都给 = 拒绝）。
#[tauri::command]
#[specta::specta]
pub fn config_import(
    app: AppHandle,
    state: State<'_, AppState>,
    args: ConfigImportArgs,
) -> Res<ImportOutcome> {
    let text = match import_source(args)? {
        ImportSource::Text(t) => t,
        ImportSource::Path(p) => read_import_file(&p)?,
    };
    let svc = &state.services().config;
    let old = svc.get();
    // B380：导入也走热键预检（规格/冲突/向系统试注册），失败不落盘、带原因标签。
    let services = state.services();
    let out = svc.import_checked(&text, |old, new| {
        crate::meeting_ux::preflight_hotkeys(services.hotkey.get().map(|s| s.as_ref()), old, new)
    })?;
    // 导入可能换了虚拟麦目标：一次性确认按同一设备身份规则复位。
    let imported = svc.get();
    crate::ipc_vmic::reconcile_ack_after_import(svc, &old, &imported)?;
    after_change(&app, &state, &old, &svc.get());
    // 导入会改四项地基与待办：后台重算入口、刷新横幅与托盘。
    crate::refresh_entry_in_background(&app);
    Ok(out.into())
}

/// 读导入文件：先按元数据拒绝超限文件（不读进内存）。
///
/// 评审 P2 #13：只先看元数据长度不够——`/dev/zero`、FIFO 等特殊文件长度为 0 却能无限读。
/// 所以 ① 必须是普通文件；② 读取本身也封顶（`take(MAX+1)`，读到超过上限即拒绝），不依赖元数据里的长度。
fn read_import_file(path: &str) -> Result<String, AppError> {
    use std::io::Read;
    let io = |e: &std::io::Error| {
        AppError::with_detail(ErrorCode::Internal, format!("import_read:{:?}", e.kind()))
    };
    let max = u64::try_from(ptt_core::config_io::MAX_IMPORT_BYTES).unwrap_or(u64::MAX);
    let meta = std::fs::metadata(path).map_err(|e| io(&e))?;
    if !meta.is_file() {
        return Err(AppError::internal("import_not_regular_file"));
    }
    if meta.len() > max {
        return Err(AppError::internal("import_too_large"));
    }
    let file = std::fs::File::open(path).map_err(|e| io(&e))?;
    // 再核一次打开后的句柄（元数据与 open 之间文件可能被换成特殊文件）。
    if !file.metadata().map_err(|e| io(&e))?.is_file() {
        return Err(AppError::internal("import_not_regular_file"));
    }
    let mut buf = Vec::new();
    file.take(max.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|e| io(&e))?;
    if u64::try_from(buf.len()).unwrap_or(u64::MAX) > max {
        return Err(AppError::internal("import_too_large"));
    }
    String::from_utf8(buf).map_err(|_| AppError::internal("import_not_utf8"))
}

// ───────────── 向导 ─────────────

/// 向导进度持久化到 `config.onboarding`（`done` 影响托盘“完成设置”文案与启动是否弹向导）。
#[tauri::command]
#[specta::specta]
pub fn onboarding_set(app: AppHandle, state: State<'_, AppState>, args: Persisted) -> Res<()> {
    let svc = &state.services().config;
    let old = svc.get();
    let new = svc.set_onboarding(&(&args).into())?;
    if args.flow_finished {
        // 票 35 / WA-13：走到完成页（`done` 或 `done-degraded`）即放行本次运行的采集与字幕；不落盘。
        crate::onboarding_runtime::mark_flow_finished();
    }
    after_change(&app, &state, &old, &new);
    let applied = onboarding_set_impl(&app, &state, &old, &new, args.flow_finished)?;
    if let Some(applied) = applied {
        crate::ipc::emit_applied(&app, &applied);
    }
    Ok(())
}

/// `onboarding_set` 的完成段（运行时无关，mock 运行时可测）：向导完成/本次流程走完的副作用决策、
/// 补起旁听、开主窗口前先按最新权限/模型实况重算入口并刷新横幅。
///
/// 命令包装负责配置写入、[`after_change`] 与事件发送（这些需要 Wry 运行时）；本函数只依赖
/// `AppHandle<R>` 与 [`AppState`]，返回 `listen_boot` 产生的事件由包装发送。
pub(crate) fn onboarding_set_impl<R: tauri::Runtime>(
    app: &AppHandle<R>,
    state: &AppState,
    old: &Config,
    new: &Config,
    flow_finished: bool,
) -> Res<Option<crate::ipc::Applied>> {
    // F5：向导完成（done 由 false 变 true）或本次流程走完才起旁听常开（启动时因未完成而跳过）；已起则幂等。
    let fx = onboarding_effects(
        old.get_bool("onboarding.guided").unwrap_or(false),
        new.get_bool("onboarding.guided").unwrap_or(false),
        old.get_bool("onboarding.done").unwrap_or(false),
        new.get_bool("onboarding.done").unwrap_or(false),
        flow_finished,
    );
    let applied = fx.listen_boot.then(|| state.listen_boot());
    // F8：首启只开了向导；向导完成后再开主窗口（已开则只是前置）。
    // 开窗前先按最新权限/模型实况重算入口（`guided` 刚由 false→true，此前横幅槽被向导期抑制），
    // 否则主窗口打开时缺项横幅还是旧快照，要等下一次平台事件才补上。
    if fx.open_main {
        crate::finish_onboarding_entry(app);
    } else if flow_finished {
        // 重看引导走完（guided 早已 true）也要按最新权限/模型实况重算入口与横幅，但不重开主窗口。
        // 重算可能补起旁听（done 由 false→true）：把事件带回命令包装一起发，不能丢。
        let refreshed = crate::refresh_entry_with(app);
        if applied.is_none() {
            return Ok(refreshed);
        }
    }
    Ok(applied)
}

/// 向导完成要触发的副作用（纯决策，可单测）：采集闸由关到开才触发，重复保存幂等。
/// `done-degraded`（不写 done、本次流程走完）同样放行采集；主窗口只在 `guided` 由 false→true 时补开
/// （完成页「稍后」也要进主界面，spec §6.10）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OnboardingEffects {
    pub listen_boot: bool,
    pub open_main: bool,
}

pub fn onboarding_effects(
    was_guided: bool,
    now_guided: bool,
    was_done: bool,
    now_done: bool,
    flow_finished: bool,
) -> OnboardingEffects {
    let released_before = was_done;
    let released_after = now_done || flow_finished;
    OnboardingEffects {
        listen_boot: !released_before && released_after,
        open_main: !was_guided && now_guided,
    }
}

fn parse_perm_kind(s: &str) -> Option<ptt_platform::PermKind> {
    use ptt_platform::PermKind as K;
    Some(match s {
        "microphone" => K::Microphone,
        "system_audio" => K::SystemAudio,
        "input_monitoring" => K::InputMonitoring,
        "accessibility" => K::Accessibility,
        _ => return None,
    })
}

fn perm_state_name(s: ptt_platform::PermState) -> &'static str {
    use ptt_platform::PermState as S;
    match s {
        S::Granted => "granted",
        S::Denied => "denied",
        S::NotDetermined => "not_determined",
        S::NotApplicable => "not_applicable",
        S::NeedsSystemSettings => "needs_system_settings",
    }
}

/// 权限快照的一项（票 132 PERM-8）：状态 + 该用法下是否必需 + 是否已满足。
/// `required` 由 `ptt_capability::wizard_steps::required_perms` 派生（`speak.mode=off` 只要系统声音），
/// `satisfied` 与该模块 `perms_satisfied` 共用同一条判定。窗口只读这两项，不再维护第二份权限清单。
#[derive(Debug, Clone, Serialize, Type)]
pub struct PermCheckDto {
    pub kind: String,
    pub state: String,
    pub required: bool,
    pub satisfied: bool,
}

/// 向导/横幅：读某项系统权限的当前状态（`microphone|system_audio|input_monitoring|accessibility`）。
/// 不弹系统授权框；权限管理未装配时返回 `not_ready:perms_check`（“没法检查”不能冒充“不需要授权”）。
/// 系统声音：私有预检不是“已授权”时会做一次**真实探测**（建 tap 拉流最长约 2.5 秒，见数据 = 已授权，结果见 `PermissionManager::verify`），
/// 所以是异步命令、探测放阻塞线程池，不卡界面线程。
/// 返回项同时带上 `required` / `satisfied`（PERM-8）：是否必需按有效发言模式（`speak.mode`）判，读不到按含发言算。
#[tauri::command]
#[specta::specta]
pub async fn perms_check(state: State<'_, AppState>, kind: String) -> Res<PermCheckDto> {
    let perms = state.services().perms.get().cloned();
    let speak_required = !matches!(
        state.services().config.get().speak_mode(),
        ptt_core::SpeakMode::Off
    );
    tauri::async_runtime::spawn_blocking(move || {
        perm_item_of(perms.as_deref(), &kind, speak_required)
    })
    .await
    .map_err(|e| AppError::internal(format!("perms_check_join:{e}")))?
}

/// 权限快照的一项：`required` 取自 `required_perms`，`satisfied` 与 `perms_satisfied` 同一条判定。
pub(crate) fn perm_item_of(
    perms: Option<&dyn ptt_platform::PermissionManager>,
    kind: &str,
    speak_required: bool,
) -> Res<PermCheckDto> {
    use ptt_capability::wizard_steps::{perm_state_satisfied, required_perms, Usage};
    let k = parse_perm_kind(kind).ok_or_else(|| AppError::internal("perm_kind_unknown"))?;
    // 不可达（用户可达性核对）：`composition/root.rs` 装配时无条件 `services.perms.set(platform.perms)`。
    let p = perms.ok_or_else(|| AppErrorDto::not_ready("perms_check"))?;
    let state = p.verify(k);
    // `off` 之外的发言方式都含“我说”（`Usage::Careful` 是含发言的预设）；未知/读不到由调用方按含发言传入（PERM-9）。
    let usage = if speak_required {
        Usage::Careful
    } else {
        Usage::SubtitleOnly
    };
    Ok(PermCheckDto {
        kind: kind.to_string(),
        state: perm_state_name(state).to_string(),
        required: required_perms(usage).contains(&k),
        satisfied: perm_state_satisfied(state),
    })
}

/// 「去授权」先触发一次系统授权请求（WA-4，2026-11-11 裁定）。只有 `not_determined` 才真正弹系统框；
/// `granted` / `denied` / `needs_system_settings` 直接返回当前状态（被拒后系统不会重复弹，UI 据此退化为打开系统设置）。
/// 异步 + 阻塞线程池，理由同 `perms_check`（系统声音建 tap、麦克风等用户点授权框都可能耗时）。
#[tauri::command]
#[specta::specta]
pub async fn perms_request(state: State<'_, AppState>, kind: String) -> Res<String> {
    let perms = state.services().perms.get().cloned();
    tauri::async_runtime::spawn_blocking(move || perm_request_of(perms.as_deref(), &kind))
        .await
        .map_err(|e| AppError::internal(format!("perms_request_join:{e}")))?
}

pub(crate) fn perm_request_of(
    perms: Option<&dyn ptt_platform::PermissionManager>,
    kind: &str,
) -> Res<String> {
    let k = parse_perm_kind(kind).ok_or_else(|| AppError::internal("perm_kind_unknown"))?;
    let p = perms.ok_or_else(|| AppErrorDto::not_ready("perms_request"))?;
    let st = p
        .request(k)
        .map_err(|e| AppError::internal(format!("perm_request:{e}")))?;
    Ok(perm_state_name(st).to_string())
}

/// 打开系统设置里对应的授权面板（macOS：隐私与安全性下该权限那一页）；经平台层 `PermissionManager::open_settings`，
/// 业务层不拼系统 URL。
#[tauri::command]
#[specta::specta]
pub fn perms_open_settings(state: State<'_, AppState>, kind: String) -> Res<()> {
    open_settings_of(state.services().perms.get().map(|p| &**p), &kind)
}

/// `kind` 除四种权限外还认 `sound_output`（自测 `out_is_bh` 的出路 `open_settings:sound_output`，N-290）与
/// `sound_input`（系统默认输入被设成虚拟设备时的出路 `open_settings:sound_input`）：分别打开“声音 → 输出/输入”页。
fn open_settings_of(perms: Option<&dyn ptt_platform::PermissionManager>, kind: &str) -> Res<()> {
    // 通知不是权限种类（macOS 在“通知”面板里管），单独走一条出路（N-1173）。
    if kind == "notification" {
        let p = perms.ok_or_else(|| AppErrorDto::not_ready("perms_open_settings"))?;
        return p
            .open_notification_settings()
            .map_err(|e| AppError::internal(format!("perm_open:{e}")).into());
    }
    if kind == "sound_output" {
        let p = perms.ok_or_else(|| AppErrorDto::not_ready("perms_open_settings"))?;
        return p
            .open_sound_output_settings()
            .map_err(|e| AppError::internal(format!("perm_open:{e}")).into());
    }
    if kind == "sound_input" {
        let p = perms.ok_or_else(|| AppErrorDto::not_ready("perms_open_settings"))?;
        return p
            .open_sound_input_settings()
            .map_err(|e| AppError::internal(format!("perm_open:{e}")).into());
    }
    let k = parse_perm_kind(kind).ok_or_else(|| AppError::internal("perm_kind_unknown"))?;
    // 不可达（用户可达性核对）：同 `perms_check`，`composition/root.rs` 装配完成后才 `perms.set`。
    let Some(p) = perms else {
        return Err(AppErrorDto::not_ready("perms_open_settings"));
    };
    p.open_settings(k)
        .map_err(|e| AppError::internal(format!("perm_open:{e}")).into())
}

/// 系统通知权限是否真的被拒过（`notify_user::send_system` 唯一置位点）。
/// 设备状态页打开时读它：只在真被拒时显示一次「通知没开 · 去系统设置打开」（N-1173）。
#[tauri::command]
#[specta::specta]
pub fn notify_permission_denied() -> bool {
    crate::notify_user::permission_denied()
}

/// 关于页版本号（票 32）：版本号只在关于页显示，取编译期包版本。
#[tauri::command]
#[specta::specta]
pub fn app_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// 随包第三方许可文件名（构建由 `scripts/gen-licenses.sh --notices` 生成）。
pub const LICENSES_NOTICES_FILE: &str = "third-party-notices.html";

/// 在资源目录 `licenses/` 下定位 notices；找不到返回 `None`（纯函数，单测不依赖 Tauri）。
pub fn find_licenses_notices(resource_dir: Option<&std::path::Path>) -> Option<std::path::PathBuf> {
    let path = resource_dir?.join("licenses").join(LICENSES_NOTICES_FILE);
    path.is_file().then_some(path)
}

/// 关于页「第三方许可」：用系统默认方式打开包内 notices。
/// 只读本地资源文件，不新增网络请求；缺失时给白话下一步，而不是让按钮无反应。
#[tauri::command]
#[specta::specta]
pub fn licenses_open(app: AppHandle) -> Res<()> {
    let resource = tauri::Manager::path(&app).resource_dir().ok();
    let notices = find_licenses_notices(resource.as_deref()).ok_or_else(|| {
        AppErrorDto::rejected(
            "licenses_missing",
            "没找到第三方许可文件，请重新安装完整版本。",
        )
    })?;
    crate::platform::open_path(&notices)
        .map_err(|e| AppError::internal(format!("licenses_open:{e}")).into())
}

/// 「重启同传箱」（WA-5）：系统声音权限刚授权、虚拟麦刚装好时，重启本应用才生效。
/// 前端在调用前先落盘（引导进度由 `onboarding_set` 保存）；Tauri 的 `restart()` 重新拉起应用并退出当前进程。
#[tauri::command]
#[specta::specta]
pub fn app_restart(app: AppHandle) {
    app.restart();
}

/// 写演练标志并返回旧值。**开启**演练（false→true）时同步打断在播的一句并清虚拟麦缓冲：
/// 标志先置位（此后新块不再写真实虚拟麦），再投 `StopPlayback` 并 `sink.clear()`——
/// 否则开演练前已写入环形缓冲/正在播的那句话还会继续流进会议（评审 P2 #11）。
pub(crate) fn apply_rehearsal_flag(svc: &crate::composition::Services, active: bool) -> bool {
    use std::sync::atomic::Ordering;
    let was = svc.rehearsal.swap(active, Ordering::SeqCst);
    if active && !was {
        if let Some(rt) = svc.speak.get() {
            crate::speak::commands::stop_playback(rt);
        }
        if let Some(out) = svc.output.get() {
            out.clear();
        }
    }
    was
}

/// 进入/结束演练。结束（true→false）时写 `ui.rehearsal_done=true`。
/// 演练中一切发声出口须经 `Rehearsal::gate`（由发言/旁听 actor 读 `Services::rehearsal`）。
#[tauri::command]
#[specta::specta]
pub fn rehearsal_set(app: AppHandle, state: State<'_, AppState>, active: bool) -> Res<()> {
    let was = apply_rehearsal_flag(state.services(), active);
    if was && !active {
        let svc = &state.services().config;
        let old = svc.get();
        let new = svc.set_patch(&json!({ "ui": { "rehearsal_done": true } }))?;
        after_change(&app, &state, &old, &new);
    }
    Ok(())
}

// ───────────── 设置子页：热键 / 热词 ─────────────

/// 校验一套热键（保存前/[测试] 前）。键名与规格来自入参，其余键取当前配置。
#[tauri::command]
#[specta::specta]
pub fn hotkeys_check(state: State<'_, AppState>, hotkeys: HotkeyMap) -> Res<Vec<HotkeyIssue>> {
    Ok(check_hotkeys(&state.services().config.get(), &hotkeys)?)
}

pub(crate) fn check_hotkeys(
    cfg: &Config,
    hotkeys: &HotkeyMap,
) -> Result<Vec<HotkeyIssue>, AppError> {
    use crate::meeting_ux::{check_hotkey_config, HotkeyIssueKind as K};
    use ptt_platform::hotkey_logic::Conflict;
    let mut v = cfg.as_value().clone();
    for (k, spec) in hotkeys {
        // 场景热键（`scene_<场景 id>`，不含 `scene_next`）写在 `scenes[].hotkey`，不在 `hotkeys.*`（T-0048）。
        if let Some(id) = k.strip_prefix("scene_").filter(|_| k != "scene_next") {
            let hit = v["scenes"].as_array_mut().and_then(|a| {
                a.iter_mut()
                    .find(|s| s.get("id").and_then(Value::as_str) == Some(id))
            });
            match hit {
                Some(s) => s["hotkey"] = Value::String(spec.clone()),
                // 不存在的场景：报错而不是静默忽略（否则前端拿到“没有冲突”的假结论）。
                None => return Err(AppError::internal("scene_not_found")),
            }
            continue;
        }
        v["hotkeys"][k] = Value::String(spec.clone());
    }
    // 未知键名由 schema 拒绝；规格本身不合法不在 schema 层拦（交给 check_hotkey_config 逐条解释）。
    let cand = Config::from_value(v)
        .map_err(|is| AppError::internal(format!("hotkeys_invalid:{}", is.len())))?;
    Ok(check_hotkey_config(&cand)
        .into_iter()
        .map(|i| match i.kind {
            K::Invalid(e) => HotkeyIssue {
                key: i.key.to_string(),
                kind: HotkeyIssueKind::Invalid,
                detail: crate::meeting_ux::spec_error_detail(&e).into(),
            },
            K::Conflict(Conflict::App(other)) => HotkeyIssue {
                key: i.key.to_string(),
                kind: HotkeyIssueKind::App,
                detail: other,
            },
            K::Conflict(Conflict::Reserved(name)) => HotkeyIssue {
                key: i.key.to_string(),
                kind: HotkeyIssueKind::Reserved,
                detail: name,
            },
        })
        .collect())
}

/// 整体替换某链路的热词（旁听=对方，发言=我）。兼容别名：写入该方向默认表的词（票 33）。
/// 词条只保留 `term`（多表实体不存译法/备注，见 `spec/ipc/04-settings-subpages.md`）。
#[tauri::command]
#[specta::specta]
pub fn hotwords_set(
    app: AppHandle,
    state: State<'_, AppState>,
    chain: ChainTag,
    list: Vec<Hotword>,
) -> Res<()> {
    let dir = glossary_dir_of(chain)?;
    let terms: Vec<String> = list
        .iter()
        .map(|h| h.term.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect();
    let svc = state.services();
    let old = svc.config.get();
    {
        let mut store = svc.store.lock().unwrap_or_else(PoisonError::into_inner);
        crate::composition::glossary_svc::compat_hotwords_set(&mut **store, &old, dir, &terms)?;
    }
    mirror_glossary_change(&app, &state, &old)
}

/// 一键把识别错的词加入热词（`lang` 暂未使用）。兼容别名（票 33）：加入该方向第一张启用表；
/// 没有启用表时同一次操作自动建「我的术语表」并加入（WB-15）。
#[tauri::command]
#[specta::specta]
pub fn hotword_add(
    app: AppHandle,
    state: State<'_, AppState>,
    term: String,
    lang: Option<String>,
    side: HotwordSide,
) -> Res<()> {
    let _ = lang;
    let dir = match side {
        HotwordSide::Peer => ptt_store::model::GlossaryDirection::Peer,
        HotwordSide::Mine => ptt_store::model::GlossaryDirection::Mine,
    };
    let svc = state.services();
    let old = svc.config.get();
    {
        let mut store = svc.store.lock().unwrap_or_else(PoisonError::into_inner);
        crate::composition::glossary_svc::compat_hotword_add(&mut **store, &old, dir, &term)?;
    }
    mirror_glossary_change(&app, &state, &old)
}

fn side_of(chain: ChainTag) -> Result<HotwordSide, AppError> {
    match chain {
        // 旁听识别对方的话 → peer；发言识别我的话 → mine。
        ChainTag::Listen => Ok(HotwordSide::Peer),
        ChainTag::Speak => Ok(HotwordSide::Mine),
        ChainTag::Global => Err(AppError::internal("hotwords_chain")),
    }
}

fn glossary_dir_of(chain: ChainTag) -> Result<ptt_store::model::GlossaryDirection, AppError> {
    Ok(match side_of(chain)? {
        HotwordSide::Peer => ptt_store::model::GlossaryDirection::Peer,
        HotwordSide::Mine => ptt_store::model::GlossaryDirection::Mine,
    })
}

/// 术语表写库成功后把启用表的词镜像回配置并广播（消费者读 `hotwords.peer/mine`）。
fn mirror_glossary_change(app: &AppHandle, state: &AppState, old: &Config) -> Res<()> {
    let new = mirror_to_config(state)?;
    after_change(app, state, old, &new);
    Ok(())
}

/// 镜像本身（store → 配置），不含事件广播：返回写后的新配置。
/// 广播需要 Wry `AppHandle`，单测拿不到，所以写库+镜像的路径要能脱离它单独驱动。
fn mirror_to_config(state: &AppState) -> Res<Config> {
    let svc = state.services();
    let store = svc.store.lock().unwrap_or_else(PoisonError::into_inner);
    crate::composition::glossary_svc::mirror(&**store, &svc.config).map_err(Into::into)
}

// ───────────── 术语表（票 33；spec/ipc/04-settings-subpages.md） ─────────────

#[tauri::command]
#[specta::specta]
pub fn glossary_list(
    state: State<'_, AppState>,
) -> Res<Vec<crate::composition::glossary_svc::GlossaryTableDto>> {
    let svc = state.services();
    let mut store = svc.store.lock().unwrap_or_else(PoisonError::into_inner);
    let list = crate::composition::glossary_svc::list(&mut **store, &svc.config)?;
    Ok(list)
}

#[tauri::command]
#[specta::specta]
pub fn glossary_create(
    app: AppHandle,
    state: State<'_, AppState>,
    name: String,
    direction: Option<String>,
) -> Res<crate::composition::glossary_svc::GlossaryTableDto> {
    let svc = state.services();
    let old = svc.config.get();
    let table = {
        let mut store = svc.store.lock().unwrap_or_else(PoisonError::into_inner);
        crate::composition::glossary_svc::create(&mut **store, &name, direction.as_deref())?
    };
    mirror_glossary_change(&app, &state, &old)?;
    Ok(table)
}

#[tauri::command]
#[specta::specta]
pub fn glossary_rename(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    name: String,
) -> Res<crate::composition::glossary_svc::GlossaryTableDto> {
    let svc = state.services();
    let old = svc.config.get();
    let table = {
        let mut store = svc.store.lock().unwrap_or_else(PoisonError::into_inner);
        crate::composition::glossary_svc::rename(&mut **store, &id, &name)?
    };
    mirror_glossary_change(&app, &state, &old)?;
    Ok(table)
}

#[tauri::command]
#[specta::specta]
pub fn glossary_set_enabled(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    on: bool,
) -> Res<crate::composition::glossary_svc::GlossaryTableDto> {
    let svc = state.services();
    let old = svc.config.get();
    let table = {
        let mut store = svc.store.lock().unwrap_or_else(PoisonError::into_inner);
        crate::composition::glossary_svc::set_enabled(&mut **store, &id, on)?
    };
    mirror_glossary_change(&app, &state, &old)?;
    Ok(table)
}

#[tauri::command]
#[specta::specta]
pub fn glossary_add_word(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    word: String,
) -> Res<crate::composition::glossary_svc::GlossaryTableDto> {
    let svc = state.services();
    let old = svc.config.get();
    let table = {
        let mut store = svc.store.lock().unwrap_or_else(PoisonError::into_inner);
        crate::composition::glossary_svc::add_word(&mut **store, &id, &word)?
    };
    mirror_glossary_change(&app, &state, &old)?;
    Ok(table)
}

#[tauri::command]
#[specta::specta]
pub fn glossary_update_word(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    old_word: String,
    new_word: String,
) -> Res<crate::composition::glossary_svc::GlossaryTableDto> {
    let svc = state.services();
    let old = svc.config.get();
    let table = {
        let mut store = svc.store.lock().unwrap_or_else(PoisonError::into_inner);
        crate::composition::glossary_svc::update_word(&mut **store, &id, &old_word, &new_word)?
    };
    mirror_glossary_change(&app, &state, &old)?;
    Ok(table)
}

#[tauri::command]
#[specta::specta]
pub fn glossary_set_word(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    word: String,
    target: String,
    misheard: Vec<String>,
    on: bool,
) -> Res<crate::composition::glossary_svc::GlossaryTableDto> {
    let (old, new, table) = glossary_set_word_core(&state, &id, &word, &target, &misheard, on)?;
    after_change(&app, &state, &old, &new);
    Ok(table)
}

/// `glossary_set_word` 的写库 + 镜像（不含事件广播）：命令成功时必经这里，单测在无 Wry 的运行时可驱动。
/// 返回（改前配置、镜像后的新配置、表）。
fn glossary_set_word_core(
    state: &AppState,
    id: &str,
    word: &str,
    target: &str,
    misheard: &[String],
    on: bool,
) -> Res<(
    Config,
    Config,
    crate::composition::glossary_svc::GlossaryTableDto,
)> {
    let svc = state.services();
    let old = svc.config.get();
    let table = {
        let mut store = svc.store.lock().unwrap_or_else(PoisonError::into_inner);
        crate::composition::glossary_svc::set_word(&mut **store, id, word, target, misheard, on)?
    };
    let new = mirror_to_config(state)?;
    Ok((old, new, table))
}

#[tauri::command]
#[specta::specta]
pub fn glossary_remove_word(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    word: String,
) -> Res<crate::composition::glossary_svc::GlossaryTableDto> {
    let svc = state.services();
    let old = svc.config.get();
    let table = {
        let mut store = svc.store.lock().unwrap_or_else(PoisonError::into_inner);
        crate::composition::glossary_svc::remove_word(&mut **store, &id, &word)?
    };
    mirror_glossary_change(&app, &state, &old)?;
    Ok(table)
}

#[tauri::command]
#[specta::specta]
pub fn glossary_delete(app: AppHandle, state: State<'_, AppState>, id: String) -> Res<()> {
    let svc = state.services();
    let old = svc.config.get();
    {
        let mut store = svc.store.lock().unwrap_or_else(PoisonError::into_inner);
        crate::composition::glossary_svc::delete(&mut **store, &id)?;
    }
    mirror_glossary_change(&app, &state, &old)
}

/// 拼音预览（设置页“这个词会按什么拼音匹配”）。
#[tauri::command]
#[specta::specta]
pub fn hotword_pinyin(term: String) -> Res<PinyinPreview> {
    let p = ptt_asr::pinyin_preview(&ptt_asr::CratePinyin, &term);
    Ok(PinyinPreview {
        syllables: p.syllables,
        complete: p.complete,
    })
}

// ───────────── 诊断 / 隐私 ─────────────

#[tauri::command]
#[specta::specta]
pub fn get_data_flow(state: State<'_, AppState>) -> Res<DataFlowReport> {
    Ok(privacy::data_flow(&state.services().config.get()).into())
}

/// 最近发出内容（N-363）：内存环形缓冲，最近 50 条；`privacy.log_outbound=false` 时返回空。
/// 只在本机内存，不落盘、不进日志/诊断包/导出。
#[tauri::command]
#[specta::specta]
pub fn get_outbound_log(state: State<'_, AppState>) -> Res<Vec<OutboundEntry>> {
    let svc = state.services();
    if !svc
        .config
        .get()
        .get_bool("privacy.log_outbound")
        .unwrap_or(true)
    {
        return Ok(Vec::new());
    }
    Ok(svc.translator.outbound().snapshot())
}

/// 清空最近发出内容；清空后不会自行复活。
#[tauri::command]
#[specta::specta]
pub fn clear_outbound_log(state: State<'_, AppState>) -> Res<()> {
    state.services().translator.outbound().clear();
    Ok(())
}

/// 当前外联（N-363）：最近 120 秒确有翻译外发 → `cloud_hosts` 里的云主机；
/// 实时同传云腿在运行中且该方向 active 时同样计入。没有则返回空数组（界面写「现在没有联网」）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct NetworkPeer {
    pub host: String,
    pub purpose: String,
}

#[tauri::command]
#[specta::specta]
pub fn get_network_peers(state: State<'_, AppState>) -> Res<Vec<NetworkPeer>> {
    let svc = state.services();
    let cfg = svc.config.get();
    let report = privacy::data_flow(&cfg);
    let mut hosts: Vec<String> = Vec::new();
    let recent = svc
        .translator
        .outbound()
        .last_ts()
        .is_some_and(|ts| now_ms().saturating_sub(ts) <= 120_000);
    if recent {
        for h in &report.cloud_hosts {
            hosts.push(h.clone());
        }
    }
    if cfg.get_bool("run.enabled").unwrap_or(false) {
        for leg in [&report.realtime.listen, &report.realtime.speak] {
            if leg.active {
                if let Some(h) = &leg.host {
                    hosts.push(h.clone());
                }
            }
        }
    }
    let mut out: Vec<NetworkPeer> = Vec::new();
    for h in hosts {
        if !out.iter().any(|p| p.host == h) {
            out.push(NetworkPeer {
                host: h,
                purpose: "translate".to_string(),
            });
        }
    }
    Ok(out)
}

/// 勾选式清除。含不可恢复项须 `confirm_text == "清除"`；有运行中会话时不得清“历史与纪要”。
#[tauri::command]
#[specta::specta]
pub fn run_erase(
    app: AppHandle,
    state: State<'_, AppState>,
    items: Vec<EraseItem>,
    confirm_text: String,
) -> Res<EraseReport> {
    let selected: Vec<privacy::EraseItem> = items.into_iter().map(Into::into).collect();
    Ok(do_erase(&app, &state, selected, &confirm_text)?.into())
}

/// 会议进行中不得清历史/设置（音色正被朗读使用、设置会重置运行态）→ `rejected:session_running`。
pub fn guard_erase(selected: &[privacy::EraseItem], running: bool) -> Result<(), AppErrorDto> {
    use privacy::EraseItem as E;
    if running
        && selected
            .iter()
            .any(|i| matches!(i, E::HistoryAndMinutes | E::Settings))
    {
        return Err(AppErrorDto::rejected(
            "session_running",
            "有会议正在进行，请先结束会议再清理。",
        ));
    }
    Ok(())
}

/// `run_erase` 与 `uninstall_run` 共用的清除执行路径（含“设置被清后让运行态跟着变”的收尾与广播）。
pub(crate) fn do_erase(
    app: &AppHandle,
    state: &AppState,
    selected: Vec<privacy::EraseItem>,
    confirm_text: &str,
) -> Result<privacy::EraseReport, AppErrorDto> {
    let svc = state.services();
    let running = state.cleanup_busy(); // D57：记录开∨翻译开才拒；仅字幕收听时自动暂停
    guard_erase(&selected, running)?;
    let _pause = state.cleanup_pause(app);
    let old_cfg = svc.config.get();
    let result = {
        let mut store = svc.store.lock().unwrap_or_else(PoisonError::into_inner);
        let mut eraser = AppEraser {
            store: &mut **store,
            config: &svc.config,
            data_dir: svc.data_dir.as_deref(),
        };
        core_run_erase(&selected, confirm_text, running, &mut eraser)
    };
    // v14（bl-09）：说话人回填日志已随 `erase_history` 的 `clear_all` 在库里级联清掉，没有进程内副本要清。
    // 清除“设置”会整份恢复默认（API Key、热键、短语等）：运行态必须跟着变（评审 P2 #8/P1 #1）——
    // 翻译路由器不再持旧 Key、热键/发言配置回到默认。与 `set_config` 同一条收尾路径，
    // 放在库锁释放之后（`after_change` 会走串行分发队列，内部可能再读库）。
    let new_cfg = svc.config.get();
    if new_cfg != old_cfg {
        // 清设置会把虚拟麦目标恢复默认：确认位按同一设备身份规则校正。
        crate::ipc_vmic::reconcile_ack_after_import(&svc.config, &old_cfg, &new_cfg)?;
        after_change(app, state, &old_cfg, &svc.config.get());
    }
    // 清除设置会改变地基与待办：后台重算入口、刷新横幅与托盘。
    crate::refresh_entry_in_background(app);
    let report = result.map_err(|e| AppErrorDto::from(erase_error(&e)))?;
    // 用量/设置可能变了：广播用量快照，前端按需重新 get_config。
    let applied = crate::ipc::Applied {
        events: vec![state.usage_update_event()],
        tray: state.tray_inputs(),
        ..Default::default()
    };
    emit_applied(app, &applied);
    Ok(report)
}

fn collect_env(
    config: &ptt_core::Config,
    model_roots: &ptt_models::roots::ModelRoots,
) -> SelfCheckEnv {
    use crate::integration::check_perm;
    use ptt_platform::{PermKind, PermState};
    let probe = crate::platform::host_perm_probe();
    let mic = match check_perm(&*probe, PermKind::Microphone) {
        Some(PermState::Granted) => Probe::Ok,
        Some(PermState::NotApplicable) | None => Probe::Unknown,
        Some(_) => Probe::Bad,
    };
    // 模型：旁听必需的（语音检测+主力识别）按实际文件判断；读不到清单才报“未知”。
    let models = match crate::ipc_models::required_models_ok(config, model_roots) {
        Some(true) => Probe::Ok,
        Some(false) => Probe::Bad,
        None => Probe::Unknown,
    };
    // 系统音频录制（须静音检测）、虚拟麦：本批无可靠的免真机探测，如实报“未知”，由向导各步骤测试。
    SelfCheckEnv {
        mic,
        models,
        ..SelfCheckEnv::UNKNOWN
    }
}

/// 一键自检：虚拟麦 / 旁听 / 麦克风 / 快捷键 / AI / 模型。无法探测的项返回 ok=false + 说明，绝不假装通过。
#[tauri::command]
#[specta::specta]
pub async fn run_self_check(state: State<'_, AppState>) -> Res<Vec<SelfCheckItem>> {
    let cfg = state.services().config.get();
    // 宿主权限探测内部 block_on，放到阻塞线程。
    let model_roots = state.services().model_roots.clone();
    let cfg_for_models = cfg.clone();
    let env =
        tauri::async_runtime::spawn_blocking(move || collect_env(&cfg_for_models, &model_roots))
            .await
            .map_err(|e| AppError::internal(format!("self_check_join:{e}")))?;
    Ok(privacy_svc::run_self_check(&cfg, &env)
        .into_iter()
        .map(Into::into)
        .collect())
}

/// `fix_check` 的结果：`done=true` 表示问题已解决；否则 `message` 是白话的“下一步请你做什么”。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct FixResult {
    pub done: bool,
    pub message: String,
}

/// 无法由程序代办的自检项：给白话下一步（不返回 not_ready，也不假装修好了）。
pub(crate) fn manual_fix_hint(id: SelfCheckId) -> &'static str {
    match id {
        SelfCheckId::VirtualMic => "虚拟麦克风需要在设置向导的“虚拟麦克风”步骤里安装或修复（可能要输入管理员密码）。",
        SelfCheckId::Listen => "旁听需要“系统音频录制”授权：打开 系统设置 → 隐私与安全性 → 系统音频录制，勾选同传箱，再回来点“一键自检并修复”。",
        SelfCheckId::Mic => "麦克风还没有授权：打开 系统设置 → 隐私与安全性 → 麦克风，勾选同传箱，再回来重新检查。",
        SelfCheckId::Hotkeys => "有快捷键冲突：到 设置 → 快捷键，把标红的键位改成别的组合。",
        SelfCheckId::Ai => "翻译服务还没配好：到 设置 → AI 服务，填好 Key 并点“测试连接”。",
        SelfCheckId::Models => "语音模型不完整：到 设置 → 语音模型 看具体缺哪几个；模型随应用提供，需重新安装应用，或运行 scripts/fetch-models.sh 补齐。",
    }
}

/// 自检项的“去修复”。麦克风=触发系统授权并复查；其余项程序不能代办，返回白话下一步（`done=false`）。
#[tauri::command]
#[specta::specta]
pub async fn fix_check(id: SelfCheckId) -> Res<FixResult> {
    match id {
        SelfCheckId::Mic => {
            let granted = tauri::async_runtime::spawn_blocking(|| {
                use crate::integration::HostPerm;
                let probe = crate::platform::host_perm_probe();
                probe.request(HostPerm::Microphone)?;
                Ok::<_, crate::integration::IntegrationError>(
                    probe.is_granted(HostPerm::Microphone) == Some(true),
                )
            })
            .await
            .map_err(|e| AppError::internal(format!("fix_join:{e}")))?
            .map_err(|e| AppError::internal(e.to_string()))?;
            Ok(if granted {
                FixResult {
                    done: true,
                    message: "麦克风已授权。".into(),
                }
            } else {
                FixResult {
                    done: false,
                    message: manual_fix_hint(SelfCheckId::Mic).into(),
                }
            })
        }
        other => Ok(FixResult {
            done: false,
            message: manual_fix_hint(other).into(),
        }),
    }
}

/// 导出前预览（G25，V2-8c）：诊断包将包含什么（逐项白话）与明确不含什么。纯静态清单：不读用户数据、不落盘、不依赖会话。
#[tauri::command]
#[specta::specta]
pub fn diagnostics_preview() -> Res<crate::dto::DiagnosticsPreview> {
    Ok(privacy_svc::diagnostics_preview())
}

// 导出诊断包 / 一键体检 → `ipc_diag.rs`。

// ───────────── 用量 ─────────────

#[tauri::command]
#[specta::specta]
pub fn usage_get(state: State<'_, AppState>, range: UsageRangeArg) -> Res<Vec<UsageLine>> {
    let svc = state.services();
    let cfg = svc.config.get();
    let sid = state
        .snapshot()
        .session_id
        .and_then(|s| i64::try_from(s).ok());
    let r = match (range, sid) {
        (UsageRangeArg::Session, Some(id)) => RangeArg::Session(id),
        (UsageRangeArg::Session, None) => return Ok(Vec::new()),
        (UsageRangeArg::Day, _) => RangeArg::Day,
        (UsageRangeArg::Month, _) => RangeArg::Month,
    };
    let store = svc.store.lock().unwrap_or_else(PoisonError::into_inner);
    Ok(usage_lines(
        &**store,
        &cfg,
        r,
        now_ms(),
        crate::composition::usage::local_tz_offset_min(),
    )
    .into_iter()
    .map(Into::into)
    .collect())
}

/// 云端实时方案可用性（票 05）：只读配置与 ADC 文件是否存在，不联网、不读凭据内容。
#[tauri::command]
#[specta::specta]
pub fn cloud_status(state: State<'_, AppState>) -> CloudStatusDto {
    cloud_status_of(&state.services().config.get(), adc_present())
}

/// ADC 凭据文件是否存在（只判断文件，不解析内容、不产生日志）。
fn adc_present() -> bool {
    ptt_link::auth::AdcTokenProvider::default_path()
        .as_deref()
        .is_some_and(ptt_link::auth::adc_available)
}

/// 纯函数：按配置与 ADC 存在性计算两家服务商的可用性（可单测，不碰文件系统）。
pub(crate) fn cloud_status_of(cfg: &Config, adc: bool) -> CloudStatusDto {
    CloudStatusDto {
        gemini: gemini_status(cfg, adc),
        doubao: doubao_status(cfg),
    }
}

fn gemini_status(cfg: &Config, adc: bool) -> CloudProviderStatusDto {
    let auth = cfg.get_str("link.cloud.gemini.auth").unwrap_or("adc");
    let project = cfg
        .get_str("link.cloud.gemini.project")
        .unwrap_or("")
        .trim();
    let mode = cfg.get_str("link.cloud.gemini.mode").unwrap_or("translate");
    let model = cfg.get_str("link.cloud.gemini.model").unwrap_or("").trim();
    let location = cfg
        .get_str("link.cloud.gemini.location")
        .unwrap_or("global")
        .trim();
    // 检查顺序（批 D）：凭据 → 项目 → 区域 → 模型。区域在两种模式、两种认证下都参与
    // `LiveConfig::validate`，旧配置里的非 global 值必须在选择处就给出原因，不能到建连才失败。
    let reason = if auth == "api_key" {
        let key = cfg
            .get_str("link.cloud.gemini.api_key")
            .unwrap_or("")
            .trim();
        if key.is_empty() {
            Some("api_key_missing")
        } else if project.is_empty() {
            Some("project_missing")
        } else if location != ptt_link::protocol::SUPPORTED_LOCATION {
            Some("location_unsupported")
        } else if mode == "live" && model.is_empty() {
            Some("model_missing")
        } else {
            None
        }
    } else if !adc {
        Some("adc_missing")
    } else if project.is_empty() {
        Some("project_missing")
    } else if location != ptt_link::protocol::SUPPORTED_LOCATION {
        Some("location_unsupported")
    } else if mode == "live" && model.is_empty() {
        Some("model_missing")
    } else {
        None
    };
    CloudProviderStatusDto {
        available: reason.is_none(),
        reason: reason.map(str::to_owned),
    }
}

fn doubao_status(cfg: &Config) -> CloudProviderStatusDto {
    let has = |k: &str| {
        cfg.get_str(&format!("link.cloud.doubao.{k}"))
            .is_some_and(|v| !v.trim().is_empty())
    };
    let (api, app, access) = (has("api_key"), has("app_key"), has("access_key"));
    // 凭据三选一：API Key，或 App Key + Access Key 成对。只填半对 → 说「没填全」，不冒充「没填」。
    let reason = if !api && !app && !access {
        Some("key_missing")
    } else if !api && app != access {
        Some("credential_incomplete")
    } else {
        // 15b 起发言方向云端已接通：凭据齐且配置能通过校验就真的可选（不再恒 `not_wired`）。
        // 仍不联网；方向间只差语言与音色目标，按「旁听 → 发言」取第一个失败原因。
        [
            ptt_core::interpreter::Direction::Listen,
            ptt_core::interpreter::Direction::Speak,
        ]
        .iter()
        .find_map(|direction| {
            crate::composition::cloud::doubao_config(cfg, *direction)
                .err()
                .map(doubao_config_reason)
        })
    };
    CloudProviderStatusDto {
        available: reason.is_none(),
        reason: reason.map(str::to_owned),
    }
}

/// 凭据预检通过后的校验失败：问题在配置本身，绝不能再冒充「缺 Key」。
/// 能点名的（语言 / 译音需中文 / 音色）各自给可执行原因；`MissingCredential` 走到这里
/// 说明预检与校验看到的配置不一致，归入 `config_invalid`，不指向凭据输入框。
fn doubao_config_reason(e: ptt_link::doubao::DoubaoConfigError) -> &'static str {
    use ptt_link::doubao::DoubaoConfigError as E;
    match e {
        E::MissingCredential => "config_invalid",
        E::MissingSourceLanguage | E::MissingTargetLanguage | E::BadLanguage => "lang_invalid",
        E::S2sRequiresChinese => "s2s_needs_chinese",
        E::VoiceUnsupportedForTarget => "voice_unsupported",
        E::UnknownVoice => "voice_unknown",
    }
}

/// 云端方案用量（票 17）：诊断页展示真实计数；只显示、不拦截（不参与预算判定）。
#[tauri::command]
#[specta::specta]
pub fn cloud_usage_get(
    state: State<'_, AppState>,
    range: UsageRangeArg,
) -> Res<Vec<CloudUsageLine>> {
    let sid = state
        .snapshot()
        .session_id
        .and_then(|s| i64::try_from(s).ok());
    let r = match (range, sid) {
        (UsageRangeArg::Session, Some(id)) => RangeArg::Session(id),
        (UsageRangeArg::Session, None) => return Ok(Vec::new()),
        (UsageRangeArg::Day, _) => RangeArg::Day,
        (UsageRangeArg::Month, _) => RangeArg::Month,
    };
    let store = state
        .services()
        .store
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    Ok(cloud_usage_lines(
        &**store,
        r,
        now_ms(),
        crate::composition::usage::local_tz_offset_min(),
    )
    .into_iter()
    .map(Into::into)
    .collect())
}

/// 清除用量统计（含云端方案用量；不影响历史/设置）。
#[tauri::command]
#[specta::specta]
pub fn clear_usage(app: AppHandle, state: State<'_, AppState>) -> Res<()> {
    state
        .services()
        .store
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear_usage()
        .map_err(|e| AppError::with_detail(ErrorCode::Db, format!("{e}")))?;
    let applied = crate::ipc::Applied {
        events: vec![state.usage_update_event()],
        tray: state.tray_inputs(),
        ..Default::default()
    };
    emit_applied(&app, &applied);
    Ok(())
}

// ───────────── 历史（最小子集） ─────────────

#[tauri::command]
#[specta::specta]
pub fn list_sessions(
    state: State<'_, AppState>,
    from: Option<i64>,
    to: Option<i64>,
) -> Res<Vec<SessionSummary>> {
    let store = state
        .services()
        .store
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    Ok(crate::composition::history_svc::session_summaries(
        &**store, from, to,
    ))
}

/// 改一场的名称；空白恢复默认名（行内仍显示时间）。名称最多 100 字。
#[tauri::command]
#[specta::specta]
pub fn rename_session(
    state: State<'_, AppState>,
    id: i64,
    title: Option<String>,
) -> Res<SessionSummary> {
    let mut store = state
        .services()
        .store
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    store
        .rename_session(id, title.as_deref())
        .map_err(|e| AppError::with_detail(ErrorCode::Db, format!("{e}")))?;
    // 用户亲手改名（含清空）后，进行中的纪要驱动不再让模型草稿写回标题（SPEC-MT-02）。
    if let Some(hub) = state.services().minutes.get() {
        hub.note_title_user_edited(id);
    }
    let session = store
        .get_session(id)
        .map_err(|e| AppError::with_detail(ErrorCode::Db, format!("{e}")))?;
    Ok(crate::composition::history_svc::session_summary(
        &**store, &session,
    ))
}

/// 记录进行中（显式记录或自动建的总结记录）时，删除/清空必须被拒绝，前端据此提示「这场还在记录」。
fn history_is_running(session_id: Option<u64>, summary_record_id: Option<u64>) -> bool {
    session_id.is_some() || summary_record_id.is_some()
}

/// 清空全部历史（运行中的记录不可清空；清空不可恢复）。
#[tauri::command]
#[specta::specta]
pub fn clear_history(state: State<'_, AppState>) -> Res<()> {
    if history_is_running(state.snapshot().session_id, state.summary_record_id()) {
        return Err(AppError::internal("session_running").into());
    }
    let mut store = state
        .services()
        .store
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    store
        .clear_all()
        .map_err(|e| AppError::with_detail(ErrorCode::Db, format!("{e}")))?;
    store
        .scrub_deleted()
        .map_err(|e| AppError::with_detail(ErrorCode::Db, format!("{e}")))?;
    drop(store);
    // 回填日志已随 `clear_all` 的会话删除在库里级联清掉（v14）；这里只剩内存里的编辑撤销栈要清。
    state.services().history_edits.clear();
    Ok(())
}

/// 删除一场历史（运行中的会话不可删；页面内二次确认由前端做）。
#[tauri::command]
#[specta::specta]
pub fn delete_session(state: State<'_, AppState>, id: i64) -> Res<()> {
    if state
        .snapshot()
        .session_id
        .and_then(|s| i64::try_from(s).ok())
        == Some(id)
        || state
            .summary_record_id()
            .and_then(|s| i64::try_from(s).ok())
            == Some(id)
    {
        return Err(AppError::internal("session_running").into());
    }
    let r: Res<()> = state
        .services()
        .store
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .delete_session(id)
        .map_err(|e| AppError::with_detail(ErrorCode::Db, format!("{e}")).into());
    if r.is_ok() {
        // 回填日志（v14）随会话删除在库里级联清掉；编辑撤销栈仍在内存，需显式清。
        state.services().history_edits.forget_session(id);
    }
    r
}

/// 历史占用的纯计算入口（票 78）：只统计数据目录里的会话库家族，见 `spec/migrations.md` §1b。
/// 目录不可用或没有文件 → 0；只返回字节数，不返回路径。
pub(crate) fn history_disk_usage_at(data_dir: Option<&std::path::Path>) -> u64 {
    data_dir
        .map(|d| ptt_store::storage::history_disk_bytes(&d.join(privacy_svc::SESSION_DB_FILE)))
        .unwrap_or(0)
}

/// 历史记录的磁盘占用（字节）：会话库及其备份，不含音频、导出文件、模型与日志。
#[tauri::command]
#[specta::specta]
pub fn history_disk_usage(state: State<'_, AppState>) -> Res<u64> {
    Ok(history_disk_usage_at(state.services().data_dir.as_deref()))
}

/// 删除后的物理回收（票 82）：单场与批量删除共用的唯一出口。
pub(crate) fn scrub_history_store(
    store: &crate::composition::SharedStore,
) -> ptt_store::store::StoreResult<()> {
    store
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .scrub_deleted()
}

/// 删除成功后回收会话库（票 82）：checkpoint + VACUUM 放到阻塞线程池，避免大库卡住窗口。
#[tauri::command]
#[specta::specta]
pub async fn history_scrub(state: State<'_, AppState>) -> Res<()> {
    let store = Arc::clone(&state.services().store);
    tauri::async_runtime::spawn_blocking(move || scrub_history_store(&store))
        .await
        .map_err(|e| AppError::with_detail(ErrorCode::Db, format!("回收线程失败: {e}")))?
        .map_err(|e| AppError::with_detail(ErrorCode::Db, format!("{e}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_clear_is_blocked_while_recording_or_summary_record_is_live() {
        assert!(!history_is_running(None, None));
        assert!(history_is_running(Some(7), None));
        assert!(history_is_running(None, Some(9)));
        assert!(history_is_running(Some(7), Some(9)));
    }

    #[test]
    fn history_disk_usage_at_counts_session_db_family_only() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("session.db"), vec![0u8; 1000]).unwrap();
        std::fs::write(d.path().join("session.db-wal"), vec![0u8; 200]).unwrap();
        std::fs::write(d.path().join("session.db.bak.11"), vec![0u8; 300]).unwrap();
        // 音频目录与其它文件不在口径内。
        std::fs::write(d.path().join("audio"), vec![0u8; 4096]).unwrap();
        std::fs::write(d.path().join("config.json"), vec![0u8; 512]).unwrap();
        assert_eq!(history_disk_usage_at(Some(d.path())), 1500);
        assert_eq!(history_disk_usage_at(None), 0);
        assert_eq!(
            history_disk_usage_at(Some(std::path::Path::new("/nonexistent-ptt-history-usage"))),
            0
        );
    }

    #[test]
    fn history_scrub_frees_concrete_bytes_after_delete() {
        use ptt_store::{ChainKind, NewSession, NewUtterance, SqliteStore, Store, Tier};

        let d = tempfile::tempdir().unwrap();
        let db = d.path().join(privacy_svc::SESSION_DB_FILE);
        let mut sqlite = SqliteStore::open(&db).unwrap();
        let sid = sqlite
            .create_session(NewSession {
                started_at: 1,
                preset: "test".into(),
                tier: Tier::A,
                peer_lang: "en".into(),
                my_lang: "zh".into(),
                title: None,
                no_save: false,
            })
            .unwrap();
        let chunk = "x".repeat(1024);
        for i in 0..2000 {
            sqlite
                .add_utterance(NewUtterance::new(sid, ChainKind::Listen, &chunk, i + 1))
                .unwrap();
        }
        sqlite.end_session(sid, 10_000).unwrap();

        sqlite.delete_session(sid).unwrap();
        let deleted = history_disk_usage_at(Some(d.path()));
        let shared: crate::composition::SharedStore = std::sync::Mutex::new(Box::new(sqlite));
        scrub_history_store(&shared).unwrap();
        let after = history_disk_usage_at(Some(d.path()));

        assert!(deleted > 1_500_000, "删除后应仍有约 2 MB 旧页：{deleted}");
        assert!(
            deleted - after >= 1_500_000,
            "回收只释放了 {} 字节（删除后={deleted}，回收后={after}）",
            deleted - after
        );
    }

    #[test]
    fn restart_notice_covers_only_start_time_keys() {
        let k = |v: &[&str]| v.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        // 启动装配期读一次、运行中不重建的键：命中并给「重开应用」白话音。
        for key in ["perf.diarization", "perf.tier_override"] {
            assert!(needs_restart(&k(&[key])), "{key} 必须提示重开应用");
        }
        // 票 10：`link.*` 全部热切（云端腿按配置指纹重建），不得再提示重开应用。
        for key in [
            "link.listen.scheme",
            "link.speak.scheme",
            "link.cloud.provider",
            "link.cloud.gemini.mode",
            "link.cloud.gemini.auth",
            "link.cloud.gemini.project",
            "link.cloud.gemini.location",
            "link.cloud.gemini.model",
            "link.cloud.gemini.target_language",
            "link.cloud.gemini.echo_target_language",
            "link.cloud.gemini.session_resumption",
            "link.cloud.gemini.api_key",
            "link.cloud.doubao.api_key",
            "link.cloud.doubao.app_key",
            "link.cloud.doubao.access_key",
            "link.cloud.doubao.voice",
            "link.cloud.doubao.mode",
            "link.cloud.keepalive_ms",
            "link.cloud.fallback_local",
            "link.cloud.consent.gemini",
            "link.cloud.consent.doubao",
            "link.listen.voice",
            "link.listen.source",
            "link.listen.room_mic",
            "link.listen.apps",
            "voice.speed",
            "hotkeys.hold",
        ] {
            assert!(!needs_restart(&k(&[key])), "{key} 可热更，不得提示重开");
        }
        assert!(needs_restart(&k(&[
            "subtitle.font_size",
            "perf.tier_override"
        ])));
        assert!(!needs_restart(&[]));
        // 白话音与后端语义一致：保存重启键才发，且文案不说「下次开始」。
        let toast = restart_notice(&k(&["perf.tier_override"])).expect("重启键必须给提示");
        assert_eq!(toast.text, "这项设置要重开应用才生效");
        assert!(!toast.text.contains("下次开始"));
        assert!(restart_notice(&k(&["link.cloud.gemini.api_key"])).is_none());
    }

    /// 触发条件走真实配置路径（`ConfigService::set_patch` 合并 + schema 校验 + `changed_keys`），
    /// 与 `set_config` 完全同一条链路：证明清单里的键在 schema 里真实存在、改了就提示；热更键不误报。
    #[test]
    fn restart_notice_fires_on_real_config_patches() {
        let d = tempfile::tempdir().unwrap();
        let svc = crate::composition::config_svc::ConfigService::open(d.path()).unwrap();
        // 票 10：link.* 真实写入后全部热切，不得再报「重开应用」。
        for patch in [
            json!({"link": {"listen": {"scheme": "cloud"}}}),
            json!({"link": {"cloud": {"provider": "doubao"}}}),
            json!({"link": {"cloud": {"gemini": {"api_key": "test-key-not-real"}}}}),
            json!({"link": {"cloud": {"keepalive_ms": 5_000}}}),
            json!({"link": {"cloud": {"fallback_local": false}}}),
        ] {
            let old = svc.get();
            let new = svc.set_patch(&patch).unwrap();
            let keys = changed_keys(old.as_value(), new.as_value());
            assert!(
                restart_notice(&keys).is_none(),
                "{patch} 已热切，不得提示重开应用"
            );
        }
    }

    #[test]
    fn config_import_needs_exactly_one_source() {
        let a = |t: Option<&str>, p: Option<&str>| ConfigImportArgs {
            text: t.map(str::to_string),
            path: p.map(str::to_string),
        };
        assert_eq!(
            import_source(a(Some("{}"), None)).unwrap(),
            ImportSource::Text("{}".into())
        );
        assert_eq!(
            import_source(a(None, Some("/x"))).unwrap(),
            ImportSource::Path("/x".into())
        );
        let both = import_source(a(Some("{}"), Some("/x"))).unwrap_err();
        assert_eq!(both.detail.as_deref(), Some("config_import_both_sources"));
        let none = import_source(a(None, None)).unwrap_err();
        assert_eq!(none.detail.as_deref(), Some("config_import_no_source"));
    }

    #[test]
    fn config_changed_payload_carries_paths_only_and_skips_empty() {
        assert_eq!(config_changed_payload(&[]), None);
        let p =
            config_changed_payload(&["subtitle.font_size".into(), "llm.backends.x.api_key".into()])
                .unwrap();
        assert_eq!(
            p,
            json!({ "paths": ["subtitle.font_size", "llm.backends.x.api_key"] })
        );
    }

    #[test]
    fn perm_kind_parses_snake_case_names_and_rejects_unknown() {
        use ptt_platform::PermKind;
        assert_eq!(parse_perm_kind("microphone"), Some(PermKind::Microphone));
        assert_eq!(parse_perm_kind("system_audio"), Some(PermKind::SystemAudio));
        assert_eq!(
            parse_perm_kind("input_monitoring"),
            Some(PermKind::InputMonitoring)
        );
        assert_eq!(
            parse_perm_kind("accessibility"),
            Some(PermKind::Accessibility)
        );
        assert_eq!(parse_perm_kind("camera"), None);
    }

    #[test]
    fn perms_request_triggers_once_and_denied_degrades_to_settings() {
        /// 与 `MacPermissionManager::request` 同语义：只有未决定才触发一次系统请求。
        struct OneShot {
            state: std::sync::Mutex<ptt_platform::PermState>,
            requests: std::sync::atomic::AtomicUsize,
            tx: tokio::sync::broadcast::Sender<ptt_platform::PermEvent>,
        }
        impl OneShot {
            fn new(st: ptt_platform::PermState) -> Self {
                Self {
                    state: std::sync::Mutex::new(st),
                    requests: std::sync::atomic::AtomicUsize::new(0),
                    tx: tokio::sync::broadcast::channel(4).0,
                }
            }
        }
        impl ptt_platform::PermissionManager for OneShot {
            fn state(&self, _: ptt_platform::PermKind) -> ptt_platform::PermState {
                *self.state.lock().unwrap()
            }
            fn request(
                &self,
                _: ptt_platform::PermKind,
            ) -> ptt_platform::PResult<ptt_platform::PermState> {
                let mut g = self.state.lock().unwrap();
                if *g == ptt_platform::PermState::NotDetermined {
                    self.requests
                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    *g = ptt_platform::PermState::Granted;
                }
                Ok(*g)
            }
            fn open_settings(&self, _: ptt_platform::PermKind) -> ptt_platform::PResult<()> {
                Ok(())
            }
            fn events(&self) -> tokio::sync::broadcast::Receiver<ptt_platform::PermEvent> {
                self.tx.subscribe()
            }
        }
        let p = OneShot::new(ptt_platform::PermState::NotDetermined);
        let pm: &dyn ptt_platform::PermissionManager = &p;
        assert_eq!(
            perm_request_of(Some(pm), "microphone").ok().as_deref(),
            Some("granted")
        );
        assert_eq!(p.requests.load(std::sync::atomic::Ordering::SeqCst), 1);
        // 已授权：再点一次不再触发系统弹窗。
        assert_eq!(
            perm_request_of(Some(pm), "microphone").ok().as_deref(),
            Some("granted")
        );
        assert_eq!(p.requests.load(std::sync::atomic::Ordering::SeqCst), 1);
        // 已拒绝：直接返回 denied，交给前端退化打开系统设置。
        let d = OneShot::new(ptt_platform::PermState::Denied);
        let dm: &dyn ptt_platform::PermissionManager = &d;
        assert_eq!(
            perm_request_of(Some(dm), "microphone").ok().as_deref(),
            Some("denied")
        );
        assert_eq!(d.requests.load(std::sync::atomic::Ordering::SeqCst), 0);
        // 未装配 / 未知种类
        assert!(perm_request_of(None, "microphone").is_err());
        assert!(perm_request_of(Some(pm), "camera").is_err());
    }

    /// PERM-8：快照每项自带 `required` / `satisfied`，且与 `required_perms` 同口径——
    /// `off` 只要系统声音；含发言才把麦克风标成必需。窗口据此渲染与门控，不再自算清单。
    #[test]
    fn perms_check_item_carries_required_and_satisfied() {
        let (_svc, h) = ptt_platform::mock::build();
        h.perms.set_state(
            ptt_platform::PermKind::Microphone,
            ptt_platform::PermState::Denied,
        );
        let p: &dyn ptt_platform::PermissionManager = &*h.perms;

        let mic_listen_only = perm_item_of(Some(p), "microphone", false).unwrap();
        assert_eq!(mic_listen_only.kind, "microphone");
        assert_eq!(mic_listen_only.state, "denied");
        assert!(!mic_listen_only.required, "只听不欠麦克风");
        assert!(!mic_listen_only.satisfied);

        let mic_speak = perm_item_of(Some(p), "microphone", true).unwrap();
        assert!(mic_speak.required, "含发言时麦克风必需");

        h.perms.set_state(
            ptt_platform::PermKind::SystemAudio,
            ptt_platform::PermState::Granted,
        );
        let sys = perm_item_of(Some(p), "system_audio", true).unwrap();
        assert!(sys.required, "系统声音恒必需");
        assert!(sys.satisfied, "已授权即满足");

        // NotApplicable 与 Granted 同为满足；未确定不算。
        h.perms.set_state(
            ptt_platform::PermKind::SystemAudio,
            ptt_platform::PermState::NotApplicable,
        );
        assert!(
            perm_item_of(Some(p), "system_audio", false)
                .unwrap()
                .satisfied
        );
        h.perms.set_state(
            ptt_platform::PermKind::SystemAudio,
            ptt_platform::PermState::NotDetermined,
        );
        assert!(
            !perm_item_of(Some(p), "system_audio", false)
                .unwrap()
                .satisfied
        );
    }

    #[test]
    fn perms_check_without_a_permission_manager_is_not_ready_not_applicable() {
        // 未装配 ≠ 不需要授权：否则向导会把“没法检查”当成“已通过”。
        let Err(e) = perm_item_of(None, "microphone", true) else {
            panic!("expected not_ready")
        };
        assert!(e.detail.as_deref().unwrap_or("").starts_with("not_ready:"));
        let (_svc, h) = ptt_platform::mock::build();
        h.perms.set_state(
            ptt_platform::PermKind::Microphone,
            ptt_platform::PermState::Denied,
        );
        let p: &dyn ptt_platform::PermissionManager = &*h.perms;
        assert_eq!(
            perm_item_of(Some(p), "microphone", true)
                .ok()
                .map(|d| d.state),
            Some("denied".to_string())
        );
        assert!(perm_item_of(Some(p), "camera", true).is_err());
    }

    /// N-290 / 票 03：`perms_open_settings` 认 `sound_output`（输出页）与 `sound_input`（输入页），不当权限；
    /// 没装配 → `not_ready`；未知种类仍拒绝。
    #[test]
    fn open_settings_accepts_sound_output_and_input_through_the_platform_layer() {
        let (_svc, h) = ptt_platform::mock::build();
        let p: &dyn ptt_platform::PermissionManager = &*h.perms;
        assert_eq!(h.perms.sound_settings_opened(), 0);
        assert_eq!(h.perms.sound_input_settings_opened(), 0);
        assert!(open_settings_of(Some(p), "sound_output").is_ok());
        assert_eq!(h.perms.sound_settings_opened(), 1);
        assert!(open_settings_of(Some(p), "sound_input").is_ok());
        assert_eq!(h.perms.sound_input_settings_opened(), 1);
        assert!(h.perms.settings_opened().is_empty(), "不走权限页");
        assert!(open_settings_of(Some(p), "microphone").is_ok());
        assert_eq!(h.perms.settings_opened().len(), 1);
        assert!(open_settings_of(Some(p), "camera").is_err());
        assert!(open_settings_of(None, "sound_output").is_err());
        assert!(open_settings_of(None, "sound_input").is_err());
    }

    #[test]
    fn perm_state_names_match_the_wizard_contract() {
        use ptt_platform::PermState as S;
        assert_eq!(perm_state_name(S::Granted), "granted");
        assert_eq!(perm_state_name(S::Denied), "denied");
        assert_eq!(perm_state_name(S::NotDetermined), "not_determined");
        assert_eq!(perm_state_name(S::NotApplicable), "not_applicable");
        assert_eq!(
            perm_state_name(S::NeedsSystemSettings),
            "needs_system_settings"
        );
    }

    fn hk(pairs: &[(&str, &str)]) -> HotkeyMap {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    #[test]
    fn autostart_is_touched_only_when_that_key_changed() {
        let on =
            Config::from_value(serde_json::json!({ "general": { "autostart": true } })).unwrap();
        assert_eq!(
            autostart_change(&["general.autostart".into()], &on),
            Some(true)
        );
        assert_eq!(autostart_change(&["subtitle.font_size".into()], &on), None);
        assert_eq!(autostart_change(&[], &on), None);
    }

    #[test]
    fn hotkeys_check_defaults_are_clean() {
        assert!(check_hotkeys(&Config::default(), &HotkeyMap::new())
            .unwrap()
            .is_empty());
    }

    #[test]
    fn hotkeys_check_reports_invalid_with_stable_detail() {
        let r = check_hotkeys(&Config::default(), &hk(&[("hold", "Return")])).unwrap();
        let i = r.iter().find(|i| i.key == "hold").unwrap();
        assert_eq!(i.kind, HotkeyIssueKind::Invalid);
        assert_eq!(i.detail, "no_modifier");
    }

    #[test]
    fn hotkeys_check_reports_app_duplicates_on_both_sides() {
        let r = check_hotkeys(&Config::default(), &hk(&[("toggle", "Ctrl+Alt+Return")])).unwrap();
        let apps: Vec<_> = r
            .iter()
            .filter(|i| i.kind == HotkeyIssueKind::App)
            .collect();
        assert!(apps.iter().any(|i| i.key == "toggle" && i.detail == "hold"));
        assert!(apps.iter().any(|i| i.key == "hold" && i.detail == "toggle"));
    }

    #[test]
    fn hotkeys_check_reports_reserved_system_combo() {
        let r = check_hotkeys(&Config::default(), &hk(&[("toggle", "Cmd+Q")])).unwrap();
        assert!(r
            .iter()
            .any(|i| i.kind == HotkeyIssueKind::Reserved && i.key == "toggle"));
    }

    #[test]
    fn hotkeys_check_rejects_unknown_key_names() {
        assert!(check_hotkeys(&Config::default(), &hk(&[("no_such", "Ctrl+Alt+K")])).is_err());
    }

    #[test]
    fn hotkeys_check_scene_key_for_missing_scene_is_an_error_not_silent() {
        let e =
            check_hotkeys(&Config::default(), &hk(&[("scene_ghost", "Ctrl+Alt+K")])).unwrap_err();
        assert_eq!(e.detail.as_deref(), Some("scene_not_found"));
    }

    #[test]
    fn hotkeys_check_reports_option_only_with_stable_detail() {
        for spec in ["Alt+K", "Option+Shift+K"] {
            let r = check_hotkeys(&Config::default(), &hk(&[("toggle", spec)])).unwrap();
            let i = r.iter().find(|i| i.key == "toggle").unwrap();
            assert_eq!(i.kind, HotkeyIssueKind::Invalid, "{spec}");
            assert_eq!(i.detail, "option_only", "{spec}");
        }
    }

    fn services_with_mock() -> (
        crate::composition::Services,
        ptt_platform::mock::MockHandles,
    ) {
        let (p, h) = ptt_platform::mock::build();
        let s = crate::composition::Services::in_memory();
        // 允许丢弃：测试装配注入，返回值不参与断言
        let _ = s.hotkey.set(p.hotkey.clone());
        (s, h)
    }

    #[test]
    fn minutes_toggle_switches_overlay_content_mode_only_on_change() {
        let off = Config::default();
        let mut onv = off.as_value().clone();
        onv["llm"]["tasks"]["minutes"]["enabled"] = json!(true);
        let on = Config::from_value(onv).unwrap();
        assert_eq!(minutes_mode_transition(&off, &on), Some(true));
        assert_eq!(minutes_mode_transition(&on, &off), Some(false));
        assert_eq!(minutes_mode_transition(&on, &on), None, "没变就不切模式");
        assert_eq!(minutes_mode_transition(&off, &off), None);
    }

    #[test]
    fn hotkey_set_config_registers_first_and_only_saves_on_success() {
        let (s, h) = services_with_mock();
        // 注册失败：返回 E_HOTKEY_CONFLICT，配置没变（保留旧键）
        h.hotkey.fail_nth_register(1);
        let e = set_patch_with_hotkey_preflight(&s, &json!({"hotkeys": {"toggle": "Ctrl+Alt+K"}}))
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::HotkeyConflict);
        assert_eq!(e.detail.as_deref(), Some("hotkey:toggle:register_failed"));
        assert_eq!(s.config.get().get_str("hotkeys.toggle"), Some("Ctrl+Alt+T"));
        // 成功：落盘
        h.hotkey.fail_nth_register(99);
        let c = set_patch_with_hotkey_preflight(&s, &json!({"hotkeys": {"toggle": "Ctrl+Alt+K"}}))
            .unwrap();
        assert_eq!(c.get_str("hotkeys.toggle"), Some("Ctrl+Alt+K"));
        assert_eq!(s.config.get().get_str("hotkeys.toggle"), Some("Ctrl+Alt+K"));
        // 仅 Option：拒绝且不落盘
        let e = set_patch_with_hotkey_preflight(&s, &json!({"hotkeys": {"toggle": "Alt+K"}}))
            .unwrap_err();
        assert_eq!(e.detail.as_deref(), Some("hotkey:toggle:option_only"));
        assert_eq!(s.config.get().get_str("hotkeys.toggle"), Some("Ctrl+Alt+K"));
        // 与热键无关的修改不受影响（不试注册）
        h.hotkey.fail_nth_register(1);
        assert!(
            set_patch_with_hotkey_preflight(&s, &json!({"subtitle": {"font_size": 18}})).is_ok()
        );
    }

    #[test]
    fn pinyin_preview_matches_asr_crate() {
        let r = hotword_pinyin("会议".into()).unwrap();
        assert!(r.complete && r.syllables.len() == 2);
        let r = hotword_pinyin("Kubernetes".into()).unwrap();
        assert_eq!(r.syllables, vec!["kubernetes"]);
    }

    #[test]
    fn hotword_chain_maps_to_peer_and_mine() {
        assert_eq!(side_of(ChainTag::Listen).unwrap(), HotwordSide::Peer);
        assert_eq!(side_of(ChainTag::Speak).unwrap(), HotwordSide::Mine);
        assert!(side_of(ChainTag::Global).is_err());
    }

    /// 票 22 / 33：字幕选词写入各方向的当前启用表；空配置下先自动建「我的术语表」再加入；
    /// 同表同词幂等；两个方向互不串，且镜像回配置供运行时消费者读取。
    #[test]
    fn glossary_add_word_autocreates_default_table_and_is_idempotent() {
        let svc = crate::composition::Services::in_memory();
        let dir = |side: &str| {
            if side == "peer" {
                ptt_store::model::GlossaryDirection::Peer
            } else {
                ptt_store::model::GlossaryDirection::Mine
            }
        };
        let add = |side: &str, term: &str| {
            let old = svc.config.get();
            let mut store = svc.store.lock().unwrap_or_else(PoisonError::into_inner);
            crate::composition::glossary_svc::compat_hotword_add(
                &mut **store,
                &old,
                dir(side),
                term,
            )
            .unwrap();
            crate::composition::glossary_svc::mirror(&**store, &svc.config).unwrap()
        };
        let words = |cfg: &Config, side: &str| -> Vec<String> {
            cfg.get(&format!("hotwords.{side}"))
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|h| h.get("term").and_then(Value::as_str).map(str::to_string))
                        .collect()
                })
                .unwrap_or_default()
        };
        let cfg = add("peer", " Zephyr ");
        assert_eq!(
            words(&cfg, "peer"),
            vec!["Zephyr".to_string()],
            "自动建表并去重"
        );
        assert!(words(&cfg, "mine").is_empty(), "对方说的词不进我说");
        let cfg = add("peer", "Zephyr");
        assert_eq!(words(&cfg, "peer"), vec!["Zephyr".to_string()], "同词幂等");
        let cfg = add("mine", "同传箱");
        assert_eq!(words(&cfg, "mine"), vec!["同传箱".to_string()]);
        assert_eq!(
            words(&cfg, "peer"),
            vec!["Zephyr".to_string()],
            "两个方向互不影响"
        );
        let tables = svc.store.lock().unwrap().list_glossary_tables();
        assert_eq!(tables.len(), 2);
        assert!(
            tables.iter().all(|t| t
                .name
                .starts_with(crate::composition::glossary_svc::AUTO_TABLE_NAME)),
            "无启用表时两个方向各自动建「我的术语表」，重名自动加序号：{tables:?}"
        );
    }

    /// 票 24：命令级镜像——`glossary_set_word` 命令成功时必经 `glossary_set_word_core`（写库 + 镜像），
    /// 这里驱动同一路径，断言镜像配置（`hotwords.peer`）出现该词与 target。
    /// 既有端到端用例自己调 `mirror()`，绕过了命令层；本用例锁住 core 里的镜像步骤（删掉即红）。
    #[test]
    fn glossary_set_word_core_mirrors_word_and_target_to_config() {
        let state = AppState::new();
        let table = {
            let svc = state.services();
            let mut store = svc.store.lock().unwrap_or_else(PoisonError::into_inner);
            let t =
                crate::composition::glossary_svc::create(&mut **store, "命令级镜像", Some("peer"))
                    .unwrap();
            crate::composition::glossary_svc::add_word(&mut **store, &t.id, "Zephyr").unwrap();
            t
        };
        let (_old, new, _t) =
            glossary_set_word_core(&state, &table.id, "Zephyr", "微风", &[], true).unwrap();
        let peer = new
            .get("hotwords.peer")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        assert!(
            peer.iter().any(|h| {
                h.get("term").and_then(Value::as_str) == Some("Zephyr")
                    && h.get("target").and_then(Value::as_str) == Some("微风")
            }),
            "命令写词后镜像里应出现词与译名：{peer:?}"
        );
    }

    #[test]
    fn import_file_over_limit_is_rejected_before_reading() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("big.json");
        std::fs::write(&p, vec![b' '; ptt_core::config_io::MAX_IMPORT_BYTES + 1]).unwrap();
        let e = read_import_file(&p.to_string_lossy()).unwrap_err();
        assert_eq!(e.detail.as_deref(), Some("import_too_large"));
        assert!(read_import_file("/nonexistent/x.json").is_err());
    }

    /// 评审 P2 #11：开演练立即清虚拟麦缓冲；关演练/重复开不清。
    #[test]
    fn enabling_rehearsal_clears_virtual_mic_buffer_once() {
        use crate::speak::fakes::WavSink;
        let svc = crate::composition::Services::in_memory();
        let sink = std::sync::Arc::new(WavSink::new(ptt_platform::OutFormat {
            sample_rate: 48_000,
            channels: 2,
        }));
        // 允许丢弃：测试装配注入，返回值不参与断言
        let _ = svc.output.set(sink.clone());
        assert!(!apply_rehearsal_flag(&svc, true));
        assert_eq!(sink.clear_count(), 1, "false→true 清一次");
        assert!(apply_rehearsal_flag(&svc, true));
        assert_eq!(sink.clear_count(), 1, "已开着再开不重复清");
        assert!(apply_rehearsal_flag(&svc, false));
        assert_eq!(sink.clear_count(), 1, "关演练不清");
    }

    /// 评审 P2 #13：设备文件/目录（元数据长度为 0 却可无限读）不得被当作导入文件。
    #[cfg(unix)]
    #[test]
    fn import_rejects_special_files_without_reading() {
        let e = read_import_file("/dev/zero").unwrap_err();
        assert_eq!(e.detail.as_deref(), Some("import_not_regular_file"));
        let d = tempfile::tempdir().unwrap();
        let e = read_import_file(&d.path().to_string_lossy()).unwrap_err();
        assert_eq!(e.detail.as_deref(), Some("import_not_regular_file"));
    }

    #[test]
    fn import_reads_regular_file_within_limit() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("ok.json");
        std::fs::write(&p, b"{}").unwrap();
        assert_eq!(read_import_file(&p.to_string_lossy()).unwrap(), "{}");
    }

    #[test]
    fn fix_check_non_mic_items_give_a_white_language_next_step_not_not_ready() {
        for id in [
            SelfCheckId::VirtualMic,
            SelfCheckId::Listen,
            SelfCheckId::Hotkeys,
            SelfCheckId::Ai,
            SelfCheckId::Models,
        ] {
            let r = tauri::async_runtime::block_on(fix_check(id)).expect("不得返回 not_ready");
            assert!(!r.done, "{id:?} 程序不能代办，不得假装已修好");
            assert!(
                r.message.chars().count() > 10 && !r.message.contains("E_"),
                "{}",
                r.message
            );
        }
    }

    #[test]
    fn erase_guard_blocks_history_and_settings_during_a_session() {
        use privacy::EraseItem as E;
        for it in [E::HistoryAndMinutes, E::Settings] {
            let e = guard_erase(&[E::AudioCache, it], true).unwrap_err();
            assert_eq!(
                e.detail.as_deref(),
                Some("rejected:session_running"),
                "{it:?}"
            );
            assert!(guard_erase(&[it], false).is_ok());
        }
        assert!(guard_erase(&[E::AudioCache, E::UsageStats], true).is_ok());
    }

    #[test]
    fn licenses_notices_is_found_in_resources_licenses_only() {
        let base =
            std::env::temp_dir().join(format!("ptt-licenses-{}-{}", std::process::id(), now_ms()));
        let resources = base.join("Contents/Resources");
        let licenses = resources.join("licenses");
        std::fs::create_dir_all(&licenses).unwrap();
        assert_eq!(find_licenses_notices(Some(&resources)), None);
        assert_eq!(find_licenses_notices(None), None);
        let notices = licenses.join(LICENSES_NOTICES_FILE);
        std::fs::write(&notices, b"<html></html>").unwrap();
        assert_eq!(find_licenses_notices(Some(&resources)), Some(notices));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn every_self_check_item_has_a_manual_hint() {
        for id in [
            SelfCheckId::VirtualMic,
            SelfCheckId::Listen,
            SelfCheckId::Mic,
            SelfCheckId::Hotkeys,
            SelfCheckId::Ai,
            SelfCheckId::Models,
        ] {
            assert!(manual_fix_hint(id).contains('。'));
        }
    }

    /// N-1145：改服务商 / 改 Key 后旧首 token 实测作废（报告省略两个字段 = 前端「还没测过」）；
    /// 只改无关配置（如 `ui.*`）时档位保留。
    #[test]
    fn translate_identity_change_invalidates_probe_and_report_grade() {
        use crate::composition::config_svc::ConfigService;
        use crate::ipc_auto::{apply_translate_probe, build_capability_report};
        use ptt_capability::{Chip, HardwareInfo, OsVersion, TierRules};

        let hw = HardwareInfo {
            chip: Chip::AppleSilicon,
            cores: 8,
            ram_bytes: 16_u64 << 30,
            os: OsVersion::new(15, 1, 0),
        };
        let rules = TierRules::default();
        let report_grade = |probe: &TranslateProbe| {
            let mut r = build_capability_report(&hw, &rules, None);
            apply_translate_probe(&mut r, probe.last_ms());
            (r.translate_response, r.translate_first_token_ms)
        };
        let svc = ConfigService::memory();
        let probe = TranslateProbe::default();
        // 与 `after_change` 同一条清空路径。
        let apply = |patch: &Value| {
            let old = svc.get();
            let new = svc.set_patch(patch).unwrap();
            invalidate_translate_probe(&probe, &changed_keys(old.as_value(), new.as_value()));
        };

        // 换服务商（新增后端并切默认）→ 旧实测作废，报告不再有档位。
        probe.record(650);
        assert_eq!(report_grade(&probe), (Some("fast".to_string()), Some(650)));
        apply(&json!({
            "llm": {
                "backends": {"openai": {"kind": "openai_compat", "base_url": "https://api.openai.com/v1/", "model": "gpt-4o-mini", "api_key": "sk-x"}},
                "tasks": {"translate": {"primary": "openai"}}
            }
        }));
        assert_eq!(
            report_grade(&probe),
            (None, None),
            "换服务商后报告须显示还没测过"
        );

        // 改 Key → 同样作废。
        probe.record(1_200);
        apply(&json!({"llm": {"backends": {"openai": {"api_key": "sk-y"}}}}));
        assert_eq!(
            report_grade(&probe),
            (None, None),
            "换 Key 后报告须显示还没测过"
        );

        // 改无关配置（界面记忆）→ 实测档位保留。
        probe.record(900);
        apply(&json!({"ui": {"rehearsal_done": true}}));
        assert_eq!(
            report_grade(&probe),
            (Some("normal".to_string()), Some(900)),
            "无关配置不得误清实测"
        );
    }
}

#[cfg(test)]
mod link_status_tests {
    use super::cloud_status_of;
    use ptt_core::Config;
    use serde_json::json;

    fn cfg(v: serde_json::Value) -> Config {
        Config::from_value(v).expect("测试配置应合法")
    }

    #[test]
    fn gemini_requires_adc_or_key_and_project() {
        let no_project = cfg(json!({"link": {"cloud": {"gemini": {"auth": "adc"}}}}));
        assert_eq!(
            cloud_status_of(&no_project, false).gemini.reason.as_deref(),
            Some("adc_missing")
        );
        assert_eq!(
            cloud_status_of(&no_project, true).gemini.reason.as_deref(),
            Some("project_missing")
        );
        let ready = cfg(json!({"link": {"cloud": {"gemini": {"auth": "adc", "project": "p1"}}}}));
        let s = cloud_status_of(&ready, true).gemini;
        assert!(s.available);
        assert_eq!(s.reason, None);
    }

    #[test]
    fn gemini_api_key_path_and_live_model_requirement() {
        let key_only = cfg(json!({"link": {"cloud": {"gemini": {"auth": "api_key"}}}}));
        assert_eq!(
            cloud_status_of(&key_only, true).gemini.reason.as_deref(),
            Some("api_key_missing")
        );
        let key_ready = cfg(json!({"link": {"cloud": {"gemini": {
            "auth": "api_key", "api_key": "k", "project": "p1"
        }}}}));
        assert!(cloud_status_of(&key_ready, false).gemini.available);
        let live = cfg(json!({"link": {"cloud": {"gemini": {
            "auth": "adc", "project": "p1", "mode": "live", "model": ""
        }}}}));
        assert_eq!(
            cloud_status_of(&live, true).gemini.reason.as_deref(),
            Some("model_missing")
        );
    }

    #[test]
    fn doubao_reports_key_missing_then_available_once_credentials_are_complete() {
        let none = cfg(json!({"link": {"cloud": {"doubao": {}}}}));
        let s = cloud_status_of(&none, true).doubao;
        assert!(!s.available);
        assert_eq!(s.reason.as_deref(), Some("key_missing"));

        // 只有 app_key、缺 access_key：凭据没填全（批 D 与「完全没填」分开说），不回显值。
        let partial = cfg(json!({"link": {"cloud": {"doubao": {"app_key": "app"}}}}));
        let s = cloud_status_of(&partial, true).doubao;
        assert!(!s.available);
        assert_eq!(s.reason.as_deref(), Some("credential_incomplete"));

        // 15b：api_key 齐且配置可校验 → 可选（发言/旁听两个方向都已接通）。
        let keyed = cfg(json!({"link": {"cloud": {"doubao": {"api_key": "k"}}}}));
        let s = cloud_status_of(&keyed, true).doubao;
        assert!(s.available, "凭据完整时豆包必须可选: {s:?}");
        assert_eq!(s.reason, None);
    }

    /// 批 D：豆包不再把所有配置错误都折成 `key_missing`——音色/语言/模式各有可执行的原因。
    #[test]
    fn doubao_reports_actionable_config_reasons() {
        // 译音（默认 s2s）要求中文在任一侧：en ↔ ja。
        let no_chinese = cfg(json!({
            "lang": {"mine": "ja", "peer": "en"},
            "link": {"cloud": {"doubao": {"api_key": "k"}}}
        }));
        assert_eq!(
            cloud_status_of(&no_chinese, true).doubao.reason.as_deref(),
            Some("s2s_needs_chinese")
        );

        // 固定音色 + 目标不是中文/英文（发言目标=对方语言 ja）。
        let voice_target = cfg(json!({
            "lang": {"mine": "zh", "peer": "ja"},
            "link": {"cloud": {"doubao": {
                "api_key": "k", "voice": "zh_female_vv_uranus_bigtts"
            }}}
        }));
        let s = cloud_status_of(&voice_target, true).doubao;
        assert_eq!(s.reason.as_deref(), Some("voice_unsupported"));
        assert_ne!(
            s.reason.as_deref(),
            Some("key_missing"),
            "Key 已填齐，音色不适用不得误报缺 Key"
        );

        // 目标中/英但音色 id 不认识。
        let voice_unknown = cfg(json!({
            "link": {"cloud": {"doubao": {"api_key": "k", "voice": "not-a-voice"}}}
        }));
        let s = cloud_status_of(&voice_unknown, true).doubao;
        assert_eq!(s.reason.as_deref(), Some("voice_unknown"));
        assert_ne!(
            s.reason.as_deref(),
            Some("key_missing"),
            "Key 已填齐，音色 id 不认识不得误报缺 Key"
        );

        // 语言代码不合法：指向「语言与翻译」，不是云端组。
        let bad_lang = cfg(json!({
            "lang": {"mine": "!!"},
            "link": {"cloud": {"doubao": {"api_key": "k"}}}
        }));
        assert_eq!(
            cloud_status_of(&bad_lang, true).doubao.reason.as_deref(),
            Some("lang_invalid")
        );

        // s2t 不涉音色：固定音色直接被忽略，不报错。
        let s2t_voice = cfg(json!({
            "link": {"cloud": {"doubao": {
                "api_key": "k", "voice": "not-a-voice", "mode": "s2t"
            }}}
        }));
        assert!(cloud_status_of(&s2t_voice, true).doubao.available);
    }

    /// 凭据预检通过后，任何校验失败都不得再折成 `key_missing`（用户已填对 Key 时最误导）。
    #[test]
    fn doubao_post_check_failures_never_report_key_missing() {
        use super::doubao_config_reason;
        use ptt_link::doubao::DoubaoConfigError as E;
        let all = [
            E::MissingCredential,
            E::MissingSourceLanguage,
            E::MissingTargetLanguage,
            E::BadLanguage,
            E::VoiceUnsupportedForTarget,
            E::UnknownVoice,
            E::S2sRequiresChinese,
        ];
        for e in all {
            let reason = doubao_config_reason(e);
            assert_ne!(reason, "key_missing", "{e:?} 不得报缺 Key");
        }
        // 预检与校验不一致时（理论上到不了），给通用配置原因，不指向凭据输入框。
        assert_eq!(doubao_config_reason(E::MissingCredential), "config_invalid");
    }

    /// 批 D：非 global 区域在选择处就报原因（旧配置 / 手改），不静默到建连才失败。
    #[test]
    fn gemini_reports_unsupported_location_before_model() {
        let bad = cfg(json!({"link": {"cloud": {"gemini": {
            "auth": "adc", "project": "p1", "location": "us-central1",
            "mode": "live", "model": ""
        }}}}));
        assert_eq!(
            cloud_status_of(&bad, true).gemini.reason.as_deref(),
            Some("location_unsupported"),
            "区域先于模型报：改回 global 才轮到模型"
        );
        let fixed = cfg(json!({"link": {"cloud": {"gemini": {
            "auth": "adc", "project": "p1", "location": "global",
            "mode": "live", "model": ""
        }}}}));
        assert_eq!(
            cloud_status_of(&fixed, true).gemini.reason.as_deref(),
            Some("model_missing")
        );
    }
}

#[cfg(test)]
mod model_list_tests {
    use super::*;

    // ───────────── 模型列表（票 01，`llm_list_models`） ─────────────

    fn cfg_with_backend(name: &str, kind: &str, base_url: &str, key: &str) -> Config {
        let mut v = Config::default().as_value().clone();
        let mut backends = serde_json::Map::new();
        backends.insert(
            name.to_string(),
            json!({"kind": kind, "base_url": base_url, "model": "m-1", "api_key": key}),
        );
        v["llm"]["backends"] = Value::Object(backends);
        Config::from_value(v).unwrap()
    }

    fn no_install(_: ptt_translate::local::LocalKind) -> bool {
        false
    }

    #[tokio::test]
    async fn llm_models_reads_saved_backend_and_lists_openai_data() {
        use wiremock::matchers::{header, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .and(header("authorization", "Bearer sk-test-not-real"))
            .and(header("accept", "application/json"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_string(r#"{"data":[{"id":"zeta"},{"id":"alpha"},{"id":"alpha"}]}"#),
            )
            .expect(1)
            .mount(&srv)
            .await;
        let cfg = cfg_with_backend(
            "mock",
            "deepseek",
            &format!("{}/v1/", srv.uri()),
            "sk-test-not-real",
        );
        let out = llm_models_of(&cfg, "mock", std::sync::Arc::new(no_install)).await;
        assert_eq!(out.state, "ok");
        let ids: Vec<&str> = out.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["alpha", "zeta"], "去重 + 按名称排序");
        assert!(out.models.iter().all(|m| m.load.is_none()), "云端不带 load");
        assert!(!out.hint.is_empty());
        // 结果/Debug 不含 URL 与 Key。
        let shown = format!("{out:?}");
        assert!(!shown.contains("sk-test-not-real"));
        assert!(!shown.contains(&srv.uri()));
    }

    #[tokio::test]
    async fn llm_models_no_key_sends_no_request() {
        let srv = wiremock::MockServer::start().await;
        let cfg = cfg_with_backend("mock", "deepseek", &format!("{}/v1/", srv.uri()), "");
        let out = llm_models_of(&cfg, "mock", std::sync::Arc::new(no_install)).await;
        assert_eq!(out.state, "no_key");
        assert!(out.models.is_empty());
        assert!(!out.hint.trim().is_empty());
        assert_eq!(
            srv.received_requests().await.unwrap().len(),
            0,
            "没有已保存 Key 时不得发请求"
        );
    }

    #[tokio::test]
    async fn llm_models_unsupported_kind_sends_no_request() {
        let srv = wiremock::MockServer::start().await;
        let cfg = cfg_with_backend(
            "mock",
            "anthropic",
            &format!("{}/v1/", srv.uri()),
            "sk-test-not-real",
        );
        let out = llm_models_of(&cfg, "mock", std::sync::Arc::new(no_install)).await;
        assert_eq!(out.state, "unsupported");
        assert!(out.models.is_empty());
        assert!(!out.hint.trim().is_empty());
        assert_eq!(
            srv.received_requests().await.unwrap().len(),
            0,
            "不支持自动列表的 kind 不得发请求"
        );
    }

    #[tokio::test]
    async fn llm_models_unknown_backend_is_unsupported() {
        let out = llm_models_of(
            &Config::default(),
            "no-such-backend",
            std::sync::Arc::new(no_install),
        )
        .await;
        assert_eq!(out.state, "unsupported");
        assert!(out.models.is_empty());
    }

    #[tokio::test]
    async fn llm_models_local_uses_probe_and_passes_load_through() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/tags"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_string(r#"{"models":[{"name":"qwen3:4b"},{"name":"llama3:8b"}]}"#),
            )
            .mount(&srv)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/ps"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(r#"{"models":[{"name":"qwen3:4b"}]}"#),
            )
            .mount(&srv)
            .await;
        let cfg = cfg_with_backend("local", "ollama", &format!("{}/", srv.uri()), "");
        // installed=true 让 Refused 不被误判为“未安装”；这里服务可达，只用它兜底。
        let out = llm_models_of(&cfg, "local", std::sync::Arc::new(|_| true)).await;
        assert_eq!(out.state, "ok");
        let pairs: Vec<(&str, Option<&str>)> = out
            .models
            .iter()
            .map(|m| (m.id.as_str(), m.load.as_deref()))
            .collect();
        assert_eq!(
            pairs,
            [
                ("llama3:8b", Some("unloaded")),
                ("qwen3:4b", Some("loaded"))
            ],
            "本机模型按名称排序，load 透传"
        );
        assert!(!out.hint.trim().is_empty());
    }

    #[tokio::test]
    async fn llm_models_local_empty_and_unreachable() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        // 服务在、没有模型 → empty。
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/tags"))
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"models":[]}"#))
            .mount(&srv)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/ps"))
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"models":[]}"#))
            .mount(&srv)
            .await;
        let cfg = cfg_with_backend("local", "ollama", &format!("{}/", srv.uri()), "");
        let out = llm_models_of(&cfg, "local", std::sync::Arc::new(|_| true)).await;
        assert_eq!(out.state, "empty");
        assert!(out.models.is_empty());

        // 端口没人监听 + 未安装 → unreachable（提示“还没安装”，不发重试）。
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        let cfg = cfg_with_backend("local", "ollama", &format!("http://127.0.0.1:{port}/"), "");
        let out = llm_models_of(&cfg, "local", std::sync::Arc::new(no_install)).await;
        assert_eq!(out.state, "unreachable");
        assert!(!out.hint.trim().is_empty());

        // 已保存地址不是回环：拒绝探测，按连不上处理（绝不外联）。
        let cfg = cfg_with_backend("local", "lmstudio", "http://10.0.0.2:1234/v1/", "");
        let out = llm_models_of(&cfg, "local", std::sync::Arc::new(|_| true)).await;
        assert_eq!(out.state, "unreachable");
        assert!(out.models.is_empty());
    }

    #[test]
    fn onboarding_effects_open_main_follows_guided_and_listen_boot_follows_done() {
        // 完成页点「稍后」：guided false→true、done 仍 false → 开主窗；本次流程走完放行采集。
        let fx = onboarding_effects(false, true, false, false, true);
        assert!(fx.open_main, "open_main 跟 guided 的 false→true");
        assert!(fx.listen_boot, "flow_finished 放行本次采集");

        // guided 不变、done 由 false→true（模型补齐）：只补起采集，不再重开主窗。
        let fx = onboarding_effects(true, true, false, true, false);
        assert!(!fx.open_main, "guided 未变化不重开主窗");
        assert!(fx.listen_boot, "done false→true 补起采集");

        // 向导中途保存：什么都没变，幂等。
        let fx = onboarding_effects(false, false, false, false, false);
        assert!(!fx.open_main && !fx.listen_boot);
    }

    /// 接线回归：`onboarding_set` 的生产完成段（[`onboarding_set_impl`]）在 `guided` false→true 时
    /// 必须先按最新权限实况重算入口/横幅，再开主窗口。删掉实现对 `finish_onboarding_entry` 的调用
    /// 后本测试变红（主窗口没开、横幅仍是向导期的空槽）。
    #[test]
    fn onboarding_set_impl_refreshes_banner_before_opening_main() {
        use crate::windows::WindowKind;
        use ptt_platform::{PermKind, PermState};
        use tauri::Manager;

        let app = tauri::test::mock_app();
        let svc = crate::composition::Services::in_memory();
        let (platform, handles) = ptt_platform::mock::build();
        handles
            .perms
            .set_state(PermKind::SystemAudio, PermState::Denied);
        let perms: std::sync::Arc<dyn ptt_platform::PermissionManager> = platform.perms.clone();
        let vmic: std::sync::Arc<dyn ptt_platform::VirtualMicProvider> = platform.vmic.clone();
        assert!(svc.perms.set(perms).is_ok());
        assert!(svc.vmic.set(vmic).is_ok());
        app.manage(AppState::with_services(svc));
        let h = app.handle().clone();
        let state = h.state::<AppState>();
        state
            .services()
            .config
            .set_patch(&serde_json::json!({"onboarding": {"guided": false}}))
            .unwrap();
        crate::refresh_entry_with(&h);
        assert_ne!(
            state.services().quick.banner().map(|b| b.kind),
            Some(crate::quick::BannerKind::Perm),
            "向导期（guided=false）不占缺项横幅槽"
        );

        let old = state.services().config.get();
        let persisted = crate::dto::Persisted {
            step: 4,
            done: false,
            ai_choice: None,
            done_steps: Vec::new(),
            later_steps: Vec::new(),
            flow_finished: false,
            guided: Some(true),
            pending: Some(vec!["system_audio".into(), "translate".into()]),
        };
        let new = state
            .services()
            .config
            .set_onboarding(&(&persisted).into())
            .unwrap();
        let applied = onboarding_set_impl(&h, &state, &old, &new, persisted.flow_finished)
            .expect("完成段不返回错误");
        assert!(
            applied.is_none(),
            "guided 翻转但 done 仍 false：本次不补起旁听"
        );
        assert_eq!(
            state.services().quick.banner().map(|b| b.kind),
            Some(crate::quick::BannerKind::Perm),
            "向导完成后、主窗口打开前，缺项横幅应已按最新权限刷新"
        );
        assert!(
            h.get_webview_window(WindowKind::Main.spec().label)
                .is_some(),
            "完成段必须把主窗口带出来"
        );
    }

    /// 重看引导走完（guided 早已 true）：仍要重算入口/待办，但不重开主窗口。
    #[test]
    fn onboarding_set_impl_refreshes_entry_on_rewatch_without_opening_main() {
        use crate::windows::WindowKind;
        use tauri::Manager;

        let app = tauri::test::mock_app();
        let svc = crate::composition::Services::in_memory();
        app.manage(AppState::with_services(svc));
        let h = app.handle().clone();
        let state = h.state::<AppState>();
        state
            .services()
            .config
            .set_patch(&serde_json::json!({
                "onboarding": {"guided": true, "done": false, "pending": []}
            }))
            .unwrap();

        let old = state.services().config.get();
        let persisted = crate::dto::Persisted {
            step: 4,
            done: false,
            ai_choice: None,
            done_steps: Vec::new(),
            later_steps: Vec::new(),
            flow_finished: true,
            guided: Some(true),
            pending: None,
        };
        let new = state
            .services()
            .config
            .set_onboarding(&(&persisted).into())
            .unwrap();
        let _applied = onboarding_set_impl(&h, &state, &old, &new, persisted.flow_finished)
            .expect("完成段不返回错误");

        assert!(
            !state.services().config.onboarding_pending().is_empty(),
            "重看引导完成也要按最新权限/模型实况重算待办"
        );
        assert!(
            h.get_webview_window(WindowKind::Main.spec().label)
                .is_none(),
            "guided 早已 true：重看完成不得再开主窗口"
        );
    }
}
