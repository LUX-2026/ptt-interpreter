//! 自测结果的“人话解释”：每个阶段 = ①测了什么 ②依据（检测到的具体事实）③结果与原因 ④要不要你配合 + 一键动作。
//!
//! **依据与判定同源**：事实一律从 [`SelfTestEnv`]（引擎判定所用的同一个事实接口）现读，状态取自上次自测结果的
//! `issues/unverified`（同一份 `ISSUES` 元数据），所以界面、诊断摘要、引擎三者不会各说各话。
//! 只含枚举/数字/固定白话，不含设备名、文本、密钥。词汇固定为：通过 / 没通过 / 没完成 / 无法确认 / 还没测，
//! 不再用“需要留意”“已跳过”“还差一步”这类含糊词。

use serde::{Deserialize, Serialize};
use specta::Type;

use super::engine::{DriverFact, MicFact, ModelsFact, PermFact, SelfTestEnv};
use super::{issue_meta, SelfTestResult, SelftestAction, Severity, STAGES};
use crate::listen::signal::CaptureSignal;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct StageExplain {
    /// `mic|out|listen|asr_tr|bench`
    pub stage: String,
    /// 界面阶段名（声音进入/送出通道/系统声音采集/识别与翻译/本机速度）。
    pub name: String,
    /// ① 这一步测了什么（一句人话）。
    pub tested: String,
    /// ② 依据：此刻检测到的具体事实。
    pub evidence: Vec<String>,
    /// `ok|bad|warn|unverified|not_run`
    pub state: String,
    /// 明确状态词：通过 / 没通过 / 没完成 / 无法确认 / 还没测。
    pub verdict: String,
    /// ③ 原因。
    pub reason: String,
    /// ④ 是否需要你配合：“不用管”或具体要做什么。
    pub need_user: String,
    /// 一键动作（打开系统设置对应页、去设置页…）；没有 = 无需动作。
    pub action: Option<SelftestAction>,
}

/// 顶部结论：发生了什么 → 为什么 → 你要做什么。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct Headline {
    /// `ok|bad|warn|unverified|not_run`
    pub state: String,
    pub what: String,
    pub why: String,
    pub todo: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct SelftestExplain {
    pub headline: Headline,
    pub stages: Vec<StageExplain>,
    /// 自测结果的时间（Unix 毫秒）；没跑过 = 空。
    pub last_at: Option<i64>,
    /// 结构化检查项（A 环境 / B 授权 / C 必设项，spec/ipc/18），取自上次体检结果；没测过 = 空。
    pub items: Vec<super::items::CheckItem>,
}

fn stage_name(s: &str) -> &'static str {
    match s {
        "mic" => "声音进入",
        "out" => "送出通道",
        "listen" => "系统声音采集",
        "asr_tr" => "识别与翻译",
        "bench" => "本机速度",
        _ => "未知阶段",
    }
}

fn tested_text(s: &str) -> &'static str {
    match s {
        "mic" => "检查麦克风有没有授权；麦克风没开时，应用自己短暂打开它、数收到的帧并量底噪（不需要你说话）。",
        "out" => "检查虚拟麦克风是否装好、系统输出有没有被误设成虚拟声卡；送出通道在没人使用时，应用自己往虚拟麦写一段测试音并从同一设备收回验证。",
        "listen" => "检查有没有“系统声音录制”权限（真实探测）；旁听没在跑时，应用自己放一段很短的测试音并从系统声音采集通路收回比对（不需要你播放任何声音），再用一句合成语音验证识别链路。",
        "asr_tr" => "检查语音模型是否完整可用，并向翻译服务发一句固定样例（不含你的内容）验证连通与 Key。",
        "bench" => "取这台电脑的速度基准，决定哪些功能（如克隆声）开得动。",
        _ => "",
    }
}

fn verdict_word(state: &str) -> &'static str {
    match state {
        "ok" => "通过",
        "bad" => "没通过",
        "warn" => "没完成",
        "unverified" => "无法确认",
        _ => "还没测",
    }
}

