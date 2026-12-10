//! “自动选择与覆盖”页的三个只读/复位命令（P3 缺的后端）：`capability_report`、`audio_devices_list`、`translate_route_reset`。
//! 契约见 spec/ipc.md「自动选择与覆盖命令」。薄转发：判档纯逻辑在 `ptt_capability`，设备判定在
//! `speak::vmic::{pick_headphone_target, headphone_reject_reason}`，路由复位在 `ptt_translate::LlmRouter::switch_to_primary`。
//!
//! 档位为何此前恒为 `None`：全仓没有任何代码计算或保存档位（`Snapshot.tier` 写死 `None`，`bench_run` 只把预计档位
//! 返给向导就丢了，`state.json` 里也从未写过 `tier`），而模型过滤、恢复推荐都去读它。现在改为**按需计算**：
//! 硬件读一次缓存（`OnceLock`），档位 = 设置里手动指定（`perf.tier_override`）优先，否则 `hardware_check` 的预计档位。
//! 预计档位不落盘（只由硬件决定、毫秒级可重算）；V2-8b 起真实基准结果由 `bench_run` 写 `state.json benchmark`，本命令只读缓存（`measured=true` ⇔ 缓存可用，30 天 TTL/硬件变失效）。

use std::sync::OnceLock;

use ptt_capability::wizard_steps::{hardware_check, CheckOutcome};
#[cfg(test)]
use ptt_capability::RerunReason;
use ptt_capability::{
    assess_cache, classify, recognition_ok, tier_perf_defaults, BenchRecord, CacheView, Chip,
    DiarLevel, HardwareInfo, Metric, Tier, TierDecision, TierOverride, TierRules,
};
use ptt_core::Config;
use ptt_platform::device_events::DeviceInventory;
use ptt_platform::{AudioDevice, DeviceId};
use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::State;

use crate::ipc::{AppErrorDto, AppState, Res};
use crate::speak::vmic::{headphone_reject_reason, pick_headphone_target};

// ───────────── capability_report ─────────────

/// 该档位的推荐值（与 `tier_defaults.<档>` 一致）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct PerfDefaultsDto {
    /// `high` | `mid` | `low` | `off`
    pub diarization: String,
    pub draft_asr: bool,
    pub context_turns: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct CapabilityReportDto {
    /// `A` | `B` | `C`；系统版本太低或读不到硬件时为空
    pub tier: Option<String>,
    /// `auto` 程序按硬件判的 | `override` 用户在设置里指定的 | `unknown` 没法判断
    pub tier_source: String,
    /// 白话原因（每条一句），可直接显示
    pub reasons: Vec<String>,
    /// 是否有可用的真实基准结果（`state.json benchmark`，硬件没变且 ≤30 天）；没有 = 只按硬件预计
    pub measured: bool,
    pub perf_defaults: Option<PerfDefaultsDto>,
    /// `apple_silicon` | `intel`
    pub chip: String,
    /// 内存 GB（1 位小数）
    pub mem_gb: f64,
    /// 系统版本串（如 `15.1.1`），读不到为空
    pub os: Option<String>,
    /// 基准结束时仍可用内存（GB）；仅 `measured` 时有
    pub headroom_gb: Option<f64>,
    /// 该不该重跑基准：`never` | `expired` | `hardware_changed` | `incomplete`；不需要为空
    pub rerun_reason: Option<String>,
    /// 缓存距今整天数（有可用缓存时）
    pub measured_age_days: Option<u32>,
    /// 翻译接口响应档位：`fast` | `normal` | `slow`（本进程最近一次成功测试连接；无则省略，N-1119）
    #[specta(optional)]
    pub translate_response: Option<String>,
    /// 该次成功测试的首 token 实测毫秒数（无实测则省略，不填估算值）
    #[specta(optional)]
    pub translate_first_token_ms: Option<u32>,
}

/// 把首 token 实测值写进报告（N-1119）：`None` = 没测过/最近一次失败，两个字段都省略。
pub(crate) fn apply_translate_probe(dto: &mut CapabilityReportDto, first_token_ms: Option<u32>) {
    dto.translate_first_token_ms = first_token_ms;
    dto.translate_response = first_token_ms
        .map(|ms| ptt_translate::conn_test::response_grade(u64::from(ms)).to_string());
}

/// 读本机硬件（阻塞，进程内只读一次）。
pub(crate) fn hardware() -> &'static (HardwareInfo, Option<String>) {
    static HW: OnceLock<(HardwareInfo, Option<String>)> = OnceLock::new();
    HW.get_or_init(crate::ipc_wizard::read_hardware)
}

fn tier_str(t: Tier) -> String {
    t.as_str().to_string()
}

/// 预计档位的白话原因（纯函数，便于测试）。
fn expected_reasons(hw: &HardwareInfo, rules: &TierRules, tier: Tier) -> Vec<String> {
    let gb = hw.ram_gb();
    let mut v = Vec::new();
    match tier {
        Tier::C if hw.chip == Chip::Intel => {
            v.push("这台电脑是 Intel 芯片，保守按 C 档处理。".to_string())
        }
        Tier::C => v.push(format!(
            "内存约 {gb:.0}GB，低于 {:.0}GB，按 C 档处理。",
            rules.mem_min_gb
        )),
        Tier::B => v.push(format!(
            "内存约 {gb:.0}GB，不到 {:.0}GB，最高判到 B 档。",
            rules.mem_a_gb
        )),
        Tier::A => v.push(format!("Apple 芯片，内存约 {gb:.0}GB，够用。")),
    }
    v.push("还没做真实自检，这是按电脑配置预计的档位。".to_string());
    // P3-v2-09-5：硬件信息每次启动只读一次，运行中换配置不会刷新。
    v.push("电脑配置只在应用启动时读取一次；升级内存或系统后请重启应用再看。".to_string());
    v
}

fn diar_str(d: DiarLevel) -> &'static str {
    match d {
        DiarLevel::High => "high",
        DiarLevel::Mid => "mid",
        DiarLevel::Low => "low",
        DiarLevel::Off => "off",
    }
}

/// `draft_asr`：`Some(x)` = 实测的识别相关判断（只看识别 RTF/CPU/内存，与克隆无关）；`None` = 跟档位表。
fn perf_defaults_of(
    tier: Tier,
    measured: bool,
    kokoro_slow: bool,
    draft_asr: Option<bool>,
) -> PerfDefaultsDto {
    let p = tier_perf_defaults(tier, kokoro_slow);
    let _ = measured;
    PerfDefaultsDto {
        diarization: diar_str(p.diarization).to_string(),
        draft_asr: draft_asr.unwrap_or(p.draft_asr),
        context_turns: u32::from(p.context_turns),
    }
}

