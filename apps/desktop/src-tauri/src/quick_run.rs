//! 快捷操作的唯一执行器与场景命令（T-0048b）。
//!
//! 增强原生菜单（T-0049）、字幕内联工具条（T-0050B）、热键 `scene_next`/`scenes[].hotkey` 都经 [`AppState::quick_run`]
//! 或同一批场景方法执行，所以行为、撤销、`quick_mru` 一致。这里是 `AppState` 的扩展 `impl`：只用其公开方法，
//! 不碰锁与内部状态；配置写入走 `ConfigService::modify`（同一把锁里读-改-写，不丢更新），写完统一
//! `AppState::config_changed(keys)` 通知两条链路。
//!
//! 纯逻辑在 `ptt_core::scene`（本文件只做接线与白话文案）。日志不写识别/译文文本；场景名是用户设置，不进日志。

use std::collections::BTreeMap;

use ptt_core::scene::{self as sc, ApplyEnv, OpKind};
use ptt_core::{AppError, Config, ErrorCode};
use ptt_platform::hotkey_logic::parse_hotkey;
use serde_json::{json, Value};

use crate::composition::config_svc::{changed_keys, mask_secrets};
use crate::ipc::{AppState, Applied, Outbound};
use crate::ipc_events::{SceneChangedEvent, TrayStateEvent, UiOut};
use crate::quick::{
    Banner, BannerAction, BannerKind, Change, DefaultInputOriginal, DefaultInputRestore,
    DefaultInputSnap, DefaultInputState, DegradedInfo, HudPhase, LangPair, ListenState,
    OnboardingSnap, PhraseSnap, PillInputsDto, PillPerm, PresetSnap, QuickReceipt, QuickResult,
    QuickUndoResult, SceneApplied, SceneChangedData, SceneDto, SceneList, SceneRef, SceneSaveArgs,
    SceneSnap, SceneStateDto, SceneUpdateArgs, Skipped, SpeakSnap, StatusDto, Toggles, TrayState,
    UndoSnap,
};
use crate::tray::{ListenMode, Tone};

/// 托盘 onboarding 快照（纯函数）：`done` 要求持久 `done=true` 且 `pending` 为空（只读视为 true），
/// 不让持久化的 `done` 在环境退化后继续冒充完成。
/// - 已引导但环境退化：`pending` 非空 → `done=false`，`remaining` 给未满足的地基数，角标立刻出现；
/// - 向导未走完：`remaining` 仍是剩余屏数近似值；
/// - 已就绪：`remaining` 只数“稍后”项里未完成的。
fn onboarding_snapshot(
    pending: &[String],
    persisted_done: bool,
    guided: bool,
    read_only: bool,
    step: i64,
    later_left: usize,
) -> OnboardingSnap {
    let done = read_only || (persisted_done && pending.is_empty());
    let remaining = if done {
        (later_left > 0).then(|| u32::try_from(later_left).unwrap_or(u32::MAX))
    } else if guided && !pending.is_empty() {
        Some(u32::try_from(pending.len()).unwrap_or(u32::MAX))
    } else {
        let step = step.clamp(1, 6);
        Some(u32::try_from(7 - step).unwrap_or(1))
    };
    OnboardingSnap { done, remaining }
}

// ───────────── id 集合（spec/ipc.md「quick_run 的 id」） ─────────────

/// 固定 id（不含带参数的 `scene.<id>` / `phrase.<id>` / `subtitle.show.<both|orig|trans>`）。
/// 与 `spec/ipc.md` 逐项一致（测试 `quick_run_ids_match_spec` 解析 ipc.md 对照）。
pub const QUICK_IDS: &[&str] = &[
    "cmd.session.start",
    "cmd.session.end",
    "cmd.listen.pause_toggle",
    "cmd.overlay.toggle",
    "cmd.overlay.unlock",
    "cmd.overlay.show",
    "cmd.overlay.hide",
    "cmd.overlay.focus",
    "cmd.read_latest",
    "cmd.speak.mute_toggle",
    "cmd.lang.swap",
    "cmd.replay",
    "cmd.panic",
    "cmd.rehearsal.toggle",
    "cmd.undo_last",
    "cmd.window.main",
    "cmd.window.history",
    "cmd.history.last",
    "cmd.window.settings",
    "cmd.window.scenes",
    "cmd.window.data",
    "cmd.window.wizard",
    "cmd.window.permissions",
    "cmd.window.models",
    "cmd.window.vmic",
    // 票 06：降级提示的就地修复出口。
    "cmd.window.cloud",
    "cmd.link.retry",
    // 票 79：发言云腿的同一出口（降级行按方向选用）。
    "cmd.link.retry.speak",
    "cmd.output.unlock",
    "cmd.stop.resume",
    "cmd.record.toggle",
    "cmd.window.prep",
    "cmd.window.diag",
    "cmd.listen.recheck",
    // 票 133：系统默认输入还指向同传箱麦克风时的「恢复原输入」。
    "cmd.auto_default.restore",
    // 票 133：本会话收起默认输入提醒横幅（「知道了」；跨主窗重开仍有效）。
    "cmd.auto_default.dismiss",
    "cmd.overlay.reset_pos",
    "cmd.speak_mode.off",
    "cmd.speak_mode.hold",
    "cmd.speak_mode.auto",
    "cmd.undo.last",
    "cmd.scene.next",
    "cmd.window.advanced",
    "scene.save_current",
    "scene.update_current",
    "scene.restore",
    "toggle.subtitle_visible",
    "toggle.listen_voice",
    "toggle.speak_confirm",
    "font.inc",
    "font.dec",
];

/// `subtitle.show.<…>` 的三个取值。
pub const SUBTITLE_SHOW: [&str; 3] = ["both", "orig", "trans"];

/// 字号步长与范围（UI设计 §22.4：步长 2，范围 14–36；schema 本身允许 12–48）。
const FONT_STEP: i64 = 2;
const FONT_MIN: i64 = 14;
const FONT_MAX: i64 = 36;

/// 白话文案（后端产出的一行反馈）：单一来源 `apps/desktop/src/lib/i18n/zh-CN.json` 的 `quick.toast.*`
/// （与原生菜单 `tray.menu.*` 同一份 JSON，T-0049）。键缺失时回落为键名（`tray_menu_all_new_texts_exist_in_zh_cn` 守护）。
/// 票 133：只有 Stuck（默认输入还是虚拟麦、且没有采集在用）才给一次性横幅；
/// Taken over（通话中占用）只走 HUD 的一行安静提示。
fn default_input_banner(s: DefaultInputSnap) -> Option<Banner> {
    (s.state == DefaultInputState::Stuck).then(|| Banner {
        kind: BannerKind::DefaultInput,
        text: t(match s.original {
            DefaultInputOriginal::Ready => "quick.banner.default_input",
            DefaultInputOriginal::Gone => "quick.banner.default_input_gone",
            DefaultInputOriginal::Unknown => "quick.banner.default_input_unknown",
        }),
        action: BannerAction {
            label: t("quick.banner.default_input_action"),
            cmd: "cmd.auto_default.restore".into(),
        },
    })
}

fn t(key: &str) -> String {
    crate::tray::text(key)
}

/// 这些改动里是否有「重开应用才生效」的键（票 10 后只剩 `perf.*`）。
/// 清单唯一来源是 `ipc_settings::NEXT_START_KEYS`（设置页同一判据），这里不另列一份。
fn has_restart_keys<'a>(keys: impl Iterator<Item = &'a str>) -> bool {
    let keys: Vec<String> = keys.map(str::to_string).collect();
    crate::ipc_settings::needs_restart(&keys)
}

/// 这些改动里是否有运行中热切换的键（票 10：`link.*` 在下一句生效，不要求重开）。
fn has_link_keys<'a>(keys: impl Iterator<Item = &'a str>) -> bool {
    keys.into_iter().any(|k| k.starts_with("link."))
}

/// 会话进行中套用/撤销含重开键的改动时，回执补的一句（与设置页会话锁同一口径，票 06）。
fn restart_note() -> String {
    format!("；{}", t("quick.toast.restart_note"))
}

/// 会话进行中套用/撤销含 `link.*` 的改动时，回执补的一句（与设置页「切换在下一句生效」同一口径，票 17）。
fn link_hot_note() -> String {
    format!("；{}", t("quick.toast.link_hot_note"))
}

fn invalid_cfg(paths: &[String]) -> AppError {
    AppError::with_detail(
        ErrorCode::Internal,
        format!("config_invalid:{}", paths.join(",")),
    )
}

fn scene_err(e: sc::SceneError) -> AppError {
    match e {
        sc::SceneError::Invalid(p) => invalid_cfg(&p),
        other => AppError::with_detail(ErrorCode::Internal, other.detail()),
    }
}

/// （改前，改后）配置。
pub(crate) type ConfigPair = (Config, Config);

/// 一次快捷操作的结果：给调用方的 `QuickResult` + 要广播的事件/托盘状态。
#[derive(Debug, Clone)]
pub struct QuickRun {
    pub result: QuickResult,
    pub applied: Applied,
}

/// 会话开始时按 `scene_on_start` 套用的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OnStart {
    /// 没配置（`""`）或没有可套用的。
    None,
    /// 已套用场景「name」（回执 10 秒内可撤销）。
    Applied { name: String },
    /// 目标场景已不存在：忽略，不阻止会议开始。
    Missing,
    /// `scene_on_start="last"` 但当前配置相对上次场景有未保存的调整：不套用，保持当前设置。
    KeptDirty,
    /// 场景还在但套用失败（配置校验不过等）：忽略，不阻止会议开始。
    Failed,
}

/// `cmd.session.start` 的一行白话反馈（`OnStart` → 文案）。
pub fn on_start_text(note: &OnStart) -> String {
    match note {
        OnStart::Missing => t("quick.toast.on_start_missing"),
        OnStart::Applied { name } => t("quick.toast.on_start_applied").replace("{name}", name),
        OnStart::KeptDirty => t("quick.toast.on_start_kept_dirty"),
        OnStart::Failed => t("quick.toast.on_start_failed"),
        OnStart::None => t("quick.toast.on_start_none"),
    }
}

