//! 体检的结构化检查项（spec/ipc/18-v2-checkup-items.md）：A 环境与通路 / B 系统授权 / C 必设项。
//!
//! 引擎按阶段取证时把事实记进 [`Collected`]，结束时由 [`build`] 一次性生成 `items[]`（纯函数，表驱动可测）。
//! 每项：通过 / 需你配合 / 没通过 / 不适用 + 原因码 + 证据来源（`probe` 真测 / `status` 只读状态 / `hint` 软件测不了）+ 修复动作。
//! 文案是固定白话，不含设备名、识别/翻译文本、密钥。

use serde::{Deserialize, Serialize};
use specta::Type;

use super::engine::{
    CloudSchemes, DriverFact, MicFact, ModelsFact, OutputFact, PermFact, RecogFact, SetupFact,
    TranslateFact,
};
use super::loopback::Health;
use super::probes::{CaptureProbe, MicProbe, SkipWhy, VmicProbe};
use super::SelftestAction;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct CheckItem {
    pub id: String,
    /// `env|auth|setup`
    pub category: String,
    /// `pass|need_you|fail|na`
    pub state: String,
    /// 机器可读原因码（spec/ipc/18-v2-checkup-items.md 表）。
    pub reason: String,
    /// `probe|status|hint`
    pub proof: String,
    pub title: String,
    /// 白话说明：依据/原因/要做的一步。
    pub message: String,
    pub fix: Option<SelftestAction>,
}

/// 引擎各阶段记下的事实（`None` = 该事实本次没取到）。
#[derive(Debug, Clone, Default)]
pub struct Collected {
    pub perm_mic: Option<PermFact>,
    pub perm_sys: Option<PermFact>,
    pub perm_im: Option<PermFact>,
    pub driver: Option<DriverFact>,
    /// `Some(None)` = 读不到默认输出设备。
    pub output: Option<Option<OutputFact>>,
    pub mic_live: Option<MicFact>,
    pub mic_probe: Option<MicProbe>,
    pub vmic_health: Option<Health>,
    pub vmic_probe: Option<VmicProbe>,
    /// 写端指标判为坏（`loop_broken`）。
    pub loop_broken: bool,
    pub need_restart_app: bool,
    /// 旁听在跑，且本次采集出现过正常音量（status 证据）。
    pub listen_heard: bool,
    /// 旁听在跑，但此刻只有静音帧。
    pub listen_quiet: bool,
    pub capture_probe: Option<CaptureProbe>,
    /// 自动触发（静默）没有做系统声音回环（不放测试音）。
    pub capture_skipped_auto: bool,
    pub models: Option<ModelsFact>,
    /// 计划成员缺项的用途归因（设备状态「模型」行显示组件名；空 = 没缺项）。
    pub model_roles: Vec<crate::ipc_models::ModelRoleDto>,
    /// 有模型备齐任务在跑：缺项时显示「下载中」而不是「还缺模型」。
    pub model_job_active: bool,
    pub recog: Option<RecogFact>,
    pub translate: Option<TranslateFact>,
    /// 翻译往返因“活动中让路”被跳过。
    pub translate_skipped: bool,
    /// 两方向方案（N-1298）；`None` = 旧结果 / 本次未采集。
    pub cloud_schemes: Option<CloudSchemes>,
    pub setup: Option<SetupFact>,
}

fn fix(label: &str, action: &str) -> Option<SelftestAction> {
    Some(SelftestAction {
        label: label.into(),
        action: action.into(),
    })
}

#[allow(clippy::too_many_arguments)]
fn it(
    id: &str,
    category: &str,
    state: &str,
    reason: &str,
    proof: &str,
    title: &str,
    message: &str,
    f: Option<SelftestAction>,
) -> CheckItem {
    CheckItem {
        id: id.into(),
        category: category.into(),
        state: state.into(),
        reason: reason.into(),
        proof: proof.into(),
        title: title.into(),
        message: message.into(),
        fix: f,
    }
}

fn skip_msg(w: SkipWhy) -> (&'static str, &'static str) {
    match w {
        SkipWhy::Busy => ("busy", "此刻正在使用（有会话或在说话），为不打扰这一项本次没测。"),
        SkipWhy::InUse => (
            "in_use",
            "别的应用正在使用虚拟麦克风，为避免把测试音送进会议，这一项本次没写测试音，改读写入端的健康指标。",
        ),
        SkipWhy::OutputIsVirtual => (
            "output_is_bh",
            "系统声音输出被设成了虚拟声卡，测试音会进虚拟麦克风，所以本次没放测试音。",
        ),
        SkipWhy::NoOutput => ("probe_unavailable", "没有可用的声音输出，没法放测试音。"),
        SkipWhy::PermPending => ("perm_pending", "系统还没有明确授权，为不触发授权弹窗，本次没测。"),
    }
}