/// 阶段状态：取自上次自测（同一份 issues 元数据）；从没测过 = `not_run`。
fn state_of(stage: &str, last: Option<&SelfTestResult>) -> (&'static str, Vec<&'static str>) {
    let Some(r) = last else {
        return ("not_run", vec![]);
    };
    let mut ids = Vec::new();
    let mut worst: Option<Severity> = None;
    for i in &r.done.issues {
        if let Some(m) = issue_meta(&i.id) {
            if m.stage == stage {
                ids.push(m.id);
                worst = Some(match (worst, m.severity) {
                    (Some(Severity::Fail), _) | (_, Severity::Fail) => Severity::Fail,
                    _ => Severity::Step,
                });
            }
        }
    }
    let st = match worst {
        Some(Severity::Fail) => "bad",
        Some(Severity::Step) => "warn",
        None if r.done.unverified.iter().any(|u| u == stage) => "unverified",
        None => "ok",
    };
    (st, ids)
}

fn perm_word(p: PermFact, what: &str) -> String {
    match p {
        PermFact::Granted => format!("{what}：已授权"),
        PermFact::Denied => format!("{what}：被拒绝（或需在系统设置里打开）"),
        PermFact::Unknown => {
            format!("{what}：系统没有给出明确结论（尚未询问，或 macOS 不允许静默查询）")
        }
    }
}

/// 有明确问题（issues）时：原因 = 元数据标题；需要你做的 = 元数据里的动作/位置；一键动作 = 元数据动作。
fn from_issue(id: &str) -> Option<(String, String, Option<SelftestAction>)> {
    let m = issue_meta(id)?;
    let act = (!m.label.is_empty() && m.action != "none").then(|| SelftestAction {
        label: m.label.to_string(),
        action: m.action.to_string(),
    });
    let todo = match (m.action, m.where_) {
        ("none", Some(w)) => format!("需要你配合：{w}。完成后点“再测一次”。"),
        (_, Some(w)) if act.is_some() => format!(
            "需要你配合：点“{}”（位置：{w}），处理完回来点“再测一次”。",
            m.label
        ),
        _ if act.is_some() => format!("需要你配合：点“{}”，处理完回来点“再测一次”。", m.label),
        _ => "需要你配合：按上面的说明处理，然后点“再测一次”。".to_string(),
    };
    Some((m.title.to_string(), todo, act))
}

