//! app：Tauri 薄层。只转发命令/事件与管理窗口，不含业务逻辑（spec/engineering.md）。
//! 组合根在 `composition/`（配置、会话状态机、会话库、链路句柄、启动顺序）；本文件负责 Tauri 生命周期、托盘接线与退出确认。

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod blocking;
pub mod build_info;
// 构建期纯函数：由 build.rs 经 #[path] 引入；本 crate 只在测试里编译以守住解析/缺省口径。
#[cfg(test)]
mod build_info_logic;
pub mod close_hint;
pub mod composition;
pub mod driver_pkg;
pub mod dto;
pub mod e2e_hooks;
pub mod frame_memory;
pub mod integration;
pub mod ipc;
pub mod ipc_auto;
pub mod ipc_diag;
pub mod ipc_events;
pub mod ipc_history;
pub mod ipc_hotkey_test;
pub mod ipc_lan_captions;
pub mod ipc_models;
pub mod ipc_preflight;
pub mod ipc_replay;
pub mod ipc_selftest;
pub mod ipc_settings;
pub mod ipc_sysmt;
pub mod ipc_vmic;
pub mod ipc_window;
pub mod ipc_wizard;
pub mod listen;
pub mod logging;
pub mod loopback_analysis;
pub mod meeting_detect;
pub mod meeting_ux;
pub mod notify_user;
pub mod onboarding_entry;
pub mod onboarding_runtime;
pub mod overlay;
pub mod overlay_auto;
pub mod overlay_events;
pub mod overlay_rt;
pub mod perf_stats;
pub mod platform;
pub mod preflight;
pub mod quick;
pub mod quick_banner;
pub mod quick_hotkeys;
pub mod quick_publish;
pub mod quick_run;
pub mod quit;
pub mod replay;
pub mod selftest;
pub mod speak;
pub mod speak_mode_ctl;
pub mod tray;
pub mod window_key;
pub mod window_layout;
pub mod windows;

use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Manager, RunEvent, Wry};
use tray::{ReopenTrigger, WindowsState};
use windows::WindowKind;

use composition::config_svc::ConfigService;
use composition::Services;
use ipc::AppState;

/// onboarding 完成标志：读配置 `onboarding.done`（状态未就绪时按首启处理）。
fn onboarding_done<R: tauri::Runtime>(app: &AppHandle<R>) -> bool {
    app.try_state::<AppState>()
        .is_some_and(|s| s.services().config.onboarding_done())
}

/// 首启流程标志：自动开向导只看 `onboarding.guided`（spec §6.10）。
fn onboarding_guided<R: tauri::Runtime>(app: &AppHandle<R>) -> bool {
    app.try_state::<AppState>()
        .is_some_and(|s| s.services().config.onboarding_guided())
}

/// 四项地基实况（本地检查、无网络）：权限读平台状态，翻译看配置，模型看持久化计划的核心是否就绪。
/// 权限/模型根由调用方注入：启动补齐、缺项横幅与权限/设备事件共用同一份判定。
pub(crate) fn entry_foundations(
    perms: Option<&dyn ptt_platform::PermissionManager>,
    cfg: &ptt_core::Config,
    roots: &ptt_models::roots::ModelRoots,
) -> ptt_capability::wizard_steps::Foundations {
    use ptt_platform::PermState;
    let perm_ok = |kind| {
        perms
            .is_some_and(|p| matches!(p.state(kind), PermState::Granted | PermState::NotApplicable))
    };
    ptt_capability::wizard_steps::Foundations {
        system_audio: perm_ok(ptt_platform::PermKind::SystemAudio),
        microphone: perm_ok(ptt_platform::PermKind::Microphone),
        translate: crate::quick_run::ai_configured(cfg),
        models: crate::ipc_models::required_models_ok(cfg, roots).unwrap_or(false),
    }
}

/// 本次启动的换包方向：只读配置不产生一次性说明（无法记录，避免每次启动重复提示）。
fn startup_pack_change(
    config: &crate::composition::config_svc::ConfigService,
    pack: ptt_models::roots::Pack,
) -> Option<ptt_models::roots::PackChange> {
    if config.notes().read_only.is_some() {
        return None;
    }
    let previous_notice = config.get().get_str("ui.pack_notice").map(str::to_owned);
    ptt_models::roots::pack_change(previous_notice.as_deref(), pack)
}

/// 启动/模型批次/权限变化/设备变化共用的补齐核心（幂等）：重算 pending/done、捕获换包方向、写 `ui.pack_notice`。
/// 返回 `done` 是否由 false→true（调用方据此补起旁听，与 `onboarding_set` 同一条启动路径）。
pub(crate) fn refresh_entry_core(services: &composition::Services) -> bool {
    refresh_entry_core_with(services, true)
}

/// 同 [`refresh_entry_core`]，`allow_done_downgrade=false` 专给**发言模式变化**：换模式不是环境变化，
/// 不凭同一批地基快照把已完成的 `done` 撤掉（否则一次 ⌃⌥M 就会关掉直通与采集闸）；
/// `done` 由 false→true 的补齐照常生效（切到 `off` 后麦克风不再是必需项）。
pub(crate) fn refresh_entry_core_with(
    services: &composition::Services,
    allow_done_downgrade: bool,
) -> bool {
    let was_done = services.config.onboarding_done();
    let cfg = services.config.get();
    let facts = entry_foundations(
        services.perms.get().map(|p| p.as_ref()),
        &cfg,
        &services.model_roots,
    );
    // 票 132 PERM-7：麦克风地基按有效发言模式门控，只听（off）不参与 done/pending。
    let speak_required = !matches!(cfg.speak_mode(), ptt_core::SpeakMode::Off);
    if let Err(e) = onboarding_entry::refresh(
        &services.config,
        facts,
        speak_required,
        allow_done_downgrade,
    ) {
        tracing::warn!(target: "ptt::app", err = %e, "onboarding entry refresh failed");
    }
    let now_done = services.config.onboarding_done();
    // 包型只解释一次：推荐/最小才写；损坏包不写（schema 不允许）。
    // 写之前比较上次已解释的包型，捕获本次启动的换包方向（一次性说明；只存内存）。
    if let Some(change) = startup_pack_change(&services.config, services.model_roots.pack) {
        services.set_pack_change(change);
    }
    let pack = services.model_roots.pack;
    // 引导未完成（guided=false）时保留旧值：等引导完成、C4 能展示后再推进（spec 05:25）。
    if pack != ptt_models::roots::Pack::Broken && services.config.onboarding_guided() {
        if let Err(e) = services.config.note_pack_notice(pack.as_str()) {
            tracing::warn!(target: "ptt::app", err = %e, "pack notice write failed");
        }
    }
    !was_done && now_done
}