/// 实测原因 → 白话句（纯函数；不含数字之外的内部名词）。
fn measured_reasons(d: &TierDecision, tier: Tier) -> Vec<String> {
    let mut v = vec![format!("已在这台电脑上实测，按 {} 档设置。", tier.as_str())];
    for r in &d.reasons {
        let m = |x: Option<f64>, f: &dyn Fn(f64) -> String| {
            x.map_or_else(|| "这一项没能测出来，按最慢处理。".to_string(), f)
        };
        v.push(match r.metric {
            Metric::Memory => format!(
                "内存约 {:.0}GB，不到 {:.0}GB。",
                r.measured.unwrap_or(0.0),
                r.threshold.unwrap_or(0.0)
            ),
            Metric::CpuPeak => m(r.measured, &|x| {
                format!("同时识别和区分说话人时，处理器占用到了 {:.0}%。", x * 100.0)
            }),
            Metric::AsrRtf => m(r.measured, &|x| {
                format!("语音识别偏慢（处理 1 秒声音要 {x:.2} 秒）。")
            }),
            Metric::ChipNotArm64 => "这台电脑是 Intel 芯片，最高按 B 档处理。".to_string(),
        });
    }
    v
}

/// 硬件信息 + 手动覆盖 + 基准缓存 → 页面数据。纯函数。
/// 缓存可用（`assess_cache`）且没手动覆盖 → 用 `classify` 的实测档位；手动覆盖仍优先（Intel 上手动 A 夹到 B）。
pub(crate) fn build_capability_report_full(
    hw: &HardwareInfo,
    os_raw: Option<&str>,
    rules: &TierRules,
    override_raw: Option<&str>,
    cache: &CacheView,
) -> CapabilityReportDto {
    let (rec, age, rerun) = match cache {
        CacheView::Usable {
            record,
            age_days,
            rerun,
        } => (Some(record), Some(*age_days), *rerun),
        CacheView::Unusable(r) => (None, None, Some(*r)),
    };
    let measured = rec.is_some();
    let kokoro_slow = rec
        .and_then(|r| r.bench.kokoro_s)
        .is_some_and(|k| k > rules.kokoro_slow_s);
    let mut dto = CapabilityReportDto {
        tier: None,
        tier_source: "unknown".into(),
        reasons: Vec::new(),
        measured,
        perf_defaults: None,
        chip: match hw.chip {
            Chip::AppleSilicon => "apple_silicon",
            Chip::Intel => "intel",
        }
        .into(),
        mem_gb: (hw.ram_gb() * 10.0).round() / 10.0,
        os: os_raw.map(str::to_string),
        headroom_gb: rec.and_then(|r| r.headroom_gb),
        rerun_reason: rerun.map(|r| r.as_str().to_string()),
        measured_age_days: age,
        translate_response: None,
        translate_first_token_ms: None,
    };
    if let TierOverride::Tier(t) = override_raw.map_or(TierOverride::Auto, TierOverride::parse) {
        let t = if t == Tier::A && hw.chip == Chip::Intel {
            Tier::B
        } else {
            t
        };
        dto.tier = Some(tier_str(t));
        dto.tier_source = "override".into();
        dto.reasons = vec![format!("你在设置里手动指定了 {} 档。", t.as_str())];
        dto.perf_defaults = Some(perf_defaults_of(t, measured, kokoro_slow, None));
        return dto;
    }
    match hardware_check(hw, rules) {
        (CheckOutcome::Passed, Some(expected)) => {
            let (t, reasons) = match rec {
                Some(r) => {
                    let mut d = classify(hw, Some(&r.bench), rules);
                    if hw.chip == Chip::Intel && d.tier == Tier::A {
                        d.tier = Tier::B; // Intel 永不判“充裕”
                    }
                    let reasons = measured_reasons(&d, d.tier);
                    (d.tier, reasons)
                }
                None => (expected, expected_reasons(hw, rules, expected)),
            };
            dto.tier = Some(tier_str(t));
            dto.tier_source = "auto".into();
            dto.reasons = reasons;
            let draft = rec.map(|r| recognition_ok(hw, Some(&r.bench), rules));
            dto.perf_defaults = Some(perf_defaults_of(t, measured, kokoro_slow, draft));
        }
        (CheckOutcome::OsUnsupported, _) => {
            // spec/ipc/05a：系统 <15.0 → tier 空、unknown。先于任何缓存/classify 返回，
            // 避免把没在低系统上跑过的基准缓存标成 measured。
            dto.measured = false;
            dto.headroom_gb = None;
            dto.reasons = vec!["macOS 版本低于 15.0，没法判断档位，请先升级系统。".into()];
        }
        _ => {
            dto.measured = false;
            dto.headroom_gb = None;
            dto.reasons = vec!["读不到这台电脑的配置，暂时没法判断档位。".into()];
        }
    }
    dto
}

/// 没有基准缓存时的回答（只按硬件预计）；`clone_policy` 与旧单测用。
#[cfg(test)]
pub(crate) fn build_capability_report(
    hw: &HardwareInfo,
    rules: &TierRules,
    override_raw: Option<&str>,
) -> CapabilityReportDto {
    build_capability_report_full(
        hw,
        None,
        rules,
        override_raw,
        &CacheView::Unusable(RerunReason::Never),
    )
}

/// 带基准缓存的判档（V2-8b）：缓存可用（30 天内、硬件没变）→ `classify` 实测档位；否则硬件预计档位。
/// `get_snapshot.tier` / `models_status` / `clone_policy` / 恢复推荐都走这里，与 `capability_report` 同一份逻辑。
pub(crate) fn build_capability_report_cached(
    hw: &HardwareInfo,
    rules: &TierRules,
    override_raw: Option<&str>,
    rec: Option<&BenchRecord>,
    now_ms: u64,
) -> CapabilityReportDto {
    build_capability_report_full(
        hw,
        None,
        rules,
        override_raw,
        &assess_cache(rec, hw, now_ms),
    )
}

fn now_ms_u64() -> u64 {
    u64::try_from(crate::ipc::now_ms()).unwrap_or(0)
}

/// 程序自己判到的档位（不含手动覆盖）：有可用基准缓存取实测，否则硬件预计。判断不了返回 `None`。
pub(crate) fn detected_tier(cfg: &Config, rec: Option<&BenchRecord>) -> Option<String> {
    let (hw, _) = hardware();
    build_capability_report_cached(hw, &TierRules::from_config(cfg), None, rec, now_ms_u64()).tier
}

/// 当前生效档位：手动覆盖（A/B/C）优先，否则程序检测到的（实测优先）；都没有则 `None`。
pub(crate) fn effective_tier(cfg: &Config, rec: Option<&BenchRecord>) -> Option<String> {
    match cfg.get_str("perf.tier_override") {
        Some(t @ ("A" | "B" | "C")) => Some(t.to_string()),
        _ => detected_tier(cfg, rec),
    }
}