/// 生成全部检查项（顺序 = 展示顺序：A 环境 → B 授权 → C 必设项）。
pub fn build(c: &Collected) -> Vec<CheckItem> {
    // A 环境与通路 → B 系统授权 → C 必设项
    let mut v = vec![
        vmic_driver(c),
        output_device(c),
        capture_path(c),
        mic_path(c),
        vmic_path(c),
        models(c),
        translate_reach(c),
        perm_mic(c),
        perm_sys(c),
        perm_input_monitoring(c),
    ];
    v.extend(setup_items(c));
    v
}

fn vmic_driver(c: &Collected) -> CheckItem {
    let t = "虚拟麦克风";
    match c.driver {
        Some(DriverFact::Present) => it(
            "env.vmic_driver",
            "env",
            "pass",
            "ok",
            "status",
            t,
            "已安装。",
            None,
        ),
        Some(DriverFact::Missing) => it(
            "env.vmic_driver",
            "env",
            "fail",
            "driver_missing",
            "status",
            t,
            "没检测到虚拟麦克风，声音送不进会议软件。",
            fix("安装", "driver_install"),
        ),
        Some(DriverFact::NeedsRestart) => it(
            "env.vmic_driver",
            "env",
            "need_you",
            "driver_restart",
            "status",
            t,
            "已装好，需要重启 Mac 后才能用；重启后会自动继续检测。",
            fix("重新检测", "driver_recheck"),
        ),
        _ => it(
            "env.vmic_driver",
            "env",
            "na",
            "driver_unknown",
            "status",
            t,
            "这次读不到驱动状态。",
            None,
        ),
    }
}

fn output_device(c: &Collected) -> CheckItem {
    let t = "系统声音输出";
    match &c.output {
        Some(Some(o)) if o.is_blackhole => it(
            "env.output_device",
            "env",
            "fail",
            "out_is_bh",
            "status",
            t,
            "系统的声音输出被设成了 BlackHole，你会听不到会议。",
            fix("打开系统设置", "open_settings:sound_output"),
        ),
        Some(Some(_)) => it(
            "env.output_device",
            "env",
            "pass",
            "ok",
            "status",
            t,
            "是正常的扬声器/耳机，不是虚拟声卡。",
            None,
        ),
        _ => it(
            "env.output_device",
            "env",
            "na",
            "no_output",
            "status",
            t,
            "读不到默认输出设备。",
            None,
        ),
    }
}

fn capture_path(c: &Collected) -> CheckItem {
    let t = "系统声音采集通路";
    let sys_fix = fix("打开系统设置", "open_settings:screen_audio");
    match c.capture_probe {
        Some(CaptureProbe::Heard { .. }) => it(
            "env.capture_path", "env", "pass", "loopback_ok", "probe", t,
            "应用自己放了一段很短的测试音，并从系统声音采集通路里收回来了（没动你的音量和设置）。", None,
        ),
        Some(CaptureProbe::ToneNotHeard) => it(
            "env.capture_path", "env", "need_you", "tone_not_heard", "probe", t,
            "采集在转，但没收到测试音：多半是“屏幕与系统音频录制”授权没生效。先退出并重新打开同传箱；仍不行，就在系统设置里把同传箱移除再重新添加。",
            sys_fix,
        ),
        Some(CaptureProbe::NoFrames) => it(
            "env.capture_path", "env", "need_you", "no_frames", "probe", t,
            "采集流打开了但没有收到任何音频：先退出并重新打开同传箱；仍不行，就在系统设置里把同传箱移除再重新添加。",
            sys_fix,
        ),
        Some(CaptureProbe::StartFailed { permission: true }) => it(
            "env.capture_path", "env", "fail", "denied", "probe", t,
            "没有“屏幕与系统音频录制”权限，采集打不开。", sys_fix,
        ),
        Some(CaptureProbe::StartFailed { permission: false }) => it(
            "env.capture_path", "env", "fail", "no_frames", "probe", t,
            "系统声音采集打不开（不是权限问题）。点“再测一次”重试。", fix("再测一次", "selftest_retry"),
        ),
        Some(CaptureProbe::Skipped(w)) => {
            let (code, msg) = skip_msg(w);
            it("env.capture_path", "env", "na", code, "status", t, msg, None)
        }
        None if c.listen_heard => it(
            "env.capture_path", "env", "pass", "listening_heard", "status", t,
            "旁听在运行，并且已经收到过真实的系统声音（只读状态，没有放测试音）。", None,
        ),
        None if c.listen_quiet => it(
            "env.capture_path", "env", "na", "listening_quiet", "status", t,
            "旁听正在运行，此刻没有系统声音在播放；旁听采集排除了本应用自己的声音，没法回环。停止旁听后，体检会自动用测试音验证。", None,
        ),
        None if c.capture_skipped_auto => it(
            "env.capture_path", "env", "na", "auto_silent", "status", t,
            "这是自动体检，为不打扰你没有放测试音；点“一键体检”时会自动用一声很轻的测试音验证这条通路。", None,
        ),
        None => it("env.capture_path", "env", "na", "probe_unavailable", "status", t, "这次没有检测。", None),
    }
}