fn explain_stage(
    env: &dyn SelfTestEnv,
    stage: &str,
    last: Option<&SelfTestResult>,
) -> StageExplain {
    let (state, ids) = state_of(stage, last);
    let mut evidence: Vec<String> = Vec::new();
    // 默认（通过/没测）文案，下面按阶段细化。
    let mut reason = match state {
        "ok" => "检查项都满足。".to_string(),
        "not_run" => "还没有自测记录。".to_string(),
        _ => "这一步现在无法确认。".to_string(),
    };
    let mut need = match state {
        "ok" => "不用管。".to_string(),
        "not_run" => "点“再测一次”开始自测（全自动，不需要你说话或播放声音）。".to_string(),
        _ => "点“再测一次”重试。".to_string(),
    };
    let mut action: Option<SelftestAction> = None;

    match stage {
        "mic" => {
            let perm = env.perm_mic();
            evidence.push(perm_word(perm, "麦克风权限"));
            let mic = env.mic();
            evidence.push(match mic {
                MicFact::Level(db) => format!("麦克风信号：有（底噪约 {db:.0} dBFS）"),
                MicFact::Silent => "麦克风信号：帧在来但数字全零（多半选错了麦克风）".into(),
                MicFact::NotOpen => {
                    "麦克风信号：麦克风流当前没开（直通关闭/静音/全停/会议没开始），无法读取".into()
                }
            });
            if state == "unverified" {
                reason = match (perm, mic) {
                    (PermFact::Unknown, _) => "系统还没有明确告诉我麦克风是否授权。".into(),
                    _ => "麦克风流当前没开，读不到信号，所以无法确认声音有没有进来。".into(),
                };
                need =
                    "不用管，也不是故障：开始会议或说一句话让麦克风开起来，再点“再测一次”。".into();
            }
        }
        "out" => {
            evidence.push(match env.driver() {
                DriverFact::Present => "虚拟麦克风（BlackHole）：已安装".into(),
                DriverFact::Missing => "虚拟麦克风（BlackHole）：没检测到".into(),
                DriverFact::NeedsRestart => "虚拟麦克风（BlackHole）：已装好但需要重启 Mac".into(),
                DriverFact::Unknown => "虚拟麦克风（BlackHole）：无法检测".into(),
            });
            if let Some(o) = env.output_device() {
                evidence.push(if o.is_blackhole {
                    "系统声音输出：被设成了 BlackHole（你会听不到会议）".into()
                } else {
                    "系统声音输出：正常设备（不是虚拟声卡）".into()
                });
            } else {
                evidence.push("系统声音输出：读不到默认输出设备".into());
            }
            match env.vmic_stats() {
                Some(s) => evidence.push(format!(
                    "写入通道：{}；距最近一次设备回调 {}；欠载 {} 次；丢弃 {} 个样本",
                    if s.is_alive { "已打开" } else { "未打开" },
                    s.cb_age_ms.map_or("无记录".into(), |m| format!("{m} ms")),
                    s.underruns,
                    s.dropped
                )),
                None => {
                    evidence.push("写入通道：当前没有可读的写入指标（没在往虚拟麦送声音）".into())
                }
            }
            if env.muted() {
                evidence.push("发言：已静音".into());
            }
            if env.stopped() {
                evidence.push("状态：全停中".into());
            }
            if state == "unverified" {
                reason =
                    "写入通道当前没有在工作，看不到健康指标，无法确认声音能送进会议软件。".into();
                need = "不用管：开始会议或让发言链路运行起来后再点“再测一次”。会议软件里选对麦克风是软件测不了的，请自己确认。".into();
            }
        }
        "listen" => {
            let perm = env.perm_system_audio();
            evidence.push(perm_word(perm, "系统声音录制权限"));
            let l = env.listen();
            evidence.push(format!(
                "旁听：{}{}",
                if l.running {
                    "运行中"
                } else {
                    "没有在运行"
                },
                match l.paused_by_user {
                    Some(true) => "（被你暂停）",
                    Some(false) => "（被系统暂停）",
                    None => "",
                }
            ));
            evidence.push(format!(
                "采集回调：{}",
                match l.capture_alive {
                    Some(true) => "持续到达",
                    Some(false) => "没有到达",
                    None => "无法得知",
                }
            ));
            let sig = env.capture_signal();
            evidence.push(format!(
                "收到的声音：{}",
                match sig {
                    Some(CaptureSignal::Heard) => "出现过正常音量的真实声音",
                    Some(CaptureSignal::SilentFrames) =>
                        "收到了音频帧，但从没出现过正常音量（全是静音）",
                    Some(CaptureSignal::NoFrames) => "本次采集还没收到任何音频帧",
                    None => "无法得知",
                }
            ));
            if state == "unverified" {
                let (r, n, a) = match (perm, sig) {
                    (_, Some(CaptureSignal::SilentFrames)) => (
                        "旁听正在运行，但此刻收到的全是静音（没有系统声音在播放）。旁听采集会排除同传箱自己的声音，所以没法用测试音回环。",
                        "不用你播放声音：停止旁听后再点“再测一次”，体检会自动放一段很短的测试音来验证；若一直没有字幕，再点“打开系统设置”检查授权。",
                        true,
                    ),
                    (PermFact::Unknown, _) => (
                        "系统没有明确告诉我有没有“系统声音录制”权限，所以本次没有放测试音。",
                        "需要你配合：点“打开系统设置”给同传箱授权，回来再点“再测一次”。",
                        true,
                    ),
                    _ if !l.running => (
                        "旁听没有在运行，所以没有在采集系统声音。",
                        "需要你配合：开始会议（或点开始旁听）后再点“再测一次”。",
                        false,
                    ),
                    _ => (
                        "识别验证暂时没法进行（语音模型没就绪，或合成语音不可用）。",
                        "不用管：等语音模型准备好后点“再测一次”。",
                        false,
                    ),
                };
                reason = r.into();
                need = n.into();
                if a {
                    action = Some(SelftestAction {
                        label: "打开系统设置".into(),
                        action: "open_settings:screen_audio".into(),
                    });
                }
            }
        }
        "asr_tr" => {
            evidence.push(
                match env.models() {
                    ModelsFact::Ready => "语音模型：完整可用",
                    ModelsFact::Preparing => "语音模型：还在下载",
                    ModelsFact::Broken => "语音模型：缺失或损坏",
                    ModelsFact::Unknown => "语音模型：读不到清单",
                }
                .to_string(),
            );
            evidence.push(match last {
                Some(_) if ids.is_empty() && state == "ok" => {
                    "翻译服务：上次自测连通且 Key 有效".into()
                }
                Some(_) if !ids.is_empty() => "翻译服务：见下方原因（取自上次自测）".into(),
                _ => "翻译服务：本次没有实时探测（避免耗费额度），结论取自上次自测".into(),
            });
            if state == "unverified" {
                reason = "语音模型还在准备，或没有翻译需求，这一步无法确认。".into();
                need = "不用管：模型下载完成后点“再测一次”。".into();
            }
        }
        _ => {
            evidence.push(if env.bench_cached() {
                "速度基准：已有实测记录".to_string()
            } else {
                "速度基准：还没有实测记录".to_string()
            });
            if state == "unverified" || state == "not_run" {
                need = "不用管：这一步只影响哪些高级功能默认开启，不影响基本使用。".into();
            }
        }
    }

    // 有明确 issues：原因/动作以元数据为准（覆盖上面的默认文案）。
    if let Some(id) = ids.first() {
        if let Some((title, todo, act)) = from_issue(id) {
            reason = title;
            need = todo;
            action = act;
        }
    }

    StageExplain {
        stage: stage.into(),
        name: stage_name(stage).into(),
        tested: tested_text(stage).into(),
        evidence,
        state: state.into(),
        verdict: verdict_word(state).into(),
        reason,
        need_user: need,
        action,
    }
}