#[tauri::command]
#[specta::specta]
pub async fn capability_report(state: State<'_, AppState>) -> Res<CapabilityReportDto> {
    let cfg = state.services().config.get();
    let rules = TierRules::from_config(&cfg);
    let ov = cfg.get_str("perf.tier_override").map(str::to_string);
    // 只读缓存：本命令不跑基准、不写文件（自动触发路径也只能读这里）。
    let cached = state.services().bench.cached();
    let now = u64::try_from(crate::ipc::now_ms()).unwrap_or(0);
    // 首次读硬件会碰系统接口：放阻塞线程。
    let mut r = tauri::async_runtime::spawn_blocking(move || {
        let (hw, os_raw) = hardware();
        let view = assess_cache(cached.as_ref(), hw, now);
        build_capability_report_full(hw, os_raw.as_deref(), &rules, ov.as_deref(), &view)
    })
    .await
    .map_err(|_| ptt_core::AppError::internal("capability_report_join"))?;
    apply_translate_probe(&mut r, state.services().translate_probe.last_ms());
    tracing::info!(target: "ptt::app", event = %r.tier_source, stage = ?r.tier, "capability_report");
    Ok(r)
}

// ───────────── audio_devices_list ─────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct AudioDeviceDto {
    pub id: String,
    pub uid: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct RejectedDeviceDto {
    pub id: String,
    pub name: String,
    /// 白话原因
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SelfMonitorDto {
    /// 现在能不能开自听：实际播放目标（`devices.tts_out`，未指定跟随系统默认）是耳机类才为 true。
    pub allowed: bool,
    /// 不能开时的原因码：`output_speaker`（外放）/ `output_unavailable`（没有可用输出）；能开时为 None。
    pub reason: Option<String>,
}

/// 设备设反提醒（票 71）：只报「读得到、且明确反常识」的组合；读不到/判不准不返回。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct DeviceWarningDto {
    /// `system_output_is_virtual` | `system_input_is_virtual`
    pub code: String,
    /// 前端 `parseAction` 认识的动作串：输出问题为 `open_settings:sound_output`（声音 → 输出），
    /// 输入问题为 `open_settings:sound_input`（声音 → 输入）。
    pub action: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct AudioDevicesDto {
    pub inputs: Vec<AudioDeviceDto>,
    /// 可以当“自己耳机”的输出设备（不含被拒的）
    pub outputs: Vec<AudioDeviceDto>,
    /// 旁听朗读 / 自听监听自动选中的设备（系统默认输出；默认输出被拒或没有时为空）
    pub auto_selected_output: Option<AudioDeviceDto>,
    pub rejected: Vec<RejectedDeviceDto>,
    /// 自听（`speak.self_monitor`）的设备守卫结果（N-1166）：设置页据此置灰开关并显示原因。
    pub self_monitor: SelfMonitorDto,
    /// 设备设反提醒（票 71）：只有读到明确反常识组合时才有；读不到不返回（宁可不提示）。
    #[specta(optional)]
    pub warnings: Option<Vec<DeviceWarningDto>>,
}

fn dev_dto(d: &AudioDevice) -> AudioDeviceDto {
    AudioDeviceDto {
        id: d.id.0.clone(),
        uid: d.uid.clone(),
        name: d.name.clone(),
    }
}

fn reject_text(code: &str) -> &'static str {
    match code {
        "is_vmic" => "这是你的虚拟麦克风，选它会让对方听到朗读。",
        "transport" => "是虚拟或聚合设备，声音可能被送进会议。",
        _ => "名字像虚拟声卡（如 BlackHole），选它可能让对方听到。",
    }
}

/// 设备设反提醒的出口：只跳转系统声音设置，不替用户改设备。
/// 输出问题指向“声音 → 输出”，输入问题指向“声音 → 输入”（各修各的，票 03）。
const WARNING_ACTION_SOUND_OUTPUT: &str = "open_settings:sound_output";
const WARNING_ACTION_SOUND_INPUT: &str = "open_settings:sound_input";

/// 某个“默认设备”是否落到虚拟/聚合设备上（含同传箱麦克风）。解析不到设备 = false（判不出来不报）。
fn default_is_virtual(
    inv: &DeviceInventory,
    id: &Option<DeviceId>,
    vmic: Option<&DeviceId>,
) -> bool {
    id.as_ref()
        .and_then(|id| inv.devices.iter().find(|d| &d.id == id))
        .is_some_and(|d| headphone_reject_reason(d, vmic).is_some())
}

/// 设备设反提醒（票 71，纯函数）：系统默认输出 / 输入落在虚拟/聚合设备上时各给一条。
/// 只读系统默认值；会议软件自己选了哪个设备读不到，所以不假装判断。读不到设备/类型判不准 → 不返回。
pub(crate) fn device_warnings(
    inv: &DeviceInventory,
    vmic: Option<&DeviceId>,
) -> Vec<DeviceWarningDto> {
    let mut out = Vec::new();
    if default_is_virtual(inv, &inv.default_output, vmic) {
        out.push(DeviceWarningDto {
            code: "system_output_is_virtual".to_string(),
            action: WARNING_ACTION_SOUND_OUTPUT.to_string(),
        });
    }
    if default_is_virtual(inv, &inv.default_input, vmic) {
        out.push(DeviceWarningDto {
            code: "system_input_is_virtual".to_string(),
            action: WARNING_ACTION_SOUND_INPUT.to_string(),
        });
    }
    out
}