// ───────────── 白话摘要 ─────────────

fn lang_name(code: &str) -> String {
    ptt_core::LangRegistry::builtin()
        .ok()
        .and_then(|r| r.get(code).ok().map(|e| e.name_native.clone()))
        .unwrap_or_else(|| code.to_string())
}

fn on_off(v: &Value) -> &'static str {
    match v {
        Value::Bool(true) => "开",
        Value::Bool(false) => "关",
        _ => "",
    }
}

/// 一项改动的白话（只覆盖常见键；其余键归入“另有 N 项”）。
fn describe(e: &Change) -> Option<String> {
    let s = |v: &Value| v.as_str().unwrap_or("").to_string();
    Some(match e.key.as_str() {
        "lang.peer" => format!("对方语言 {}", lang_name(&s(&e.after))),
        "lang.mine" => format!("我的语言 {}", lang_name(&s(&e.after))),
        "listen.enabled" => format!("翻译字幕 {}", on_off(&e.after)),
        "listen.voice" => format!("听译文 {}", on_off(&e.after)),
        "speak.trigger" => match e.after.as_str() {
            Some("off") => "发言 关".to_string(),
            Some("hold") => "发言 按住说话".to_string(),
            Some("toggle") => "发言 点击开始/结束".to_string(),
            Some("live") => "发言 连续".to_string(),
            _ => return None,
        },
        "speak.confirm" => format!("发送前确认 {}", on_off(&e.after)),
        "subtitle.font_size" => format!("字幕大小 {}", e.after),
        "subtitle.show" => match e.after.as_str() {
            Some("both") => "字幕显示 原文+译文".to_string(),
            Some("orig") => "字幕显示 仅原文".to_string(),
            Some("trans") => "字幕显示 仅译文".to_string(),
            _ => return None,
        },
        "llm.tasks.translate.primary" => "翻译服务".to_string(),
        _ => return None,
    })
}

/// 摘要至多 3 项 + “另有 N 项”。
fn summarize(changes: &[Change]) -> String {
    let mut shown: Vec<String> = Vec::new();
    for c in changes {
        if let Some(d) = describe(c) {
            if !shown.contains(&d) && shown.len() < 3 {
                shown.push(d);
            }
        }
    }
    let rest = changes.len().saturating_sub(shown.len());
    let mut out = shown.join("；");
    if rest > 0 {
        if !out.is_empty() {
            out.push('；');
        }
        out.push_str(&format!("另有 {rest} 项"));
    }
    out
}

/// 两方向是否走云端实时（N-1298）：双方向云端时不依赖本地 LLM 的翻译后端。
fn cloud_schemes(cfg: &Config) -> (bool, bool) {
    (
        cfg.get_str("link.listen.scheme") == Some("cloud"),
        cfg.get_str("link.speak.scheme") == Some("cloud"),
    )
}

/// 一个方向的翻译方式（`link.<dir>.scheme`）；缺省按 `local`（与 schema 默认一致）。
fn method_scheme<'a>(cfg: &'a Config, dir: &str) -> &'a str {
    cfg.get_str(&format!("link.{dir}.scheme"))
        .unwrap_or("local")
}

/// `llm.backends.<name>` 是否是本地/系统翻译后端（无需 Key，离线可用）。
fn local_backend_kind(cfg: &Config, name: &str) -> bool {
    cfg.get("llm.backends")
        .and_then(|b| b.get(name))
        .and_then(|be| be.get("kind"))
        .and_then(Value::as_str)
        .is_some_and(|k| matches!(k, "ollama" | "lmstudio" | "system_mt"))
}

/// 纯本地文字路由的配置就绪（与 `composition::llm::local_translator` 同口径）：
/// 主后端 = `llm.local.primary`，且必须是本地/系统后端（纯本地分支拒绝云端后端）。
/// 空值运行时兜底系统翻译；但「AI 是否配好」按用户显式配置判定——空值仍提示去设置，
/// 与首启默认的「还没设置 AI 翻译」横幅语义一致（P2-4 验收：两处为空时 false）。
fn local_text_configured(cfg: &Config) -> bool {
    let name = cfg.get_str("llm.local.primary").unwrap_or("").trim();
    !name.is_empty() && local_backend_kind(cfg, name)
}

/// 云端文字路由（`scheme=text`）的配置就绪（与运行时 `llm.tasks.translate` 路由同口径）：
/// 主后端存在，且是本地后端（无需 Key）或已保存 Key。
fn cloud_text_configured(cfg: &Config) -> bool {
    let Some(primary) = cfg.get_str("llm.tasks.translate.primary") else {
        return false;
    };
    let Some(be) = cfg.get("llm.backends").and_then(|b| b.get(primary)) else {
        return false;
    };
    local_backend_kind(cfg, primary)
        || be
            .get("api_key")
            .and_then(Value::as_str)
            .is_some_and(|k| !k.is_empty())
}

/// 翻译是否已配置（托盘「未设置 AI 翻译」横幅）：按两方向当前 scheme 取各自的主后端，
/// 与 `SchemeTranslator` 的分派同源——`local` 看 `llm.local.primary`，`text` 看
/// `llm.tasks.translate.primary`，`cloud`（音到音）不依赖本地翻译服务。
pub(crate) fn ai_configured(cfg: &Config) -> bool {
    // 双方向都走云端实时：本地翻译服务不是必设项，不能判成「翻译未配置」。
    let (listen_cloud, speak_cloud) = cloud_schemes(cfg);
    if listen_cloud && speak_cloud {
        return true;
    }
    let mut needs_local_text = false;
    for scheme in [method_scheme(cfg, "listen"), method_scheme(cfg, "speak")] {
        match scheme {
            "cloud" => {}
            "text" => {
                if !cloud_text_configured(cfg) {
                    return false;
                }
                needs_local_text = true;
            }
            // `local` / `system_mt`（运行时都落纯本地分支）以及未知值：按纯本地方向判定。
            _ => {
                if !local_text_configured(cfg) {
                    return false;
                }
                needs_local_text = true;
            }
        }
    }
    // 走到这里说明至少一个方向不是云端音到音，且它所需的文字路由已就绪。
    needs_local_text
}

fn tone_str(t: Tone) -> &'static str {
    match t {
        Tone::Neutral => "neutral",
        Tone::Listen => "listen",
        Tone::Speak => "speak",
        Tone::Warn => "warn",
        Tone::Bad => "bad",
    }
}

/// 托盘/菜单要显示的热键名（⌃⌥ 记法；非法键位原样回退）。默认键位取 `meeting_ux::default_hotkey`（单一来源，R-C3）。
const HOTKEY_NAMES: [&str; 21] = [
    "hold",
    "toggle",
    "toggle_overlay",
    "pause_listen",
    "unlock_overlay",
    "panic",
    "replay",
    "read_latest",
    "scene_next",
    "cancel",
    "speak_mode",
    // V2-7：菜单显示的热键提示（撤回上一句=⌃⌥N / 常用语 ⌃⌥1–6）；
    // 票 01：确认期按钮要显示发送/重译的真实键位，与撤回一起进显示表。
    "confirm_send",
    "confirm_discard",
    "confirm_retranslate",
    "phrase_1",
    "phrase_2",
    "phrase_3",
    "phrase_4",
    "phrase_5",
    "phrase_6",
    // V2 G02：未设置（空串）时不进显示表，菜单该项不显示热键文字。
    "mute",
];

/// 显示串经平台热键服务的抽象入口取（macOS=⌃⌥ 记法）；服务未装配时用中性的规范写法。
fn hotkey_display(
    cfg: &Config,
    svc: Option<&dyn ptt_platform::HotkeyService>,
) -> BTreeMap<String, String> {
    HOTKEY_NAMES
        .iter()
        .filter_map(|k| {
            let spec = cfg
                .get_str(&format!("hotkeys.{k}"))
                .unwrap_or_else(|| crate::meeting_ux::default_hotkey(k));
            if crate::meeting_ux::is_unset_hotkey(k, spec) {
                return None;
            }
            let shown = parse_hotkey(spec).map_or_else(
                |_| spec.to_string(),
                |c| match svc {
                    Some(s) => s.format_hotkey_display(&c),
                    None => ptt_platform::hotkey_logic::format_hotkey(&c),
                },
            );
            // 文档与菜单习惯写 Return（平台规范键名是 Enter）。
            let shown = shown
                .strip_suffix("Enter")
                .map_or(shown.clone(), |p| format!("{p}Return"));
            Some(((*k).to_string(), shown))
        })
        .collect()
}

/// 上次自测判定“同传箱送不出去”：`verdict=problem` 且问题里有虚拟声卡缺失/需重启/回环断（N-304）。
fn selftest_blocks_sending(s: Option<&crate::quick::SelftestSnap>) -> bool {
    s.is_some_and(|s| {
        s.verdict.as_deref() == Some("problem")
            && s.issues
                .iter()
                .any(|i| matches!(i.as_str(), "bh_missing" | "bh_restart" | "loop_broken"))
    })
}

/// 状态胶囊的麦克风权限事实：只读权限本身，不从直通状态推断。
/// 直通关着（`ConfigOff`）时被拒的麦克风仍必须报 denied；设备缺失/打不开是 `mic_ready` 的独立原因，不冒充“没授权”。
fn pill_mic_perm(perms: Option<&dyn ptt_platform::PermissionManager>) -> PillPerm {
    use ptt_platform::{PermKind, PermState};
    match perms.map(|p| p.state(PermKind::Microphone)) {
        Some(PermState::Granted | PermState::NotApplicable) => PillPerm::Granted,
        Some(PermState::Denied) => PillPerm::Denied,
        _ => PillPerm::Unknown,
    }
}

