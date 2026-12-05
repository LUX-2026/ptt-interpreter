//! 一键体检 / 诊断包导出命令（spec/ipc/03 §诊断与隐私）。薄层：采集真实环境（权限/设备/模型/窗口/自检/日志…）→
//! `composition::diag_svc::assemble`（纯逻辑，隐私红线测试在那里）→ 界面结论或 zip。
//!
//! 复用而非重造：权限/虚拟麦/设备/网络/快捷键判定 = `preflight::collect + evaluate`（会前自检同一份）；
//! 写端健康 = `ipc_preflight::passive_loopback`（被动，不出声）；模型 = `ipc_models::model_rows_for_roots/probe_model`；
//! 上次自测 = `SelfTestService::last`；日志 = `logging::read_recent_lines`；错误码计数 = `Services::error_counts`。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, OnceLock, PoisonError};

use ptt_core::diagnostics::report::{Finding, Level, Section};
use ptt_core::diagnostics::DiagnosticBundle;
use ptt_core::{AppError, Config, ErrorCode};
use ptt_models::manifest::Manifest;
use ptt_models::plan::{
    build_plan as build_model_plan, member_ids, Origin, PlanName, PlanSelection,
};
use ptt_models::roots::{ModelRoots, Pack};
use ptt_platform::Transport;
use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::{AppHandle, Manager, State};

use crate::composition::diag_svc::{assemble, pick_export_dir, write_zip, Collected};
use crate::composition::plan_svc;
use crate::composition::privacy_svc::{build_diagnostics, DiagContext, DIAG_DIR};
use crate::dto::{
    DiagnosticsExport, HealthFinding, HealthReport, PackPlanDto, PackPlanSlotDto, PackTypeDto,
    PlanNameDto, PlanSlotOriginDto, PlanSlotStatusDto,
};
use crate::ipc::{AppState, Res};
use crate::ipc_models::{model_rows_for_roots, probe_model, ModelStatusDto};
use crate::preflight::{self, PreflightReport};
use crate::selftest::explain;
use crate::windows::WindowKind;

fn level_str(l: Level) -> &'static str {
    match l {
        Level::Ok => "ok",
        Level::Warn => "warn",
        Level::Bad => "bad",
        Level::Unknown => "unknown",
    }
}

fn overall_str(l: Level) -> &'static str {
    // 总评只有三档：未知并入“注意”。
    match l {
        Level::Ok => "ok",
        Level::Bad => "bad",
        Level::Warn | Level::Unknown => "warn",
    }
}

fn transport_word(t: Transport) -> &'static str {
    match t {
        Transport::BuiltIn => "内置",
        Transport::Usb => "USB",
        Transport::Bluetooth => "蓝牙",
        Transport::Virtual => "虚拟声卡",
        Transport::Aggregate => "聚合设备",
        Transport::Other => "其他",
    }
}

fn pack_word(pack: PackTypeDto) -> &'static str {
    match pack {
        PackTypeDto::Recommended => "推荐包（recommended）",
        PackTypeDto::Minimal => "最小包（minimal）",
        PackTypeDto::PackBroken => "安装包不完整（packbroken）",
        PackTypeDto::Unknown => "未知",
    }
}

fn pack_dto(pack: Pack) -> PackTypeDto {
    match pack {
        Pack::Minimal => PackTypeDto::Minimal,
        Pack::Recommended => PackTypeDto::Recommended,
        Pack::Broken => PackTypeDto::PackBroken,
    }
}

fn plan_name_dto(selection: &PlanSelection) -> PlanNameDto {
    match selection {
        PlanSelection::Profile(PlanName::Recommended) => PlanNameDto::Recommended,
        PlanSelection::Profile(PlanName::Minimal) => PlanNameDto::Minimal,
        PlanSelection::Custom(_) => PlanNameDto::Custom,
    }
}

fn slot_status(status: ModelStatusDto) -> PlanSlotStatusDto {
    match status {
        ModelStatusDto::Ready => PlanSlotStatusDto::Ready,
        ModelStatusDto::Missing => PlanSlotStatusDto::Missing,
        ModelStatusDto::Corrupt => PlanSlotStatusDto::Corrupt,
    }
}

/// 包型、计划名与每槽 `{slot, model_id, origin, status}`（验收 41）。
///
/// 纯函数、只读：成员与槽行来自 `selection`；就绪按成员各自的读取根探测，`known`
/// 传入已做必需哈希校验的状态（诊断报告里与「语音模型」同口径），不传则只做廉价探测。
/// 来源只由 `pack == Recommended && id ∈ profiles.recommended` 决定（spec §3.2），
/// 与计划选择无关；清单读不出来时返回 `plan=unknown` 与空槽，不编造。
pub(crate) fn pack_plan_facts(
    roots: &ModelRoots,
    manifest: &Manifest,
    selection: &PlanSelection,
    arch: &str,
    tier: Option<&str>,
    known: Option<&BTreeMap<String, ModelStatusDto>>,
) -> PackPlanDto {
    let pack = pack_dto(roots.pack);
    let mut origins: BTreeMap<String, Origin> = BTreeMap::new();
    if let Some(profiles) = manifest.profiles.as_ref() {
        for id in profiles.recommended.slots.0.values() {
            if roots.sealed_member(manifest, id) {
                origins.insert(id.to_string(), Origin::Bundled);
            }
        }
    }
    let Ok(ids) = member_ids(manifest, selection) else {
        return PackPlanDto {
            pack,
            plan: PlanNameDto::Unknown,
            slots: Vec::new(),
        };
    };
    let mut statuses = BTreeMap::new();
    let mut ready = BTreeSet::new();
    for id in &ids {
        let status = known
            .and_then(|m| m.get(id))
            .copied()
            .or_else(|| {
                manifest.get(id).ok().map(|entry| {
                    probe_model(roots.resolve_member(manifest, id), manifest, entry, false)
                })
            })
            .unwrap_or(ModelStatusDto::Missing);
        if status == ModelStatusDto::Ready {
            ready.insert(id.clone());
        }
        statuses.insert(id.clone(), status);
    }
    let Ok(plan) = build_model_plan(manifest, selection, tier, arch, &origins, &ready) else {
        return PackPlanDto {
            pack,
            plan: PlanNameDto::Unknown,
            slots: Vec::new(),
        };
    };
    let slots = plan
        .rows
        .iter()
        .map(|row| PackPlanSlotDto {
            slot: row.slot.as_str().to_string(),
            model_id: row.model_id.clone(),
            origin: match row.origin {
                Origin::Bundled => PlanSlotOriginDto::Bundled,
                Origin::User => PlanSlotOriginDto::User,
            },
            status: if row.supported {
                statuses
                    .get(&row.model_id)
                    .map_or(PlanSlotStatusDto::Unknown, |s| slot_status(*s))
            } else {
                PlanSlotStatusDto::Unsupported
            },
        })
        .collect();
    let dto = PackPlanDto {
        pack,
        plan: plan_name_dto(selection),
        slots,
    };
    // spec §10：计划解析落 ptt::app；只写清单 id 与固定枚举，不写路径/文件内容/文本/密钥。
    tracing::info!(
        target: "ptt::app",
        pack = dto.pack.as_str(),
        plan = dto.plan.as_str(),
        slots = ?dto
            .slots
            .iter()
            .map(|s| (
                s.slot.as_str(),
                s.model_id.as_str(),
                s.origin.as_str(),
                s.status.as_str()
            ))
            .collect::<Vec<_>>(),
        "model_plan"
    );
    dto
}

/// 包/计划事实 → 诊断摘要的一节。只放清单 id 与固定枚举，不含路径/文件内容/密钥。
pub(crate) fn pack_plan_section(facts: &PackPlanDto) -> Section {
    let mut sec = Section::new("安装包与模型计划");
    sec.row("安装包类型", pack_word(facts.pack));
    sec.row(
        "模型计划",
        if facts.plan == PlanNameDto::Unknown {
            "未知".to_string()
        } else {
            facts.plan.as_str().to_string()
        },
    );
    for slot in &facts.slots {
        sec.row(
            &format!("槽 {}", slot.slot),
            format!(
                "{}｜来源 {}｜状态 {}",
                slot.model_id,
                slot.origin.as_str(),
                slot.status.as_str()
            ),
        );
    }
    sec
}

/// 当前持久化计划的选择（与 `ipc_models::current_plan` 同口径）：只读 config，不写回。
fn current_selection(config: &Config, manifest: &Manifest, roots: &ModelRoots) -> PlanSelection {
    plan_svc::effective(config, manifest, roots.pack).selection()
}