fn mic_path(c: &Collected) -> CheckItem {
    let t = "麦克风通路";
    let dev_fix = fix("去选择", "open_route:settings/adv/devices");
    match (c.mic_probe, c.mic_live) {
        (Some(MicProbe::Ok { .. }), _) => it(
            "env.mic_path",
            "env",
            "pass",
            "frames_ok",
            "probe",
            t,
            "应用短暂打开了麦克风：帧在持续到达，底噪正常（不需要你说话）。",
            None,
        ),
        (Some(MicProbe::Noisy { .. }), _) => it(
            "env.mic_path",
            "env",
            "need_you",
            "too_noisy",
            "probe",
            t,
            "麦克风通路是通的，但底噪很高：多半选错了麦克风，或者环境很吵。",
            dev_fix,
        ),
        (Some(MicProbe::Silent), _) => it(
            "env.mic_path",
            "env",
            "fail",
            "all_zero",
            "probe",
            t,
            "麦克风在出帧，但数字全零：多半选错了麦克风。",
            dev_fix,
        ),
        (Some(MicProbe::NoFrames), _) => it(
            "env.mic_path",
            "env",
            "fail",
            "no_frames",
            "probe",
            t,
            "麦克风流打开了，却几乎收不到帧：设备可能被占用或坏了。",
            dev_fix,
        ),
        (Some(MicProbe::OpenFailed { permission: false }), _) => it(
            "env.mic_path",
            "env",
            "fail",
            "open_failed",
            "probe",
            t,
            "麦克风打不开：设备可能被拔掉或被别的应用独占。",
            dev_fix,
        ),
        (Some(MicProbe::OpenFailed { permission: true }), _) => it(
            "env.mic_path",
            "env",
            "na",
            "perm_blocked",
            "probe",
            t,
            "麦克风没有授权，打不开；见下面“麦克风权限”。",
            None,
        ),
        (Some(MicProbe::Skipped(w)), _) => {
            let (code, msg) = skip_msg(w);
            it("env.mic_path", "env", "na", code, "status", t, msg, None)
        }
        (None, Some(MicFact::Level(_))) => it(
            "env.mic_path",
            "env",
            "pass",
            "live_ok",
            "status",
            t,
            "麦克风已经开着，电平计里有真实信号（只读状态）。",
            None,
        ),
        (None, Some(MicFact::Silent)) => it(
            "env.mic_path",
            "env",
            "fail",
            "all_zero",
            "status",
            t,
            "麦克风在出帧，但数字全零：多半选错了麦克风。",
            dev_fix,
        ),
        _ => it(
            "env.mic_path",
            "env",
            "na",
            "probe_unavailable",
            "status",
            t,
            "这次没有检测。",
            None,
        ),
    }
}

fn vmic_path(c: &Collected) -> CheckItem {
    let t = "送出给会议（应用→虚拟麦克风）";
    let rep = fix("一键修复", "driver_repair");
    if c.loop_broken {
        let code = match c.vmic_probe {
            Some(VmicProbe::Silent | VmicProbe::Level(_)) => "silent_readback",
            _ => "writer_broken",
        };
        let proof = if c.vmic_probe.is_some() {
            "probe"
        } else {
            "status"
        };
        return it(
            "env.vmic_path",
            "env",
            "fail",
            code,
            proof,
            t,
            "送出给会议不通：写入出错、写回调中断、持续欠载，或写进去的测试音没有从虚拟设备收回。",
            rep,
        );
    }
    match c.vmic_probe {
        Some(VmicProbe::Level(db)) if db >= -50.0 => {
            return it(
                "env.vmic_path", "env", "pass", "loopback_ok", "probe", t,
                "应用自己往虚拟麦克风写了一段测试音，并从同一个虚拟设备收回来了（只在没人使用时才测）。", None,
            )
        }
        Some(VmicProbe::Skipped(w)) => {
            let (code, msg) = skip_msg(w);
            let state = if c.vmic_health == Some(Health::Ok) { "pass" } else { "na" };
            let (code, msg) = if state == "pass" {
                ("writer_ok", "写入端正在运行，健康指标正常（只读指标；没往虚拟麦写测试音）。")
            } else {
                (code, msg)
            };
            return it("env.vmic_path", "env", state, code, "status", t, msg, None);
        }
        _ => {}
    }
    match c.vmic_health {
        Some(Health::Ok) => it(
            "env.vmic_path",
            "env",
            "pass",
            "writer_ok",
            "status",
            t,
            "写入端正在运行，健康指标正常（只读指标，不证明会议软件里选对了麦克风）。",
            None,
        ),
        _ => it(
            "env.vmic_path",
            "env",
            "na",
            "not_running",
            "status",
            t,
            "写入端此刻没在运行，没法确认；这不是故障。",
            None,
        ),
    }
}