impl AppState {
    /// 一键全停后的手动恢复（“恢复输出”按钮/菜单、全停热键第二次按下共用，N-140）：交给发言 actor 解除输出锁定，
    /// 它宣告 `OutputUnlocked` 后原声直通与（模式 B）连续监听随之恢复。返回 `false` = 发言运行时没起来。
    pub fn output_unlock(&self) -> bool {
        match self.services().speak.get() {
            Some(rt) => {
                rt.handle.send(crate::speak::Input::OutputUnlock);
                true
            }
            None => false,
        }
    }

    /// 读-改-写配置（同一把锁），成功后通知两条链路；返回 `f` 的结果、`Applied`（含链路事件）与（旧，新）配置。
    pub(crate) fn commit_config<R>(
        &self,
        f: impl FnOnce(&Config) -> Result<(Option<Config>, R), AppError>,
    ) -> Result<(R, Applied, Option<ConfigPair>), AppError> {
        let mut pair: Option<ConfigPair> = None;
        let r = self.services().config.modify(|cur| {
            let (next, r) = f(cur)?;
            if let Some(n) = &next {
                pair = Some((cur.clone(), n.clone()));
            }
            Ok((next, r))
        })?;
        let applied = match &pair {
            Some((o, n)) => {
                let keys = changed_keys(o.as_value(), n.as_value());
                if keys.is_empty() {
                    self.dispatch_none()
                } else {
                    self.config_changed(keys)
                }
            }
            None => self.dispatch_none(),
        };
        Ok((r, applied, pair))
    }

    // ───────────── 场景状态 ─────────────

    /// 当前场景状态（含场景名）。
    pub fn scene_snapshot(&self, cfg: &Config) -> (sc::SceneState, Option<String>) {
        let st = sc::state(cfg, &ApplyEnv::default());
        let name = st
            .current_id
            .as_deref()
            .and_then(|id| sc::find(cfg, id))
            .map(|s| s.name);
        (st, name)
    }

    /// `scene_changed` 事件：状态（当前场景/已改动）相对上次发出变了，或带回执时才返回。
    pub fn scene_changed_outbound(&self, receipt: Option<QuickReceipt>) -> Option<Outbound> {
        let cfg = self.services().config.get();
        let (st, name) = self.scene_snapshot(&cfg);
        let changed = self
            .services()
            .quick
            .scene_state_changed(st.current_id.clone(), st.dirty);
        if !changed && receipt.is_none() {
            return None;
        }
        let data = SceneChangedData {
            current_id: st.current_id,
            dirty: st.dirty,
            name,
            receipt,
        };
        Some(
            self.global_out(|env| UiOut::SceneChanged(Box::new(SceneChangedEvent::new(env, data)))),
        )
    }

    fn push_scene_changed(&self, applied: &mut Applied, receipt: Option<QuickReceipt>) {
        if let Some(o) = self.scene_changed_outbound(receipt) {
            applied.events.push(o);
        }
    }

    // ───────────── 场景命令 ─────────────

    /// `scene_list`：用户场景按 置顶→最近使用，内置固定顺序。
    pub fn scene_list(&self) -> SceneList {
        let cfg = self.services().config.get();
        let mru = self.services().quick.mru();
        let (st, _) = self.scene_snapshot(&cfg);
        SceneList {
            builtin: sc::builtin_scenes().iter().map(SceneDto::from).collect(),
            user: sc::order_user_scenes(sc::user_scenes(&cfg), &mru)
                .iter()
                .map(SceneDto::from)
                .collect(),
            state: SceneStateDto::from(st),
        }
    }

    fn save_inner(
        &self,
        args: &SceneSaveArgs,
        with_receipt: bool,
    ) -> Result<(SceneDto, Option<QuickReceipt>, Applied), AppError> {
        let req = sc::SaveReq {
            name: args.name.clone(),
            groups: args
                .groups
                .as_ref()
                .map(|g| g.iter().map(|x| (*x).into()).collect()),
            overwrite_id: args.overwrite_id.clone(),
        };
        let now_ms = i64::try_from(self.services().quick.now_ms()).unwrap_or(0);
        let ((scene, prev_last), mut applied, _) = self.commit_config(|cur| {
            let prev_last = cur.get("last_scene").cloned().unwrap_or(Value::Null);
            let (next, scene) = sc::save(cur, &req, now_ms).map_err(scene_err)?;
            Ok((Some(next), (scene, prev_last)))
        })?;
        let receipt = with_receipt.then(|| {
            let label = format!("已存为「{}」", scene.name);
            let edits = vec![sc::KeyEdit {
                key: "last_scene".into(),
                before: prev_last,
                after: json!(scene.id),
            }];
            QuickReceipt::from(
                self.services()
                    .quick
                    .with_undo(|log, now| log.record_save(label, now, edits, scene.id.clone())),
            )
        });
        self.push_scene_changed(&mut applied, receipt.clone());
        Ok((SceneDto::from(&scene), receipt, applied))
    }

    /// `scene_save`：从当前配置截取白名单子集另存。
    pub fn scene_save(&self, args: &SceneSaveArgs) -> Result<(SceneDto, Applied), AppError> {
        self.save_inner(args, false).map(|(s, _, a)| (s, a))
    }

    /// `scene_update`：重命名/置顶/绑定热键；热键先过冲突检测（失败保留旧键，`E_HOTKEY_CONFLICT`）。
    pub fn scene_update(&self, args: &SceneUpdateArgs) -> Result<(SceneDto, Applied), AppError> {
        let req = sc::UpdateReq {
            name: args.name.clone(),
            pinned: args.pinned,
            hotkey: args.hotkey.clone(),
        };
        let (scene, applied, _) = self.commit_config(|cur| {
            let (next, scene) = sc::update(cur, &args.id, &req).map_err(scene_err)?;
            // 先试注册、成功再落盘：规格/冲突检查 + 向系统试注册，失败 `E_HOTKEY_CONFLICT`
            // （`detail=hotkey:scene_<id>:<原因>`），配置不变、旧键保留（T-0051）。
            if args.hotkey.as_deref().is_some_and(|h| !h.is_empty()) {
                crate::meeting_ux::preflight_hotkeys(
                    self.services().hotkey.get().map(|s| s.as_ref()),
                    cur,
                    &next,
                )?;
            }
            Ok((Some(next), scene))
        })?;
        Ok((SceneDto::from(&scene), applied))
    }

    /// `scene_delete`：10 秒内可撤销（含位置与热键）。
    pub fn scene_delete(&self, id: &str) -> Result<(QuickReceipt, Applied), AppError> {
        let (deleted, mut applied, _) = self.commit_config(|cur| {
            let (next, d) = sc::delete(cur, id).map_err(scene_err)?;
            Ok((Some(next), d))
        })?;
        let label = format!("已删除场景「{}」", deleted.scene.name);
        let receipt = QuickReceipt::from(self.services().quick.with_undo(|log, now| {
            log.record(OpKind::SceneDelete, label, now, Vec::new(), Some(deleted))
        }));
        self.push_scene_changed(&mut applied, Some(receipt.clone()));
        Ok((receipt, applied))
    }

    /// `scene_apply`：逐键跳过后一次写入；`dry_run` 只返回 `changes/skipped`。
    pub fn scene_apply(
        &self,
        id: &str,
        dry_run: bool,
    ) -> Result<(SceneApplied, Applied), AppError> {
        let env = ApplyEnv::default();
        let cfg = self.services().config.get();
        let scene = sc::find(&cfg, id).ok_or_else(|| AppError::internal("scene_not_found"))?;
        if dry_run {
            let plan = sc::plan_apply(&cfg, &scene.values, &env);
            return Ok((
                SceneApplied {
                    config: mask_secrets(cfg.as_value()),
                    changes: plan.edits.into_iter().map(Change::from).collect(),
                    skipped: plan.skipped.into_iter().map(Skipped::from).collect(),
                    receipt: None,
                },
                self.dispatch_none(),
            ));
        }
        let (_, applied_scene, applied) = self.apply_picked(&|cur| sc::find(cur, id))?;
        Ok((applied_scene, applied))
    }

    /// 非 dry-run 的套用：场景在**配置锁内**由 `pick` 选出（`scene_next` 据此读 `last_scene` 与写回在同一临界区，
    /// 快速连按不丢步）。
    fn apply_picked(
        &self,
        pick: &dyn Fn(&Config) -> Option<sc::Scene>,
    ) -> Result<(sc::Scene, SceneApplied, Applied), AppError> {
        let env = ApplyEnv::default();
        let ((scene, done), mut applied, pair) = self.commit_config(|cur| {
            let scene = pick(cur).ok_or_else(|| AppError::internal("scene_not_found"))?;
            let a = sc::apply_scene(cur, &scene, &env).map_err(|p| invalid_cfg(&p))?;
            Ok((Some(a.config.clone()), (scene, a)))
        })?;
        self.services().quick.touch(&format!("scene.{}", scene.id));
        let new_cfg = pair.map_or_else(|| self.services().config.get(), |(_, n)| n);
        let receipt = (!done.edits.is_empty()).then(|| {
            let mut label = format!("已切到「{}」", scene.name);
            // 票 06 / 票 17：会话中套用 —— 照常写入，但如实说明生效时点：
            // `link.*` 已热切换（下一句生效），`perf.*` 才要重开应用。
            if self.meeting_active() {
                let keys = || done.changes.iter().map(|c| c.key.as_str());
                if has_link_keys(keys()) {
                    label.push_str(&link_hot_note());
                }
                if has_restart_keys(keys()) {
                    label.push_str(&restart_note());
                }
            }
            if done.lang_changed {
                label.push_str("；语言对改变，翻译上下文已清空");
            }
            if !done.skipped.is_empty() {
                label.push_str(&format!("；有 {} 项没能套用", done.skipped.len()));
            }
            QuickReceipt::from(self.services().quick.with_undo(|log, now| {
                log.record(OpKind::SceneApply, label, now, done.edits.clone(), None)
            }))
        });
        self.push_scene_changed(&mut applied, receipt.clone());
        Ok((
            scene,
            SceneApplied {
                config: mask_secrets(new_cfg.as_value()),
                changes: done.changes.into_iter().map(Change::from).collect(),
                skipped: done.skipped.into_iter().map(Skipped::from).collect(),
                receipt,
            },
            applied,
        ))
    }