/// 当前计划的成员（诊断哈希校验的“必需项”集合）；计划不可解析时为空。
fn selection_members(manifest: &Manifest, selection: &PlanSelection) -> BTreeSet<String> {
    member_ids(manifest, selection)
        .map(|ids| ids.into_iter().collect())
        .unwrap_or_default()
}

/// 从装配好的服务读取当前包/计划（关于页与诊断共用）。
fn pack_plan_now(state: &AppState) -> PackPlanDto {
    let svc = state.services();
    let cfg = svc.config.get();
    let tier = crate::ipc_auto::effective_tier(&cfg, svc.bench.cached().as_ref());
    let selection = current_selection(&cfg, svc.models.manifest(), &svc.model_roots);
    pack_plan_facts(
        &svc.model_roots,
        svc.models.manifest(),
        &selection,
        svc.models.arch(),
        tier.as_deref(),
        None,
    )
}

/// 预检项 → 白话结论。`(标题, 正常, 注意, 问题, 下一步)`；探测不到一律“无法自动检测”。
fn preflight_text(
    id: &str,
) -> Option<(
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
)> {
    Some(match id {
        "mic_perm" => (
            "麦克风权限",
            "已授权",
            "还没有询问授权",
            "被拒绝，发言功能无法使用",
            "打开 系统设置 → 隐私与安全性 → 麦克风，勾选同传箱，然后重新体检。",
        ),
        "system_audio_perm" => (
            "系统音频录制权限",
            "已授权",
            "还没有询问授权",
            "被拒绝，听不到会议声音（旁听无法使用）",
            "打开 系统设置 → 隐私与安全性 → 系统音频录制，勾选同传箱，然后重新体检。",
        ),
        "virtual_mic" => (
            "虚拟麦克风（BlackHole）",
            "已就绪",
            "正在安装",
            "没有安装或不可用，译音送不进会议软件",
            "打开设置向导的“虚拟麦克风”步骤安装或修复。",
        ),
        "input_device" => (
            "默认输入设备",
            "正常",
            "是蓝牙设备：音质和延迟可能变差",
            "没有可用的输入设备",
            "接好麦克风，或在 系统设置 → 声音 里选择输入设备。",
        ),
        "output_device" => (
            "默认输出设备",
            "正常",
            "是蓝牙设备：延迟较高",
            "是虚拟声卡或没有输出设备，你自己会听不到会议声音",
            "在 系统设置 → 声音 把输出改成耳机/扬声器。",
        ),
        "network" => (
            "网络",
            "在线",
            "离线：云端翻译不可用（会议音频本来就不上云）",
            "离线",
            "检查网络连接后重新体检。",
        ),
        "hotkeys" => (
            "快捷键",
            "没有冲突",
            "",
            "有冲突的键位",
            "到 设置 → 快捷键，把标红的键位改成别的组合。",
        ),
        _ => return None,
    })
}

fn preflight_findings(rep: &PreflightReport) -> Vec<Finding> {
    rep.items
        .iter()
        .filter_map(|it| {
            let (title, ok, warn, bad, next) = preflight_text(&it.id)?;
            let (level, detail) = match it.level.as_str() {
                "ok" => (Level::Ok, ok),
                "warn" => (Level::Warn, warn),
                "bad" => (Level::Bad, bad),
                _ => (
                    Level::Unknown,
                    "无法自动检测（这台机器/系统不支持探测，或探测失败）",
                ),
            };
            let next = matches!(level, Level::Warn | Level::Bad)
                .then_some(next)
                .filter(|n| !n.is_empty());
            Some(Finding::new(&it.id, level, title, detail, next))
        })
        .collect()
}

/// 被动写端健康 → 结论（虚拟麦写端有没有在正常写数据）。
fn vmic_write_finding(health: &str) -> Finding {
    let (level, detail, next) = match health {
        "ok" => (Level::Ok, "写端运行正常", None),
        "unavailable" => (Level::Unknown, "当前没有在送出译音，无法判断写端状态", None),
        "stalled" => (
            Level::Bad,
            "写端停滞，没有在往虚拟麦写数据",
            Some("重启同传箱；仍不行就重装虚拟麦克风。"),
        ),
        "device_error" => (
            Level::Bad,
            "写端报设备错误",
            Some("检查虚拟麦克风是否被其他程序占用，或重装虚拟麦克风。"),
        ),
        "underrun" => (
            Level::Warn,
            "写端缓冲不足（可能断续）",
            Some("关闭占用 CPU 的程序后重试。"),
        ),
        _ => (Level::Unknown, "无法判断写端状态", None),
    };
    Finding::new("vmic_write", level, "虚拟麦克风写入通道", detail, next)
}

/// 推荐包里的成员缺失/损坏 → 单独一条“安装包不完整”，不静默降级（spec §10 / 验收 7）。
fn pack_incomplete_finding(facts: &PackPlanDto) -> Option<Finding> {
    if facts.pack != PackTypeDto::Recommended {
        return None;
    }
    let bad: Vec<&str> = facts
        .slots
        .iter()
        .filter(|s| {
            matches!(
                s.status,
                PlanSlotStatusDto::Missing | PlanSlotStatusDto::Corrupt
            )
        })
        .map(|s| s.model_id.as_str())
        .collect();
    if bad.is_empty() {
        return None;
    }
    Some(Finding::new(
        "pack_incomplete",
        Level::Warn,
        "安装包完整性",
        &format!("推荐包内缺少或损坏：{}。", bad.join("、")),
        Some("重新安装应用；仍不行就导出诊断包。"),
    ))
}

fn model_findings_and_section(
    state: &AppState,
) -> (
    Option<bool>,
    Finding,
    Section,
    BTreeMap<String, ModelStatusDto>,
    PlanSelection,
) {
    let svc = state.services();
    let supply = svc.models.clone();
    let roots = &svc.model_roots;
    let manifest = supply.manifest();
    let cfg = svc.config.get();
    let selection = current_selection(&cfg, manifest, roots);
    let plan_members = selection_members(manifest, &selection);
    let rows = model_rows_for_roots(roots, manifest, supply.arch(), false, None);
    let mut sec = Section::new("语音模型");
    let mut bad: Vec<(String, bool)> = Vec::new();
    let mut statuses = BTreeMap::new();
    for r in &rows {
        // 必需项以当前持久化计划为准（与 `ipc_models::current_plan` 同口径）；计划成员再做哈希校验，
        // 计划外模型只做廉价探测。随包成员由签名保证，不做哈希。
        let in_plan = plan_members.contains(&r.id);
        let mut status = r.status;
        if in_plan && status == ModelStatusDto::Ready {
            if let Ok(e) = manifest.get(&r.id) {
                status = probe_model(
                    roots.resolve_member(manifest, &r.id),
                    manifest,
                    e,
                    !roots.sealed_member(manifest, &r.id),
                );
            }
        }
        statuses.insert(r.id.clone(), status);
        let word = match status {
            ModelStatusDto::Ready => "已就绪",
            ModelStatusDto::Missing => "缺失",
            ModelStatusDto::Corrupt => "文件损坏（校验未通过）",
        };
        let kind = if in_plan { "计划内" } else { "计划外" };
        sec.row(&r.id, format!("{kind}，{word}"));
        if in_plan && status != ModelStatusDto::Ready {
            bad.push((
                format!("{}（{word}）", r.id),
                manifest.get(&r.id).is_ok_and(|e| e.core),
            ));
        }
    }
    // 计划成员没出现在展示清单（架构/档位不展示）时也要计入，不能因为看不到就报齐全。
    for id in &plan_members {
        if !statuses.contains_key(id) {
            bad.push((
                format!("{id}（无法探测）"),
                manifest.get(id).is_ok_and(|e| e.core),
            ));
        }
    }
    let listen_ok = crate::ipc_models::required_models_ok(&cfg, roots);
    if plan_members.is_empty() {
        return (
            listen_ok,
            Finding::new(
                "models",
                Level::Unknown,
                "语音模型",
                "读不到模型清单或当前计划无效。",
                None,
            ),
            sec,
            statuses,
            selection,
        );
    }
    let core_bad: Vec<&str> = bad
        .iter()
        .filter(|(_, core)| *core)
        .map(|(s, _)| s.as_str())
        .collect();
    let other_bad: Vec<&str> = bad
        .iter()
        .filter(|(_, core)| !*core)
        .map(|(s, _)| s.as_str())
        .collect();
    let f = if listen_ok.is_none() {
        Finding::new(
            "models",
            Level::Unknown,
            "语音模型",
            "无法判断当前计划是否可用。",
            None,
        )
    } else if !core_bad.is_empty() {
        Finding::new(
            "models",
            Level::Bad,
            "语音模型",
            &format!("核心模型不完整：{}。", core_bad.join("、")),
            Some("到 设置 → 语音模型 补齐；或重新安装应用。"),
        )
    } else if !other_bad.is_empty() {
        Finding::new(
            "models",
            Level::Warn,
            "语音模型",
            &format!("当前计划内非核心模型不完整：{}。", other_bad.join("、")),
            Some("到 设置 → 语音模型 补齐。"),
        )
    } else {
        Finding::new(
            "models",
            Level::Ok,
            "语音模型",
            "当前计划内模型齐全，校验通过。",
            None,
        )
    };
    (listen_ok, f, sec, statuses, selection)
}