fn models(c: &Collected) -> CheckItem {
    let t = "语音模型";
    let repair = fix("重新下载", "models_repair");
    let missing = !c.model_roles.is_empty();
    match (c.models, c.recog) {
        (_, Some(RecogFact::AsrUnavailable)) => it(
            "env.models",
            "env",
            "fail",
            "load_failed",
            "probe",
            t,
            "模型文件在，但识别引擎加载不起来。",
            repair,
        ),
        (Some(ModelsFact::Broken), _) => it(
            "env.models",
            "env",
            "fail",
            "missing",
            "status",
            t,
            "语音模型缺失或损坏。",
            repair,
        ),
        (Some(ModelsFact::Preparing), _) => it(
            "env.models",
            "env",
            "need_you",
            "downloading",
            "status",
            t,
            "语音模型还在下载，等它完成后再测一次（不用你做别的）。",
            None,
        ),
        // 旁听硬前提（vad/asr）齐、但合成/标点/说话人的必需模型缺项：模型行仍要如实报缺项，不能显示“能用”。
        (Some(ModelsFact::Ready), _) if missing && c.model_job_active => it(
            "env.models",
            "env",
            "need_you",
            "downloading",
            "status",
            t,
            "语音模型还在下载，等它完成后再测一次（不用你做别的）。",
            None,
        ),
        (Some(ModelsFact::Ready), _) if missing => it(
            "env.models",
            "env",
            "fail",
            "missing",
            "status",
            t,
            "语音模型缺失或损坏。",
            repair,
        ),
        (Some(ModelsFact::Ready), Some(RecogFact::Ok { .. })) => it(
            "env.models",
            "env",
            "pass",
            "loaded",
            "probe",
            t,
            "模型齐全，并且识别引擎真的加载起来、认出了一句自动合成的话。",
            None,
        ),
        (Some(ModelsFact::Ready), _) => it(
            "env.models",
            "env",
            "pass",
            "files_ok",
            "status",
            t,
            "模型文件齐全（本次没有做识别加载验证）。",
            None,
        ),
        _ => it(
            "env.models",
            "env",
            "na",
            "unknown",
            "status",
            t,
            "读不到模型清单。",
            None,
        ),
    }
}

fn translate_reach(c: &Collected) -> CheckItem {
    let t = "翻译服务联通";
    let go = fix("去设置", "open_route:settings/translate");
    let cloud = c.cloud_schemes.unwrap_or_default();
    // 云端实时生效时，本地翻译往返测不到云端腿：把这句话如实标在结论里（N-1298）。
    let with_cloud_note = |mut item: CheckItem| {
        if cloud.any() {
            item.message.push_str("本次没测云端腿。");
        }
        item
    };
    if cloud.both() {
        return with_cloud_note(it(
            "env.translate",
            "env",
            "na",
            "cloud_untested",
            "status",
            t,
            "两个方向都走云端实时；",
            None,
        ));
    }
    if c.translate_skipped {
        return with_cloud_note(it(
            "env.translate",
            "env",
            "na",
            "skipped_busy",
            "status",
            t,
            "此刻正在使用，为不抢带宽，本次没测翻译往返。",
            None,
        ));
    }
    with_cloud_note(match c.translate {
        Some(TranslateFact::Ok { .. }) => it(
            "env.translate",
            "env",
            "pass",
            "reachable",
            "probe",
            t,
            "向翻译服务发了一句固定样例（不含你的内容），连通且 Key 有效。",
            None,
        ),
        Some(TranslateFact::KeyInvalid) => it(
            "env.translate",
            "env",
            "fail",
            "key_invalid",
            "probe",
            t,
            "翻译服务的 Key 失效了。",
            go,
        ),
        Some(TranslateFact::Quota) => it(
            "env.translate",
            "env",
            "fail",
            "quota_out",
            "probe",
            t,
            "翻译服务的账号欠费或额度用完了。",
            go,
        ),
        Some(TranslateFact::Down) => it(
            "env.translate",
            "env",
            "fail",
            "net_down",
            "probe",
            t,
            "翻译服务连不上。",
            fix("重试", "selftest_retry"),
        ),
        Some(TranslateFact::Unset { .. }) => it(
            "env.translate",
            "env",
            "na",
            "no_key",
            "status",
            t,
            "还没设置翻译服务，所以没有联网探测（见“必设项”）。",
            None,
        ),
        None => it(
            "env.translate",
            "env",
            "na",
            "skipped_busy",
            "status",
            t,
            "这次没有检测。",
            None,
        ),
        Some(TranslateFact::CloudNotProbed) => it(
            "env.translate",
            "env",
            "na",
            "cloud_untested",
            "status",
            t,
            "云端实时已开启；",
            None,
        ),
    })
}