/// 启动/模型批次/权限变化/设备变化/向导完成共用的补齐入口（幂等）：补齐核心 + 补起旁听 + 刷新横幅与托盘。
/// `done` 由 false→true 时补起旁听（与 `onboarding_set` 同一条启动路径）。
fn refresh_entry(app: &AppHandle) {
    if let Some(applied) = refresh_entry_with(app) {
        ipc::emit_applied(app, &applied);
    }
}

/// 命令写配置后（导入/清除设置/应用组合）：后台重算入口、刷新横幅与托盘，不阻塞命令返回。
pub(crate) fn refresh_entry_in_background(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        if let Some(applied) = refresh_entry_with(&app) {
            ipc::emit_applied(&app, &applied);
        }
    });
}

/// `refresh_entry` 的运行时无关部分：补齐核心、补起旁听、刷新缺项横幅与托盘。
/// 返回 `done` 由 false→true 时补起的旁听（由 Wry 包装发事件；mock 运行时用于验收“开主窗口前横幅已就绪”）。
pub(crate) fn refresh_entry_with<R: tauri::Runtime>(app: &AppHandle<R>) -> Option<ipc::Applied> {
    let state = app.try_state::<AppState>()?;
    let services = state.services();
    let applied = refresh_entry_core(services).then(|| state.listen_boot());
    // 缺项横幅按最新模型/权限实况刷新（下载完成、权限变化后不必等下一次平台事件）。
    if let (Some(perms), Some(vmic)) = (services.perms.get().cloned(), services.vmic.get().cloned())
    {
        let probe = crate::quick_banner::SystemBannerProbe {
            perms,
            vmic,
            model_roots: services.model_roots.clone(),
        };
        probe.refresh(services);
    }
    refresh_tray_impl(app, |_| {});
    applied
}

/// 向导完成（`guided` false→true）后的入口收尾：先按最新权限/模型实况重算入口状态并刷新横幅，
/// 再开主窗口（已开则只是前置）。运行时无关，便于用 mock 运行时验收“开窗前横幅已就绪”。
pub(crate) fn finish_onboarding_entry<R: tauri::Runtime>(app: &AppHandle<R>) {
    refresh_entry_with(app);
    if let Err(e) = crate::windows::open(app, crate::windows::WindowKind::Main) {
        tracing::warn!(target: "ptt::app", err = %e, "open main after onboarding failed");
    }
}

/// 托盘图标状态源接线：每次状态变化按最新 `TrayState` 刷新图标与 tooltip。
/// 2026-11-27 票 76：系统原生托盘菜单已删（从未展示），不再构建/刷新菜单，也不再处理菜单点击。
/// P2-24：`TrayState` 在调用线程构建（可能聚合配置与会话），主线程只做图标落地。
pub(crate) fn sync_tray(app: &AppHandle) {
    refresh_tray_impl(app, |_| {});
}

/// 一次 dispatch 的托盘刷新：只构建一次 `TrayState`，图标（主线程）与 `tray_state` 事件共用。
/// P2-24：此前每次 dispatch 分别由 `sync_tray` 与 `publish_tray_state` 各构建一次（含配置克隆与会话扫描）。
pub(crate) fn refresh_tray(app: &AppHandle) {
    refresh_tray_impl(app, |st| publish_tray_state_with(app, st));
}

/// 两种运行时共用的装配点（发布器按运行时注入）：保证一次刷新只构建一次快照。
fn refresh_tray_impl<R: tauri::Runtime, F: FnOnce(quick::TrayState)>(
    app: &AppHandle<R>,
    publish: F,
) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let st = state.tray_state();
    apply_tray_icon_async(app, st.clone());
    publish(st);
}

fn apply_tray_icon_async<R: tauri::Runtime>(app: &AppHandle<R>, st: quick::TrayState) {
    let h = app.clone();
    if let Err(e) = app.run_on_main_thread(move || update_tray_icon(&h, &st)) {
        tracing::warn!(target: "ptt::app", err = %e, "tray icon sync dispatch failed");
    }
}

/// 菜单栏图标随完整状态更新（形状 + 角标 + 悬停提示）。
fn update_tray_icon<R: tauri::Runtime>(app: &AppHandle<R>, st: &quick::TrayState) {
    let (spec, tip) = tray::icon_spec_of(st);
    tray::apply_icon(app, spec, &tip);
}

/// `tray_state` 事件的合并发出器（≤10Hz、变化后 ≤300ms；判定逻辑在 `quick::Coalescer`，可单测）。
/// 另保证“撤销：…”一行在回执到期后消失（到期时补发一次）。
pub(crate) struct TrayStatePublisher {
    start: std::time::Instant,
    inner: Mutex<PublisherInner>,
}

#[derive(Default)]
struct PublisherInner {
    coalescer: quick::Coalescer,
    last: Option<quick::TrayState>,
    /// 已为其安排过到期补发的回执 op_id。
    expiry_op: Option<u64>,
}

impl TrayStatePublisher {
    pub(crate) fn new() -> Self {
        Self {
            start: std::time::Instant::now(),
            inner: Mutex::new(PublisherInner::default()),
        }
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, PublisherInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// 状态可能变了：按合并规则发出 `tray_state`。
pub(crate) fn publish_tray_state(app: &AppHandle) {
    publish_tray_state_inner(app, None);
}

/// 同 [`publish_tray_state`]，但立即发出时可复用调用方已构建的快照（P2-24）。
pub(crate) fn publish_tray_state_with(app: &AppHandle, st: quick::TrayState) {
    publish_tray_state_inner(app, Some(st));
}

fn publish_tray_state_inner(app: &AppHandle, prebuilt: Option<quick::TrayState>) {
    let Some(p) = app.try_state::<TrayStatePublisher>() else {
        return;
    };
    let decision = p.lock().coalescer.request(p.now_ms());
    match decision {
        quick::Decision::EmitNow => match prebuilt {
            Some(st) => emit_tray_state_now_with(app, st),
            None => emit_tray_state_now(app),
        },
        quick::Decision::Defer {
            wait_ms,
            schedule: true,
        } => {
            let h = app.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(wait_ms)).await;
                let Some(p) = h.try_state::<TrayStatePublisher>() else {
                    return;
                };
                let fire = {
                    let now = p.now_ms();
                    p.lock().coalescer.fire(now)
                };
                if fire {
                    emit_tray_state_now(&h);
                }
            });
        }
        quick::Decision::Defer {
            schedule: false, ..
        } => {}
    }
}