    /// `lang_swap`：互换 `lang.peer`/`lang.mine`（语言对变了，旁听侧清空翻译上下文），带撤销。
    pub fn lang_swap(&self) -> Result<(QuickReceipt, Applied), AppError> {
        let (edits, mut applied, _) = self.commit_config(|cur| {
            let (next, edits) = sc::lang_swap(cur).map_err(|p| invalid_cfg(&p))?;
            if edits.is_empty() {
                return Err(AppError::internal("lang_same"));
            }
            Ok((Some(next), edits))
        })?;
        let receipt = QuickReceipt::from(self.services().quick.with_undo(|log, now| {
            log.record(
                OpKind::LangSwap,
                "语言已互换（翻译上下文已清空）".into(),
                now,
                edits,
                None,
            )
        }));
        self.push_scene_changed(&mut applied, Some(receipt.clone()));
        Ok((receipt, applied))
    }

    /// `quick_undo`：仅最近一次且未过期；被之后的改动改掉的键不覆盖（列入 `conflicts`）。
    pub fn quick_undo(&self, op_id: u64) -> Result<(QuickUndoResult, Applied), AppError> {
        let (done, mut applied, _) = self.commit_config(|cur| {
            let r = self
                .services()
                .quick
                .with_undo(|log, now| log.undo(cur, op_id, now));
            match r {
                Ok(d) => Ok((Some(d.config.clone()), d)),
                Err(sc::UndoError::Expired) => Err(AppError::internal("undo_expired")),
                Err(sc::UndoError::Invalid(p)) => Err(invalid_cfg(&p)),
            }
        })?;
        self.push_scene_changed(&mut applied, None);
        Ok((
            QuickUndoResult {
                ok: !(done.restored.is_empty() && !done.conflicts.is_empty()),
                restored: done.restored,
                conflicts: done.conflicts,
            },
            applied,
        ))
    }

    /// `speak_mute`：运行态静音（发言 actor 持有标志，镜像随 `Notice` 回来）。发言运行时没起来时返回 `unavailable:speak`（与 ipc `speak_rt` 一致）。
    pub fn speak_mute(&self, muted: bool) -> Result<(), AppError> {
        let rt = self
            .services()
            .speak
            .get()
            .ok_or_else(|| AppError::internal("unavailable:speak"))?;
        crate::speak::commands::speak_mute(rt, muted);
        Ok(())
    }

    /// 热键 `hotkeys.scene_next`：循环到下一个场景（用户场景在前，内置预设在后）。
    pub fn scene_next(&self) -> Result<QuickRun, AppError> {
        // 读 `last_scene`、选下一个、写回在同一把配置锁内：快速连按不会两次读到同一个当前场景而丢步。
        let (scene, done, applied) = self.apply_picked(&sc::next_scene)?;
        Ok(self.scene_run_result(&scene.name, done, applied, false))
    }

    fn run_scene(&self, id: &str) -> Result<QuickRun, AppError> {
        // 点的是当前已勾选且有改动的场景 = 还原（把改动丢回场景原样），要如实说“已还原”而不是“已切到”。
        let (st, _) = self.scene_snapshot(&self.services().config.get());
        let is_restore = st.dirty && st.current_id.as_deref() == Some(id);
        let (done, applied) = self.scene_apply(id, false)?;
        let name = sc::find(&self.services().config.get(), id).map_or_else(String::new, |s| s.name);
        Ok(self.scene_run_result(&name, done, applied, is_restore))
    }

    /// 场景已被删掉时给出路（场景管理），其它错误原样抛出。
    fn scene_gone_fallback(&self, e: AppError) -> Result<QuickRun, AppError> {
        if e.detail.as_deref() == Some("scene_not_found") {
            self.done(QuickResult::blocked(
                t("quick.toast.scene_gone"),
                Some("settings/scenes"),
            ))
        } else {
            Err(e)
        }
    }

    /// `scene.update_current`：把当前设置写回当前（用户）场景；10 秒内可撤销（撤销 = 还原该场景改前的内容）。
    fn scene_update_current(&self) -> Result<QuickRun, AppError> {
        let (st, _) = self.scene_snapshot(&self.services().config.get());
        let Some(id) = st
            .current_id
            .filter(|id| !id.starts_with(sc::BUILTIN_PREFIX))
        else {
            // 没有当前场景或是内置预设（只读）：不能更新，给出路去场景管理另存。
            return self.done(QuickResult::blocked(
                t("quick.toast.scene_other"),
                Some("settings/scenes"),
            ));
        };
        let req = sc::SaveReq {
            name: None,
            groups: None,
            overwrite_id: Some(id),
        };
        let now_ms = i64::try_from(self.services().quick.now_ms()).unwrap_or(0);
        let ((scene, before, after), mut applied, _) = self.commit_config(|cur| {
            let before = cur.get("scenes").cloned().unwrap_or(Value::Null);
            let (next, scene) = sc::save(cur, &req, now_ms).map_err(scene_err)?;
            let after = next.get("scenes").cloned().unwrap_or(Value::Null);
            Ok((Some(next), (scene, before, after)))
        })?;
        let label = t("quick.toast.scene_updated").replace("{name}", &scene.name);
        let edits = vec![sc::KeyEdit {
            key: "scenes".into(),
            before,
            after,
        }];
        let receipt = QuickReceipt::from(
            self.services()
                .quick
                .with_undo(|log, now| log.record(OpKind::Toggle, label.clone(), now, edits, None)),
        );
        self.push_scene_changed(&mut applied, Some(receipt.clone()));
        self.with_applied(QuickResult::ok_toast(label, Some(receipt)), applied)
    }

    /// `restored` = 点的是“当前已勾选且有改动的场景”（或菜单“还原为…”）：如实说“已还原”而不是“已切到”。
    fn scene_run_result(
        &self,
        name: &str,
        done: SceneApplied,
        applied: Applied,
        restored: bool,
    ) -> QuickRun {
        let text = if done.receipt.is_none() {
            format!("已经是「{name}」，没有需要改的")
        } else {
            let head = if restored {
                t("quick.toast.scene_restored").replace("{name}", name)
            } else {
                format!("已切到「{name}」")
            };
            let sum = summarize(&done.changes);
            if sum.is_empty() {
                head
            } else {
                format!("{head}：{sum}")
            }
        };
        let text = if done.skipped.is_empty() {
            text
        } else {
            format!("{text}（有 {} 项没能套用）", done.skipped.len())
        };
        // 票 06 / 票 17：会中套用 —— 写入照旧，但如实说明生效时点：
        // `link.*` 已热切换（下一句生效），`perf.*` 才要重开应用。
        let text = if self.meeting_active() {
            let mut text = text;
            let keys = || done.changes.iter().map(|c| c.key.as_str());
            if has_link_keys(keys()) {
                text.push_str(&link_hot_note());
            }
            if has_restart_keys(keys()) {
                text.push_str(&restart_note());
            }
            text
        } else {
            text
        };
        QuickRun {
            // B416：被跳过的键一并带回，前端据 reason 给出路按钮（[去 AI 服务] 等）。
            result: QuickResult::ok_toast(text, done.receipt).with_skipped(done.skipped),
            applied,
        }
    }

    /// 会话开始时按 `scene_on_start` 套用（`""`=不套用；`"last"`=套回上次场景；否则场景 id）。
    /// 目标不存在/套用失败则忽略（不阻止会议开始）；`"last"` 且当前配置相对上次场景“已改动”时不套用
    /// （不覆盖用户上次会后的手动调整）。回执 10 秒内可撤销。
    pub fn apply_scene_on_start(&self) -> (OnStart, Applied) {
        let cfg = self.services().config.get();
        let is_last = cfg.get_str("scene_on_start") == Some("last");
        let target = match cfg.get_str("scene_on_start").unwrap_or("") {
            "" => return (OnStart::None, self.dispatch_none()),
            "last" => match cfg.get_str("last_scene").filter(|s| !s.is_empty()) {
                Some(id) => id.to_string(),
                None => return (OnStart::Missing, self.dispatch_none()),
            },
            id => id.to_string(),
        };
        let Some(scene) = sc::find(&cfg, &target) else {
            return (OnStart::Missing, self.dispatch_none());
        };
        if is_last {
            let (st, _) = self.scene_snapshot(&cfg);
            if st.dirty && st.current_id.as_deref() == Some(target.as_str()) {
                return (OnStart::KeptDirty, self.dispatch_none());
            }
        }
        match self.scene_apply(&target, false) {
            Ok((_, applied)) => (OnStart::Applied { name: scene.name }, applied),
            Err(_) => {
                tracing::warn!(target: "ptt::app", "scene on start failed");
                (OnStart::Failed, self.dispatch_none())
            }
        }
    }

    // ───────────── tray_state ─────────────