fn perm_mic(c: &Collected) -> CheckItem {
    let t = "麦克风权限";
    let f = fix("打开系统设置", "open_settings:microphone");
    match c.perm_mic {
        Some(PermFact::Granted) => it(
            "auth.microphone",
            "auth",
            "pass",
            "granted",
            "status",
            t,
            "已授权。",
            None,
        ),
        Some(PermFact::Denied) => it(
            "auth.microphone",
            "auth",
            "fail",
            "denied",
            "status",
            t,
            "麦克风权限被关掉了。",
            f,
        ),
        Some(PermFact::Unknown) => it(
            "auth.microphone",
            "auth",
            "need_you",
            "not_determined",
            "status",
            t,
            "还没有授权：请在系统设置里允许同传箱使用麦克风。",
            f,
        ),
        None => it(
            "auth.microphone",
            "auth",
            "na",
            "not_determined",
            "status",
            t,
            "这次没有检测。",
            None,
        ),
    }
}

fn perm_sys(c: &Collected) -> CheckItem {
    let t = "屏幕与系统音频录制权限";
    let f = fix("打开系统设置", "open_settings:screen_audio");
    if c.need_restart_app {
        return it(
            "auth.system_audio",
            "auth",
            "need_you",
            "need_restart_app",
            "status",
            t,
            "已授权，但需要退出并重新打开同传箱才会生效。",
            None,
        );
    }
    if matches!(
        c.capture_probe,
        Some(CaptureProbe::ToneNotHeard | CaptureProbe::NoFrames)
    ) {
        return it(
            "auth.system_audio", "auth", "need_you", "not_effective", "probe", t,
            "授权显示已开，但测试音收不到：退出并重开同传箱；仍不行，在系统设置里把同传箱移除再重新添加（授权对象可能是旧版本）。", f,
        );
    }
    match c.perm_sys {
        Some(PermFact::Granted) => it(
            "auth.system_audio",
            "auth",
            "pass",
            "granted",
            "status",
            t,
            "已授权。",
            None,
        ),
        Some(PermFact::Denied) => it(
            "auth.system_audio",
            "auth",
            "fail",
            "denied",
            "status",
            t,
            "没有听系统声音的权限，所以没有字幕。",
            f,
        ),
        Some(PermFact::Unknown) => it(
            "auth.system_audio",
            "auth",
            "need_you",
            "not_determined",
            "status",
            t,
            "系统还没有明确授权：请在系统设置里允许同传箱录制屏幕与系统音频。",
            f,
        ),
        None => it(
            "auth.system_audio",
            "auth",
            "na",
            "not_determined",
            "status",
            t,
            "这次没有检测。",
            None,
        ),
    }
}

fn perm_input_monitoring(c: &Collected) -> CheckItem {
    // 全局热键走 `global-hotkey` 的 Carbon `RegisterEventHotKey`，不依赖输入监控权限（spec/packaging.md）。
    // 已授权时如实展示；其余状态（macOS 读不到也一律报 NotDetermined）标「不用」——
    // 不再写成 need_you/fail 或「快捷键用不了」，避免引导用户去授权一个不需要的权限。
    let t = "输入监控权限";
    match c.perm_im {
        Some(PermFact::Granted) => it(
            "auth.input_monitoring",
            "auth",
            "pass",
            "granted",
            "status",
            t,
            "已授权。",
            None,
        ),
        Some(_) => it(
            "auth.input_monitoring",
            "auth",
            "na",
            "unused",
            "status",
            t,
            "不需要：快捷键不依赖输入监控权限。",
            None,
        ),
        None => it(
            "auth.input_monitoring",
            "auth",
            "na",
            "not_determined",
            "status",
            t,
            "这次没有检测。",
            None,
        ),
    }
}