fn emit_tray_state_now(app: &AppHandle) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    emit_tray_state_now_with(app, state.tray_state());
}

fn emit_tray_state_now_with(app: &AppHandle, st: quick::TrayState) {
    let (Some(p), Some(state)) = (
        app.try_state::<TrayStatePublisher>(),
        app.try_state::<AppState>(),
    ) else {
        return;
    };
    // 判定（内容没变不重复发；回执到期补发只排一次）在纯函数 `quick_publish::plan_publish`。
    let plan = {
        let mut g = p.lock();
        let plan = quick_publish::plan_publish(g.last.as_ref(), &st, g.expiry_op);
        if plan.emit {
            g.last = Some(st.clone());
        }
        g.expiry_op = plan.expiry_op;
        plan
    };
    if !plan.emit {
        return;
    }
    ipc::emit_outbound(app, &state.tray_state_outbound(st));
    if let Some(wait) = plan.expiry_in_ms {
        let h = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
            publish_tray_state(&h);
        });
    }
}

/// 字幕窗显示/隐藏后调用：`tray_state.toggles.overlay_visible` 变了，要发布。
pub(crate) fn overlay_visibility_changed(app: &AppHandle) {
    // P3-1：显隐入口统一在这里刷新可见标志缓存（`overlay_auto::on_subtitle` 读它，不再每条草稿查窗口）；
    // 窗口被收起即不再是“为询问临时显示”。
    let visible = window_visible(app, WindowKind::Overlay);
    overlay_auto::set_cached_visible(visible);
    if !visible {
        overlay_auto::clear_temp_shown();
    }
    // 字幕窗隐藏了：它持有的键盘登记随之作废（窗口都不在了，无从归还）。
    if !window_visible(app, WindowKind::Overlay) {
        if let Some(svc) = app.try_state::<Arc<window_key::WindowKeyService>>() {
            svc.forget("overlay");
        }
    }
    // F1：显隐 = 用户习惯，记进 `subtitle.enabled`（持久，重启沿用）。
    overlay_auto::note_visibility(app, visible);
    refresh_tray(app);
}

// 字幕窗原始事件名与载荷见 `overlay_events`（V2-1A：G13/G15/G48）；这里保留原路径的重导出。
pub use overlay_events::{OVERLAY_FOCUS_HANDLE_EVENT, OVERLAY_RESET_POS_EVENT};

/// 快捷操作的窗口宿主（Tauri 实现）：字幕显示/隐藏、说话条打字入口、键盘入口。
struct TauriQuickHost(AppHandle);

impl TauriQuickHost {
    /// 字幕窗不存在报错；隐藏则显示（并刷新托盘状态）。
    fn show_overlay_window(&self) -> Result<(), String> {
        let w = self
            .0
            .get_webview_window(WindowKind::Overlay.spec().label)
            .ok_or_else(|| "overlay window missing".to_string())?;
        if !w.is_visible().unwrap_or(false) {
            w.show().map_err(|e| e.to_string())?;
            overlay_visibility_changed(&self.0);
        }
        Ok(())
    }
}

impl composition::quick_svc::QuickHost for TauriQuickHost {
    fn overlay_visible(&self) -> bool {
        window_visible(&self.0, WindowKind::Overlay)
    }

    fn toggle_overlay(&self) -> Result<(), String> {
        let r = windows::toggle_overlay(&self.0).map_err(|e| e.to_string());
        overlay_visibility_changed(&self.0);
        r
    }

    fn unlock_overlay(&self) -> Result<(), String> {
        let w = self
            .0
            .get_webview_window(WindowKind::Overlay.spec().label)
            .ok_or_else(|| "overlay window missing".to_string())?;
        if !w.is_visible().unwrap_or(false) {
            let _ = w.show();
            overlay_visibility_changed(&self.0);
        }
        // ⌃⌥L：窗口始终整窗可点（2026-11-25 起无点击穿透），这里只需确保它收鼠标事件。
        w.set_ignore_cursor_events(false).map_err(|e| e.to_string())
    }

    fn focus_overlay(&self) -> Result<(), String> {
        self.show_overlay_window()?;
        if let Some(svc) = self.0.try_state::<Arc<window_key::WindowKeyService>>() {
            let o = svc.request("overlay");
            if o.changed {
                let _ = tauri::Emitter::emit(&self.0, window_key::WINDOW_KEY_CHANGED_EVENT, &o.dto);
            }
        }
        tauri::Emitter::emit(&self.0, OVERLAY_FOCUS_HANDLE_EVENT, ()).map_err(|e| e.to_string())
    }

    fn reset_overlay_pos(&self) -> Result<(), String> {
        // 显示字幕窗，再让它自己复位（前端 `frame.resetPosition`，与首页 [重置字幕位置] 同一条窗口间事件，N-282/N-412）。
        self.show_overlay_window()?;
        tauri::Emitter::emit(&self.0, OVERLAY_RESET_POS_EVENT, ()).map_err(|e| e.to_string())
    }
}

fn window_visible<R: tauri::Runtime>(app: &AppHandle<R>, kind: WindowKind) -> bool {
    app.get_webview_window(kind.spec().label)
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false)
}

/// 重开窗口：纯决策在 `tray::decide_reopen`，这里只负责执行。
fn reopen<R: tauri::Runtime>(app: &AppHandle<R>, trigger: ReopenTrigger) {
    let st = WindowsState {
        main_visible: window_visible(app, WindowKind::Main),
        wizard_visible: window_visible(app, WindowKind::Wizard),
        guided: onboarding_guided(app),
    };
    for k in tray::decide_reopen(trigger, &st) {
        if let Err(e) = windows::open(app, k) {
            tracing::warn!(target: "ptt::app", err = %e, "reopen window failed");
        }
    }
}

/// 退出确认事件（P-03）：四路退出只有这一处判定，确认一律由主窗口的统一确认块承接。
pub const QUIT_CONFIRM_EVENT: &str = "quit_confirm";

/// 把统一确认块带到用户眼前：主窗口已开就只发事件；没开则先开主窗口再发。
pub(crate) fn show_quit_confirm(app: &AppHandle, decision: &ipc::QuitDecisionDto) {
    if let Err(e) = windows::open(app, WindowKind::Main) {
        tracing::warn!(target: "ptt::app", err = %e, "open main window for quit confirm failed");
        return;
    }
    if let Err(e) = tauri::Emitter::emit(app, QUIT_CONFIRM_EVENT, decision) {
        tracing::warn!(target: "ptt::app", err = %e, "quit confirm emit failed");
    }
    sync_tray(app);
}