fn window_rows<R: tauri::Runtime>(app: &AppHandle<R>, cfg: &Config) -> (Section, Vec<Finding>) {
    let mut sec = Section::new("窗口与开关");
    let mut findings = Vec::new();
    let mut exists = std::collections::BTreeMap::new();
    for k in WindowKind::ALL {
        let spec = k.spec();
        let w = app.get_webview_window(spec.label);
        let word = match &w {
            None => "未创建",
            Some(w) if w.is_visible().unwrap_or(false) => "已创建，可见",
            Some(_) => "已创建，隐藏",
        };
        exists.insert(spec.label, w.is_some());
        sec.row(&format!("窗口 {}", spec.label), word);
    }
    let b = |p: &str| {
        cfg.get_bool(p)
            .map_or("未写入配置（取默认值）".to_string(), |v| {
                if v { "开" } else { "关" }.into()
            })
    };
    sec.row("显示字幕 subtitle.enabled", b("subtitle.enabled"));
    sec.row(
        "字幕形态 subtitle.mode",
        cfg.get_str("subtitle.mode").unwrap_or("未知"),
    );
    if exists.get("overlay") == Some(&false) {
        findings.push(Finding::new(
            "window_overlay",
            Level::Warn,
            "字幕窗",
            "字幕窗口对象没有创建（正常应常驻、默认隐藏）。",
            Some("重启同传箱；仍然没有就把这个诊断包发给开发者。"),
        ));
    }
    (sec, findings)
}

/// 自测：每阶段一条结论（依据/原因/要你做什么）+ 一节事实。与界面“会前准备”页同源（`selftest::explain`）。
fn selftest_findings(state: &AppState, now: i64) -> (Vec<Finding>, Section) {
    let mut sec = Section::new("自测五阶段（测了什么 / 依据 / 原因 / 需要你配合什么）");
    let Some(svc) = state.services().selftest.get() else {
        sec.row("结果", "自测服务未装配");
        return (
            vec![Finding::new(
                "selftest",
                Level::Unknown,
                "自测",
                "自测服务没有装配，无法给出结论。",
                None,
            )],
            sec,
        );
    };
    let ex = svc.explain();
    if let Some(at) = ex.last_at {
        sec.row(
            "上次自测距今",
            format!("{} 分钟", (now - at).max(0) / 60_000),
        );
    }
    for (k, v) in explain::to_markdown_rows(&ex) {
        sec.row(&k, v);
    }
    let findings = ex
        .stages
        .iter()
        .map(|s| {
            let level = match s.state.as_str() {
                "ok" => Level::Ok,
                "bad" => Level::Bad,
                "warn" => Level::Warn,
                _ => Level::Unknown,
            };
            let next = (level != Level::Ok).then_some(s.need_user.as_str());
            Finding::new(
                &format!("selftest:{}", s.stage),
                level,
                &format!("自测·{}", s.name),
                &format!(
                    "{}：{}（依据：{}）",
                    s.verdict,
                    s.reason,
                    s.evidence.join("；")
                ),
                next,
            )
        })
        .collect();
    (findings, sec)
}

fn env_section(state: &AppState, tier: Option<&str>) -> (Section, Vec<Finding>) {
    let mut sec = Section::new("系统与应用");
    let mut findings = Vec::new();
    let mut sys = sysinfo::System::new();
    sys.refresh_memory();
    sys.refresh_cpu_all();
    let mem_gb = sys.total_memory() / (1 << 30);
    sec.row("同传箱版本", env!("CARGO_PKG_VERSION"));
    sec.row(
        "构建类型",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        },
    );
    sec.row(
        "操作系统",
        sysinfo::System::long_os_version().unwrap_or_else(|| "未知".into()),
    );
    sec.row("架构", std::env::consts::ARCH);
    sec.row(
        "处理器",
        sys.cpus()
            .first()
            .map_or("未知".to_string(), |c| c.brand().to_string()),
    );
    sec.row(
        "逻辑核数",
        std::thread::available_parallelism().map_or("未知".into(), |n| n.get().to_string()),
    );
    sec.row("内存", format!("{mem_gb} GB"));
    sec.row("机器档位", tier.unwrap_or("未判定"));
    if let Some(dir) = state.services().data_dir.as_deref() {
        let disks = sysinfo::Disks::new_with_refreshed_list();
        let best = disks
            .list()
            .iter()
            .filter(|d| dir.starts_with(d.mount_point()))
            .max_by_key(|d| d.mount_point().as_os_str().len());
        if let Some(d) = best {
            let free_gb = d.available_space() / (1 << 30);
            sec.row("数据目录所在磁盘剩余", format!("{free_gb} GB"));
            if free_gb < 5 {
                findings.push(Finding::new(
                    "disk",
                    Level::Warn,
                    "磁盘空间",
                    &format!("数据目录所在磁盘只剩 {free_gb} GB。"),
                    Some("清理磁盘；录音/模型下载/会话库都可能因空间不足失败。"),
                ));
            }
        }
    }
    if tier == Some("C") {
        findings.push(Finding::new(
            "tier",
            Level::Warn,
            "机器性能",
            "这台机器被判定为“吃力”档，已自动降级部分功能（如克隆声）。",
            Some("关闭其他占内存的程序；延迟偏高属预期。"),
        ));
    }
    sec.row(
        "音频管线固定采样率",
        "识别输入 16000 Hz；译音合成 24000 Hz；设备原生采样率平台层未暴露（待后续评估）",
    );
    (sec, findings)
}

fn runtime_section(state: &AppState, cfg: &Config) -> Section {
    let snap = state.snapshot();
    let mut sec = Section::new("运行状态");
    sec.row("旁听链路", format!("{:?}", snap.state.listen));
    sec.row("发言链路", format!("{:?}", snap.state.speak));
    sec.row(
        "会话进行中",
        if snap.session_id.is_some() {
            "是"
        } else {
            "否"
        },
    );
    sec.row(
        "发言模式 speak.mode",
        cfg.get_str("speak.mode").unwrap_or("未知"),
    );
    sec.row(
        "原声直通 speak.passthrough",
        cfg.get_str("speak.passthrough").unwrap_or("未知"),
    );
    sec.row(
        "演练模式",
        if state
            .services()
            .rehearsal
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            "开"
        } else {
            "关"
        },
    );
    sec
}

fn devices_section(
    bundle: &DiagnosticBundle,
    inv: Option<&ptt_platform::device_events::DeviceInventory>,
) -> Section {
    let mut sec = Section::new("音频设备（只给类型，不含设备名）");
    let kind = |id: &Option<ptt_platform::DeviceId>| {
        inv.and_then(|i| {
            let id = id.as_ref()?;
            i.devices
                .iter()
                .find(|d| d.id == *id)
                .map(|d| transport_word(d.transport))
        })
        .unwrap_or("未知")
    };
    if let Some(i) = inv {
        sec.row("系统默认输入类型", kind(&i.default_input));
        sec.row("系统默认输出类型", kind(&i.default_output));
        sec.row(
            "输入设备数",
            i.devices.iter().filter(|d| d.is_input).count().to_string(),
        );
        sec.row(
            "输出设备数",
            i.devices.iter().filter(|d| d.is_output).count().to_string(),
        );
    } else {
        sec.row("设备清单", "读取失败");
    }
    sec.row(
        "配置选中的麦克风类型",
        format!("{:?}", bundle.device.input_kind),
    );
    sec.row(
        "配置选中的耳机/输出类型",
        format!("{:?}", bundle.device.output_kind),
    );
    sec.row(
        "检测到虚拟麦克风",
        if bundle.device.virtual_mic_present {
            "是"
        } else {
            "否"
        },
    );
    sec
}