fn setup_items(c: &Collected) -> Vec<CheckItem> {
    let Some(s) = c.setup else {
        return Vec::new();
    };
    let mut v = Vec::new();
    // 翻译服务与 Key
    if c.cloud_schemes.is_some_and(CloudSchemes::both) {
        // 双方向都走云端实时：本地翻译服务不是必设项，也不能说成「还没设置」。
        v.push(it(
            "setup.translate",
            "setup",
            "na",
            "cloud_only",
            "status",
            "翻译服务与 Key",
            "两个方向都走云端实时，不需要本地翻译服务。",
            None,
        ));
    } else {
        v.push(match (s.translate_set, s.translate_needed) {
            (true, _) => it(
                "setup.translate",
                "setup",
                "pass",
                "set",
                "status",
                "翻译服务与 Key",
                "已设置。",
                None,
            ),
            (false, true) => it(
                "setup.translate",
                "setup",
                "need_you",
                "unset",
                "status",
                "翻译服务与 Key",
                "还没设置翻译服务：没有它就没有译文。",
                fix("去设置", "open_route:settings/translate"),
            ),
            (false, false) => it(
                "setup.translate",
                "setup",
                "na",
                "not_needed",
                "status",
                "翻译服务与 Key",
                "当前发言方式是“不翻译”，不需要翻译服务。",
                None,
            ),
        });
    }
    v.push(if s.lang_pair_ok {
        it(
            "setup.lang_pair",
            "setup",
            "pass",
            "ok",
            "status",
            "语言对",
            "对方语言与我的语言不同。",
            None,
        )
    } else {
        it(
            "setup.lang_pair",
            "setup",
            "need_you",
            "same_language",
            "status",
            "语言对",
            "对方语言和我的语言设成了同一个，没法翻译。",
            fix("去设置", "open_route:settings/translate"),
        )
    });
    // 软件无法自动检测：给一步说明，proof=hint，不改变结论。
    v.push(it(
        "setup.meeting_mic", "setup", "need_you", "confirm_manually", "hint", "会议软件里的麦克风",
        "软件测不了会议软件里的设置，请你自己确认一步：在会议软件的麦克风下拉里选“BlackHole 2ch”（并关掉它的降噪）。", None,
    ));
    v.push(if s.hotkey_conflicts == 0 {
        it(
            "setup.hotkeys",
            "setup",
            "pass",
            "ok",
            "status",
            "热键",
            "没有冲突。",
            None,
        )
    } else {
        it(
            "setup.hotkeys",
            "setup",
            "need_you",
            "conflict",
            "status",
            "热键",
            "有热键冲突（应用内重复或被系统/会议软件占用）。",
            fix("去设置", "open_route:settings/hotkeys"),
        )
    });
    v.push(if s.speak_mode_chosen {
        it(
            "setup.speak_mode",
            "setup",
            "pass",
            "chosen",
            "status",
            "发言方式",
            "已选择。",
            None,
        )
    } else {
        it(
            "setup.speak_mode",
            "setup",
            "need_you",
            "not_chosen",
            "status",
            "发言方式",
            "还没选择发言方式（向导里的“发言方式”一步没完成）。",
            fix("去设置", "open_route:settings/speak"),
        )
    });
    v
}