/// 创建菜单栏托盘；返回是否成功。失败时由激活策略回落 Regular，保住 Dock 入口。
fn setup_tray(app: &tauri::App) -> bool {
    let tooltip = match app.try_state::<AppState>() {
        Some(s) => tray::icon_spec_of(&s.tray_state()).1,
        None => crate::tray::text("tray.tooltip")
            .replace("{status}", &crate::tray::text("tray.status.idle")),
    };
    match tray::TauriTray::<Wry>::create(app.handle(), tooltip) {
        Ok(_) => {
            // 立刻按完整状态刷新图标与 tooltip。
            sync_tray(app.handle());
            true
        }
        Err(e) => {
            tracing::warn!(target: "ptt::app", err = %e, "tray create failed");
            false
        }
    }
}

fn now_unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// pid 登记路径（应用数据目录下）；取不到目录时返回 None，只记日志不阻断启动。
fn pid_file(app: &AppHandle) -> Option<std::path::PathBuf> {
    app.path()
        .app_data_dir()
        .ok()
        .map(|d| integration::pid_file_path(&d))
}

/// 单实例登记（T-0037 pid 文件）：能走到这里说明 single-instance 插件已确认本进程是首个实例（= 已持锁），
/// 旧记录必为遗留，覆盖为本进程。
///
/// 返回被覆盖的**旧记录**：遗留孤儿进程清理（T-0037）必须“先读旧记录 → 清理 → 再依赖新记录”，
/// 旧记录在本函数内已被覆盖，之后读不到；所以调用方要拿返回值，不要在本函数之后再 `read_pid_record`。
fn register_instance(app: &AppHandle) -> Option<ptt_core::session::instance::PidRecord> {
    let Some(path) = pid_file(app) else {
        tracing::warn!(target: "ptt::app", "instance pid file: app data dir unavailable");
        return None;
    };
    let (previous, written) = integration::register_pid_record(&path, now_unix_ms());
    let guard = integration::PluginInstanceGuard {
        previous: previous.clone(),
    };
    if let tray::StartupGate::Continue { stale_record: true } = tray::startup_gate(&guard) {
        tracing::info!(target: "ptt::app", "instance pid file: replaced stale record");
    }
    if let Err(e) = written {
        tracing::warn!(target: "ptt::app", err = %e, "instance pid file write failed");
    }
    previous
}

/// 装配服务：配置（数据目录下 `config.json`，原子写 0600）+ 会话库 + 链路句柄占位。
/// 数据目录不可用时降级为内存配置（设置不落盘，日志告警），仍可启动。
fn build_services(app: &tauri::App) -> Services {
    let data_dir = app.path().app_data_dir().ok();
    // P3-v2-15-4：数据目录本身 0700（库/配置/音频/诊断包都在里面；文件各自已是 0600）。失败不阻断启动。
    if let Some(d) = data_dir.as_deref() {
        if ptt_platform::fs_perm::create_private_dir_all(d).is_err() {
            tracing::warn!(target: "ptt::app", "data dir permission tighten failed");
        }
    }
    let log_dir = app.path().app_log_dir().ok();
    let config = match data_dir.as_deref().map(ConfigService::open) {
        Some(Ok(c)) => {
            let n = c.notes();
            if n.corrupt {
                tracing::warn!(target: "ptt::app", "config corrupt, fell back to defaults (backup kept)");
            }
            match n.read_only {
                Some(ptt_store::ReadOnlyReason::NewerVersion { found }) => {
                    tracing::warn!(target: "ptt::app", found, "config from newer version, read-only")
                }
                Some(ptt_store::ReadOnlyReason::MigrationFailed { found }) => tracing::warn!(
                    target: "ptt::app",
                    found,
                    "config migration failed, read-only (original file kept)"
                ),
                None => {}
            }
            c
        }
        other => {
            if let Some(Err(e)) = other {
                tracing::warn!(target: "ptt::app", err = %e, "config load failed, using in-memory defaults");
            }
            ConfigService::memory()
        }
    };
    // 会话库：SQLite（app_data_dir/session.db）；打不开时回落内存库（本次运行不落盘），损坏的库改名保留，
    // 并挂“本次不保存历史”横幅（见 `composition::session_db`）。
    let opened = composition::session_db::open_session_store(
        data_dir.as_deref(),
        u64::try_from(now_unix_ms()).unwrap_or(0),
    );
    // 只读原因（版本更高 / 迁移失败）留给启动提示（03）消费；这里仅记录，不影响装配。
    if let Some(reason) = opened.read_only {
        tracing::warn!(target: "ptt::app", ?reason, "session db opened read-only");
    }
    let notice = opened.notice;
    // 会话库只读原因（版本更高 / 迁移失败）交给 `tray_state.read_only` 做启动提示（migration-truth/03）。
    let db_read_only = opened.read_only;
    // 模型根在装配前探测包型：推荐包读 `<Resources>/models` 就地读，最小包照旧走用户目录。
    let resource_dir = app.path().resource_dir().ok();
    let roots = composition::model_roots::for_app(data_dir.as_deref(), resource_dir.as_deref());
    let mut services = Services::with_model_roots(roots, config, opened.store, data_dir, log_dir);
    services.db_read_only = db_read_only;
    // 配置落不了盘（内存配置）时同样挂一条“本次不保存”横幅（P3-v2-09-4）；会话库的提示优先（根因通常相同）。
    let notice = notice.or_else(|| {
        (!services.config.persistent()).then_some(quick_banner::StorageNotice::ConfigUnsaved)
    });
    if let Some(n) = notice {
        services
            .quick
            .set_storage_banner(Some(quick_banner::storage_banner(n)));
    }
    services
}