/// 顶部结论：取最严重阶段（没通过 > 没完成 > 无法确认 > 通过）。
fn headline(stages: &[StageExplain], last: Option<&SelfTestResult>) -> Headline {
    if last.is_none() {
        return Headline {
            state: "not_run".into(),
            what: "还没有做过自测。".into(),
            why:
                "体检会全自动检查：环境与通路是否就位、系统权限是否已授权、必须设置的项目是否已设。"
                    .into(),
            todo: "点“再测一次”开始（不需要你说话或播放声音）。".into(),
        };
    }
    let pick = |s: &str| stages.iter().find(|x| x.state == s);
    if let Some(b) = pick("bad").or_else(|| pick("warn")) {
        return Headline {
            state: b.state.clone(),
            what: format!("“{}”这一步{}。", b.name, b.verdict),
            why: b.reason.clone(),
            todo: b.need_user.clone(),
        };
    }
    if let Some(u) = pick("unverified") {
        return Headline {
            state: "unverified".into(),
            what: format!("“{}”这一步无法确认，其余已通过。", u.name),
            why: u.reason.clone(),
            todo: u.need_user.clone(),
        };
    }
    Headline {
        state: "ok".into(),
        what: "五项自测全部通过。".into(),
        why: "依据见下方每一步列出的检测事实。".into(),
        todo: "不用管。".into(),
    }
}

/// 生成解释（事实现读，状态取自 `last`）。
pub fn explain(env: &dyn SelfTestEnv, last: Option<&SelfTestResult>) -> SelftestExplain {
    let stages: Vec<StageExplain> = STAGES.iter().map(|s| explain_stage(env, s, last)).collect();
    SelftestExplain {
        headline: headline(&stages, last),
        stages,
        last_at: last.map(|r| r.done.at),
        items: last.map(|r| r.done.items.clone()).unwrap_or_default(),
    }
}

/// 渲染成 Markdown 行（诊断摘要里用）。
pub fn to_markdown_rows(e: &SelftestExplain) -> Vec<(String, String)> {
    let mut rows = vec![
        ("结论·发生了什么".to_string(), e.headline.what.clone()),
        ("结论·为什么".to_string(), e.headline.why.clone()),
        ("结论·你要做什么".to_string(), e.headline.todo.clone()),
    ];
    for s in &e.stages {
        rows.push((
            format!("{}（{}）", s.name, s.stage),
            format!(
                "{}｜测了什么：{}｜依据：{}｜原因：{}｜需要你配合：{}",
                s.verdict,
                s.tested,
                s.evidence.join("；"),
                s.reason,
                s.need_user
            ),
        ));
    }
    rows
}