/// 在原 verdict 上叠加 items：任一 fail → `fail`；任一 `need_you` 且 `proof≠hint` → 至少 `step`。
/// `not_determined`（系统没给出明确授权结论）沿用 16 号分册的“无法确认”口径（阶段 `unverified`，不改变 verdict）。
pub fn overlay_verdict(base: &'static str, items: &[CheckItem]) -> &'static str {
    if items.iter().any(|i| i.state == "fail") {
        return "fail";
    }
    if base == "ok"
        && items
            .iter()
            .any(|i| i.state == "need_you" && i.proof != "hint" && i.reason != "not_determined")
    {
        return "step";
    }
    base
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn find<'a>(v: &'a [CheckItem], id: &str) -> &'a CheckItem {
        v.iter().find(|i| i.id == id).unwrap()
    }

    fn healthy() -> Collected {
        Collected {
            perm_mic: Some(PermFact::Granted),
            perm_sys: Some(PermFact::Granted),
            perm_im: Some(PermFact::Granted),
            driver: Some(DriverFact::Present),
            output: Some(Some(OutputFact {
                name: "x".into(),
                is_blackhole: false,
            })),
            mic_probe: Some(MicProbe::Ok { floor_dbfs: -60.0 }),
            vmic_probe: Some(VmicProbe::Level(-12.0)),
            vmic_health: Some(Health::Unavailable),
            capture_probe: Some(CaptureProbe::Heard { band_dbfs: -30.0 }),
            models: Some(ModelsFact::Ready),
            model_roles: Vec::new(),
            model_job_active: false,
            recog: Some(RecogFact::Ok { ms: 300 }),
            translate: Some(TranslateFact::Ok { ms: 400 }),
            setup: Some(SetupFact {
                translate_set: true,
                translate_needed: true,
                lang_pair_ok: true,
                hotkey_conflicts: 0,
                speak_mode_chosen: true,
            }),
            ..Collected::default()
        }
    }

    #[test]
    fn healthy_env_passes_everything_except_the_manual_hint() {
        let v = build(&healthy());
        for i in &v {
            if i.id == "setup.meeting_mic" {
                assert_eq!((i.state.as_str(), i.proof.as_str()), ("need_you", "hint"));
            } else {
                assert_eq!(i.state, "pass", "{} {}", i.id, i.reason);
            }
        }
        assert_eq!(overlay_verdict("ok", &v), "ok", "hint 项不改变体检通过");
        // A→B→C 的顺序与类别
        let cats: Vec<&str> = v.iter().map(|i| i.category.as_str()).collect();
        let first_auth = cats.iter().position(|c| *c == "auth").unwrap();
        let first_setup = cats.iter().position(|c| *c == "setup").unwrap();
        assert!(cats[..first_auth].iter().all(|c| *c == "env") && first_auth < first_setup);
    }

    #[test]
    fn capture_loopback_failure_is_need_you_with_remove_and_readd_advice_not_fail() {
        let mut c = healthy();
        c.capture_probe = Some(CaptureProbe::ToneNotHeard);
        let v = build(&c);
        let cap = find(&v, "env.capture_path");
        assert_eq!(
            (cap.state.as_str(), cap.reason.as_str()),
            ("need_you", "tone_not_heard")
        );
        assert!(cap.message.contains("移除再重新添加"));
        let auth = find(&v, "auth.system_audio");
        assert_eq!(
            (auth.state.as_str(), auth.reason.as_str()),
            ("need_you", "not_effective")
        );
        assert_eq!(overlay_verdict("ok", &v), "step");
    }

    #[test]
    fn vmic_in_use_never_claims_pass_without_health_and_degrades_to_status() {
        let mut c = healthy();
        c.vmic_probe = Some(VmicProbe::Skipped(SkipWhy::InUse));
        c.vmic_health = Some(Health::Unavailable);
        let v = build(&c);
        let p = find(&v, "env.vmic_path");
        assert_eq!(
            (p.state.as_str(), p.reason.as_str(), p.proof.as_str()),
            ("na", "in_use", "status")
        );
        c.vmic_health = Some(Health::Ok);
        let v = build(&c);
        assert_eq!(find(&v, "env.vmic_path").reason, "writer_ok");
    }

    #[test]
    fn failures_map_to_fail_with_fix_actions() {
        let mut c = healthy();
        c.driver = Some(DriverFact::Missing);
        c.mic_probe = Some(MicProbe::Silent);
        c.translate = Some(TranslateFact::KeyInvalid);
        c.perm_mic = Some(PermFact::Denied);
        c.setup = Some(SetupFact {
            translate_set: false,
            translate_needed: true,
            lang_pair_ok: false,
            hotkey_conflicts: 2,
            speak_mode_chosen: false,
        });
        let v = build(&c);
        for (id, reason, act) in [
            ("env.vmic_driver", "driver_missing", "driver_install"),
            (
                "env.mic_path",
                "all_zero",
                "open_route:settings/adv/devices",
            ),
            (
                "env.translate",
                "key_invalid",
                "open_route:settings/translate",
            ),
            ("auth.microphone", "denied", "open_settings:microphone"),
            ("setup.translate", "unset", "open_route:settings/translate"),
            (
                "setup.lang_pair",
                "same_language",
                "open_route:settings/translate",
            ),
            ("setup.hotkeys", "conflict", "open_route:settings/hotkeys"),
            (
                "setup.speak_mode",
                "not_chosen",
                "open_route:settings/speak",
            ),
        ] {
            let i = find(&v, id);
            assert_eq!(i.reason, reason, "{id}");
            assert_eq!(i.fix.as_ref().unwrap().action, act, "{id}");
        }
        assert_eq!(overlay_verdict("ok", &v), "fail");
    }

    /// N-1298：双方向云端实时时本地翻译服务不是必设项，也不能说成「还没设置」。
    #[test]
    fn both_cloud_marks_translate_untested_instead_of_unset() {
        let mut c = healthy();
        c.cloud_schemes = Some(CloudSchemes {
            listen: true,
            speak: true,
        });
        c.translate = Some(TranslateFact::CloudNotProbed);
        c.setup = Some(SetupFact {
            translate_set: false,
            translate_needed: true,
            lang_pair_ok: true,
            hotkey_conflicts: 0,
            speak_mode_chosen: true,
        });
        let v = build(&c);
        let env_t = find(&v, "env.translate");
        assert_eq!(
            (env_t.state.as_str(), env_t.reason.as_str()),
            ("na", "cloud_untested")
        );
        assert!(env_t.message.contains("本次没测云端腿"));
        assert!(!env_t.message.contains("还没设置"));
        let setup_t = find(&v, "setup.translate");
        assert_eq!(
            (setup_t.state.as_str(), setup_t.reason.as_str()),
            ("na", "cloud_only")
        );
        assert!(!setup_t.message.contains("还没设置"));
        assert_eq!(overlay_verdict("ok", &v), "ok");
    }

    /// N-1298：单方向云端时本地腿的结论保留，但结论必须注明云端腿本次没测。
    #[test]
    fn single_cloud_keeps_local_leg_verdict_and_notes_cloud_leg_untested() {
        let mut c = healthy();
        c.cloud_schemes = Some(CloudSchemes {
            listen: true,
            speak: false,
        });
        c.translate = Some(TranslateFact::Unset { needed: true });
        c.setup = Some(SetupFact {
            translate_set: false,
            translate_needed: true,
            lang_pair_ok: true,
            hotkey_conflicts: 0,
            speak_mode_chosen: true,
        });
        let v = build(&c);
        let env_t = find(&v, "env.translate");
        assert_eq!(env_t.reason, "no_key");
        assert!(env_t.message.contains("本次没测云端腿"));
        assert_eq!(find(&v, "setup.translate").reason, "unset");
    }

    #[test]
    fn mic_without_probe_uses_live_meter_and_models_variants() {
        let mut c = healthy();
        c.mic_probe = None;
        c.mic_live = Some(MicFact::Level(-60.0));
        assert_eq!(find(&build(&c), "env.mic_path").reason, "live_ok");
        c.recog = Some(RecogFact::AsrUnavailable);
        assert_eq!(find(&build(&c), "env.models").reason, "load_failed");
        c.recog = None;
        c.models = Some(ModelsFact::Preparing);
        assert_eq!(find(&build(&c), "env.models").state, "need_you");
    }

    #[test]
    fn missing_non_asr_required_models_mark_the_row_needs_or_downloading() {
        use crate::ipc_models::ModelRoleDto;
        let mut c = healthy();
        c.model_roles = vec![ModelRoleDto::Tts];
        let v = build(&c);
        let item = find(&v, "env.models");
        assert_eq!(item.state, "fail");
        assert_eq!(item.reason, "missing");
        assert!(item.fix.is_some(), "缺项要给重新下载");
        c.model_job_active = true;
        let v = build(&c);
        let item = find(&v, "env.models");
        assert_eq!(item.state, "need_you");
        assert_eq!(item.reason, "downloading");
        assert!(item.fix.is_none(), "下载中不给重复下载");
        c.model_roles.clear();
        let v = build(&c);
        assert_eq!(find(&v, "env.models").reason, "loaded");
    }

    #[test]
    fn undetermined_permission_is_advisory_and_does_not_change_the_verdict() {
        let mut c = healthy();
        c.perm_sys = Some(PermFact::Unknown);
        c.capture_probe = None;
        let v = build(&c);
        assert_eq!(find(&v, "auth.system_audio").reason, "not_determined");
        assert_eq!(overlay_verdict("ok", &v), "ok");
    }

    #[test]
    fn no_item_text_carries_device_names_or_secrets() {
        let v = build(&healthy());
        for i in &v {
            assert!(
                !i.message.contains("MacBook") && !i.message.to_lowercase().contains("key="),
                "{}",
                i.id
            );
        }
    }

    #[test]
    fn serde_roundtrip_and_old_result_without_items_still_parses() {
        let v = build(&healthy());
        let j = serde_json::to_string(&v).unwrap();
        let back: Vec<CheckItem> = serde_json::from_str(&j).unwrap();
        assert_eq!(v, back);
    }

    /// spec/ipc/04a:14：静态文案不写死 BlackHole（设备名可能是别的虚拟麦）。
    #[test]
    fn vmic_driver_copy_is_generic_and_never_names_blackhole() {
        for driver in [
            DriverFact::Present,
            DriverFact::Missing,
            DriverFact::NeedsRestart,
            DriverFact::Unknown,
        ] {
            let item = vmic_driver(&Collected {
                driver: Some(driver),
                ..Collected::default()
            });
            assert_eq!(item.title, "虚拟麦克风");
            assert!(
                !item.message.contains("BlackHole"),
                "文案不得写死设备名：{}",
                item.message
            );
        }
    }
}