/// 组合根（W7）：把旁听/发言/TTS/翻译路由器/平台事件接成一个整体（`composition::root::compose`，集成测试同一路径）。
/// 这里只准备 Tauri 侧的输入：引擎工厂（sherpa 特性）、平台服务、资源路径与事件出口（广播 + 托盘刷新）。
fn compose_root(app: &tauri::App, services: Services) -> composition::root::Root {
    let data_dir = services.data_dir.clone();
    // 模型根由 `Services` 构造一次；引擎工厂、TTS、自测、横幅都只读这一份。
    let model_roots = services.model_roots.clone();
    // 运行时调参（识别线程数/草稿开关/发言识别预加载）：工厂先建，`compose` 装配完成后绑定实际读数。
    let tune = Arc::new(listen::draft::RuntimeTune::default());
    let (asr, vad) = listen::engines::default_factories_tuned(&model_roots, Some(tune.clone()));
    let draft = listen::engines::draft_factory(&model_roots, &tune);
    // 说话人区分档位读启动时的配置（运行中改档位需重启，见 git 历史）。
    let level = services
        .config
        .get()
        .get_str("perf.diarization")
        .and_then(ptt_diar::DiarLevel::parse)
        .unwrap_or(ptt_diar::DiarLevel::Off);
    let tagger = ptt_diar::Diarizer::new(
        ptt_diar::DiarConfig::for_level(level),
        listen::engines::embedding_extractor(&model_roots),
    )
    .ok()
    .map(|d| Arc::new(listen::diar::DiarTagger::new(d)) as Arc<dyn listen::ports::SpeakerTagger>);
    // 票 26：命令层（`speakers_known` / `speakers_rename`）与旁听 actor 共用同一个账本。
    if let Some(t) = &tagger {
        let _ = services.tagger.set(Arc::clone(t));
    }
    let rt = tauri::async_runtime::handle().inner().clone();
    // `device_feed` 内部会起转发任务，须在运行时上下文里调用。
    let device_feed = {
        let _g = rt.enter();
        platform::device_feed()
    };
    let (h1, h2, h3) = (
        app.handle().clone(),
        app.handle().clone(),
        app.handle().clone(),
    );
    // 朗读输出偏好（`devices.tts_out_uid` 优先、`devices.tts_out` 名称回落）：耳机写入端与平台事件泵共享，
    // 配置快照变更时由 `PlatformLifecycle::configure` 更新（设置里换设备无需重启）。
    let headphone_pref = Arc::new(std::sync::RwLock::new(
        composition::platform_events::preferred_tts_out(&services.config.get()),
    ));
    // 推理线程在 `compose` 内由 `tune_snapshot` 与 ASR 同源决定（spec/audio-pipeline/01b §2b
    // 「推理总预算与让位」）；这里只提供硬件读数。
    let hardware = ipc_auto::hardware().0;
    let root = composition::root::compose(composition::root::RootDeps {
        platform: platform::services(),
        engines: composition::root::Engines {
            asr,
            vad,
            draft,
            tune,
            tagger,
            // 旁听朗读：None = 组合根装配真实后端（固定音色降级链 → 自己耳机，T-0056）。
            listen_voice: None,
            vmic: platform::vmic_opener(),
            headphone: platform::headphone_opener(Arc::clone(&headphone_pref)),
            headphone_pref,
            cloud_connector: None,
        },
        device_feed,
        tts: composition::tts_wiring::TtsLayout {
            resource_dir: app.path().resource_dir().ok(),
            model_roots,
            data_dir,
        },
        hardware,
        emit: composition::root::Emit {
            applied: Arc::new(move |a| ipc::emit_applied(&h1, a)),
            out: Arc::new(move |o| ipc::emit_outbound(&h2, o)),
        },
        rt,
        services,
    });
    // 运行关着时按说话热键自动开运行（`hotkeys.auto_open_run=true`，票 10 / U-36）：装配末尾才拿得到
    // 同时具备 `AppHandle` 与 `AppState` 的写配置出口。
    {
        let (h, st) = (h3, root.state.clone());
        root.speak_events.set_run_enable(Arc::new(move || {
            crate::ipc_settings::set_run_enabled(&h, &st)
        }));
    }
    // 提示音耳机守卫（N-367，票 71）：实际输出明确是外放时，下一次提示音不响、把 `speak.cue_sound` 关掉并给一次
    // Toast。读不到输出/虚拟输出不拦（宁可不提示）。写配置 + 广播要走与 `set_config` 同一条 `after_change` 路径，
    // 所以只能在装配末尾注入（组合根没有 `AppHandle`）。设备判定与配置写盘放到后台线程，不拖住发言相位通知。
    {
        let (h, st, pump) = (
            app.handle().clone(),
            root.state.clone(),
            Arc::clone(&root.pump),
        );
        let hook: crate::speak::cue::CueBlockHook = Arc::new(move || {
            if !pump.cue_should_block() {
                return false;
            }
            let (h, st) = (h.clone(), st.clone());
            std::thread::spawn(move || {
                let svc = &st.services().config;
                let old = svc.get();
                if !old.get_bool("speak.cue_sound").unwrap_or(false) {
                    return;
                }
                match svc.set_patch(&serde_json::json!({"speak": {"cue_sound": false}})) {
                    Ok(new) => {
                        crate::ipc_settings::after_change(&h, &st, &old, &new);
                        crate::ipc::emit_outbound(
                            &h,
                            &crate::ipc::Outbound::QuickToast(crate::quick::toast_for(
                                "cue_output_not_headphone",
                                None,
                            )),
                        );
                    }
                    Err(e) => {
                        tracing::warn!(target: "ptt::app", err = %e, "cue guard: disable failed");
                    }
                }
            });
            true
        });
        *root.cue_block.lock().unwrap_or_else(|e| e.into_inner()) = Some(hook);
    }
    root
}