/// 设备清单 → 页面数据。纯函数；判定复用 `headphone_reject_reason` / `pick_headphone_target`。
pub(crate) fn build_audio_devices(
    inv: Option<DeviceInventory>,
    vmic: Option<DeviceId>,
    preferred: Option<&crate::speak::vmic::PreferredOutput>,
) -> Result<AudioDevicesDto, AppErrorDto> {
    let inv = inv.ok_or_else(|| {
        AppErrorDto::rejected(
            "devices_unavailable",
            "读不到系统的声音设备，请检查「系统设置 → 声音」后再试。",
        )
    })?;
    // 设备设反提醒（票 71）：先算，后面 `vmic` 会被移交给 `pick_headphone_target`。
    let warnings = device_warnings(&inv, vmic.as_ref());
    // 自听守卫（N-1166）：与实际播放目标同一条判定（偏好优先、否则系统默认；必须是耳机类）。
    let self_monitor = match crate::speak::vmic::self_monitor_target(
        inv.default_output.clone(),
        &inv.devices,
        preferred,
    ) {
        Ok(_) => SelfMonitorDto {
            allowed: true,
            reason: None,
        },
        Err(block) => SelfMonitorDto {
            allowed: false,
            reason: Some(block.code().to_string()),
        },
    };
    let mut out = AudioDevicesDto {
        inputs: Vec::new(),
        outputs: Vec::new(),
        auto_selected_output: None,
        rejected: Vec::new(),
        self_monitor,
        warnings: (!warnings.is_empty()).then_some(warnings),
    };
    for d in &inv.devices {
        // 双工设备（BlackHole、蓝牙耳机、USB 声卡）同时有输入流与输出流：两边都要出现。
        if d.is_input {
            out.inputs.push(dev_dto(d));
        }
        if d.is_output {
            if let Some(code) = headphone_reject_reason(d, vmic.as_ref()) {
                out.rejected.push(RejectedDeviceDto {
                    id: d.id.0.clone(),
                    name: d.name.clone(),
                    reason: reject_text(code).to_string(),
                });
            } else {
                out.outputs.push(dev_dto(d));
            }
        }
    }
    // `auto_selected_output` 只表示"跟随系统默认时会被选中的设备"（未指定 `devices.tts_out` 的口径）；
    // 指定了偏好时实际打开由耳机写入端按 UID 优先/名称回落解析，不受这里影响。
    out.auto_selected_output = pick_headphone_target(inv.default_output, &inv.devices, vmic, None)
        .ok()
        .and_then(|t| inv.devices.iter().find(|d| d.id == t.id).map(dev_dto));
    Ok(out)
}

#[tauri::command]
#[specta::specta]
pub async fn audio_devices_list(state: State<'_, AppState>) -> Res<AudioDevicesDto> {
    // 自听守卫要按当前偏好（`devices.tts_out_uid` / `devices.tts_out`）算实际播放目标（N-1166）。
    let preferred =
        crate::composition::platform_events::preferred_tts_out(&state.services().config.get());
    // CoreAudio 查询是阻塞调用。
    let (inv, vmic) = tauri::async_runtime::spawn_blocking(|| {
        (
            crate::platform::audio_inventory(),
            crate::platform::services().vmic.device(),
        )
    })
    .await
    .map_err(|_| ptt_core::AppError::internal("audio_devices_join"))?;
    let r = build_audio_devices(inv, vmic, Some(&preferred))?;
    tracing::info!(target: "ptt::app", count = r.outputs.len(), "audio_devices_list");
    Ok(r)
}

// ───────────── mic_routing_facts（v1 卡 05） ─────────────

/// 应用麦克风事实的一行（只读）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct AppMicRouteDto {
    pub name: String,
    /// `virtual` | `other` | `idle` | `unknown`
    pub state: String,
    /// `other` 时的可显示设备名；其余状态为空。
    #[specta(optional)]
    pub device: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct MicRoutingFactsDto {
    /// false = 系统级读不到（界面整块降级），不是「没有应用」。
    pub readable: bool,
    pub apps: Vec<AppMicRouteDto>,
}

/// 平台读数 → 页面数据。读不到是成功返回的降级事实（`readable=false`），不是 IPC 错误。
pub fn build_mic_routing(
    routes: ptt_platform::PResult<Vec<ptt_platform::AppMicRoute>>,
) -> MicRoutingFactsDto {
    use ptt_platform::AppMicState;
    match routes {
        Ok(routes) => MicRoutingFactsDto {
            readable: true,
            apps: routes
                .into_iter()
                .map(|r| {
                    let (state, device) = match r.state {
                        AppMicState::Virtual => ("virtual", None),
                        AppMicState::Other { device } => ("other", Some(device)),
                        AppMicState::Idle => ("idle", None),
                        AppMicState::Unknown => ("unknown", None),
                    };
                    AppMicRouteDto {
                        name: r.app_name,
                        state: state.to_string(),
                        device,
                    }
                })
                .collect(),
        },
        Err(_) => MicRoutingFactsDto {
            readable: false,
            apps: Vec::new(),
        },
    }
}

#[tauri::command]
#[specta::specta]
pub async fn mic_routing_facts() -> Res<MicRoutingFactsDto> {
    // CoreAudio / NSWorkspace 查询是阻塞调用。
    let routes = tauri::async_runtime::spawn_blocking(|| {
        crate::platform::services().mic_routing.app_mic_routes()
    })
    .await
    .map_err(|_| ptt_core::AppError::internal("mic_routing_join"))?;
    Ok(build_mic_routing(routes))
}

// ───────────── system_audio_apps（v1 卡 06） ─────────────

/// 此刻正在出声的一个应用（只读）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct AudibleAppDto {
    pub name: String,
    pub bundle_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SystemAudioAppsDto {
    /// false = 系统级读不到（界面整块降级），不是「没有应用在出声」。
    pub readable: bool,
    pub apps: Vec<AudibleAppDto>,
}

/// 平台读数 → 页面数据。读不到是成功返回的降级事实（`readable=false`），不是 IPC 错误。
pub fn build_system_audio_apps(
    apps: ptt_platform::PResult<Vec<ptt_platform::output_apps::AudibleApp>>,
) -> SystemAudioAppsDto {
    match apps {
        Ok(apps) => SystemAudioAppsDto {
            readable: true,
            apps: apps
                .into_iter()
                .map(|a| AudibleAppDto {
                    name: a.name,
                    bundle_id: a.bundle_id,
                })
                .collect(),
        },
        Err(_) => SystemAudioAppsDto {
            readable: false,
            apps: Vec::new(),
        },
    }
}

#[tauri::command]
#[specta::specta]
pub async fn system_audio_apps() -> Res<SystemAudioAppsDto> {
    // CoreAudio / NSWorkspace 查询是阻塞调用。
    let apps = tauri::async_runtime::spawn_blocking(|| {
        crate::platform::services().output_apps.audible_apps()
    })
    .await
    .map_err(|_| ptt_core::AppError::internal("system_audio_apps_join"))?;
    Ok(build_system_audio_apps(apps))
}

// ───────────── get_tap_caps（AC-01） ─────────────

/// 系统声音 tap 的声道探测结果（只读事实，三态）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum TapCapsDto {
    /// 还没探测过（冷启动 / 设备变更后旧结论作废）：设置页显示「检测中」并触发一次轻量探测。
    Unprobed,
    /// 探测过但读不到 C 或 N：设置页隐藏裁剪开关并写「当前设备不支持检测」。
    ProbeFailed,
    /// 两项都读到了（C = tap 自报声道数，N = 默认输出设备输入域声道数）。
    Probed {
        tap_channels: u16,
        mic_channels: u16,
    },
}