fn translate_section(cfg: &Config) -> Section {
    let mut sec = Section::new("翻译服务");
    let (mut total, mut with_key) = (0usize, 0usize);
    if let Some(m) = cfg
        .get("llm.backends")
        .and_then(serde_json::Value::as_object)
    {
        for (_, b) in m {
            total += 1;
            if b.get("api_key")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|k| !k.trim().is_empty())
            {
                with_key += 1;
            }
        }
    }
    sec.row("已登记后端数", total.to_string());
    sec.row("已填 Key 的后端数（Key 本身不导出）", with_key.to_string());
    sec
}

fn errors_section(state: &AppState) -> Section {
    let counts = state
        .services()
        .error_counts
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let mut sec = Section::new("本次运行的错误码计数（界面弹出过的错误）");
    let v = serde_json::to_value(&counts).unwrap_or_default();
    match v.as_object() {
        Some(m) if !m.is_empty() => {
            for (k, n) in m {
                sec.row(k, n.to_string());
            }
        }
        _ => {
            sec.row("无", "本次运行没有弹出过错误");
        }
    }
    sec
}

/// 采集全部事实（阻塞：CoreAudio/权限/哈希校验/磁盘；调用方放 `spawn_blocking`）。
pub fn collect_blocking<R: tauri::Runtime>(
    app: &AppHandle<R>,
    state: &AppState,
    vmic_health: &str,
) -> Result<Collected, AppError> {
    let svc = state.services();
    let cfg = svc.config.get();
    let p = crate::platform::services();
    let inventory = crate::platform::audio_inventory();
    let now = jiff::Zoned::now();
    let now_ms = now.timestamp().as_millisecond();

    let (models_ok, models_finding, models_sec, model_statuses, selection) =
        model_findings_and_section(state);
    let inputs = preflight::collect(
        p,
        p.caps.system_audio_perm_precheck,
        inventory.clone(),
        models_ok,
        None,
    );
    let rep = preflight::evaluate(&inputs, &cfg);

    let logs = svc
        .log_dir
        .as_deref()
        .map(|d| crate::logging::read_recent_lines(d, crate::composition::diag_svc::LOG_LINES_MAX))
        .unwrap_or_default();
    let counts = svc
        .error_counts
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let mem_gb = {
        let mut sys = sysinfo::System::new();
        sys.refresh_memory();
        u32::try_from(sys.total_memory() / (1 << 30)).unwrap_or(u32::MAX)
    };
    let devices = p.output.list_devices().unwrap_or_default();
    let vmic_present = matches!(p.vmic.detect(), Ok(ptt_platform::VmicState::Present { .. }));
    let tier = crate::ipc_auto::effective_tier(&cfg, svc.bench.cached().as_ref());
    let pack_plan = pack_plan_facts(
        &svc.model_roots,
        svc.models.manifest(),
        &selection,
        svc.models.arch(),
        tier.as_deref(),
        Some(&model_statuses),
    );
    let pack_sec = pack_plan_section(&pack_plan);
    let bundle = build_diagnostics(
        &cfg,
        DiagContext {
            app_version: env!("CARGO_PKG_VERSION"),
            prompt_version: ptt_translate::prompt::PROMPT_VERSION,
            memory_gb: mem_gb,
            apple_silicon: std::env::consts::ARCH == "aarch64",
            tier: tier.as_deref(),
            devices: &devices,
            virtual_mic_present: vmic_present,
            error_counts: counts,
            log_lines: &logs,
        },
    );

    let mut findings = preflight_findings(&rep);
    findings.push(vmic_write_finding(vmic_health));
    findings.push(models_finding);
    if let Some(f) = pack_incomplete_finding(&pack_plan) {
        findings.push(f);
    }
    let ai = crate::composition::privacy_svc::ai_check(&cfg);
    findings.push(Finding::new(
        "ai",
        if ai.ok { Level::Ok } else { Level::Bad },
        "翻译服务配置",
        if ai.ok {
            "翻译服务已设置（云端后端已填 Key，或使用本地后端）。"
        } else {
            "翻译服务没有配好：缺 Key 或没选后端，只会显示原文。"
        },
        (!ai.ok).then_some("到 设置 → AI 服务 填好 Key 并点“测试连接”。"),
    ));
    let (win_sec, win_findings) = window_rows(app, &cfg);
    findings.extend(win_findings);
    let (st_findings, st_sec) = selftest_findings(state, now_ms);
    findings.extend(st_findings);
    let (env_sec, env_findings) = env_section(state, tier.as_deref());
    findings.extend(env_findings);

    let sections = vec![
        env_sec,
        runtime_section(state, &cfg),
        win_sec,
        devices_section(&bundle, inventory.as_ref()),
        pack_sec,
        models_sec,
        translate_section(&cfg),
        st_sec,
        errors_section(state),
    ];
    Ok(Collected {
        generated_at: fmt_generated_at(&now),
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        findings,
        sections,
        bundle,
        config: cfg.as_value().clone(),
        log_lines_newest_first: logs,
        pack_plan: Some(pack_plan),
    })
}

async fn collect(app: AppHandle, state: AppState) -> Result<Collected, AppError> {
    // 被动写端观察约 1.5 秒（async），先做完再进阻塞线程。
    let health = crate::ipc_preflight::passive_health(&state).await;
    tauri::async_runtime::spawn_blocking(move || collect_blocking(&app, &state, &health))
        .await
        .map_err(|e| AppError::internal(format!("diag_join:{e}")))?
}

fn to_report(p: &crate::composition::diag_svc::Package) -> HealthReport {
    HealthReport {
        overall: overall_str(p.overall).into(),
        findings: p
            .findings
            .iter()
            .map(|f| HealthFinding {
                id: f.id.clone(),
                level: level_str(f.level).into(),
                title: f.title.clone(),
                detail: f.detail.clone(),
                next: f.next.clone(),
            })
            .collect(),
        summary_md: p.summary_md.clone(),
        pack_plan: p.pack_plan.clone(),
    }
}

/// 一键体检：实时跑一遍全部检查，返回红黄绿结论 + 可复制的摘要全文。只读、不弹授权框、不出声、不落盘。
#[tauri::command]
#[specta::specta]
pub async fn health_check(app: AppHandle, state: State<'_, AppState>) -> Res<HealthReport> {
    let c = collect(app, state.inner().clone()).await?;
    Ok(to_report(&assemble(c)))
}

/// 当前包型、计划与每槽来源（关于页与诊断共用；只读、不落盘、不含路径/文本/密钥）。
#[tauri::command]
#[specta::specta]
pub fn pack_plan_get(state: State<'_, AppState>) -> Res<PackPlanDto> {
    Ok(pack_plan_now(&state))
}

/// 导出诊断包（zip：`诊断摘要.md` + 脱敏数据 + 脱敏日志）：优先写到用户的“下载”文件夹（好找），拿不到时回落到数据目录
/// `diagnostics/`；写完在访达里选中该文件。文件名 `同传箱诊断包-v<版本>-<时间>.zip`。
#[tauri::command]
#[specta::specta]
pub async fn export_diagnostics(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Res<DiagnosticsExport> {
    let data_dir = state
        .services()
        .data_dir
        .clone()
        .ok_or_else(|| AppError::internal("data_dir_unavailable"))?;
    let downloads = app.path().download_dir().ok();
    let c = collect(app, state.inner().clone()).await?;
    let pkg = assemble(c);
    let stamp = fmt_file_stamp(&jiff::Zoned::now());
    let (dir, fallback) = pick_export_dir(downloads, &data_dir);
    let version = env!("CARGO_PKG_VERSION");
    // 下载夹写失败（权限被拒等）再回落一次到数据目录，不让导出白费。
    let (path, fallback) = match write_zip(&dir, &pkg.files, version, &stamp, fallback) {
        Ok(p) => (p, fallback),
        Err(_) if !fallback => {
            let d = data_dir.join(DIAG_DIR);
            let p = write_zip(&d, &pkg.files, version, &stamp, true).map_err(|e| {
                AppError::with_detail(ErrorCode::Internal, format!("diag_write:{:?}", e.kind()))
            })?;
            (p, true)
        }
        Err(e) => {
            return Err(AppError::with_detail(
                ErrorCode::Internal,
                format!("diag_write:{:?}", e.kind()),
            )
            .into())
        }
    };
    let revealed = crate::platform::reveal_in_file_manager(&path).is_ok();
    let report = to_report(&pkg);
    Ok(DiagnosticsExport {
        path: path.to_string_lossy().into_owned(),
        location: if fallback {
            "同传箱数据目录（diagnostics 文件夹）".into()
        } else {
            "“下载”文件夹".into()
        },
        overall: report.overall,
        revealed,
        summary_md: report.summary_md,
        pack_plan: report.pack_plan,
    })
}

/// 再次在访达里定位已导出的诊断包。只接受本功能产出的文件（名字前缀 + `.zip`，且在“下载”夹或数据目录 `diagnostics/` 里），
/// 防止被当成任意路径打开器。
#[tauri::command]
#[specta::specta]
pub fn diagnostics_reveal(app: AppHandle, state: State<'_, AppState>, path: String) -> Res<bool> {
    let p = std::path::PathBuf::from(path);
    let mut allowed: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(d) = app.path().download_dir() {
        allowed.push(d);
    }
    if let Some(d) = state.services().data_dir.as_deref() {
        allowed.push(d.join(DIAG_DIR));
    }
    Ok(is_own_export(&p, &allowed) && crate::platform::reveal_in_file_manager(&p).is_ok())
}

/// 是否是本功能导出的包：直接位于允许目录之一、文件名前缀与扩展名匹配、确实存在。
pub(crate) fn is_own_export(p: &std::path::Path, allowed: &[std::path::PathBuf]) -> bool {
    p.parent()
        .is_some_and(|par| allowed.iter().any(|a| a == par))
        && p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("同传箱诊断包-") && n.ends_with(".zip"))
        && p.is_file()
}