    /// 聚合状态（原生菜单、字幕工具条/角标、托盘图标共用）。不含任何识别/译文文本与密钥。
    pub fn tray_state(&self) -> TrayState {
        self.count_tray_build();
        let svc = self.services();
        let cfg = svc.config.get();
        let inputs = self.tray_inputs();
        let snap = self.snapshot();
        let status = inputs.resolve();
        let now = svc.quick.now_ms();
        let mru = svc.quick.mru();
        let (scene_state, scene_name) = self.scene_snapshot(&cfg);
        let scene_state_current = scene_state.current_id.clone().zip(scene_name.clone());

        let elapsed_s = snap.session_id.and_then(|id| {
            let store = svc.store.lock().unwrap_or_else(|e| e.into_inner());
            let row = store.get_session(i64::try_from(id).ok()?).ok()?;
            let ms = u64::try_from(row.started_at).ok()?;
            u32::try_from(now.saturating_sub(ms) / 1000).ok()
        });

        let (listen_cloud, speak_cloud) = cloud_schemes(&cfg);
        // 双方向云端实时时本地 LLM 的配置问题不影响翻译，不再借此报「翻译未配置」。
        let ai_problem = if listen_cloud && speak_cloud {
            None
        } else {
            svc.llm.get().and_then(|h| h.config_problem())
        };
        let ai_unconfigured = !ai_configured(&cfg) || ai_problem.is_some();
        // 票 133：系统默认输入占用提醒由平台泵轮询（仅 `devices.auto_default_input` 开时读数）。
        let default_input = svc
            .pump
            .get()
            .map(|p| p.default_input_snap())
            .unwrap_or_default();
        let banner = svc
            .quick
            .banner()
            // 票 133 MIC-5：用户点过「知道了」后，本会话不再出默认输入横幅（HUD 行不受影响）。
            .or_else(|| {
                default_input_banner(default_input)
                    .filter(|b| !self.banner_dismissed(b.kind.as_str()))
            })
            .or_else(|| {
                ai_unconfigured.then(|| Banner {
                    kind: BannerKind::Ai,
                    text: t(match ai_problem {
                        Some("insecure_cloud") => "quick.toast.ai_insecure",
                        Some("non_loopback_local") => "quick.toast.ai_local_not_loopback",
                        // 单方向云端：本地腿（另一方向）仍需本地翻译服务，提示带方向（N-1298）。
                        _ if listen_cloud => "translate.inline.cloud_listen",
                        _ if speak_cloud => "translate.inline.cloud_speak",
                        _ => "quick.toast.ai_banner",
                    }),
                    action: BannerAction {
                        label: t("quick.toast.go_settings"),
                        cmd: "cmd.window.settings".into(),
                    },
                })
            });

        let statuses: BTreeMap<String, &'static str> = svc
            .speak
            .get()
            .map(|rt| {
                rt.quick
                    .statuses()
                    .into_iter()
                    .map(|(id, s)| (id, crate::speak::events::phrase_state_str(s)))
                    .collect()
            })
            .unwrap_or_default();
        let mut phrases: Vec<(usize, PhraseSnap)> = cfg
            .get("speak.phrases")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .enumerate()
                    .filter_map(|(i, p)| {
                        let id = p.get("id")?.as_str()?.to_string();
                        let label = p.get("label")?.as_str()?.to_string();
                        let state = statuses.get(&id).copied().unwrap_or("missing").to_string();
                        Some((i, PhraseSnap { id, label, state }))
                    })
                    .collect()
            })
            .unwrap_or_default();
        // 最近用过的在前，其余按配置顺序。
        phrases.sort_by(|(ia, a), (ib, b)| {
            let la = mru.last_used(&format!("phrase.{}", a.id)).unwrap_or(0);
            let lb = mru.last_used(&format!("phrase.{}", b.id)).unwrap_or(0);
            lb.cmp(&la).then(ia.cmp(ib))
        });

        let pending = svc.config.onboarding_pending();
        let later_left = cfg
            .get("onboarding.later_steps")
            .and_then(Value::as_array)
            .map_or(0, |l| {
                let done = cfg
                    .get("onboarding.done_steps")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                l.iter().filter(|s| !done.contains(s)).count()
            });
        let onboarding = onboarding_snapshot(
            &pending,
            cfg.get_bool("onboarding.done").unwrap_or(false),
            svc.config.onboarding_guided(),
            svc.config.notes().read_only.is_some(),
            cfg.get_i64("onboarding.step").unwrap_or(1),
            later_left,
        );

        let selftest_snap = svc
            .selftest
            .get()
            .and_then(|s| s.last())
            .map(|r| crate::selftest::tray_snap(&r));
        // 上一场已保存会话（FT-106）：最近结束、且不是“本次不保存”的一场；重启后仍能回到它。
        // P2-24：结果短时缓存（会话起止显式失效），避免每次 dispatch 全表扫描。
        let last_session = self.cached_last_session();
        let listen_state = match inputs.listen {
            ListenMode::Off => ListenState::Off,
            ListenMode::On => ListenState::On,
            ListenMode::Paused => ListenState::Paused,
        };
        // 票 #134 6.1：四态管线阶段只在这里派生一次（HUD 与托盘 tooltip 都读 `TrayState.phase`）。
        // 旁听状态机整场停在 Capturing；在途句（识别/翻译未出字幕）必须显示成「翻译中」。
        let phase = HudPhase::of_with_pending(
            listen_state,
            snap.state.listen,
            snap.state.speak,
            self.listen_inflight() > 0,
        );
        let listen_status = svc.quick.listen_status();
        TrayState {
            status: StatusDto {
                id: status.id().into(),
                glyph: status.glyph().into(),
                label: status.label(),
                tone: tone_str(status.tone()).into(),
            },
            meeting_active: inputs.meeting_active(),
            elapsed_s,
            listen: listen_state,
            phase,
            default_input,
            speak: {
                let (confirm_utt, confirm_depth) = self.speak_confirm();
                SpeakSnap {
                    phase: snap.state.speak,
                    muted: inputs.speak_muted,
                    confirm_utt,
                    confirm_depth,
                    mic_failed: self.speak_mic_failed(),
                }
            },
            output_locked: inputs.emergency_stop,
            on_air: inputs.on_air,
            offline: inputs.offline,
            degraded: inputs
                .degraded_reason
                .map(|r| DegradedInfo { reason: r.into() }),
            ai_unconfigured,
            banner,
            read_only: crate::quick::read_only_snapshot(
                svc.config.notes().read_only,
                svc.db_read_only,
            ),
            toggles: Toggles {
                overlay_visible: svc.quick.host().is_some_and(|h| h.overlay_visible()),
                listen_voice: cfg.get_bool("listen.voice").unwrap_or(false),
                speak_confirm: cfg.get_bool("speak.confirm").unwrap_or(true),
                rehearsal: svc.rehearsal.load(std::sync::atomic::Ordering::SeqCst),
            },
            lang: LangPair {
                peer: cfg.get_str("lang.peer").unwrap_or("en").into(),
                mine: cfg.get_str("lang.mine").unwrap_or("zh").into(),
            },
            preset: PresetSnap {
                id: cfg.get_str("preset").unwrap_or("custom").into(),
                degraded: inputs.degraded,
            },
            scene: SceneSnap {
                current_id: scene_state.current_id,
                dirty: scene_state.dirty,
                name: scene_name,
            },
            scenes: sc::cycle_order(&cfg)
                .into_iter()
                .map(|s| SceneRef {
                    id: s.id,
                    name: s.name,
                    builtin: s.builtin,
                })
                .collect(),
            phrases: phrases.into_iter().map(|(_, p)| p).collect(),
            can_replay: svc.speak.get().is_some_and(|rt| rt.handle.has_replay()),
            onboarding,
            health: svc.quick.health(),
            permission: listen_status.as_ref().map(|s| s.permission.clone()),
            source: listen_status.as_ref().map(|s| s.source),
            stream: listen_status.as_ref().map(|s| s.stream.clone()),
            room_leg: svc.quick.room_leg(),
            tr_fail_streak: svc.quick.translate_health().0,
            translate_broken: svc.quick.translate_health().1,
            run_enabled: !inputs.run_off,
            undo: svc
                .quick
                .with_undo(|log, now| log.live(now))
                .map(|(r, left)| UndoSnap {
                    op_id: r.op_id,
                    label: r.label,
                    expires_ms: left,
                }),
            hotkeys: hotkey_display(&cfg, svc.hotkey.get().map(|s| s.as_ref())),
            speak_mode: cfg.speak_mode().as_str().into(),
            // V2-1A（G10）声明、V2-7 汇总填值：record_on←1C-a、stopped←1C-b、muted/pill/undo_open/scene_active←本批。
            record_on: inputs.session_active,
            record_stopped: self.record_stopped(),
            stopped: inputs.emergency_stop,
            muted: inputs.speak_muted,
            prepare_progress: svc.models.prepare_progress(),
            just_sent: svc.quick.just_sent(),
            quit_ask: false,
            // 上次自测摘要（V2-8c 接线）：读 `selftest.last`；菜单角标（三角）与首页问题卡的来源，不含任何文本。
            selftest: selftest_snap.clone(),
            pill: self.pill_inputs_snapshot(
                &cfg,
                &inputs,
                snap.state.speak,
                ai_unconfigured,
                selftest_snap.as_ref(),
            ),
            undo_open: snap.state.speak == crate::ipc::PhaseDto::Holding,
            scene_active: scene_state_current.as_ref().map(|(id, name)| {
                crate::quick::SceneActive {
                    id: id.clone(),
                    name: name.clone(),
                }
            }),
            last_session,
        }
    }

    /// 状态胶囊 12 行判定的全部输入（07 §A0 `PillInputsDto`）在后端能汇总到的部分。
    /// 取不到的（`lang_pending/waking/preparing{done,total}`）保持保守默认，由前端 store 持有（待后续评估）。
    fn pill_inputs_snapshot(
        &self,
        cfg: &Config,
        inputs: &crate::tray::TrayInputs,
        speak: crate::ipc::PhaseDto,
        ai_unconfigured: bool,
        selftest: Option<&crate::quick::SelftestSnap>,
    ) -> crate::quick::PillInputsDto {
        use crate::ipc::PhaseDto as P;
        use crate::quick::{PillDriver, PillLlm, PillPassthrough, PillPhase, PillSpeakMode};
        use crate::speak::passthrough::{PassReason, PassState};
        let svc = self.services();
        let pass = self.passthrough_state();
        let reason = pass.reason();
        PillInputsDto {
            stopped: inputs.emergency_stop,
            muted: inputs.speak_muted,
            // 麦克风就绪：直通在跑 = 已有采样；没有麦克风权限 = 未就绪；其余（配置关闭/静音/全停）不算“没收到声音”。
            mic_ready: !matches!(reason, Some(PassReason::NoMic)),
            // 权限只取权限事实：直通关着不掩盖“被拒”，设备缺失也不冒充“没授权”。
            mic_perm: pill_mic_perm(svc.perms.get().map(|p| p.as_ref())),
            driver: match (pass, reason) {
                (_, Some(PassReason::NoVmic)) => PillDriver::Missing,
                // 上次自测②不通过（虚拟声卡没装/需重启/回环断）同步把胶囊置「无法送出」（02 §4.3b，N-304）。
                _ if selftest_blocks_sending(selftest) => PillDriver::Missing,
                (PassState::Passing | PassState::Translating, _) => PillDriver::Ok,
                _ => PillDriver::Unknown,
            },
            llm: if ai_unconfigured || inputs.offline {
                PillLlm::Down
            } else {
                PillLlm::Ok
            },
            speak_mode: match cfg.speak_mode().as_str() {
                "hold" => PillSpeakMode::Hold,
                "auto" => PillSpeakMode::Auto,
                _ => PillSpeakMode::Off,
            },
            phase: match speak {
                P::Idle => PillPhase::Idle,
                P::Capturing => PillPhase::Capturing,
                P::Locked => PillPhase::Locked,
                P::Recognizing => PillPhase::Recognizing,
                P::Translating => PillPhase::Translating,
                P::AwaitConfirm => PillPhase::AwaitConfirm,
                P::Synthesizing => PillPhase::Synthesizing,
                P::Holding => PillPhase::Holding,
                P::Outputting => PillPhase::Outputting,
            },
            passthrough: match pass {
                PassState::Passing | PassState::Translating => PillPassthrough::On,
                PassState::Off(_) | PassState::Paused(_) => PillPassthrough::Off,
            },
            voiced_recent: svc.levels.get().is_some_and(|l| l.voiced_recent()),
            // 待选语言 5 秒窗（D58③）：发言侧没有“暂扣等选择”的行为（G38 未落地），不能假报 → 恒 false（登记 N-756）。
            lang_pending: false,
            confirm_pending: speak == P::AwaitConfirm,
            undo_open: speak == P::Holding,
            preparing: svc.models.prepare_progress(),
            waking: svc.quick.waking(),
        }
    }

    /// `overlay_mode_changed` 事件（V2 G14，chain=global，gen=0）：字幕窗运行期降级/恢复，不写配置。
    pub fn overlay_mode_changed_out(
        &self,
        mode: crate::ipc_events::OverlayModeKind,
        reason: crate::ipc_events::OverlayModeReason,
    ) -> Outbound {
        self.global_out(|env| {
            UiOut::OverlayModeChanged(crate::ipc_events::OverlayModeChangedEvent::new(
                env,
                crate::ipc_events::OverlayModeChangedData { mode, reason },
            ))
        })
    }

    /// `overlay_minutes_mode` 事件（08 册唯一出处，chain=global，gen=0）：字幕窗整窗切到及时总结 / 回字幕。
    pub fn overlay_minutes_mode_out(&self, on: bool) -> Outbound {
        self.global_out(|env| {
            UiOut::OverlayMinutesMode(crate::ipc_events::OverlayMinutesModeEvent::new(
                env,
                crate::ipc_events::OverlayMinutesModeData { on },
            ))
        })
    }

    /// `tray_state` 事件（chain=global，gen=0）。
    pub fn tray_state_outbound(&self, st: TrayState) -> Outbound {
        self.global_out(|env| UiOut::TrayState(Box::new(TrayStateEvent::new(env, st))))
    }

    // ───────────── quick_run ─────────────

    /// 唯一动作执行器。成功后把 `scene.*`/`phrase.*` 记入 `quick_mru`；不可用项返回 `ok=false` + 白话 + 出路。
    /// `arg` 目前只有 `{confirmed:true}`（`cmd.session.end` 的二次确认）。
    pub fn quick_run(&self, id: &str, arg: Option<&Value>) -> QuickRun {
        let run = self.quick_run_inner(id, arg).unwrap_or_else(|e| QuickRun {
            result: failure_result(&e),
            applied: self.dispatch_none(),
        });
        // 场景的“最近使用”在 `scene_apply` 里记（热键/菜单/命令都走它）；这里只补常用语。
        if run.result.ok && id.starts_with("phrase.") {
            self.services().quick.touch(id);
        }
        run
    }

    fn done(&self, result: QuickResult) -> Result<QuickRun, AppError> {
        Ok(QuickRun {
            result,
            applied: self.dispatch_none(),
        })
    }

    fn with_applied(&self, result: QuickResult, applied: Applied) -> Result<QuickRun, AppError> {
        Ok(QuickRun { result, applied })
    }

    fn quick_run_inner(&self, id: &str, arg: Option<&Value>) -> Result<QuickRun, AppError> {
        let svc = self.services();
        let cfg = svc.config.get();
        let open = |route: &str| QuickResult {
            open: Some(crate::quick::QuickOpen {
                window: "main".into(),
                route: route.into(),
            }),
            ..QuickResult::ok()
        };
        match id {
            "cmd.session.start" => {
                if self.meeting_active() {
                    return self.done(QuickResult::ok_toast(
                        t("quick.toast.session_running"),
                        None,
                    ));
                }
                let (_, applied, note) = self.session_start_noted()?;
                let text = on_start_text(&note);
                let undo = svc
                    .quick
                    .with_undo(|log, now| log.live(now))
                    .map(|(r, _)| QuickReceipt::from(r))
                    .filter(|r| r.kind == crate::quick::ReceiptKind::SceneApply);
                self.with_applied(QuickResult::ok_toast(text, undo), applied)
            }
            "cmd.session.end" => {
                if !self.meeting_active() {
                    return self.done(QuickResult::ok_toast(t("quick.toast.no_session"), None));
                }
                // 一次点击即结束：会议会保存、不丢数据；菜单随后给 10 秒“再开一场”。
                // （旧版的 `arg:{confirmed:true}` 仍可传，被忽略；不再产生 `needs_confirm`。）
                let _ = arg;
                let summary = self.end_summary();
                let applied = self.session_end();
                self.with_applied(QuickResult::ok_toast(summary, None), applied)
            }
            "cmd.listen.pause_toggle" => {
                let (r, text) = match self.tray_inputs().listen {
                    ListenMode::On => (self.listen_pause()?, t("quick.toast.listen_paused")),
                    ListenMode::Paused => (self.listen_resume()?, t("quick.toast.listen_resumed")),
                    ListenMode::Off => (self.listen_start()?, t("quick.toast.listen_started")),
                };
                self.with_applied(QuickResult::ok_toast(text, None), r)
            }
            // 票 133：默认输入占用提醒的「恢复原输入」——与启动恢复同一条路；原麦不在了就打开系统声音设置。
            "cmd.auto_default.restore" => {
                let Some(pump) = svc.pump.get() else {
                    return self.done(QuickResult::blocked(
                        t("quick.toast.generic_fail"),
                        Some("settings"),
                    ));
                };
                match pump.restore_default_input() {
                    DefaultInputRestore::Restored => self.done(QuickResult::ok_toast(
                        t("quick.toast.default_input_restored"),
                        None,
                    )),
                    DefaultInputRestore::OriginalGone => {
                        if let Some(perms) = svc.perms.get() {
                            if let Err(e) = perms.open_sound_input_settings() {
                                tracing::warn!(target: "ptt::app", err = %e, "open sound input settings failed");
                            }
                        }
                        self.done(QuickResult::ok_toast(
                            t("quick.toast.default_input_gone"),
                            None,
                        ))
                    }
                    DefaultInputRestore::Failed | DefaultInputRestore::Unavailable => {
                        self.done(QuickResult::blocked(
                            t("quick.toast.default_input_failed"),
                            Some("settings/sub/mic-guide?focus=vmic"),
                        ))
                    }
                }
            }
            // 票 133 MIC-5：「知道了」记在后端会话里，关主窗再开（新控制器）也不会把同一类横幅重新弹出来。
            "cmd.auto_default.dismiss" => {
                self.dismiss_banner(crate::quick::BannerKind::DefaultInput.as_str());
                self.done(QuickResult::ok())
            }
            "cmd.listen.recheck" => {
                // “重新检测”：暂停再继续旁听 = 重启采集并重新给“没声音”判断一个新的宽限期。
                if self.tray_inputs().listen != ListenMode::On {
                    return self.done(QuickResult::ok_toast(
                        t("quick.toast.recheck_not_running"),
                        None,
                    ));
                }
                let mut applied = self.listen_pause()?;
                let resumed = self.listen_resume()?;
                applied.events.extend(resumed.events);
                applied.tray = resumed.tray;
                applied.handled |= resumed.handled;
                self.with_applied(
                    QuickResult::ok_toast(t("quick.toast.recheck"), None),
                    applied,
                )
            }
            "cmd.output.unlock" => {
                let Some(rt) = svc.speak.get() else {
                    return self.done(QuickResult::blocked(
                        t("quick.toast.speak_not_ready"),
                        Some("settings"),
                    ));
                };
                if !self.tray_inputs().emergency_stop {
                    return self.done(QuickResult::ok_toast(
                        t("quick.toast.output_not_locked"),
                        None,
                    ));
                }
                // 解锁由发言 actor 做（它宣告 `output_lock{locked:false}`，旁听侧随后补 `OutputUnlock`）；
                // G08：同时一次还原全停前的发言方式/记录/字幕（`cmd.stop.resume` 同义）。
                let _ = rt;
                let (_, applied) = self.panic_resume();
                self.with_applied(
                    QuickResult::ok_toast(t("quick.toast.output_resumed"), None),
                    applied,
                )
            }
            "cmd.stop.resume" => {
                if !self.tray_inputs().emergency_stop {
                    return self.done(QuickResult::ok_toast(
                        t("quick.toast.output_not_locked"),
                        None,
                    ));
                }
                let (_, applied) = self.panic_resume();
                self.with_applied(
                    QuickResult::ok_toast(t("quick.toast.stop_resumed"), None),
                    applied,
                )
            }
            // 记录开关（G07/G12）：菜单入口取代 `cmd.session.start/end`（旧 id 保留）；停止时回执「已保存 N 句 · M 分钟」。
            "cmd.record.toggle" => {
                if self.record_state().on {
                    let (applied, receipt) = self.session_end_receipt();
                    let text = match receipt {
                        Some((n, s)) if n > 0 => {
                            format!(
                                "{}：{n} 句 · {} 分钟",
                                t("quick.toast.saved_prefix"),
                                s / 60
                            )
                        }
                        _ => t("quick.toast.record_empty"),
                    };
                    self.with_applied(QuickResult::ok_toast(text, None), applied)
                } else {
                    let (_, applied) = self.record_set(true)?;
                    self.with_applied(
                        QuickResult::ok_toast(t("quick.toast.record_started"), None),
                        applied,
                    )
                }
            }
            // 自测入口（G12）：`prep` 页 / 带 `selftest=run` 立即开始（D24）。
            "cmd.window.prep" => self.done(open("prep")),
            // 帮助 ▸「试讲…」：打开 设置→高级（试讲面板由前端展开，不直接开始，02 §8.3）。
            "cmd.window.advanced" => self.done(open("settings/advanced")),
            // 撤回窗口期间的菜单首项「撤回上一句」（D60）：与 Esc / `speak_undo` 同一路径。
            "cmd.undo.last" => {
                let Some(rt) = svc.speak.get() else {
                    return self.done(QuickResult::blocked(
                        t("quick.toast.speak_not_ready"),
                        Some("settings"),
                    ));
                };
                crate::speak::commands::speak_undo(rt);
                self.done(QuickResult::ok())
            }
            // 常用方案 ▸「切到下一个」（⌃⌥G 同一路径）。
            "cmd.scene.next" => self.scene_next(),
            "cmd.window.diag" => self.done(open("prep?selftest=run")),
            "cmd.overlay.toggle" | "toggle.subtitle_visible" => {
                let Some(host) = svc.quick.host() else {
                    return self.done(QuickResult::blocked(
                        t("quick.toast.generic_fail"),
                        Some("home"),
                    ));
                };
                host.toggle_overlay()
                    .map_err(|_| AppError::internal("overlay_toggle"))?;
                let text = if host.overlay_visible() {
                    t("quick.toast.subtitle_shown")
                } else {
                    t("quick.toast.subtitle_hidden")
                };
                self.done(QuickResult::ok_toast(text, None))
            }
            // 幂等的显示/隐藏（字幕窗手柄条 ✕、悬浮球、托盘共用；`cmd.overlay.toggle` 保留给热键）。
            "cmd.overlay.show" | "cmd.overlay.hide" => {
                let Some(host) = svc.quick.host() else {
                    return self.done(QuickResult::blocked(
                        t("quick.toast.generic_fail"),
                        Some("home"),
                    ));
                };
                let show = id.ends_with(".show");
                if show {
                    host.show_overlay()
                } else {
                    host.hide_overlay()
                }
                .map_err(|_| AppError::internal("overlay_show_hide"))?;
                let text = if show {
                    t("quick.toast.subtitle_shown")
                } else {
                    t("quick.toast.subtitle_hidden")
                };
                self.done(QuickResult::ok_toast(text, None))
            }
            // `cmd.overlay.focus`：把键盘给字幕窗手柄条（F6，热键 ⌃⌥F；Esc 归还）。
            "cmd.overlay.focus" => {
                let Some(host) = svc.quick.host() else {
                    return self.done(QuickResult::blocked(
                        t("quick.toast.generic_fail"),
                        Some("home"),
                    ));
                };
                if host.focus_overlay().is_err() {
                    return self.done(QuickResult::blocked(
                        t("quick.toast.generic_fail"),
                        Some("home"),
                    ));
                }
                self.done(QuickResult::ok())
            }
            "cmd.overlay.unlock" => {
                let Some(host) = svc.quick.host() else {
                    return self.done(QuickResult::blocked(
                        t("quick.toast.generic_fail"),
                        Some("home"),
                    ));
                };
                host.unlock_overlay()
                    .map_err(|_| AppError::internal("overlay_unlock"))?;
                self.done(QuickResult::ok_toast(
                    t("quick.toast.overlay_unlocked"),
                    None,
                ))
            }
            // 字幕窗回默认位置（N-282：托盘「重置字幕窗位置」；字幕窗自己复位并清掉记忆的位置，与首页按钮同一事件）。
            "cmd.overlay.reset_pos" => {
                let Some(host) = svc.quick.host() else {
                    return self.done(QuickResult::blocked(
                        t("quick.toast.generic_fail"),
                        Some("home"),
                    ));
                };
                if host.reset_overlay_pos().is_err() {
                    return self.done(QuickResult::blocked(
                        t("quick.toast.generic_fail"),
                        Some("home"),
                    ));
                }
                self.done(QuickResult::ok())
            }
            // 发言模式 A/B（N-070：托盘菜单“发言模式”二选一，与热键 ⌃⌥M、设置页同走 `speak_mode_set`）。
            "cmd.speak_mode.off" | "cmd.speak_mode.hold" | "cmd.speak_mode.auto" => {
                let want = if id.ends_with(".auto") {
                    ptt_core::SpeakMode::Auto
                } else if id.ends_with(".off") {
                    ptt_core::SpeakMode::Off
                } else {
                    ptt_core::SpeakMode::Hold
                };
                let (d, applied) = self.speak_mode_set(want)?;
                let key = match d.mode.as_str() {
                    "auto" => "quick.toast.speak_mode_auto",
                    "off" => "quick.toast.speak_mode_off",
                    _ => "quick.toast.speak_mode_hold",
                };
                self.with_applied(QuickResult::ok_toast(t(key), None), applied)
            }
            "cmd.read_latest" => {
                let spoke = svc.listen_replay.get().is_some_and(|l| l.replay_latest());
                let text = if spoke {
                    t("quick.toast.read_latest")
                } else {
                    t("quick.toast.read_latest_none")
                };
                self.done(QuickResult::ok_toast(text, None))
            }
            "cmd.speak.mute_toggle" => {
                if svc.speak.get().is_none() {
                    return self.done(QuickResult::blocked(
                        t("quick.toast.speak_not_ready"),
                        Some("settings"),
                    ));
                }
                // 取反由发言 actor 按权威值做（镜像有滞后，连点会失效）；提示文案按当前镜像预期给出。
                let will_mute = !self.tray_inputs().speak_muted;
                if let Some(rt) = svc.speak.get() {
                    crate::speak::commands::speak_mute_toggle(rt);
                }
                let text = if will_mute {
                    t("quick.toast.speak_muted")
                } else {
                    t("quick.toast.speak_unmuted")
                };
                self.done(QuickResult::ok_toast(text, None))
            }
            "cmd.lang.swap" => {
                let (receipt, applied) = self.lang_swap()?;
                self.with_applied(
                    QuickResult::ok_toast(receipt.label.clone(), Some(receipt)),
                    applied,
                )
            }
            "cmd.replay" => {
                let Some(rt) = svc.speak.get() else {
                    return self.done(QuickResult::blocked(
                        t("quick.toast.speak_not_ready"),
                        Some("settings"),
                    ));
                };
                crate::speak::commands::replay_last(rt);
                self.done(QuickResult::ok())
            }
            "cmd.panic" => {
                let applied = self.panic_stop();
                self.with_applied(
                    QuickResult::ok_toast(t("quick.toast.panic_done"), None),
                    applied,
                )
            }
            "cmd.rehearsal.toggle" => {
                let active = !svc.rehearsal.load(std::sync::atomic::Ordering::SeqCst);
                let was = crate::ipc_settings::apply_rehearsal_flag(svc, active);
                let mut applied = self.dispatch_none();
                if was && !active {
                    // 结束演练记 `ui.rehearsal_done=true`（同 `rehearsal_set` 命令）。
                    let old = svc.config.get();
                    let new = svc
                        .config
                        .set_patch(&json!({"ui": {"rehearsal_done": true}}))?;
                    let keys = changed_keys(old.as_value(), new.as_value());
                    if !keys.is_empty() {
                        applied = self.config_changed(keys);
                    }
                }
                let text = if active {
                    t("quick.toast.rehearsal_on")
                } else {
                    t("quick.toast.rehearsal_off")
                };
                self.with_applied(QuickResult::ok_toast(text, None), applied)
            }
            "cmd.undo_last" => {
                let live = svc.quick.with_undo(|log, now| log.live(now));
                let Some((r, _)) = live else {
                    return self.done(QuickResult::ok_toast(
                        t("quick.toast.nothing_to_undo"),
                        None,
                    ));
                };
                let (res, applied) = self.quick_undo(r.op_id)?;
                let mut text = if res.conflicts.is_empty() {
                    t("quick.toast.undone")
                } else {
                    t("quick.toast.undone_conflicts")
                };
                // 票 06 / 票 17：撤销恢复的键与套用同一口径——`link.*` 下一句生效，`perf.*` 要重开应用。
                if self.meeting_active() {
                    if has_link_keys(res.restored.iter().map(String::as_str)) {
                        text.push_str(&link_hot_note());
                    }
                    if crate::ipc_settings::needs_restart(&res.restored) {
                        text.push_str(&restart_note());
                    }
                }
                self.with_applied(QuickResult::ok_toast(text, None), applied)
            }
            "cmd.window.main" => self.done(open("home")),
            "cmd.window.history" => self.done(open("history")),
            // 上一场（FT-106）：菜单「本场已保存 · 查看」→ 历史页并选中那一场（重启后仍可用）。
            "cmd.history.last" => {
                let id = {
                    let svc = self.services();
                    let store = svc.store.lock().unwrap_or_else(|e| e.into_inner());
                    store
                        .list_sessions()
                        .into_iter()
                        .filter(|s| !s.no_save)
                        .filter_map(|s| s.ended_at.map(|at| (at, s.id)))
                        .max()
                        .map(|(_, id)| id)
                };
                match id {
                    Some(id) => self.done(open(&format!("hist?session={id}"))),
                    None => self.done(open("history")),
                }
            }
            "cmd.window.settings" => self.done(open("settings")),
            "cmd.window.scenes" => self.done(open("settings/scenes")),
            // “本次不保存历史”横幅的出路：设置 → 历史（保留期、一键清除、磁盘占用都在那一页）。
            "cmd.window.data" => self.done(open("settings/history")),
            // 虚拟麦横幅的出路：向导窗口（落点 `wizard/vmic`；窗口由后端直接打开，步骤落点由向导自己按未完成项给）。
            // 重看引导：从欢迎页开始，关窗不把已完成的 onboarding.done 降级（P2-7；票 07）。
            "cmd.window.wizard" => self.done(wizard_open("wizard/replay")),
            // 虚拟麦横幅/状态行的出路：主窗口设置 › 同传箱麦克风，并高亮设备行（票 21）。
            "cmd.window.vmic" => self.done(open("settings/sub/mic-guide?focus=vmic")),
            // 缺权限横幅的出路：向导窗口（落点 `wizard/permissions`，一次一项的授权步骤，S4/B364②）。
            "cmd.window.permissions" => self.done(wizard_open("wizard/permissions")),
            // 缺模型横幅的出路：设置 → 模型页（B364②）。
            "cmd.window.models" => self.done(open("settings/models")),
            // 票 06 / 票 22：E_LINK_AUTH 的「去填写 Key」——设置单页的「云端实时」组。
            // 云端组只在 `#/settings`（不是 `settings/translate`）；`section=link-cloud` 让落地页滚到该组并高亮。
            "cmd.window.cloud" => self.done(open("settings?section=link-cloud")),
            // 票 06：E_LINK_OFFLINE/DROP 的「重试云端」——重开同一条云腿（未确认告知时不建连，fail-closed）。
            "cmd.link.retry" => match svc.cloud.get() {
                Some(leg) if leg.retry() => {
                    self.done(QuickResult::ok_toast(t("quick.toast.cloud_retrying"), None))
                }
                _ => self.done(QuickResult::blocked(
                    t("quick.toast.cloud_unavailable"),
                    Some("settings?section=link-cloud"),
                )),
            },
            // 票 79：发言腿的重试（字幕窗降级行按 `direction` 选它）；未装配发言云腿时给「去云端设置」出路。
            "cmd.link.retry.speak" => match svc.cloud_speak.get() {
                Some(leg) if leg.retry() => {
                    self.done(QuickResult::ok_toast(t("quick.toast.cloud_retrying"), None))
                }
                _ => self.done(QuickResult::blocked(
                    t("quick.toast.cloud_unavailable"),
                    Some("settings?section=link-cloud"),
                )),
            },
            "scene.save_current" => {
                let (scene, receipt, applied) = self.save_inner(&SceneSaveArgs::default(), true)?;
                self.with_applied(
                    QuickResult::ok_toast(
                        t("quick.toast.scene_saved").replace("{name}", &scene.name),
                        receipt,
                    ),
                    applied,
                )
            }
            "scene.update_current" => self.scene_update_current(),
            "scene.restore" => {
                let (st, _) = self.scene_snapshot(&cfg);
                let Some(cur) = st.current_id else {
                    return self.done(QuickResult::blocked(
                        t("quick.toast.scene_gone"),
                        Some("settings/scenes"),
                    ));
                };
                self.run_scene(&cur)
                    .or_else(|e| self.scene_gone_fallback(e))
            }
            "toggle.listen_voice" => {
                let target = sc::listen_voice_target(&cfg);
                let text = if target {
                    t("quick.toast.listen_voice_on")
                } else {
                    t("quick.toast.listen_voice_off")
                };
                self.toggle_leaf("listen.voice", json!(target), &text)
            }
            "toggle.speak_confirm" => {
                let now = cfg.get_bool("speak.confirm").unwrap_or(true);
                let live_unsafe = now
                    && cfg.get_str("speak.trigger") == Some("live")
                    && !cfg.get_bool("speak.live_auto_ack").unwrap_or(false);
                if live_unsafe {
                    return self.done(QuickResult::blocked(
                        t("quick.toast.speak_confirm_blocked"),
                        Some("settings"),
                    ));
                }
                let text = if now {
                    t("quick.toast.speak_confirm_off")
                } else {
                    t("quick.toast.speak_confirm_on")
                };
                self.toggle_leaf("speak.confirm", json!(!now), &text)
            }
            "font.inc" | "font.dec" => {
                let cur = cfg.get_i64("subtitle.font_size").unwrap_or(20);
                let next = if id == "font.inc" {
                    (cur + FONT_STEP).min(FONT_MAX)
                } else {
                    (cur - FONT_STEP).max(FONT_MIN)
                };
                if next == cur {
                    let text = if id == "font.inc" {
                        t("quick.toast.font_max")
                    } else {
                        t("quick.toast.font_min")
                    };
                    return self.done(QuickResult::ok_toast(text, None));
                }
                self.toggle_leaf(
                    "subtitle.font_size",
                    json!(next),
                    &t("quick.toast.font_size").replace("{n}", &next.to_string()),
                )
            }
            _ => {
                if let Some(v) = id.strip_prefix("subtitle.show.") {
                    if !SUBTITLE_SHOW.contains(&v) {
                        return self
                            .done(QuickResult::blocked(t("quick.toast.generic_fail"), None));
                    }
                    let text = t(&format!("quick.toast.subtitle_show_{v}"));
                    return self.toggle_leaf("subtitle.show", json!(v), &text);
                }
                if let Some(p) = id.strip_prefix("phrase.") {
                    let Some(rt) = svc.speak.get() else {
                        return self.done(QuickResult::blocked(
                            t("quick.toast.speak_not_ready"),
                            Some("settings"),
                        ));
                    };
                    return match crate::speak::commands::speak_phrase(rt, p) {
                        Ok(_) => self.done(QuickResult::ok()),
                        Err(_) => self.done(QuickResult::blocked(
                            t("quick.toast.no_phrase"),
                            Some("settings"),
                        )),
                    };
                }
                if let Some(s) = id.strip_prefix("scene.") {
                    if s.is_empty() {
                        return self
                            .done(QuickResult::blocked(t("quick.toast.generic_fail"), None));
                    }
                    return self.run_scene(s).or_else(|e| self.scene_gone_fallback(e));
                }
                self.done(QuickResult::blocked(t("quick.toast.generic_fail"), None))
            }
        }
    }

    /// 单个开关/数值键的快捷修改：写入、带撤销回执。
    fn toggle_leaf(&self, key: &str, after: Value, text: &str) -> Result<QuickRun, AppError> {
        let (edits, mut applied, _) = self.commit_config(|cur| {
            let (next, edits) = sc::set_leaf(cur, key, after).map_err(|p| invalid_cfg(&p))?;
            Ok((Some(next), edits))
        })?;
        if edits.is_empty() {
            return self.with_applied(QuickResult::ok_toast(text, None), applied);
        }
        let receipt =
            QuickReceipt::from(self.services().quick.with_undo(|log, now| {
                log.record(OpKind::Toggle, text.to_string(), now, edits, None)
            }));
        self.push_scene_changed(&mut applied, Some(receipt.clone()));
        self.with_applied(QuickResult::ok_toast(text, Some(receipt)), applied)
    }

    /// 结束会议的一行摘要（结束前取数：不保存的会话结束后正文已清空）。
    fn end_summary(&self) -> String {
        let svc = self.services();
        let Some(id) = self
            .snapshot()
            .session_id
            .and_then(|i| i64::try_from(i).ok())
        else {
            return "会议已结束".into();
        };
        let store = svc.store.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(row) = store.get_session(id) else {
            return "会议已结束".into();
        };
        if row.no_save {
            return "会议已结束，本场按设置未保存".into();
        }
        let n = store.list_utterances(id).len();
        let mins =
            (i64::try_from(svc.quick.now_ms()).unwrap_or(0) - row.started_at).max(0) / 60_000;
        format!("{}：{n} 句 · {mins} 分钟", t("quick.toast.saved_prefix"))
    }
}