impl From<ptt_platform::TapCaps> for TapCapsDto {
    fn from(c: ptt_platform::TapCaps) -> Self {
        match c {
            ptt_platform::TapCaps::Unprobed => Self::Unprobed,
            ptt_platform::TapCaps::ProbeFailed => Self::ProbeFailed,
            ptt_platform::TapCaps::Probed {
                tap_channels,
                mic_channels,
            } => Self::Probed {
                tap_channels,
                mic_channels,
            },
        }
    }
}

#[tauri::command]
#[specta::specta]
pub fn get_tap_caps() -> Res<TapCapsDto> {
    Ok(crate::platform::services().capture.tap_caps().into())
}

/// 轻量探测一次 tap 声道事实（设置页打开时调用；不启动采集）。
#[tauri::command]
#[specta::specta]
pub async fn probe_tap_caps() -> Res<TapCapsDto> {
    // 建临时 tap / 读 CoreAudio 属性是阻塞调用。
    let caps = tauri::async_runtime::spawn_blocking(|| {
        crate::platform::services().capture.probe_tap_caps()
    })
    .await
    .map_err(|_| ptt_core::AppError::internal("probe_tap_caps_join"))?;
    Ok(caps.into())
}

// ───────────── translate_route_status ─────────────

/// 翻译路由此刻的实际状态（N-360 A1d）：读后端真实生效值，不是配置期望值。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct TranslateRouteDto {
    /// 路由器是否已按当前配置构建成功；false 时其余字段为空，界面不冒充路由状态。
    pub configured: bool,
    /// 此刻实际使用的后端名。
    pub backend: Option<String>,
    pub primary: Option<String>,
    pub fallback: Option<String>,
    /// 是否正在使用备用后端。
    pub on_fallback: bool,
    /// 最近一次切换原因：`failures` | `breaker_open` | `offline` | `recovered`。
    pub reason: Option<String>,
    pub switched_from: Option<String>,
    pub switched_to: Option<String>,
    pub switched_at_ms: Option<u64>,
}

impl TranslateRouteDto {
    fn unconfigured() -> Self {
        Self {
            configured: false,
            backend: None,
            primary: None,
            fallback: None,
            on_fallback: false,
            reason: None,
            switched_from: None,
            switched_to: None,
            switched_at_ms: None,
        }
    }
}

pub(crate) fn route_status_result(
    snapshot: Option<ptt_translate::router::RouteSnapshot>,
) -> TranslateRouteDto {
    let Some(s) = snapshot else {
        return TranslateRouteDto::unconfigured();
    };
    let last = s.last_switch;
    TranslateRouteDto {
        configured: true,
        backend: Some(s.active),
        primary: Some(s.primary),
        fallback: s.fallback,
        on_fallback: s.on_fallback,
        reason: last.as_ref().map(|l| l.reason.as_str().to_string()),
        switched_from: last.as_ref().map(|l| l.from.clone()),
        switched_to: last.as_ref().map(|l| l.to.clone()),
        switched_at_ms: last.as_ref().map(|l| l.at_ms),
    }
}

#[tauri::command]
#[specta::specta]
pub fn translate_route_status(state: State<'_, AppState>) -> Res<TranslateRouteDto> {
    let snap = state
        .services()
        .llm
        .get()
        .and_then(|hub| hub.route_status());
    Ok(route_status_result(snap))
}

// ───────────── translate_route_reset ─────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct RouteResetDto {
    /// 被切回主后端的任务数（0 = 本来就在主后端，熔断计数已清零）
    pub switched_back: u32,
}

pub(crate) fn route_reset_result(n: Option<usize>) -> Result<RouteResetDto, AppErrorDto> {
    match n {
        Some(n) => Ok(RouteResetDto {
            switched_back: u32::try_from(n).unwrap_or(u32::MAX),
        }),
        None => Err(AppErrorDto::rejected(
            "translate_unconfigured",
            "翻译还没配置好，没有可切换的后端。请先到「设置 → 翻译」配置。",
        )),
    }
}