// ───────────── 本场延迟指标（v2 卡 16） ─────────────

/// 一个延迟点的汇聚结果。`None` = 本场样本不足（不补 0、不借用历史会话）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct LatencyStatDto {
    pub p50_ms: Option<u32>,
    pub p95_ms: Option<u32>,
    /// 本场样本数（少于 3 时不出数）。
    pub n: u32,
    /// 最新一个样本（无样本时 `None`）。
    pub last_ms: Option<u32>,
}

/// 诊断页「本场延迟」卡片的数据（口径见 `spec/testing.md` §三方方案评测与实时延迟指标）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct DiagMetricsDto {
    /// 当前方案（本地腿恒为 `local`；云端腿 04b 接入后可能为 `gemini` / `doubao`）。
    pub scheme: String,
    /// 本卡取哪个方向的时间点（当前 = 发言：三点同源于松键，真实链路已接线）。
    pub direction: String,
    /// 首字：第一段原文上屏（`latency_speak_src_shown`）。
    pub first_text: LatencyStatDto,
    /// 首译：第一段**译文草稿**上屏（`latency_speak_translated_draft_first`）。
    pub first_translated: LatencyStatDto,
    /// 出声：第一个译音帧写入虚拟麦（`latency_speak_vmic_first_write`）。
    pub first_audio: LatencyStatDto,
    /// 本场重连次数（日志 `stage=link_reconnect`；本地腿恒 0）。
    pub reconnects: u32,
    /// 本场降级次数（日志 `stage=degraded` 或 `event=degraded`；本地腿恒 0）。
    pub degrades: u32,
    /// 本场日志行数（界面可据此区分「没有发生过发言」与「日志不可读」）。
    pub session_lines: u32,
}

/// 三个延迟点的日志 `stage`。改口径必须先改 `spec/testing.md`；破坏性自检见
/// `scripts/check-diag-metrics.sh`（把它换成本文提到的定稿阶段，测试必须变红）。
pub(crate) const FIRST_TEXT_STAGE: &str = "latency_speak_src_shown";
pub(crate) const FIRST_TRANSLATED_STAGE: &str = "latency_speak_translated_draft_first";
pub(crate) const FIRST_AUDIO_STAGE: &str = "latency_speak_vmic_first_write";
/// 出数下限：少于 3 个样本只显示「再跑几句」，避免把一两句当结论。
pub(crate) const MIN_SAMPLES: usize = 3;

/// 最近秩（nearest-rank）：升序第 `ceil(p·n)` 个；`p` 为百分位（50/95）。
fn nearest_rank(sorted: &[u32], p: u32) -> Option<u32> {
    if sorted.is_empty() {
        return None;
    }
    let n = sorted.len();
    let idx = ((p as usize * n).div_ceil(100)).max(1) - 1;
    sorted.get(idx.min(n - 1)).copied()
}

fn stat_of(samples: &[u32], last: Option<u32>) -> LatencyStatDto {
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    let (p50_ms, p95_ms) = if samples.len() >= MIN_SAMPLES {
        (nearest_rank(&sorted, 50), nearest_rank(&sorted, 95))
    } else {
        (None, None)
    };
    LatencyStatDto {
        p50_ms,
        p95_ms,
        n: u32::try_from(samples.len()).unwrap_or(u32::MAX),
        last_ms: last,
    }
}

/// 把日志行（**新到旧**，与 `logging::read_recent_lines` 同序）汇聚成诊断页数据。
///
/// 只认最后一次 `app started` 之后的样本——「本场」= 本次启动；不跨会话拼数据。
/// 时长一律取日志里真实链路写下的 `ms`，这里不拿时间戳相减。
pub(crate) fn parse_metrics(lines_newest_first: &[String]) -> DiagMetricsDto {
    let start = lines_newest_first
        .iter()
        .position(|l| l.contains("\"app started\""))
        .unwrap_or(lines_newest_first.len());
    let session = &lines_newest_first[..start];
    let mut text = Vec::new();
    let mut translated = Vec::new();
    let mut audio = Vec::new();
    let (mut last_text, mut last_translated, mut last_audio) = (None, None, None);
    let (mut reconnects, mut degrades) = (0u32, 0u32);
    for line in session {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let fields = &v["fields"];
        let stage = fields["stage"].as_str().unwrap_or_default();
        let ms = fields["ms"]
            .as_u64()
            .map(|m| u32::try_from(m).unwrap_or(u32::MAX));
        let push = |v: &mut Vec<u32>, last: &mut Option<u32>, m: Option<u32>| {
            if let Some(ms) = m {
                v.push(ms);
                // 新到旧：第一次遇到就是时间上最新的一条。
                if last.is_none() {
                    *last = Some(ms);
                }
            }
        };
        match stage {
            FIRST_TEXT_STAGE => push(&mut text, &mut last_text, ms),
            FIRST_TRANSLATED_STAGE => push(&mut translated, &mut last_translated, ms),
            FIRST_AUDIO_STAGE => push(&mut audio, &mut last_audio, ms),
            "link_reconnect" => reconnects = reconnects.saturating_add(1),
            "degraded" => degrades = degrades.saturating_add(1),
            _ => {
                if fields["event"].as_str() == Some("degraded") {
                    degrades = degrades.saturating_add(1);
                }
            }
        }
    }
    DiagMetricsDto {
        scheme: "local".into(),
        direction: "speak".into(),
        first_text: stat_of(&text, last_text),
        first_translated: stat_of(&translated, last_translated),
        first_audio: stat_of(&audio, last_audio),
        reconnects,
        degrades,
        session_lines: u32::try_from(session.len()).unwrap_or(u32::MAX),
    }
}

/// 诊断页 DTO 缓存：行集合版本不变时不再逐行 JSON 解析（首页 2s 轮询的稳态开销≈0）。
/// 版本号由 `logging::RecentLogTail` 全局单调分配，目录变化/轮转/新增行都会换版本。
static METRICS_CACHE: OnceLock<Mutex<Option<(u64, DiagMetricsDto)>>> = OnceLock::new();

/// 本场延迟指标：读活动日志、取最后一次启动之后的样本，按口径汇聚。只读，不出声、不联网、不读文本。
#[tauri::command]
#[specta::specta]
pub async fn diag_metrics(state: State<'_, AppState>) -> Res<DiagMetricsDto> {
    let dir = state.services().log_dir.clone();
    let metrics = match dir {
        Some(d) => {
            match tauri::async_runtime::spawn_blocking(move || {
                crate::logging::read_recent_lines_incremental(&d, 50_000)
            })
            .await
            {
                Ok(read) => {
                    let cache = METRICS_CACHE.get_or_init(|| Mutex::new(None));
                    let mut g = cache.lock().unwrap_or_else(PoisonError::into_inner);
                    match g.as_ref() {
                        Some((version, cached)) if *version == read.version => cached.clone(),
                        _ => {
                            let parsed = parse_metrics(read.lines.as_slice());
                            *g = Some((read.version, parsed.clone()));
                            parsed
                        }
                    }
                }
                // blocking 任务失败（运行时关停）：空快照，不谎报样本。
                Err(_) => parse_metrics(&[]),
            }
        }
        None => parse_metrics(&[]),
    };
    Ok(metrics)
}