/// 启动顺序：拿锁（插件已保证）→ 读旧 pid 记录 → 清遗留孤儿进程 → `startup_recovery` → （之后才可能有新会话）。
fn run_startup_sequence(
    app: &AppHandle,
    services: &Services,
    previous_instance: Option<ptt_core::session::instance::PidRecord>,
) {
    let Some(data_dir) = services.data_dir.as_deref() else {
        return;
    };
    let save_history = services
        .config
        .get()
        .get_bool("privacy.save_history")
        .unwrap_or(true);
    let mut ctl = composition::process::SysProcessControl::new();
    let input = composition::startup::StartupInput {
        previous_instance,
        my_pid: std::process::id(),
        now_ms: now_unix_ms(),
        save_history,
    };
    // 旧实例告警不持会话库锁；只有崩溃恢复这一步才锁库（评审 P2 #10）。
    let mut rep = composition::startup::cleanup_instances(&input, &mut ctl);
    let abnormal: Option<(i64, u32)> = {
        let mut store = services.store.lock().unwrap_or_else(|e| e.into_inner());
        composition::startup::recover_sessions(&input, &mut **store, &mut rep);
        // WD-5 / GC-2：崩溃前在记录（被标记 interrupted 的场次存在）→ 记恢复事实；
        // 只有这一种情况才恢复运行（运行默认开，用户关过也不在崩溃后被偷偷打开——只有记录中才恢复）。
        // N-1104：`DiscardEmpty` 可能已删掉空场，恢复行只能指向仍存在的场次。
        let found = composition::startup::abnormal_recovery_target(
            &**store,
            &rep.recovery.offers,
            &rep.recovery.marked_interrupted,
        );
        // 保留期清理（W-02）：恢复之后、新会话之前；之后每次会话结束再跑一次（见 `ipc.rs::deliver_to_pipeline`）。
        let audio_root = data_dir.join(composition::privacy_svc::AUDIO_DIR);
        let r = composition::startup::run_retention_sweep(
            &services.config.get(),
            Some(&audio_root),
            now_unix_ms(),
            false,
            &mut **store,
        );
        tracing::info!(target: "ptt::app", count = r.sessions_deleted, "retention: expired sessions deleted at startup");
        if !r.residual.is_empty() {
            tracing::warn!(target: "ptt::app", count = r.residual.len(), "retention: audio cleanup incomplete");
        }
        found
    };
    if let Some((session_id, count)) = abnormal {
        let mut run_restored = false;
        if !services
            .config
            .get()
            .get_bool("run.enabled")
            .unwrap_or(true)
        {
            if let Err(e) = services
                .config
                .set_patch(&serde_json::json!({"run": {"enabled": true}}))
            {
                tracing::warn!(target: "ptt::app", err = %e, "restore run after crash failed");
            } else {
                run_restored = true;
            }
        }
        services.ui_state.write_recovery_abnormal(
            count,
            now_unix_ms(),
            Some(session_id),
            run_restored,
        );
    }
    let _ = app;
    if rep.previous_instance_alive {
        tracing::warn!(target: "ptt::app", "previous instance record still alive");
    }
    tracing::info!(target: "ptt::app", count = rep.recovery.marked_interrupted.len(), "sessions marked interrupted at startup");
}

/// 日志保留策略按配置换上（`privacy.log_max_mb` / `log_keep_days`，P3-v1-08-4）。
pub(crate) fn apply_log_policy(app: &AppHandle, cfg: &ptt_core::Config) {
    if let Some(g) = app.try_state::<logging::LogGuard>() {
        g.set_policy(ptt_core::session::logs::LogPolicy::from_config(cfg));
    }
}

/// 会话心跳（崩溃恢复判中断的依据）：定时器 5 秒一拍，写库由 `HeartbeatTicker` 按 spec 的 10 秒间隔节流
/// （P3-v1-08-1：以前 15 秒一拍，实际写入间隔成了 15 秒，与 spec 的“每 10s”不符）。
fn spawn_heartbeat(app: &AppHandle) {
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut iv = tokio::time::interval(std::time::Duration::from_secs(5));
        loop {
            iv.tick().await;
            if let Some(state) = handle.try_state::<AppState>() {
                let now = now_unix_ms();
                state.tick_heartbeat(now);
                // WB-14（票 28）：连续 15 分钟没有识别结果 → 自动停记录并保留内容（含自动建的总结记录）。
                if let Some(applied) = state.tick_no_speech_stop(now) {
                    ipc::emit_applied(&handle, &applied);
                }
            }
        }
    });
}