#[tauri::command]
#[specta::specta]
pub fn translate_route_reset(state: State<'_, AppState>) -> Res<RouteResetDto> {
    let n = state
        .services()
        .llm
        .get()
        .and_then(|hub| hub.switch_to_primary());
    let r = route_reset_result(n)?;
    tracing::info!(target: "ptt::app", count = r.switched_back, "translate_route_reset");
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ptt_capability::OsVersion;
    use ptt_platform::Transport;

    const GB: u64 = 1 << 30;

    fn hw(chip: Chip, gb: u64, os: OsVersion) -> HardwareInfo {
        HardwareInfo {
            chip,
            cores: 8,
            ram_bytes: gb * GB,
            os,
        }
    }
    const OK_OS: OsVersion = OsVersion::new(15, 1, 0);

    #[test]
    fn route_status_maps_snapshot_and_unconfigured() {
        let none = route_status_result(None);
        assert!(!none.configured);
        assert_eq!(none.backend, None);

        let snapshot = ptt_translate::router::RouteSnapshot {
            active: "ollama".into(),
            primary: "deepseek".into(),
            fallback: Some("ollama".into()),
            on_fallback: true,
            last_switch: Some(ptt_translate::router::RouteSwitchInfo {
                from: "deepseek".into(),
                to: "ollama".into(),
                reason: ptt_translate::router::SwitchReason::Failures,
                at_ms: 1000,
            }),
        };
        let dto = route_status_result(Some(snapshot));
        assert!(dto.configured);
        assert_eq!(dto.backend.as_deref(), Some("ollama"));
        assert_eq!(dto.primary.as_deref(), Some("deepseek"));
        assert_eq!(dto.fallback.as_deref(), Some("ollama"));
        assert!(dto.on_fallback);
        assert_eq!(dto.reason.as_deref(), Some("failures"));
        assert_eq!(dto.switched_from.as_deref(), Some("deepseek"));
        assert_eq!(dto.switched_to.as_deref(), Some("ollama"));
        assert_eq!(dto.switched_at_ms, Some(1000));
    }

    #[test]
    fn report_auto_by_hardware_with_plain_reasons() {
        let r = TierRules::default();
        let a = build_capability_report(&hw(Chip::AppleSilicon, 16, OK_OS), &r, None);
        assert_eq!(
            (a.tier.as_deref(), a.tier_source.as_str()),
            (Some("A"), "auto")
        );
        assert!(!a.measured && a.reasons.len() == 3);
        assert_eq!(
            a.perf_defaults.as_ref().map(|p| p.draft_asr),
            Some(true),
            "A 档草稿识别默认开"
        );
        let b = build_capability_report(&hw(Chip::AppleSilicon, 8, OK_OS), &r, Some("auto"));
        assert_eq!(b.tier.as_deref(), Some("B"));
        let c = build_capability_report(&hw(Chip::Intel, 32, OK_OS), &r, None);
        assert_eq!(c.tier.as_deref(), Some("C"));
        assert!(c.reasons[0].contains("Intel"));
    }

    #[test]
    fn report_override_wins_and_intel_a_is_clamped() {
        let r = TierRules::default();
        let o = build_capability_report(&hw(Chip::AppleSilicon, 8, OK_OS), &r, Some("A"));
        assert_eq!(
            (o.tier.as_deref(), o.tier_source.as_str()),
            (Some("A"), "override")
        );
        let i = build_capability_report(&hw(Chip::Intel, 16, OK_OS), &r, Some("A"));
        assert_eq!(i.tier.as_deref(), Some("B"));
    }

    #[test]
    fn report_unknown_when_os_too_old() {
        let r = build_capability_report(
            &hw(Chip::AppleSilicon, 16, OsVersion::new(13, 0, 0)),
            &TierRules::default(),
            None,
        );
        // spec/ipc/05a：系统 <15.0 → tier 空、unknown（不阻断由启动 warn 负责）。
        assert_eq!((r.tier, r.tier_source.as_str()), (None, "unknown"));
        assert!(r.perf_defaults.is_none() && r.reasons[0].contains("15.0"));
    }

    #[test]
    fn translate_response_follows_the_last_successful_probe_only() {
        let base = build_capability_report(
            &hw(Chip::AppleSilicon, 16, OK_OS),
            &TierRules::default(),
            None,
        );
        let mut absent = base.clone();
        apply_translate_probe(&mut absent, None);
        assert_eq!(
            (absent.translate_response, absent.translate_first_token_ms),
            (None, None),
            "没测过/最近一次失败时不得给假值"
        );
        for (ms, want) in [
            (0_u32, "fast"),
            (799, "fast"),
            (800, "normal"),
            (2_000, "normal"),
            (2_001, "slow"),
        ] {
            let mut r = base.clone();
            apply_translate_probe(&mut r, Some(ms));
            assert_eq!(r.translate_response.as_deref(), Some(want), "{ms}");
            assert_eq!(r.translate_first_token_ms, Some(ms));
        }
    }

    fn dev(id: &str, name: &str, input: bool, t: Transport) -> AudioDevice {
        AudioDevice {
            id: DeviceId(id.into()),
            uid: format!("uid-{id}"),
            name: name.into(),
            is_input: input,
            is_output: !input,
            transport: t,
        }
    }

    /// 双工设备：同时有输入流与输出流（BlackHole、蓝牙耳机的真实形态）。
    fn duplex(id: &str, name: &str, t: Transport) -> AudioDevice {
        AudioDevice {
            id: DeviceId(id.into()),
            uid: format!("uid-{id}"),
            name: name.into(),
            is_input: true,
            is_output: true,
            transport: t,
        }
    }

    fn inv(default_out: Option<&str>) -> DeviceInventory {
        DeviceInventory {
            devices: vec![
                dev("1", "MacBook 麦克风", true, Transport::BuiltIn),
                dev("7", "MacBook 扬声器", false, Transport::BuiltIn),
                dev("8", "AirPods", false, Transport::Bluetooth),
                dev("42", "BlackHole 2ch", false, Transport::Virtual),
                dev("44", "多输出设备", false, Transport::Aggregate),
                dev("45", "Soundflower", false, Transport::Other),
            ],
            default_input: Some(DeviceId("1".into())),
            default_output: default_out.map(|s| DeviceId(s.into())),
        }
    }

    #[test]
    fn devices_split_accepted_and_rejected_with_reasons() {
        let r =
            build_audio_devices(Some(inv(Some("8"))), Some(DeviceId("42".into())), None).unwrap();
        assert_eq!(r.inputs.len(), 1);
        assert_eq!(
            r.outputs
                .iter()
                .map(|d| d.name.as_str())
                .collect::<Vec<_>>(),
            ["MacBook 扬声器", "AirPods"]
        );
        assert_eq!(
            r.auto_selected_output.as_ref().map(|d| d.id.as_str()),
            Some("8")
        );
        let ids: Vec<_> = r.rejected.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(ids, ["42", "44", "45"]);
        assert!(r.rejected[0].reason.contains("虚拟麦克风"));
        assert!(r.rejected[1].reason.contains("聚合"));
        assert!(r.rejected[2].reason.contains("BlackHole"));
    }

    #[test]
    fn duplex_devices_appear_in_both_inputs_and_outputs() {
        // P1：双工设备（BlackHole、蓝牙耳机）既要有输入流也要有输出流；
        // 旧实现 `if is_input { inputs } else { outputs }` 让设置页的输出下拉里根本没有耳机。
        let inv = DeviceInventory {
            devices: vec![
                dev("1", "MacBook 麦克风", true, Transport::BuiltIn),
                dev("7", "MacBook 扬声器", false, Transport::BuiltIn),
                duplex("ap", "AirPods", Transport::Bluetooth),
                duplex("bh", "BlackHole 2ch", Transport::Virtual),
            ],
            default_input: Some(DeviceId("1".into())),
            default_output: Some(DeviceId("ap".into())),
        };
        let r = build_audio_devices(Some(inv), Some(DeviceId("bh".into())), None).unwrap();
        let input_ids: Vec<_> = r.inputs.iter().map(|d| d.id.as_str()).collect();
        assert!(
            input_ids.contains(&"ap") && input_ids.contains(&"bh"),
            "双工设备也要出现在输入列表：{input_ids:?}"
        );
        let output_ids: Vec<_> = r.outputs.iter().map(|d| d.id.as_str()).collect();
        assert!(
            output_ids.contains(&"ap"),
            "双工耳机必须出现在输出列表：{output_ids:?}"
        );
        assert!(
            !output_ids.contains(&"bh"),
            "虚拟麦仍被安全闸拒绝，不得进 outputs：{output_ids:?}"
        );
        let rejected_ids: Vec<_> = r.rejected.iter().map(|d| d.id.as_str()).collect();
        assert!(
            rejected_ids.contains(&"bh"),
            "被拒的双工设备只进 rejected：{rejected_ids:?}"
        );
        assert_eq!(
            r.auto_selected_output.as_ref().map(|d| d.id.as_str()),
            Some("ap"),
            "系统默认输出是双工耳机时也要选中"
        );
    }

    #[test]
    fn auto_selected_is_none_when_default_output_is_virtual_or_missing() {
        let v =
            build_audio_devices(Some(inv(Some("42"))), Some(DeviceId("42".into())), None).unwrap();
        assert!(v.auto_selected_output.is_none());
        let m = build_audio_devices(Some(inv(None)), None, None).unwrap();
        assert!(m.auto_selected_output.is_none());
    }

    /// 票 71：系统默认输出/输入落到虚拟/聚合设备时给出设反提醒；正常设备、读不到、判不准都不给。
    #[test]
    fn device_warnings_only_for_clearly_virtual_defaults() {
        // 正常设备：无提醒。
        let ok = build_audio_devices(Some(inv(Some("8"))), None, None).unwrap();
        assert!(ok.warnings.is_none(), "默认输出是耳机时不得提示");

        // 默认输出是虚拟麦（含「同传箱麦克风」ID）→ 输出提醒。
        let out =
            build_audio_devices(Some(inv(Some("42"))), Some(DeviceId("42".into())), None).unwrap();
        let codes: Vec<&str> = out
            .warnings
            .as_deref()
            .unwrap_or_default()
            .iter()
            .map(|w| w.code.as_str())
            .collect();
        assert_eq!(codes, ["system_output_is_virtual"]);
        assert_eq!(
            out.warnings.as_deref().unwrap()[0].action,
            "open_settings:sound_output"
        );

        // 默认输出是聚合设备 → 同样算明确反常识。
        let agg = build_audio_devices(Some(inv(Some("44"))), None, None).unwrap();
        assert_eq!(
            agg.warnings
                .as_deref()
                .unwrap_or_default()
                .iter()
                .map(|w| w.code.as_str())
                .collect::<Vec<_>>(),
            ["system_output_is_virtual"]
        );

        // 默认输入是虚拟麦 → 输入提醒。
        let mut i = inv(Some("8"));
        i.default_input = Some(DeviceId("42".into()));
        let input = build_audio_devices(Some(i), Some(DeviceId("42".into())), None).unwrap();
        assert_eq!(
            input
                .warnings
                .as_deref()
                .unwrap_or_default()
                .iter()
                .map(|w| w.code.as_str())
                .collect::<Vec<_>>(),
            ["system_input_is_virtual"]
        );
        // 票 03：输入问题指向“声音 → 输入”，不再误开输出页。
        assert_eq!(
            input.warnings.as_deref().unwrap()[0].action,
            "open_settings:sound_input"
        );

        // 判不准：设备在清单里但传输类型未知、名字也不像虚拟声卡 → 不报（宁可不提示）。
        let unknown = DeviceInventory {
            devices: vec![dev("99", "未知声卡", false, Transport::Other)],
            default_input: Some(DeviceId("99".into())),
            default_output: Some(DeviceId("99".into())),
        };
        let u = build_audio_devices(Some(unknown), None, None).unwrap();
        assert!(u.warnings.is_none(), "类型判不准时不得误报");

        // 读不到默认输出 / 设备清单缺失 → 不报。
        assert!(build_audio_devices(Some(inv(None)), None, None)
            .unwrap()
            .warnings
            .is_none());
        assert!(build_audio_devices(None, None, None).is_err());
    }

    /// N-1166：设置页的自听开关按这里置灰——系统默认是耳机类才 allowed；外放/没有输出都给原因码。
    #[test]
    fn self_monitor_guard_reports_speaker_and_unavailable() {
        let hp = build_audio_devices(Some(inv(Some("8"))), None, None).unwrap();
        assert!(hp.self_monitor.allowed);
        assert!(hp.self_monitor.reason.is_none());

        let spk = build_audio_devices(Some(inv(Some("7"))), None, None).unwrap();
        assert!(!spk.self_monitor.allowed);
        assert_eq!(spk.self_monitor.reason.as_deref(), Some("output_speaker"));

        let none = build_audio_devices(Some(inv(None)), None, None).unwrap();
        assert!(!none.self_monitor.allowed);
        assert_eq!(
            none.self_monitor.reason.as_deref(),
            Some("output_unavailable")
        );

        // 偏好指定外放时即便系统默认是耳机也拒绝（实际播放目标会被偏好改写）。
        let pref = crate::speak::vmic::PreferredOutput {
            uid: "uid-7".into(),
            name: "MacBook 扬声器".into(),
        };
        let forced = build_audio_devices(Some(inv(Some("8"))), None, Some(&pref)).unwrap();
        assert!(!forced.self_monitor.allowed);
        assert_eq!(
            forced.self_monitor.reason.as_deref(),
            Some("output_speaker")
        );
    }

    #[test]
    fn devices_unreadable_is_a_plain_error_not_not_ready() {
        let e = build_audio_devices(None, None, None).unwrap_err();
        assert_eq!(e.detail.as_deref(), Some("rejected:devices_unavailable"));
        assert!(!e.user_message.contains("E_") && !e.user_message.is_empty());
    }

    #[test]
    fn route_reset_fails_plainly_without_router() {
        let e = route_reset_result(None).unwrap_err();
        assert_eq!(e.detail.as_deref(), Some("rejected:translate_unconfigured"));
        assert_eq!(route_reset_result(Some(2)).unwrap().switched_back, 2);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod measured_tests {
    use super::*;
    use ptt_capability::{BenchRecord, Benchmark, HwFingerprint, OsVersion};

    fn hw(chip: Chip, gb: u64) -> HardwareInfo {
        HardwareInfo {
            chip,
            cores: 8,
            ram_bytes: gb << 30,
            os: OsVersion::new(15, 1, 0),
        }
    }

    fn view(h: &HardwareInfo, b: Benchmark, incomplete: bool) -> CacheView {
        CacheView::Usable {
            record: BenchRecord {
                measured_at_ms: Some(1),
                hw: HwFingerprint::of(h),
                bench: b,
                embed_rtf: None,
                headroom_gb: Some(6.0),
                incomplete,
            },
            age_days: 3,
            rerun: incomplete.then_some(RerunReason::Incomplete),
        }
    }

    fn good() -> Benchmark {
        Benchmark {
            asr_rtf: Some(0.2),
            cpu_peak: Some(0.5),
            kokoro_s: Some(0.8),
        }
    }

    #[test]
    fn measured_tier_follows_classify_and_unlocks_clone_default() {
        let h = hw(Chip::AppleSilicon, 32);
        let r = build_capability_report_full(
            &h,
            Some("15.1"),
            &TierRules::default(),
            None,
            &view(&h, good(), false),
        );
        assert!(r.measured);
        assert_eq!(
            (r.tier.as_deref(), r.tier_source.as_str()),
            (Some("A"), "auto")
        );
        assert!(
            r.perf_defaults.unwrap().draft_asr,
            "实测后 A 档草稿识别默认开"
        );
        assert_eq!(
            (r.headroom_gb, r.measured_age_days, r.os.as_deref()),
            (Some(6.0), Some(3), Some("15.1"))
        );
        assert_eq!((r.chip.as_str(), r.mem_gb), ("apple_silicon", 32.0));
        assert!(r.rerun_reason.is_none());
    }

    #[test]
    fn slow_measurements_downgrade_and_unmeasured_items_count_as_worst() {
        let h = hw(Chip::AppleSilicon, 32);
        let mut slow = good();
        slow.asr_rtf = Some(0.95);
        let r = build_capability_report_full(
            &h,
            None,
            &TierRules::default(),
            None,
            &view(&h, slow, false),
        );
        assert_eq!(r.tier.as_deref(), Some("C"));
        assert!(
            r.reasons.iter().any(|s| s.contains("语音识别偏慢")),
            "{:?}",
            r.reasons
        );
        let mut none = good();
        none.cpu_peak = None;
        let r = build_capability_report_full(
            &h,
            None,
            &TierRules::default(),
            None,
            &view(&h, none, true),
        );
        assert_eq!(r.tier.as_deref(), Some("C"), "标识项未测按最差值");
        assert_eq!(r.rerun_reason.as_deref(), Some("incomplete"));
        assert!(r.measured, "不完整的缓存仍可用");
        let mut k = good();
        k.asr_rtf = Some(0.95);
        k.kokoro_s = Some(5.0);
        let r = build_capability_report_full(
            &h,
            None,
            &TierRules::default(),
            None,
            &view(&h, k, false),
        );
        assert!(!r.perf_defaults.unwrap().draft_asr);
    }

    /// 草稿字幕只看识别实测：克隆没测到（整机判 C）+ 识别优秀 → `draft_asr` 仍开；识别慢才关。
    #[test]
    fn draft_asr_follows_recognition_only_not_clone() {
        let h = hw(Chip::AppleSilicon, 32);
        let mut no_clone = good();
        no_clone.cpu_peak = None;
        let r = build_capability_report_full(
            &h,
            None,
            &TierRules::default(),
            None,
            &view(&h, no_clone, true),
        );
        assert_eq!(r.tier.as_deref(), Some("C"), "整机档位仍因 CPU 未测判 C");
        let p = r.perf_defaults.unwrap();
        assert!(!p.draft_asr, "CPU 未测按最差值 → 草稿字幕关");
        // 识别慢 → 草稿关
        let mut slow = no_clone;
        slow.asr_rtf = Some(0.95);
        let p = build_capability_report_full(
            &h,
            None,
            &TierRules::default(),
            None,
            &view(&h, slow, true),
        )
        .perf_defaults
        .unwrap();
        assert!(!p.draft_asr);
        // 并发压力 CPU 太高 → 关；识别项没测到 → 关（最差值）
        let mut hot = no_clone;
        hot.cpu_peak = Some(0.95);
        assert!(
            !build_capability_report_full(
                &h,
                None,
                &TierRules::default(),
                None,
                &view(&h, hot, true)
            )
            .perf_defaults
            .unwrap()
            .draft_asr
        );
        let mut none = no_clone;
        none.asr_rtf = None;
        assert!(
            !build_capability_report_full(
                &h,
                None,
                &TierRules::default(),
                None,
                &view(&h, none, true)
            )
            .perf_defaults
            .unwrap()
            .draft_asr
        );
    }

    #[test]
    fn intel_is_never_a_even_with_override_or_perfect_numbers() {
        let h = hw(Chip::Intel, 64);
        let r = build_capability_report_full(
            &h,
            None,
            &TierRules::default(),
            None,
            &view(&h, good(), false),
        );
        assert_ne!(r.tier.as_deref(), Some("A"));
        let o = build_capability_report_full(
            &h,
            None,
            &TierRules::default(),
            Some("A"),
            &view(&h, good(), false),
        );
        assert_eq!(o.tier.as_deref(), Some("B"));
        assert_eq!(o.tier_source, "override");
        assert!(o.measured, "覆盖不影响 measured");
    }

    #[test]
    fn unusable_cache_falls_back_to_expected_tier_with_reason() {
        let h = hw(Chip::AppleSilicon, 16);
        for why in [
            RerunReason::Expired,
            RerunReason::HardwareChanged,
            RerunReason::Never,
        ] {
            let r = build_capability_report_full(
                &h,
                None,
                &TierRules::default(),
                None,
                &CacheView::Unusable(why),
            );
            assert!(!r.measured && r.headroom_gb.is_none());
            assert_eq!(r.rerun_reason.as_deref(), Some(why.as_str()));
            assert_eq!(r.tier.as_deref(), Some("A"));
        }
    }

    #[test]
    fn old_os_is_unknown_and_never_measured() {
        let mut h = hw(Chip::AppleSilicon, 16);
        h.os = OsVersion::new(13, 0, 0);
        let r = build_capability_report_full(
            &h,
            None,
            &TierRules::default(),
            None,
            &view(&h, good(), false),
        );
        // 缓存可用也不得在低系统上判“已实测”：低系统分支先于任何 classify。
        assert_eq!(
            (r.tier.as_deref(), r.tier_source.as_str(), r.measured),
            (None, "unknown", false)
        );
        assert!(r.headroom_gb.is_none());
    }

    #[test]
    fn mic_routing_maps_states_and_degrades_without_error() {
        use ptt_platform::{AppMicRoute, AppMicState, PlatformError};
        let dto = build_mic_routing(Ok(vec![
            AppMicRoute {
                bundle_id: "us.zoom.xos".into(),
                app_name: "Zoom".into(),
                state: AppMicState::Virtual,
            },
            AppMicRoute {
                bundle_id: "com.microsoft.teams2".into(),
                app_name: "Microsoft Teams".into(),
                state: AppMicState::Other {
                    device: "内置麦克风".into(),
                },
            },
            AppMicRoute {
                bundle_id: "com.electron.lark".into(),
                app_name: "飞书".into(),
                state: AppMicState::Idle,
            },
            AppMicRoute {
                bundle_id: "com.example.x".into(),
                app_name: "X".into(),
                state: AppMicState::Unknown,
            },
        ]));
        assert!(dto.readable);
        let got: Vec<(&str, &str, Option<&str>)> = dto
            .apps
            .iter()
            .map(|a| (a.name.as_str(), a.state.as_str(), a.device.as_deref()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("Zoom", "virtual", None),
                ("Microsoft Teams", "other", Some("内置麦克风")),
                ("飞书", "idle", None),
                ("X", "unknown", None),
            ]
        );

        let dto = build_mic_routing(Err(PlatformError::Unsupported));
        assert!(!dto.readable);
        assert!(dto.apps.is_empty());
        // 读得到但没人用：readable=true + 空列表（与读不到区分）。
        let dto = build_mic_routing(Ok(Vec::new()));
        assert!(dto.readable && dto.apps.is_empty());
    }
}