/// `generated_at` field of the diagnostic package, e.g. `2026-12-04 15:33:58 +08:00`.
fn fmt_generated_at(t: &jiff::Zoned) -> String {
    t.strftime("%Y-%m-%d %H:%M:%S %:z").to_string()
}

/// Timestamp used in the exported file name, e.g. `20261204-153358`.
fn fmt_file_stamp(t: &jiff::Zoned) -> String {
    t.strftime("%Y%m%d-%H%M%S").to_string()
}

#[cfg(test)]
mod tests {
    fn zoned_at(secs: i64, offset_hours: i8) -> jiff::Zoned {
        jiff::Timestamp::from_second(secs)
            .expect("valid timestamp")
            .to_zoned(jiff::tz::TimeZone::fixed(jiff::tz::offset(offset_hours)))
    }

    #[test]
    fn generated_at_keeps_the_chrono_era_format_east_and_west() {
        // 2026-12-04 07:33:58 UTC
        assert_eq!(
            fmt_generated_at(&zoned_at(1_796_369_638, 8)),
            "2026-12-04 15:33:58 +08:00"
        );
        assert_eq!(
            fmt_generated_at(&zoned_at(1_796_369_638, -5)),
            "2026-12-04 02:33:58 -05:00"
        );
        assert_eq!(
            fmt_generated_at(&zoned_at(1_796_369_638, 0)),
            "2026-12-04 07:33:58 +00:00"
        );
    }

    #[test]
    fn file_stamp_is_compact_local_time() {
        assert_eq!(
            fmt_file_stamp(&zoned_at(1_796_369_638, 8)),
            "20261204-153358"
        );
    }

    use super::*;
    use crate::preflight::{PreflightItem, PreflightReport};

    fn rep(items: &[(&str, &str)]) -> PreflightReport {
        PreflightReport {
            overall: "warn".into(),
            items: items
                .iter()
                .map(|(id, level)| PreflightItem {
                    id: (*id).into(),
                    level: (*level).into(),
                    detail: Some("张三的AirPods".into()),
                    fix: None,
                })
                .collect(),
        }
    }

    #[test]
    fn preflight_mapping_never_forwards_device_names_and_gives_next_steps() {
        let f = preflight_findings(&rep(&[
            ("mic_perm", "bad"),
            ("virtual_mic", "ok"),
            ("output_device", "warn"),
            ("network", "unknown"),
            ("meeting_app", "info"),
            ("loopback", "warn"),
        ]));
        assert_eq!(f.len(), 4, "meeting_app/loopback 不进结论：{f:?}");
        let mic = f.iter().find(|x| x.id == "mic_perm").expect("mic");
        assert_eq!(mic.level, Level::Bad);
        assert!(mic.next.as_deref().is_some_and(|n| n.contains("系统设置")));
        assert!(f
            .iter()
            .find(|x| x.id == "virtual_mic")
            .expect("vm")
            .next
            .is_none());
        assert_eq!(
            f.iter().find(|x| x.id == "network").expect("net").level,
            Level::Unknown
        );
        let dump = format!("{f:?}");
        assert!(!dump.contains("AirPods"), "设备名不得带出：{dump}");
    }

    #[test]
    fn vmic_write_health_maps_to_levels() {
        assert_eq!(vmic_write_finding("ok").level, Level::Ok);
        assert_eq!(vmic_write_finding("stalled").level, Level::Bad);
        assert_eq!(vmic_write_finding("unavailable").level, Level::Unknown);
        assert_eq!(vmic_write_finding("???").level, Level::Unknown);
    }

    #[test]
    fn overall_collapses_unknown_into_warn() {
        assert_eq!(overall_str(Level::Unknown), "warn");
        assert_eq!(overall_str(Level::Bad), "bad");
    }

    #[test]
    fn reveal_only_accepts_own_export_files_in_allowed_dirs() {
        let d = tempfile::tempdir().expect("tmp");
        let other = tempfile::tempdir().expect("tmp2");
        let ok = d.path().join("同传箱诊断包-v0.1.0-1.zip");
        std::fs::write(&ok, b"x").expect("w");
        let wrong_name = d.path().join("passwd.zip");
        std::fs::write(&wrong_name, b"x").expect("w");
        let elsewhere = other.path().join("同传箱诊断包-v0.1.0-2.zip");
        std::fs::write(&elsewhere, b"x").expect("w");
        let allowed = vec![d.path().to_path_buf()];
        assert!(is_own_export(&ok, &allowed));
        assert!(!is_own_export(&wrong_name, &allowed));
        assert!(!is_own_export(&elsewhere, &allowed));
        assert!(
            !is_own_export(&d.path().join("同传箱诊断包-v0.1.0-9.zip"), &allowed),
            "不存在"
        );
        assert!(!is_own_export(
            &d.path().join("../x/同传箱诊断包-1.zip"),
            &allowed
        ));
    }

    #[test]
    fn diag_bundle_manifest_unchanged() {
        assert!(DiagnosticBundle::manifest().contains(&"log_stats"));
    }

    // ───────────── 本场延迟指标 ─────────────

    fn log_line(stage: &str, ms: u64) -> String {
        format!(
            r#"{{"timestamp":"2026-11-27T00:00:00Z","level":"INFO","fields":{{"message":"latency","stage":"{stage}","ms":{ms}}},"target":"ptt::speak"}}"#
        )
    }

    fn started() -> String {
        r#"{"timestamp":"2026-11-27T00:00:00Z","level":"INFO","fields":{"message":"app started"},"target":"ptt::app"}"#.to_string()
    }

    #[test]
    fn nearest_rank_matches_definition() {
        assert_eq!(nearest_rank(&[], 50), None);
        assert_eq!(nearest_rank(&[7], 95), Some(7));
        assert_eq!(nearest_rank(&[1, 2, 3, 4, 5], 50), Some(3));
        assert_eq!(nearest_rank(&[1, 2, 3, 4, 5], 95), Some(5));
        assert_eq!(
            nearest_rank(&[10, 20, 30, 40, 50, 60, 70, 80, 90, 100], 95),
            Some(100)
        );
    }

    #[test]
    fn metrics_only_count_current_session_and_keep_real_ms() {
        // 新到旧：先本场三条（最新 880），再 app started，再上一场的旧样本。
        let mut lines = vec![
            log_line(FIRST_TEXT_STAGE, 880),
            log_line(FIRST_TEXT_STAGE, 700),
            log_line(FIRST_TEXT_STAGE, 610),
            started(),
            log_line(FIRST_TEXT_STAGE, 9999),
        ];
        lines.extend((0..5).map(|_| log_line(FIRST_AUDIO_STAGE, 1500)));
        let m = parse_metrics(&lines);
        assert_eq!(m.first_text.n, 3);
        assert_eq!(m.first_text.last_ms, Some(880));
        assert_eq!(m.first_text.p50_ms, Some(700));
        assert_eq!(m.first_text.p95_ms, Some(880));
        assert_eq!(m.first_audio.n, 0, "app started 之前的旧会话不得混入");
        assert_eq!(m.first_audio.p50_ms, None);
    }

    #[test]
    fn no_samples_show_dash_not_zero() {
        let m = parse_metrics(&[log_line("latency_speak_asr_done", 120), started()]);
        for s in [&m.first_text, &m.first_translated, &m.first_audio] {
            assert_eq!(s.n, 0);
            assert_eq!(s.p50_ms, None);
            assert_eq!(s.p95_ms, None);
            assert_eq!(s.last_ms, None);
        }
        assert_eq!(m.scheme, "local");
        assert_eq!(m.direction, "speak");
    }

    #[test]
    fn fewer_than_three_samples_do_not_produce_a_conclusion() {
        let lines = vec![
            log_line(FIRST_TEXT_STAGE, 500),
            log_line(FIRST_TEXT_STAGE, 700),
            started(),
        ];
        let m = parse_metrics(&lines);
        assert_eq!(m.first_text.n, 2);
        assert_eq!(m.first_text.p50_ms, None, "少于 3 个样本不出数");
        assert_eq!(m.first_text.last_ms, Some(500));
    }