/// 出路是向导窗口的某一步（`route` 形如 `wizard/vmic`）；窗口由后端直接打开。
fn wizard_open(route: &str) -> QuickResult {
    QuickResult {
        open: Some(crate::quick::QuickOpen {
            window: "wizard".into(),
            route: route.into(),
        }),
        ..QuickResult::ok()
    }
}

/// 执行器内部失败 → 白话 + 出路（不死胡同）。
fn failure_result(e: &AppError) -> QuickResult {
    let detail = e.detail.as_deref().unwrap_or("");
    if detail == "session_already_active" {
        return QuickResult::ok_toast(t("quick.toast.session_running"), None);
    }
    if detail == "lang_same" {
        return QuickResult::ok_toast(t("quick.toast.lang_same"), None);
    }
    if detail == "undo_expired" {
        return QuickResult::ok_toast(t("quick.toast.undo_expired"), None);
    }
    if detail.starts_with("not_ready:") || detail == "unavailable:speak" {
        return QuickResult::blocked(t("quick.toast.speak_not_ready"), Some("settings"));
    }
    if detail == "scene_limit" {
        return QuickResult::blocked(t("quick.toast.scene_limit"), Some("settings/scenes"));
    }
    if detail.starts_with("scene_") {
        return QuickResult::blocked(t("quick.toast.scene_other"), Some("settings/scenes"));
    }
    QuickResult::blocked(t("quick.toast.generic_fail"), Some("home"))
}

#[cfg(test)]
mod tests;