/// 启动应用：注册 tauri-specta 命令/事件，创建窗口与托盘。
pub fn run() -> tauri::Result<()> {
    let builder = ipc::builder();
    // 是否由登录项拉起：autostart 登录项带 `--launched-at-login` 参数（见 integration::LOGIN_LAUNCH_ARG）。
    let login_launch = integration::launched_at_login(std::env::args());
    // single-instance 必须第一个注册；二次启动回调把已有实例的窗口带到前面。
    // 回调在插件的监听线程里跑，窗口操作切回主线程执行。
    platform::install_instance_and_autostart(tauri::Builder::default(), |app| {
        let handle = app.clone();
        if let Err(e) = app.run_on_main_thread(move || {
            reopen(&handle, ReopenTrigger::SecondInstance);
        }) {
            tracing::warn!(target: "ptt::app", err = %e, "second instance reopen dispatch failed");
        }
    })
    .plugin(tauri_plugin_dialog::init())
    // 票 08：快捷面板的非激活 NSPanel 宿主（macOS；其它平台为空插件，面板回落普通窗口）。
    .plugin(crate::platform::panel_plugin())
    // P1-3：会中无窗口时的一次性系统通知（只用 Rust 侧 `NotificationExt`，不向前端暴露插件命令/权限）。
    .plugin(tauri_plugin_notification::init())
    .invoke_handler(builder.invoke_handler())
    .setup(move |app| {
        // 日志必须最先初始化（之后的 warn/info 才有去处）；目录 = macOS ~/Library/Logs/<bundle id>（spec/engineering.md）。
        // 策略暂用默认值（50MB/7 天），配置读取接线后改 `LogPolicy::from_config`（T-0037 遗留）。
        // 初始化失败时日志尚不可用，这里是 lib.rs 里仅有的两处 eprintln（`logging` 测试守护）；不阻断启动。
        match app.path().app_log_dir() {
            Ok(dir) => match logging::init(&dir, ptt_core::session::logs::LogPolicy::default()) {
                Ok(guard) => {
                    app.manage(guard);
                    tracing::info!(target: "ptt::app", "app started");
                }
                Err(e) => eprintln!("log init failed: {e}"),
            },
            Err(e) => eprintln!("log dir unavailable: {e}"),
        }
        builder.mount_events(app);
        // 启动顺序（backlog C 节）：读旧记录（register_instance 返回） → 清孤儿 → startup_recovery → 才允许新会话。
        let previous_instance = register_instance(app.handle());
        let services = build_services(app);
        apply_log_policy(app.handle(), &services.config.get());
        run_startup_sequence(app.handle(), &services, previous_instance);
        let root = compose_root(app, services);
        let quick = &root.state.services().quick;
        quick.set_host(Arc::new(TauriQuickHost(app.handle().clone())));
        // 健康分类/横幅变化 → 发布 `tray_state`（T-0050A；T-0048 遗留）并刷新图标/tooltip
        // （去抖由 `quick::Coalescer` 保证 ≤10Hz，内容哈希不变不下发）。
        let h = app.handle().clone();
        quick.set_on_change(Arc::new(move || {
            refresh_tray(&h);
        }));
        // 模型备齐批计数变化（准备中 done/total，N-280）→ 发布 `tray_state`、刷新图标，
        // 并按最新核心就绪重算 onboarding（验收 25/36：下载完成自动写 done、横幅消失）。
        let h = app.handle().clone();
        root.state
            .services()
            .models
            .set_batch_hook(Arc::new(move || {
                refresh_entry(&h);
                refresh_tray(&h);
            }));
        app.manage(TrayStatePublisher::new());
        app.manage(root.state.clone());
        app.manage(root);
        spawn_heartbeat(app.handle());
        // spec §6.10：启动时序里先重算 pending/done、写 pack_notice，再决定开窗与 listen_boot。
        refresh_entry(app.handle());
        // G07/D57：应用启动即起旁听常开（内存态、不建库行）并套用 `scene_on_start`；记录由 `record_set` 另开。
        // F5：向导没走完（`onboarding.done=false`）不起旁听/直通，免得系统权限弹窗早于向导讲解；
        // 向导完成时由 `onboarding_set` 补起。
        if onboarding_done(app.handle()) {
            if let Some(state) = app.try_state::<AppState>() {
                let applied = state.listen_boot();
                ipc::emit_applied(app.handle(), &applied);
            }
        }
        let tray_ok = setup_tray(app);
        if let Err(e) =
            platform::set_activation_policy(app.handle(), tray::activation_policy(tray_ok))
        {
            tracing::warn!(target: "ptt::app", err = %e, "set activation policy failed");
        }
        let guided = onboarding_guided(app.handle());
        // N-1167：冷启动一律不弹主窗口（登录项 / Dock / 应用图标同一条路径）；只在首启创建向导。
        tracing::info!(
            target: "ptt::app",
            source = if login_launch { "login" } else { "manual" },
            state = if guided { "guided" } else { "first_run" },
            "startup windows: main window stays closed until user summons it"
        );
        for k in tray::startup_windows_for(guided) {
            // F1：字幕窗只创建对象；是否显示由下一段的 `subtitle.enabled` 决定（2026-11-25 起默认显示）。
            windows::open_at_startup(app.handle(), k)?;
        }
        // 2026-11-25「说话并入字幕」：字幕窗默认显示（`subtitle.enabled` schema 默认 true）。
        // 启动即无焦点显示（不抢会议软件焦点）；用户此前显式收起（false）则不显示。
        let show_overlay = app.try_state::<AppState>().is_some_and(|s| {
            s.services()
                .config
                .get()
                .get_bool("subtitle.enabled")
                .unwrap_or(true)
        });
        if show_overlay && overlay_auto::show_without_focus(app.handle()) {
            overlay_visibility_changed(app.handle());
        }
        // U8 15a：浮层原生样式（全屏 Space 可见/层级/共享可见性）与位置记忆轮询。
        overlay_rt::spawn(app.handle());
        // 前端整体设计批 0：窗口键盘“按需取得、用完归还”。
        // 点击穿透已移除（2026-11-25），取键不再需要通知字幕窗运行时。
        {
            app.manage(Arc::new(window_key::WindowKeyService::new(
                Arc::new(platform::TauriKeyDriver {
                    app: app.handle().clone(),
                }),
                Arc::new(|_held: bool| {}),
            )));
        }
        overlay_auto::install(app.handle());
        // e2e 钩子（缺省构建为空实现；启用需 --features e2e-hooks + PTT_E2E=1，见 e2e_hooks/mod.rs）。
        e2e_hooks::install(app.handle());
        meeting_detect::spawn(app.handle());
        // V2-8c：自测自动触发（G27）——会议软件探针（G26，受 `meeting_detect.enabled` 控制，N-302）+ 应用启动一次（上次没测过/没通过才测）。
        meeting_detect::spawn_selftest_probe(app.handle());
        if let Some(t) = app.state::<ipc::AppState>().services().auto_selftest.get() {
            t.post(selftest::trigger::Source::Startup);
        }
        Ok(())
    })
    .build(tauri::generate_context!())?
    .run(|app, event| {
        // Dock/Finder 再次点击：只剩常驻浮层时必须把主窗口找回来（has_visible_windows 会被浮层误导，故不用它）。
        if platform::reopen_event(&event).is_some() {
            reopen(app, ReopenTrigger::AppReopen);
        }
        match event {
            RunEvent::ExitRequested { api, code, .. } => {
                if !windows::should_prevent_exit(code) {
                    return;
                }
                // 关掉最后一个窗口 ≠ 退出：没有可见窗口时只拦下（软件继续在菜单栏运行）。
                let any_visible = app
                    .webview_windows()
                    .values()
                    .any(|w| w.is_visible().unwrap_or(false));
                if !any_visible {
                    api.prevent_exit();
                    return;
                }
                // ⌘Q / 应用菜单 / Dock 菜单：与托盘、面板同一个判定（P-03）。
                let Some(state) = app.try_state::<AppState>() else {
                    api.prevent_exit();
                    return;
                };
                let decision = state.quit_request();
                if decision.action == "confirm" {
                    api.prevent_exit();
                    show_quit_confirm(app, &decision);
                }
            }
            RunEvent::Exit => {
                // 退出前收尾会话（保存本场、通知链路停止）；幂等。
                if let Some(state) = app.try_state::<AppState>() {
                    let _ = state.session_end();
                }
                // 停发言运行时（注销热键）、停 TTS 引擎（终态）、停后台任务。
                if let Some(root) = app.try_state::<composition::root::Root>() {
                    root.shutdown();
                }
                if let Some(path) = pid_file(app) {
                    integration::remove_pid_record_if_mine(&path, std::process::id());
                }
            }
            _ => {}
        }
    });
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    /// 换包方向只在可写配置上产生；只读配置不写任何键，也不每次启动重复提示。
    #[test]
    fn startup_pack_change_skips_read_only_config() {
        use ptt_models::roots::{Pack, PackChange};

        let writable = crate::composition::config_svc::ConfigService::memory();
        writable
            .set_patch(&serde_json::json!({ "ui": { "pack_notice": "recommended" } }))
            .unwrap();
        assert_eq!(
            startup_pack_change(&writable, Pack::Minimal),
            Some(PackChange::Downgraded)
        );

        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("config.json"),
            br#"{"schema_version": 99, "ui": {"pack_notice": "recommended"}}"#,
        )
        .unwrap();
        let read_only = crate::composition::config_svc::ConfigService::open(d.path()).unwrap();
        assert!(
            read_only.notes().read_only.is_some(),
            "更高 schema 视为只读"
        );
        assert_eq!(startup_pack_change(&read_only, Pack::Minimal), None);
    }

    /// P2-24：一次 dispatch 的托盘刷新（`emit_applied` → `refresh_tray`）只构建一次 `TrayState`，
    /// 图标与发布器共用同一份快照。回归基线：改动前 `sync_tray` + `publish_tray_state` 各建一次（≥2 次）。
    #[test]
    fn dispatch_builds_tray_state_once_per_applied() {
        let app = tauri::test::mock_app();
        app.manage(AppState::new());
        let h = app.handle().clone();
        let before = h.state::<AppState>().tray_build_count();
        let mut published = 0u32;
        for _ in 0..5 {
            // `emit_applied` 的托盘段就是这一次装配（Wry 运行时下发布器为 `publish_tray_state_with`）。
            refresh_tray_impl(&h, |_st| published += 1);
        }
        let built = h.state::<AppState>().tray_build_count() - before;
        assert_eq!(
            built, 5,
            "5 次 dispatch 应恰好构建 5 次 TrayState（每次一份，图标与事件共用），实际 {built}"
        );
        assert_eq!(published, 5, "每次刷新都应把同一份快照交给发布器");
    }

    /// 引导期 Dock 激活 / 二次启动（真实 `reopen` 装配）：只带出并聚焦向导，不并行弹主窗口；
    /// 引导完成后恢复「打开主窗口」（`docs/design/DESIGN.md`「引导是唯一模态」）。
    #[test]
    fn dock_reopen_during_onboarding_focuses_wizard_and_never_opens_main() {
        let app = tauri::test::mock_app();
        app.manage(AppState::new());
        let h = app.handle().clone();

        reopen(&h, ReopenTrigger::AppReopen);
        assert!(
            h.get_webview_window(WindowKind::Wizard.spec().label)
                .is_some(),
            "引导期激活必须把向导带到用户眼前"
        );
        assert!(
            h.get_webview_window(WindowKind::Main.spec().label)
                .is_none(),
            "引导期激活不得并行打开主窗口（引导是唯一模态）"
        );

        // 引导完成后（独立装配，避免 mock 运行时 destroy 不摘除窗口登记）：Dock 激活恢复打开主窗口。
        let done = tauri::test::mock_app();
        done.manage(AppState::new());
        done.state::<AppState>()
            .services()
            .config
            .set_patch(&serde_json::json!({ "onboarding": { "guided": true, "done": true } }))
            .unwrap();
        reopen(done.handle(), ReopenTrigger::AppReopen);
        assert!(
            done.handle()
                .get_webview_window(WindowKind::Main.spec().label)
                .is_some(),
            "引导完成后 Dock 激活应打开主窗口"
        );
        assert!(
            done.handle()
                .get_webview_window(WindowKind::Wizard.spec().label)
                .is_none(),
            "引导完成后不应再带出向导"
        );
    }

    /// N-1167 真实装配：冷启动（登录项 / Dock / 应用图标都是同一条路径）走 `lib.rs` 同一组
    /// `startup_windows_for` + `open_at_startup`，主窗口不得被创建；首启只带向导。
    /// mock 运行时没有 `available_monitors`（创建字幕窗要算工作区），所以跳过隐藏的常驻 Overlay，
    /// 其余窗口都走真实 `open_at_startup`；“主窗口不出现 + 运行时经 Dock 召出”才是本条的断言点。
    #[test]
    fn cold_start_assembly_never_creates_main_window() {
        let app = tauri::test::mock_app();
        app.manage(AppState::new());
        app.state::<AppState>()
            .services()
            .config
            .set_patch(&serde_json::json!({ "onboarding": { "guided": true, "done": true } }))
            .unwrap();
        let startup = tray::startup_windows_for(true);
        assert!(
            !startup.contains(&WindowKind::Main),
            "启动窗口列表不得含主窗口：{startup:?}"
        );
        for k in startup.into_iter().filter(|k| *k != WindowKind::Overlay) {
            windows::open_at_startup(app.handle(), k).unwrap();
        }
        assert!(
            app.handle()
                .get_webview_window(WindowKind::Main.spec().label)
                .is_none(),
            "已完成引导的冷启动绝不能自动弹主窗口"
        );
        // 运行中 Dock 激活仍能召出主窗口（冷启动静默不等于入口坏掉）。
        reopen(app.handle(), ReopenTrigger::AppReopen);
        assert!(
            app.handle()
                .get_webview_window(WindowKind::Main.spec().label)
                .is_some(),
            "运行中 Dock 激活应召出主窗口"
        );

        let first = tauri::test::mock_app();
        first.manage(AppState::new());
        let startup = tray::startup_windows_for(false);
        assert!(
            !startup.contains(&WindowKind::Main),
            "首启启动窗口列表也不得含主窗口：{startup:?}"
        );
        for k in startup.into_iter().filter(|k| *k != WindowKind::Overlay) {
            windows::open_at_startup(first.handle(), k).unwrap();
        }
        assert!(
            first
                .handle()
                .get_webview_window(WindowKind::Wizard.spec().label)
                .is_some(),
            "首启必须让用户看见向导"
        );
        assert!(first
            .handle()
            .get_webview_window(WindowKind::Main.spec().label)
            .is_none());
    }

    /// 视觉走查回归（2026-12-06）：向导走完（`guided` false→true）后主窗口立即打开，
    /// 缺项横幅必须在开窗前按最新权限重算。修复前向导完成只开主窗口、不重算入口，
    /// 主窗口拿到的是向导期的空横幅槽，要等下一次平台事件才出现缺项卡。
    /// mock 运行时无法调用 Wry 签名的 `onboarding_set`，这里复刻它完成段的同一组调用
    /// （`set_onboarding` → `onboarding_effects` → `finish_onboarding_entry`）。
    #[test]
    fn wizard_completion_refreshes_missing_item_banner_before_opening_main() {
        use ptt_platform::{PermKind, PermState};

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
        refresh_entry_with(&h);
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
        let fx = crate::ipc_settings::onboarding_effects(
            old.get_bool("onboarding.guided").unwrap_or(false),
            new.get_bool("onboarding.guided").unwrap_or(false),
            old.get_bool("onboarding.done").unwrap_or(false),
            new.get_bool("onboarding.done").unwrap_or(false),
            persisted.flow_finished,
        );
        assert!(fx.open_main, "完成页选择出口后应补开主窗口");

        finish_onboarding_entry(&h);

        assert_eq!(
            state.services().quick.banner().map(|b| b.kind),
            Some(crate::quick::BannerKind::Perm),
            "向导完成后、主窗口打开前，缺项横幅应已按最新权限刷新"
        );
        assert!(
            h.get_webview_window(WindowKind::Main.spec().label)
                .is_some(),
            "完成页之后必须把主窗口带出来"
        );
    }
}