    /// 首译口径 = 第一段译文**草稿**上屏，不是定稿到达。
    /// 破坏性自检：把 `FIRST_TRANSLATED_STAGE` 改成下面的定稿阶段，本测试必须变红
    /// （`scripts/check-diag-metrics.sh` 自动做这次替换）。
    #[test]
    fn first_translated_uses_draft_not_final() {
        let mut lines = Vec::new();
        for ms in [900, 1000, 1100] {
            lines.push(log_line(FIRST_TRANSLATED_STAGE, ms));
        }
        // 同一句的定稿/翻译完成时刻：更晚得多；不得被当首译。
        for ms in [2400, 2600, 2800] {
            lines.push(log_line("latency_speak_translated", ms));
        }
        lines.push(started());
        let m = parse_metrics(&lines);
        let got = m.first_translated.p50_ms.expect("3 个草稿样本应出数");
        assert_eq!(got, 1_000, "首译取草稿上屏；定稿阶段不得计入");
        assert!(got <= 1_200, "首译预算 1200ms（草稿口径）");
        // 口径若被放宽成「定稿到达」，同一批事件会得到 2600ms —— 越界即失败。
        assert!(
            [2400, 2600, 2800].iter().all(|ms| *ms > 1_200),
            "定稿时刻须明显晚于预算，破坏性自检才有意义"
        );
    }

    #[test]
    fn reconnect_and_degrade_counts_come_from_logs() {
        let lines = vec![
            log_line("link_reconnect", 0),
            log_line("link_reconnect", 0),
            r#"{"fields":{"message":"degraded","event":"degraded","reason":"drop"},"target":"ptt::link"}"#.to_string(),
            log_line("degraded", 0),
            started(),
            log_line("link_reconnect", 0),
        ];
        let m = parse_metrics(&lines);
        assert_eq!(m.reconnects, 2);
        assert_eq!(m.degrades, 2);
    }

    // ───────────── 包型 / 计划 / 每槽来源（验收 41） ─────────────

    const PACK_MARKER: &str = r#"{ "pack": "recommended", "schema_version": 2 }"#;
    const PACK_SECRET: &str = "sk-DIAG-PACK-SECRET-abcdef";
    const PACK_TEXT: &str = "我们下周三下午三点和客户讨论报价";
    const PACK_USER: &str = "zhangsan-secret-name";

    /// 与真实清单同形状的最小 v2 清单；文件都很小，便于在临时目录里造“就绪”。
    fn pack_manifest() -> ptt_models::manifest::Manifest {
        let json = format!(
            r#"{{
                "schema_version": 2,
                "install_dir": "models",
                "models": [
                    {{ "id": "vad", "name": "vad.onnx", "delivery": "required", "purpose": "vad", "core": true, "license": {{ "id": "MIT", "notice": "vad" }}, "tiers": ["A", "B", "C"], "size_bytes": 10, "sha256": "00", "urls": {{ "github": "http://127.0.0.1:1/vad.onnx?key={PACK_SECRET}" }} }},
                    {{ "id": "asr", "name": "asr.onnx", "delivery": "required", "purpose": "asr", "core": true, "license": {{ "id": "MIT", "notice": "asr" }}, "tiers": ["A", "B", "C"], "size_bytes": 10, "sha256": "00", "urls": {{ "github": "http://127.0.0.1:1/asr.onnx" }} }},
                    {{ "id": "asr_stream", "name": "asr_stream.onnx", "purpose": "asr_stream", "license": {{ "id": "MIT", "notice": "stream" }}, "tiers": ["A", "B"], "size_bytes": 10, "sha256": "00", "urls": {{ "github": "http://127.0.0.1:1/asr_stream.onnx" }} }}
                ],
                "profiles": {{
                    "recommended": {{ "slots": {{ "vad": "vad", "asr": "asr", "asr_stream": "asr_stream" }} }},
                    "minimal": {{ "slots": {{ "vad": "vad", "asr": "asr" }} }}
                }}
            }}"#
        );
        ptt_models::manifest::Manifest::parse(&json).expect("测试清单应可解析")
    }

    fn write_model(dir: &std::path::Path, name: &str) {
        std::fs::create_dir_all(dir).expect("建模型目录");
        std::fs::write(dir.join(name), b"0123456789").expect("写模型文件");
    }

    fn recommended_resource_dir() -> tempfile::TempDir {
        let d = tempfile::tempdir().expect("临时目录");
        std::fs::create_dir_all(d.path().join(ptt_models::roots::BUNDLE_SUBDIR))
            .expect("建 models");
        std::fs::write(d.path().join(ptt_models::roots::PACK_MARKER), PACK_MARKER)
            .expect("写包标记");
        d
    }

    fn dump_section(sec: &Section) -> String {
        let mut out = sec.title.clone();
        for (k, v) in &sec.rows {
            out.push_str(&format!("\n{k}: {v}"));
        }
        out
    }

    // 验收 41：推荐包 = 包型 recommended、每槽 bundled、随包文件就地探测为 ready。
    #[test]
    fn recommended_pack_reports_bundled_slots_and_ready_status() {
        let res = recommended_resource_dir();
        let bundled = res.path().join(ptt_models::roots::BUNDLE_SUBDIR);
        for name in ["vad.onnx", "asr.onnx", "asr_stream.onnx"] {
            write_model(&bundled, name);
        }
        let user = tempfile::tempdir().expect("user");
        let roots = ptt_models::roots::ModelRoots::with_resource_dir(user.path(), Some(res.path()));

        let facts = pack_plan_facts(
            &roots,
            &pack_manifest(),
            &PlanSelection::Profile(PlanName::Recommended),
            "aarch64",
            Some("A"),
            None,
        );
        assert_eq!(facts.pack, PackTypeDto::Recommended);
        assert_eq!(facts.plan, PlanNameDto::Recommended);
        assert_eq!(
            facts
                .slots
                .iter()
                .map(|s| (
                    s.slot.as_str(),
                    s.model_id.as_str(),
                    s.origin.as_str(),
                    s.status.as_str()
                ))
                .collect::<Vec<_>>(),
            vec![
                ("vad", "vad", "bundled", "ready"),
                ("asr", "asr", "bundled", "ready"),
                ("asr_stream", "asr_stream", "bundled", "ready"),
            ]
        );
    }

    // 验收 3/24：最小包同计划、来源为 user；文件就绪不改变来源。
    #[test]
    fn minimal_pack_reports_user_slots() {
        let user = tempfile::tempdir().expect("user");
        for name in ["vad.onnx", "asr.onnx", "asr_stream.onnx"] {
            write_model(user.path(), name);
        }
        let roots = ptt_models::roots::ModelRoots::new(user.path());
        let facts = pack_plan_facts(
            &roots,
            &pack_manifest(),
            &PlanSelection::Profile(PlanName::Recommended),
            "aarch64",
            Some("A"),
            None,
        );
        assert_eq!(facts.pack, PackTypeDto::Minimal);
        assert_eq!(facts.plan, PlanNameDto::Recommended);
        assert!(facts
            .slots
            .iter()
            .all(|s| s.origin == PlanSlotOriginDto::User));
        assert!(facts
            .slots
            .iter()
            .all(|s| s.status == PlanSlotStatusDto::Ready));
    }

    // 计划名来自实际选择：最小计划只报两个核心槽，不硬编码 recommended。
    #[test]
    fn minimal_selection_is_reported_as_minimal_plan() {
        let user = tempfile::tempdir().expect("user");
        for name in ["vad.onnx", "asr.onnx", "asr_stream.onnx"] {
            write_model(user.path(), name);
        }
        let roots = ptt_models::roots::ModelRoots::new(user.path());
        let facts = pack_plan_facts(
            &roots,
            &pack_manifest(),
            &PlanSelection::Profile(PlanName::Minimal),
            "aarch64",
            Some("A"),
            None,
        );
        assert_eq!(facts.pack, PackTypeDto::Minimal);
        assert_eq!(facts.plan, PlanNameDto::Minimal);
        assert_eq!(
            facts
                .slots
                .iter()
                .map(|s| s.slot.as_str())
                .collect::<Vec<_>>(),
            vec!["vad", "asr"]
        );
    }

    // 20b：最小包的持久化计划由 `models.plan` 决定；计划名与槽不能再固定 recommended。
    #[test]
    fn persisted_minimal_plan_drives_pack_plan_facts() {
        let cfg = crate::composition::config_svc::ConfigService::memory();
        cfg.set_patch(&serde_json::json!({"models": {"plan": "minimal"}}))
            .expect("写计划");
        let user = tempfile::tempdir().expect("user");
        for name in ["vad.onnx", "asr.onnx", "asr_stream.onnx"] {
            write_model(user.path(), name);
        }
        let roots = ptt_models::roots::ModelRoots::new(user.path());
        let manifest = pack_manifest();
        let selection = current_selection(&cfg.get(), &manifest, &roots);
        let facts = pack_plan_facts(&roots, &manifest, &selection, "aarch64", Some("A"), None);
        assert_eq!(facts.pack, PackTypeDto::Minimal);
        assert_eq!(facts.plan, PlanNameDto::Minimal);
        assert_eq!(
            facts
                .slots
                .iter()
                .map(|s| s.slot.as_str())
                .collect::<Vec<_>>(),
            vec!["vad", "asr"]
        );
    }

    // 20b：自定义计划同样从 config 读槽；计划名报 custom。
    #[test]
    fn persisted_custom_plan_drives_slots() {
        let cfg = crate::composition::config_svc::ConfigService::memory();
        cfg.set_patch(&serde_json::json!({
            "models": {"plan": "custom", "slots": {"vad": "vad", "asr": "asr"}}
        }))
        .expect("写自定义计划");
        let user = tempfile::tempdir().expect("user");
        for name in ["vad.onnx", "asr.onnx"] {
            write_model(user.path(), name);
        }
        let roots = ptt_models::roots::ModelRoots::new(user.path());
        let manifest = pack_manifest();
        let selection = current_selection(&cfg.get(), &manifest, &roots);
        let facts = pack_plan_facts(&roots, &manifest, &selection, "aarch64", Some("A"), None);
        assert_eq!(facts.plan, PlanNameDto::Custom);
        assert_eq!(
            facts
                .slots
                .iter()
                .map(|s| s.slot.as_str())
                .collect::<Vec<_>>(),
            vec!["vad", "asr"]
        );
    }

    // 20b：推荐包即使配置写了 minimal，也固定解析 recommended。
    #[test]
    fn recommended_pack_stays_recommended_regardless_of_stored_plan() {
        let res = recommended_resource_dir();
        let bundled = res.path().join(ptt_models::roots::BUNDLE_SUBDIR);
        for name in ["vad.onnx", "asr.onnx", "asr_stream.onnx"] {
            write_model(&bundled, name);
        }
        let user = tempfile::tempdir().expect("user");
        let roots = ptt_models::roots::ModelRoots::with_resource_dir(user.path(), Some(res.path()));
        let cfg = crate::composition::config_svc::ConfigService::memory();
        cfg.set_patch(&serde_json::json!({"models": {"plan": "minimal"}}))
            .expect("写计划");
        let manifest = pack_manifest();
        let selection = current_selection(&cfg.get(), &manifest, &roots);
        let facts = pack_plan_facts(&roots, &manifest, &selection, "aarch64", Some("A"), None);
        assert_eq!(facts.pack, PackTypeDto::Recommended);
        assert_eq!(facts.plan, PlanNameDto::Recommended);
        assert_eq!(facts.slots.len(), 3);
        assert!(facts
            .slots
            .iter()
            .all(|s| s.origin == PlanSlotOriginDto::Bundled));
    }

    // 20b：诊断的“必需项”= 当前计划成员（哈希只做这些），不是清单里的全部 required。
    #[test]
    fn diagnostics_hash_set_is_the_persisted_plan_members() {
        let cfg = crate::composition::config_svc::ConfigService::memory();
        cfg.set_patch(&serde_json::json!({"models": {"plan": "minimal"}}))
            .expect("写计划");
        let user = tempfile::tempdir().expect("user");
        let roots = ptt_models::roots::ModelRoots::new(user.path());
        let manifest = pack_manifest();
        let selection = current_selection(&cfg.get(), &manifest, &roots);
        let members = selection_members(&manifest, &selection);
        assert!(members.contains("vad"));
        assert!(members.contains("asr"));
        assert!(
            !members.contains("asr_stream"),
            "最小计划不含流式识别，不应进入哈希校验集"
        );
    }

    // 验收 7：标记在但资源目录不可读 = packbroken；不降级、不当成 bundled。
    #[test]
    fn broken_pack_is_reported_as_packbroken() {
        let res = tempfile::tempdir().expect("res");
        std::fs::write(res.path().join(ptt_models::roots::PACK_MARKER), PACK_MARKER)
            .expect("写标记");
        let user = tempfile::tempdir().expect("user");
        let roots = ptt_models::roots::ModelRoots::with_resource_dir(user.path(), Some(res.path()));
        let facts = pack_plan_facts(
            &roots,
            &pack_manifest(),
            &PlanSelection::Profile(PlanName::Recommended),
            "aarch64",
            Some("A"),
            None,
        );
        assert_eq!(facts.pack, PackTypeDto::PackBroken);
        assert!(facts
            .slots
            .iter()
            .all(|s| s.origin == PlanSlotOriginDto::User));
        assert!(facts
            .slots
            .iter()
            .all(|s| s.status == PlanSlotStatusDto::Missing));
    }

    // 验收 7 / spec §10：推荐包删了成员要单独报“安装包不完整”，不静默降级。
    #[test]
    fn recommended_pack_member_missing_is_reported_as_incomplete() {
        let slot = |status| PackPlanSlotDto {
            slot: "asr_stream".into(),
            model_id: "asr_stream".into(),
            origin: PlanSlotOriginDto::Bundled,
            status,
        };
        let facts = PackPlanDto {
            pack: PackTypeDto::Recommended,
            plan: PlanNameDto::Recommended,
            slots: vec![
                slot(PlanSlotStatusDto::Ready),
                slot(PlanSlotStatusDto::Missing),
            ],
        };
        let f = pack_incomplete_finding(&facts).expect("应报安装包不完整");
        assert_eq!(f.id, "pack_incomplete");
        assert_eq!(f.level, Level::Warn);
        assert!(f.detail.contains("asr_stream"), "{:?}", f.detail);
        assert!(
            !f.detail.contains('/') && !f.detail.contains('\\'),
            "{:?}",
            f.detail
        );

        let ready = PackPlanDto {
            pack: PackTypeDto::Recommended,
            plan: PlanNameDto::Recommended,
            slots: vec![slot(PlanSlotStatusDto::Ready)],
        };
        assert!(pack_incomplete_finding(&ready).is_none(), "齐全不报");
        let minimal = PackPlanDto {
            pack: PackTypeDto::Minimal,
            plan: PlanNameDto::Recommended,
            slots: vec![slot(PlanSlotStatusDto::Missing)],
        };
        assert!(pack_incomplete_finding(&minimal).is_none(), "最小包不报");
    }

    // 验收 41 / 隐私红线：这一节只放清单 id 与固定枚举，不出现绝对路径、URL key、文件内容或识别文本。
    #[test]
    fn pack_plan_section_never_leaks_paths_url_keys_or_text() {
        let user = tempfile::tempdir().expect("user");
        let root = user.path().join(PACK_USER);
        for name in ["vad.onnx", "asr.onnx", "asr_stream.onnx"] {
            write_model(&root, name);
        }
        // 诱饵文件：报告不得读取/导出文件内容。
        std::fs::write(root.join("secret.txt"), PACK_SECRET).expect("写诱饵");
        std::fs::write(root.join("meeting.txt"), PACK_TEXT).expect("写诱饵");
        let roots = ptt_models::roots::ModelRoots::new(&root);

        let facts = pack_plan_facts(
            &roots,
            &pack_manifest(),
            &PlanSelection::Profile(PlanName::Recommended),
            "aarch64",
            Some("A"),
            None,
        );
        let dump = dump_section(&pack_plan_section(&facts));
        for bad in [
            PACK_USER,
            "/Users/",
            "\\",
            PACK_SECRET,
            "http://",
            PACK_TEXT,
        ] {
            assert!(!dump.contains(bad), "包/计划节泄露 {bad:?}：\n{dump}");
        }
        assert!(dump.contains("安装包类型"));
        assert!(dump.contains("模型计划"));
        assert!(dump.contains("来源 user"));
        assert!(dump.contains("状态 ready"));
    }

    // 清单读不出来时给 unknown，不 panic、不编造槽。
    #[test]
    fn invalid_manifest_degrades_to_unknown_plan_without_panicking() {
        let user = tempfile::tempdir().expect("user");
        let roots = ptt_models::roots::ModelRoots::new(user.path());
        let facts = pack_plan_facts(
            &roots,
            &ptt_models::manifest::Manifest::empty(),
            &PlanSelection::Profile(PlanName::Recommended),
            "aarch64",
            Some("A"),
            None,
        );
        assert_eq!(facts.pack, PackTypeDto::Minimal);
        assert_eq!(facts.plan, PlanNameDto::Unknown);
        assert!(facts.slots.is_empty());
        let dump = dump_section(&pack_plan_section(&facts));
        assert!(dump.contains("未知"), "{dump}");
    }
}
