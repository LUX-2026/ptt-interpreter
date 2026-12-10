//! 向导增强的纯逻辑（T-0039）：必需/可选两段步骤状态机、BlackHole 安装闭环、大模型磁盘检查、
//! AI 三选一与“真翻一句”判定、演练模式输出门控。（预设切换即时反馈由前端 `lib/wizard/preset.ts` 实现，Rust 冗余版已删，P3-v1-03-6。）
//!
//! 全部经 trait/参数注入（磁盘余量、驱动安装、回环测试、时钟），本模块不做 IO、不 sleep、不含平台 API；
//! 用户可见文案由前端按本模块给出的枚举码映射（zh-CN.json），这里不写界面文字。契约见 UI设计 §10/§20/§21。

use std::collections::BTreeSet;

use ptt_platform::{PermKind, PermState};

use crate::env::{PermEntry, VmicStatus};
use crate::tier::Tier;

// ───────────────────────── 步骤与用法 ─────────────────────────

/// 向导步骤。前 4 个为“必需段”（≤5 分钟，到试听页出字幕），其余为“可选段”（主窗口“完成设置”清单）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum StepId {
    /// 检查这台电脑并选主要用法
    Check,
    /// 授权
    Perms,
    /// AI 服务（云/本地/稍后）
    Ai,
    /// 试听页
    Preview,
    /// 大模型按需下载
    Models,
    /// BlackHole 安装与回环测试
    Vmic,
    /// 录制声音
    Voice,
    /// 会议软件麦克风指引
    Guide,
    /// 演练
    Rehearsal,
}

pub const ALL_STEPS: [StepId; 9] = [
    StepId::Check,
    StepId::Perms,
    StepId::Ai,
    StepId::Preview,
    StepId::Models,
    StepId::Vmic,
    StepId::Voice,
    StepId::Guide,
    StepId::Rehearsal,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Required,
    Optional,
}

impl StepId {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Check => "check",
            Self::Perms => "perms",
            Self::Ai => "ai",
            Self::Preview => "preview",
            Self::Models => "models",
            Self::Vmic => "vmic",
            Self::Voice => "voice",
            Self::Guide => "guide",
            Self::Rehearsal => "rehearsal",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        ALL_STEPS.into_iter().find(|x| x.as_str() == s)
    }

    pub fn phase(self) -> Phase {
        match self {
            Self::Check | Self::Perms | Self::Ai | Self::Preview => Phase::Required,
            _ => Phase::Optional,
        }
    }

    /// 写入 `onboarding.step`（1..=6）的序号：必需段为 1..=4；可选段不占进度条，统一记 4。
    pub fn onboarding_index(self) -> u8 {
        match self {
            Self::Check => 1,
            Self::Perms => 2,
            Self::Ai => 3,
            _ => 4,
        }
    }
}

/// 主要用法 = 预设（对应 `preset` 配置值）。向导默认 `SubtitleOnly`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Usage {
    SubtitleOnly,
    ListenVoice,
    Careful,
    Fast,
}

impl Usage {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SubtitleOnly => "subtitle_only",
            Self::ListenVoice => "listen_voice",
            Self::Careful => "careful",
            Self::Fast => "fast",
        }
    }

    /// `custom` 与未知值返回 None（“自定义”是状态不是可选预设）。
    pub fn parse(s: &str) -> Option<Self> {
        [
            Self::SubtitleOnly,
            Self::ListenVoice,
            Self::Careful,
            Self::Fast,
        ]
        .into_iter()
        .find(|u| u.as_str() == s)
    }

    /// 预设是否含“我说”。
    pub fn includes_speak(self) -> bool {
        matches!(self, Self::Careful | Self::Fast)
    }
}

/// 环境上下文：由自检与平台能力给出。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WizardCtx {
    pub usage: Usage,
    /// 自检后的档位；未测为 None。
    pub tier: Option<Tier>,
    /// 平台是否需要虚拟麦驱动（`PlatformCaps.needs_virtual_mic_driver`）。
    pub needs_vmic_driver: bool,
}

/// 某步在当前用法/档位下是否出现。必需段恒出现；可选段按用法裁剪（UI设计 §20.1）。
pub fn step_applicable(step: StepId, ctx: &WizardCtx) -> bool {
    match step {
        StepId::Check | StepId::Perms | StepId::Ai | StepId::Preview => true,
        // 大模型只给“发言+克隆”用；C 档克隆默认关，不主动推荐下载。
        StepId::Models => ctx.usage.includes_speak() && ctx.tier != Some(Tier::C),
        StepId::Vmic => ctx.usage.includes_speak() && ctx.needs_vmic_driver,
        StepId::Voice | StepId::Guide | StepId::Rehearsal => ctx.usage.includes_speak(),
    }
}

/// 该用法在“授权”步需要的权限：系统音频恒需；含“我说”再加麦克风。
pub fn required_perms(usage: Usage) -> Vec<PermKind> {
    let mut v = vec![PermKind::SystemAudio];
    if usage.includes_speak() {
        v.push(PermKind::Microphone);
    }
    v
}

/// 单项权限是否满足：Granted / NotApplicable 视为满足；未知/静音不算。
/// 向导的权限快照（`perms_check`）与本模块的 `perms_satisfied` 共用这一条判定。
pub fn perm_state_satisfied(state: PermState) -> bool {
    matches!(state, PermState::Granted | PermState::NotApplicable)
}

/// 授权是否满足：所需权限均为 Granted（NotApplicable 视为满足；未知/静音不算）。
pub fn perms_satisfied(usage: Usage, perms: &[PermEntry]) -> bool {
    required_perms(usage).into_iter().all(|k| {
        perms
            .iter()
            .find(|p| p.kind == k)
            .is_some_and(|p| perm_state_satisfied(p.state))
    })
}

// ───────────────────── 首启四步与四项地基（票 35） ─────────────────────

/// 首启引导的步数：欢迎 → 权限 → 翻译服务 → 语言对；完成页不占步骤编号（见 `docs/design/DESIGN.md`）。
pub const ONBOARDING_STEP_COUNT: u8 = 4;

/// 首启引导的四步（顺序即界面顺序）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum OnboardingStep {
    Welcome,
    Permissions,
    Translate,
    LanguagePair,
}

impl OnboardingStep {
    pub const ALL: [Self; ONBOARDING_STEP_COUNT as usize] = [
        Self::Welcome,
        Self::Permissions,
        Self::Translate,
        Self::LanguagePair,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Welcome => "welcome",
            Self::Permissions => "permissions",
            Self::Translate => "translate",
            Self::LanguagePair => "language_pair",
        }
    }

    /// 写入 `onboarding.step` 的 1-based 序号。
    pub fn number(self) -> u8 {
        match self {
            Self::Welcome => 1,
            Self::Permissions => 2,
            Self::Translate => 3,
            Self::LanguagePair => 4,
        }
    }
}

/// 四项地基：`onboarding.done` 的唯一判据（WA-1 / WA-3；虚拟麦不参与）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Foundation {
    SystemAudio,
    Microphone,
    Translate,
    Models,
}

impl Foundation {
    /// 固定顺序（`pending` / `done` 的唯一顺序来源）。
    pub const ALL: [Self; 4] = [
        Self::SystemAudio,
        Self::Microphone,
        Self::Translate,
        Self::Models,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::SystemAudio => "system_audio",
            Self::Microphone => "microphone",
            Self::Translate => "translate",
            Self::Models => "models",
        }
    }

    /// 续走时回到的那一步：权限/随包组件在权限步检查，翻译在翻译步（见 `docs/design/DESIGN.md`）。
    pub fn resume_step(self) -> OnboardingStep {
        match self {
            Self::SystemAudio | Self::Microphone | Self::Models => OnboardingStep::Permissions,
            Self::Translate => OnboardingStep::Translate,
        }
    }
}

/// 四项地基的实况（由设备状态/权限/测试结果派生）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Foundations {
    pub system_audio: bool,
    pub microphone: bool,
    pub translate: bool,
    pub models: bool,
}

impl Foundations {
    /// 四项地基在当前用途下是否全通。
    ///
    /// `speak_required` = 有效发言模式为 `hold`/`auto`。只听（`off`）不欠麦克风：
    /// 麦克风不参与 `done` 判定，也不会把用户送回权限步（票 132 PERM-6 / PERM-7）。
    pub fn all_ok(self, speak_required: bool) -> bool {
        self.missing(speak_required).is_empty()
    }

    /// 某项地基是否已满足。
    pub fn ok(self, f: Foundation) -> bool {
        match f {
            Foundation::SystemAudio => self.system_audio,
            Foundation::Microphone => self.microphone,
            Foundation::Translate => self.translate,
            Foundation::Models => self.models,
        }
    }

    /// 未满足的地基，按 [`Foundation::ALL`] 的固定顺序；只听时麦克风不参与。
    pub fn missing(self, speak_required: bool) -> Vec<Foundation> {
        Foundation::ALL
            .into_iter()
            .filter(|&f| f != Foundation::Microphone || speak_required)
            .filter(|&f| !self.ok(f))
            .collect()
    }
}

/// 完成判定：`done` 只看四项地基；`virtual_mic_installed` 不参与（WA-1 / WA-3 / WA-14）。
/// 至少一项未通 = `done-degraded`：走完本次流程但 **不写** `onboarding.done`（G13）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnboardingCompletion {
    pub done: bool,
    pub missing: Vec<Foundation>,
    /// 下次启动的续走步骤（`done` 时回到语言对；缺口时回到第一个未满足的地基所在步）。
    pub resume_step: OnboardingStep,
}

pub fn onboarding_completion(
    foundations: Foundations,
    _virtual_mic_installed: bool,
    speak_required: bool,
) -> OnboardingCompletion {
    let missing = foundations.missing(speak_required);
    let resume_step = missing
        .first()
        .map_or(OnboardingStep::LanguagePair, |f| f.resume_step());
    OnboardingCompletion {
        done: missing.is_empty(),
        missing,
        resume_step,
    }
}

/// 「已走 N/4」：按实际到达步数（1..=4），跳过或未走的不计；越界收敛到 1。
pub fn reached_progress(reached: u8) -> (u8, u8) {
    (
        reached.clamp(1, ONBOARDING_STEP_COUNT),
        ONBOARDING_STEP_COUNT,
    )
}

// ───────────────────────── 状态机 ─────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiChoice {
    /// 在线 AI（推荐，默认预选）
    Cloud,
    Local,
    /// 系统翻译（Apple 系统框架；无 Key，需已装语言包）
    SystemMt,
    /// 云端同传（音到音；Gemini / 豆包凭据由 `link.*` 配置承载）
    Realtime,
    /// 稍后配置：试听页走内置预置译文并标“演示”
    Later,
}

impl AiChoice {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cloud => "cloud",
            Self::Local => "local",
            Self::SystemMt => "system_mt",
            Self::Realtime => "realtime",
            Self::Later => "later",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        [
            Self::Cloud,
            Self::Local,
            Self::SystemMt,
            Self::Realtime,
            Self::Later,
        ]
        .into_iter()
        .find(|c| c.as_str() == s)
    }
    /// 该选择下用户必须填的字段数：云=1（Key；地址/模型取服务商预置），本地/系统翻译/云端同传/稍后=0。
    pub fn required_fields(self) -> u8 {
        match self {
            Self::Cloud => 1,
            _ => 0,
        }
    }
}

/// 自检结果（来自 bench）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckOutcome {
    Passed,
    /// 系统低于 15.0：仅作诊断（运行时记一条 warn），**不阻断**；但不跑探测，也不给档位。
    OsUnsupported,
    /// 自检失败/超时
    Failed,
}

/// 基础版“检查这台电脑”（不跑真实 ASR 基准）：系统版本 <15.0 → `(OsUnsupported, None)`
/// （诊断，不阻断，也不给档位）；否则只按硬件给**预计档位**
/// （`expected_tier`：Apple 芯片 ≥16GB→A、8–16GB→B，Intel 或 <8GB→C）。
/// 真实基准判档见 [`crate::tier::classify`]，待 bench 接线后替换（登记 git 历史）。
pub fn hardware_check(
    hw: &crate::tier::HardwareInfo,
    rules: &crate::tier::TierRules,
) -> (CheckOutcome, Option<Tier>) {
    if !hw.os.supported() {
        return (CheckOutcome::OsUnsupported, None);
    }
    (
        CheckOutcome::Passed,
        Some(crate::tier::expected_tier(hw, rules)),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CheckState {
    Pending,
    Ready,
    Failed,
}

/// 连接测试的阶段：连得上 → 鉴权通过 → 真翻一句。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AiTestStage {
    Connect,
    Auth,
    Translate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AiTestOutcome {
    /// 最远到达的阶段
    pub stage: AiTestStage,
    pub ok: bool,
    /// 译文非空
    pub translated_nonempty: bool,
}

impl AiTestOutcome {
    /// 只有走完“真翻一句”且译文非空才算通过；只连得上或只鉴权通过都不算。
    pub fn passed(&self) -> bool {
        self.ok && self.stage == AiTestStage::Translate && self.translated_nonempty
    }
}

/// 用户动作与系统事件。`is_click` 为真的计入点击预算。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WizardAction {
    SetUsage(Usage),
    /// 系统事件：自检结束
    CheckFinished(CheckOutcome),
    /// 自检失败后“用保守设置继续”
    UseConservative,
    /// 点 [去授权]/[测试]
    PermAuthorize,
    /// 系统事件：授权状态刷新（由 `perms_satisfied` 得出）
    PermsUpdated(bool),
    ChooseAi(AiChoice),
    /// 输入/粘贴 Key 或换服务商（不计点击）。`fingerprint` 是“服务商+Key”的指纹（不含明文）：
    /// 指纹或“是否已填”任一变化，旧的测试通过状态即作废。
    EditApiKey {
        filled: bool,
        fingerprint: u64,
    },
    /// 点 [测试连接]
    TestConnection,
    /// 系统事件：测试结果
    AiTestResult(AiTestOutcome),
    /// 点 [开始试听]
    StartPreview,
    Next,
    Back,
    /// 可选步骤点“稍后”
    Later,
    /// 从清单打开可选步骤（必需段完成后）
    Open(StepId),
    /// 系统事件：可选步骤的子流程已通过（如 `VmicFlow` Ready、录音质量通过、下载校验完成）
    MarkDone(StepId),
}

impl WizardAction {
    pub fn is_click(&self) -> bool {
        !matches!(
            self,
            Self::CheckFinished(_)
                | Self::PermsUpdated(_)
                | Self::EditApiKey { .. }
                | Self::AiTestResult(_)
                | Self::MarkDone(_)
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Block {
    CheckPending,
    PermsMissing,
    AiNotChosen,
    /// 云/本地选了但没通过“真翻一句”
    AiNotTested,
    /// 云选了但没填 Key
    KeyMissing,
    PreviewNotShown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WizardError {
    Blocked(Block),
    /// 必需段不能“稍后”（AI 用“稍后配置”三选一）
    LaterNotAllowed,
    /// 必需段未完成，不能进可选段
    RequiredNotDone,
    NotApplicable(StepId),
    /// 动作不在当前步骤
    WrongStep,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewMode {
    /// 用真实翻译接口
    Live,
    /// 内置预置译文，界面标“演示”
    Demo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepStatus {
    Pending,
    Done,
    Later,
    /// 当前用法下不出现
    Hidden,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HomeBanner {
    /// 首页常驻“去设置 AI”
    SetupAi,
}

/// 需要落盘的进度（`onboarding.*`）；字符串键见 `StepId::as_str`/`AiChoice::as_str`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Persisted {
    /// `onboarding.step`（1..=6）
    pub step: u8,
    /// `onboarding.done`：必需段已完成（旁听可用）
    pub done: bool,
    /// `onboarding.ai_choice`
    pub ai_choice: Option<AiChoice>,
    /// `onboarding.done_steps`
    pub done_steps: Vec<StepId>,
    /// `onboarding.later_steps`
    pub later_steps: Vec<StepId>,
}

/// 试听页点击预算（含授权在系统设置里的 2 次点击）。
pub const MAX_CLICKS_TO_PREVIEW: u32 = 8;
/// 系统设置里开启授权大约需要的点击数（计入预算的保守估计）。
pub const SYSTEM_PERM_CLICKS: u32 = 2;

#[derive(Debug, Clone)]
pub struct Wizard {
    ctx: WizardCtx,
    current: StepId,
    check: CheckState,
    perms_ok: bool,
    ai: Option<AiChoice>,
    key_filled: bool,
    key_fingerprint: u64,
    ai_tested: bool,
    preview_shown: bool,
    required_done: bool,
    done: BTreeSet<StepId>,
    later: BTreeSet<StepId>,
    clicks: u32,
}

impl Wizard {
    /// 全新状态：默认“只看字幕”、AI 预选“云”。
    pub fn new(ctx: WizardCtx) -> Self {
        Self {
            ctx,
            current: StepId::Check,
            check: CheckState::Pending,
            perms_ok: false,
            ai: Some(AiChoice::Cloud),
            key_filled: false,
            key_fingerprint: 0,
            ai_tested: false,
            preview_shown: false,
            required_done: false,
            done: BTreeSet::new(),
            later: BTreeSet::new(),
            clicks: 0,
        }
    }

    /// 从落盘进度恢复（中途关闭/重启后回到未完成的那一步）。检查/授权/测试结果需重新探测，不信任落盘。
    pub fn restore(ctx: WizardCtx, p: &Persisted) -> Self {
        let mut w = Self::new(ctx);
        w.ai = p.ai_choice.or(w.ai);
        w.required_done = p.done;
        w.done = p.done_steps.iter().copied().collect();
        w.later = p.later_steps.iter().copied().collect();
        w.current = if p.done {
            StepId::Preview
        } else {
            match p.step {
                2 => StepId::Perms,
                3 => StepId::Ai,
                4 => StepId::Preview,
                _ => StepId::Check,
            }
        };
        if p.done {
            w.check = CheckState::Ready;
            w.perms_ok = true;
            w.preview_shown = true;
            w.ai_tested = p.ai_choice.is_some_and(|c| c != AiChoice::Later);
        }
        w
    }

    pub fn current(&self) -> StepId {
        self.current
    }
    pub fn clicks(&self) -> u32 {
        self.clicks
    }
    pub fn ai_choice(&self) -> Option<AiChoice> {
        self.ai
    }
    pub fn usage(&self) -> Usage {
        self.ctx.usage
    }

    /// 必需段已完成 = 旁听可用。可选步骤的“稍后”与未完成永不影响这一项。
    pub fn listen_ready(&self) -> bool {
        self.required_done
    }

    /// 试听页模式：选“稍后配置 AI”（或未通过测试）走内置预置译文并标“演示”。
    pub fn preview_mode(&self) -> PreviewMode {
        match self.ai {
            Some(AiChoice::Cloud | AiChoice::Local | AiChoice::SystemMt | AiChoice::Realtime)
                if self.ai_tested =>
            {
                PreviewMode::Live
            }
            _ => PreviewMode::Demo,
        }
    }

    /// 当前必填项个数（0/1）：只有“云”要填 Key。
    pub fn required_fields(&self) -> u8 {
        self.ai.map_or(0, AiChoice::required_fields)
    }

    /// 当前步能否点“下一步”；不能则给出原因（前端据此显示一句白话）。
    pub fn can_advance(&self) -> Result<(), Block> {
        match self.current {
            StepId::Check => match self.check {
                CheckState::Ready => Ok(()),
                CheckState::Pending => Err(Block::CheckPending),
                // 失败时需点“用保守设置继续”才进入 Ready
                CheckState::Failed => Err(Block::CheckPending),
            },
            StepId::Perms => {
                if self.perms_ok {
                    Ok(())
                } else {
                    Err(Block::PermsMissing)
                }
            }
            StepId::Ai => match self.ai {
                None => Err(Block::AiNotChosen),
                Some(AiChoice::Later) => Ok(()),
                Some(AiChoice::Cloud) if !self.key_filled && !self.ai_tested => {
                    Err(Block::KeyMissing)
                }
                Some(_) if self.ai_tested => Ok(()),
                Some(_) => Err(Block::AiNotTested),
            },
            StepId::Preview => {
                if self.preview_shown {
                    Ok(())
                } else {
                    Err(Block::PreviewNotShown)
                }
            }
            _ => Ok(()),
        }
    }

    pub fn apply(&mut self, a: WizardAction) -> Result<(), WizardError> {
        let r = self.apply_inner(a);
        if r.is_ok() && a.is_click() {
            self.clicks += 1;
        }
        r
    }

    fn apply_inner(&mut self, a: WizardAction) -> Result<(), WizardError> {
        use WizardAction as A;
        match a {
            A::SetUsage(u) => {
                self.require(StepId::Check)?;
                self.ctx.usage = u;
                Ok(())
            }
            A::CheckFinished(o) => {
                self.require(StepId::Check)?;
                self.check = match o {
                    CheckOutcome::Passed => CheckState::Ready,
                    // 版本过低只作诊断（启动时已记一条 warn），向导照常继续。
                    CheckOutcome::OsUnsupported => CheckState::Ready,
                    CheckOutcome::Failed => CheckState::Failed,
                };
                Ok(())
            }
            A::UseConservative => {
                self.require(StepId::Check)?;
                if self.check != CheckState::Failed {
                    return Err(WizardError::WrongStep);
                }
                // 按 C 档默认继续（UI设计 §10 第 1 步分支）。
                self.ctx.tier = Some(Tier::C);
                self.check = CheckState::Ready;
                Ok(())
            }
            A::PermAuthorize => self.require(StepId::Perms),
            A::PermsUpdated(ok) => {
                self.require(StepId::Perms)?;
                self.perms_ok = ok;
                Ok(())
            }
            A::ChooseAi(c) => {
                self.require(StepId::Ai)?;
                if self.ai != Some(c) {
                    // 换选项后旧的测试结果作废。
                    self.ai_tested = false;
                }
                self.ai = Some(c);
                Ok(())
            }
            A::EditApiKey {
                filled,
                fingerprint,
            } => {
                self.require(StepId::Ai)?;
                if self.key_filled != filled || self.key_fingerprint != fingerprint {
                    self.ai_tested = false;
                }
                self.key_filled = filled;
                self.key_fingerprint = fingerprint;
                Ok(())
            }
            A::TestConnection => {
                self.require(StepId::Ai)?;
                match self.ai {
                    Some(AiChoice::Later) | None => Err(WizardError::WrongStep),
                    Some(AiChoice::Cloud) if !self.key_filled => {
                        Err(WizardError::Blocked(Block::KeyMissing))
                    }
                    Some(_) => Ok(()),
                }
            }
            A::AiTestResult(o) => {
                self.require(StepId::Ai)?;
                self.ai_tested = o.passed();
                Ok(())
            }
            A::StartPreview => {
                self.require(StepId::Preview)?;
                self.preview_shown = true;
                Ok(())
            }
            A::Next => self.next(),
            A::Back => {
                if self.required_done {
                    return Err(WizardError::WrongStep);
                }
                let prev = match self.current {
                    StepId::Perms => StepId::Check,
                    StepId::Ai => StepId::Perms,
                    StepId::Preview => StepId::Ai,
                    _ => return Err(WizardError::WrongStep),
                };
                self.current = prev;
                Ok(())
            }
            A::Later => {
                if self.current.phase() == Phase::Required {
                    return Err(WizardError::LaterNotAllowed);
                }
                self.later.insert(self.current);
                self.done.remove(&self.current);
                Ok(())
            }
            A::Open(s) => {
                if !self.required_done {
                    return Err(WizardError::RequiredNotDone);
                }
                if s.phase() != Phase::Optional {
                    return Err(WizardError::WrongStep);
                }
                if !step_applicable(s, &self.ctx) {
                    return Err(WizardError::NotApplicable(s));
                }
                self.current = s;
                Ok(())
            }
            A::MarkDone(s) => {
                if !self.required_done {
                    return Err(WizardError::RequiredNotDone);
                }
                if s.phase() != Phase::Optional {
                    return Err(WizardError::WrongStep);
                }
                if !step_applicable(s, &self.ctx) {
                    return Err(WizardError::NotApplicable(s));
                }
                self.later.remove(&s);
                self.done.insert(s);
                Ok(())
            }
        }
    }

    fn require(&self, s: StepId) -> Result<(), WizardError> {
        if self.current == s && !self.required_done {
            Ok(())
        } else {
            Err(WizardError::WrongStep)
        }
    }

    fn next(&mut self) -> Result<(), WizardError> {
        if self.required_done {
            return Err(WizardError::WrongStep);
        }
        self.can_advance().map_err(WizardError::Blocked)?;
        match self.current {
            StepId::Check => self.current = StepId::Perms,
            StepId::Perms => self.current = StepId::Ai,
            StepId::Ai => self.current = StepId::Preview,
            StepId::Preview => {
                self.required_done = true;
                self.done.insert(StepId::Preview);
            }
            _ => {}
        }
        Ok(())
    }

    /// 步骤状态（清单与进度条用）。
    pub fn status(&self, s: StepId) -> StepStatus {
        if !step_applicable(s, &self.ctx) {
            return StepStatus::Hidden;
        }
        if self.later.contains(&s) {
            StepStatus::Later
        } else if self.done.contains(&s) || (s.phase() == Phase::Required && self.is_past(s)) {
            StepStatus::Done
        } else {
            StepStatus::Pending
        }
    }

    fn is_past(&self, s: StepId) -> bool {
        self.required_done
            || ALL_STEPS.iter().position(|x| *x == s)
                < ALL_STEPS.iter().position(|x| *x == self.current)
    }

    /// 主窗口“完成设置 n/m”：仅统计当前用法下出现的可选步骤；“稍后”不计入已完成。
    pub fn checklist_progress(&self) -> (usize, usize) {
        let items: Vec<_> = ALL_STEPS
            .into_iter()
            .filter(|s| s.phase() == Phase::Optional && step_applicable(*s, &self.ctx))
            .collect();
        let done = items
            .iter()
            .filter(|s| self.status(**s) == StepStatus::Done)
            .count();
        (done, items.len())
    }

    /// 菜单栏“完成设置”黄点：必需段未完成，或可选段有未完成项。
    pub fn setup_incomplete(&self) -> bool {
        if !self.required_done {
            return true;
        }
        let (d, n) = self.checklist_progress();
        d < n
    }

    pub fn persisted(&self) -> Persisted {
        Persisted {
            step: if self.required_done {
                4
            } else {
                self.current.onboarding_index()
            },
            done: self.required_done,
            ai_choice: self.ai,
            done_steps: self.done.iter().copied().collect(),
            later_steps: self.later.iter().copied().collect(),
        }
    }
}

/// 首页常驻“去设置 AI”：向导完成且选了“稍后”、或 AI 实际未配置时显示；配好后消失。
pub fn home_banner(required_done: bool, ai_configured: bool) -> Option<HomeBanner> {
    (required_done && !ai_configured).then_some(HomeBanner::SetupAi)
}

// ───────────────────────── 大模型下载与磁盘 ─────────────────────────

/// 剩余磁盘探测（真实实现在 app 层；注入便于测试）。
pub trait DiskProbe: Send + Sync {
    /// 模型目录所在卷的可用字节；读不到返回 None。
    fn free_bytes(&self) -> Option<u64>;
}

#[derive(Debug, Clone, Copy)]
pub struct StaticDisk(pub Option<u64>);
impl DiskProbe for StaticDisk {
    fn free_bytes(&self) -> Option<u64> {
        self.0
    }
}

/// 待下载的大模型（大小取自 models-manifest 的 `size_bytes`，由调用方传入）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelNeed {
    pub id: String,
    pub size_bytes: u64,
    pub installed: bool,
}

/// 解压/校验临时占用按下载量的比例（自拟初值，待真机标定）。
/// 注意（P3-v1-03-7）：供给侧 `ptt_models::store` 对压缩包型另按 `size×3` 预留（下载包 + 解压），两套口径互不派生；
/// 向导侧这里只做“开始前的粗预检”，真正下载时供给侧还会再校验一次磁盘，所以偏差只会导致“下载时才报磁盘不足”，不会写坏盘。
/// 两处常数都待真机标定，改一处时务必同看另一处。
pub const EXTRACT_OVERHEAD_PCT: u64 = 20;
/// 下载后至少给系统留的余量（自拟初值）。
pub const DISK_RESERVE_BYTES: u64 = 1 << 30;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadVerdict {
    /// 无需下载
    NothingToDownload,
    /// 空间够
    Ok { need_bytes: u64, free_bytes: u64 },
    /// 空间不足，不开始下载；界面显示还缺多少
    Insufficient {
        need_bytes: u64,
        free_bytes: u64,
        short_by: u64,
    },
    /// 读不到剩余空间：显示大小并让用户自己决定
    Unknown { need_bytes: u64 },
}

/// 按需下载的前置检查：只统计未安装的模型；需要 = 下载量 +20% 解压余量 + 1GiB 保留。
pub fn plan_download(models: &[ModelNeed], disk: &dyn DiskProbe) -> DownloadVerdict {
    let download: u64 = models
        .iter()
        .filter(|m| !m.installed)
        .fold(0u64, |a, m| a.saturating_add(m.size_bytes));
    if download == 0 {
        return DownloadVerdict::NothingToDownload;
    }
    let need = download
        .saturating_add(download / 100 * EXTRACT_OVERHEAD_PCT)
        .saturating_add(DISK_RESERVE_BYTES);
    match disk.free_bytes() {
        None => DownloadVerdict::Unknown { need_bytes: need },
        Some(free) if free >= need => DownloadVerdict::Ok {
            need_bytes: need,
            free_bytes: free,
        },
        Some(free) => DownloadVerdict::Insufficient {
            need_bytes: need,
            free_bytes: free,
            short_by: need - free,
        },
    }
}

// ───────────────────────── BlackHole 安装闭环 ─────────────────────────

/// 安装失败的原因（决定给用户哪一句白话与是否可重试）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallFailure {
    /// 连不上下载地址、下载中断或临时文件写不进去。
    Download,
    /// 安装包大小或 sha256 与清单不符：已中止，临时文件已删除。
    Verify,
    /// 包校验通过，但系统安装器没有装成（非用户取消）。
    Installer,
    /// 当前状态或平台不允许自动安装（驱动已在盘但未加载、非 macOS）。
    Unsupported,
}

/// [安装] 的结果：`Cancelled` 是用户取消密码框，不是错误。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallOutcome {
    /// 安装完成（随后仍要等设备出现并做回环测试）。
    Installed,
    /// 用户取消了系统密码框：回到初始说明页，不报错。
    Cancelled,
    Failed(InstallFailure),
}

/// 需要管理员权限的动作（重启音频服务）的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdminResult {
    Ok,
    /// 用户取消了密码框：状态不变。
    Cancelled,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LoopbackResult {
    /// 在虚拟麦上测到信号（峰值 dBFS）
    Level(f32),
    /// 通了但没信号
    Silent,
    /// 设备不存在
    NoDevice,
}

/// 虚拟麦安装与测试的外部能力（经 mock 测试；真实实现在 app 层）。
pub trait VmicSetup {
    fn detect(&self) -> VmicStatus;
    /// 下载、校验并调起系统安装器（会弹一次管理员密码框）。
    fn install(&self) -> InstallOutcome;
    /// 重启系统音频服务（coreaudiod）；会让声音中断 1–2 秒。
    fn restart_audio_service(&self) -> AdminResult;
    /// 用测试音经虚拟麦回环检测。
    fn loopback_test(&self) -> LoopbackResult;
}

/// 装完等设备出现的最长时间（UI设计 §10 第 3 步：30 秒）。
pub const DEVICE_WAIT_MS: u64 = 30_000;
/// 回环测试判有信号的峰值下限（自拟初值）。
pub const LOOPBACK_MIN_PEAK_DBFS: f32 = -50.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VmicPhase {
    /// 三行说明：做什么 / 需输入一次电脑密码 / 可在 帮助→卸载 移除
    Explain,
    WaitingDevice,
    /// 30 秒仍没看到设备：[一键修复（声音中断 1–2 秒）] [重启电脑后继续]
    DeviceMissing,
    /// 用户选重启：进度已保存，回来继续
    RebootRequired,
    /// 设备在，待回环测试
    ReadyToTest,
    /// 回环测试通过：才打勾
    Ready,
    InstallFailed,
    /// 通了但没信号
    LoopbackFailed,
}

#[derive(Debug, Clone)]
pub struct VmicFlow {
    phase: VmicPhase,
    waited_ms: u64,
    repaired: bool,
    /// 最近一次 [安装] 失败的原因（界面据此给白话与重试）；成功/取消后清空。
    last_failure: Option<InstallFailure>,
    /// 等设备出现的最长时间；默认 [`DEVICE_WAIT_MS`]，用户手动安装的引导流程可放宽。
    wait_limit_ms: u64,
}

impl Default for VmicFlow {
    fn default() -> Self {
        Self {
            phase: VmicPhase::Explain,
            waited_ms: 0,
            repaired: false,
            last_failure: None,
            wait_limit_ms: DEVICE_WAIT_MS,
        }
    }
}

impl VmicFlow {
    /// 放宽“等设备出现”的上限（用户按引导手动安装时 30 秒不够）；0 按默认值处理。
    pub fn with_wait_limit(mut self, ms: u64) -> Self {
        self.wait_limit_ms = if ms == 0 { DEVICE_WAIT_MS } else { ms };
        self
    }
    pub fn phase(&self) -> VmicPhase {
        self.phase
    }
    pub fn repaired(&self) -> bool {
        self.repaired
    }
    /// 最近一次 [安装] 失败的原因；成功或用户取消后为 `None`。
    pub fn last_failure(&self) -> Option<InstallFailure> {
        self.last_failure
    }
    /// 只有回环测试通过才算完成（不是“装了”就打勾）。
    pub fn is_ready(&self) -> bool {
        self.phase == VmicPhase::Ready
    }

    /// 进入本步：设备已在就直接去测试；驱动在盘但系统没枚举到 → 可修复；平台没有驱动概念 → 已就绪。
    pub fn start(&mut self, io: &dyn VmicSetup) {
        self.phase = match io.detect() {
            VmicStatus::Present => VmicPhase::ReadyToTest,
            VmicStatus::NotApplicable => VmicPhase::Ready,
            VmicStatus::Installing => VmicPhase::DeviceMissing,
            _ => VmicPhase::Explain,
        };
    }

    /// 当前阶段是否接受 [安装]。
    pub fn accepts_install(&self) -> bool {
        matches!(self.phase, VmicPhase::Explain | VmicPhase::InstallFailed)
    }

    /// 当前阶段是否接受 [一键修复]。
    pub fn accepts_repair(&self) -> bool {
        self.phase == VmicPhase::DeviceMissing
    }

    /// 当前阶段是否接受 [测试虚拟麦克风]。
    pub fn accepts_loopback(&self) -> bool {
        matches!(
            self.phase,
            VmicPhase::ReadyToTest | VmicPhase::LoopbackFailed
        )
    }

    /// 点 [安装]。
    pub fn install(&mut self, io: &dyn VmicSetup) {
        if !self.accepts_install() {
            return;
        }
        let outcome = io.install();
        self.apply_install(io, outcome);
    }

    /// 安装结果已在锁外拿到：只做状态迁移（判据同 [`install`]）。
    /// 调用方要把下载与提权挪出锁，就得自己先做 IO、再用这里落状态。
    pub fn apply_install(&mut self, io: &dyn VmicSetup, outcome: InstallOutcome) {
        if !self.accepts_install() {
            return;
        }
        self.last_failure = None;
        match outcome {
            InstallOutcome::Installed => {
                self.phase = VmicPhase::WaitingDevice;
                self.waited_ms = 0;
                self.tick(io, 0);
            }
            InstallOutcome::Cancelled => {
                // 用户在系统密码框点了取消：回到初始说明页，不报错、不弹错误框。
                self.phase = VmicPhase::Explain;
            }
            InstallOutcome::Failed(kind) => {
                self.phase = VmicPhase::InstallFailed;
                self.last_failure = Some(kind);
            }
        }
    }

    /// 轮询：`dt_ms` 为距上次轮询的时间（由调用方时钟给出，本函数不 sleep）。
    pub fn tick(&mut self, io: &dyn VmicSetup, dt_ms: u64) {
        if self.phase != VmicPhase::WaitingDevice {
            return;
        }
        self.waited_ms = self.waited_ms.saturating_add(dt_ms);
        if io.detect() == VmicStatus::Present {
            self.phase = VmicPhase::ReadyToTest;
        } else if self.waited_ms >= self.wait_limit_ms {
            self.phase = VmicPhase::DeviceMissing;
        }
    }

    /// 点 [一键修复]：重启音频服务后重新等待；用户取消则状态不变，失败才建议重启电脑。
    pub fn repair(&mut self, io: &dyn VmicSetup) {
        if !self.accepts_repair() {
            return;
        }
        let result = io.restart_audio_service();
        self.apply_repair(io, result);
    }

    /// 重启音频服务的结果已在锁外拿到：只做状态迁移（判据同 [`repair`]）。
    pub fn apply_repair(&mut self, io: &dyn VmicSetup, result: AdminResult) {
        if !self.accepts_repair() {
            return;
        }
        self.repaired = true;
        match result {
            AdminResult::Ok => {
                self.phase = VmicPhase::WaitingDevice;
                self.waited_ms = 0;
                self.tick(io, 0);
            }
            // 密码框取消不是失败：留在原状态，用户可再点一次。
            AdminResult::Cancelled => {}
            AdminResult::Failed => self.phase = VmicPhase::RebootRequired,
        }
    }

    /// 点 [重启电脑后继续]：进度由调用方保存（`resume_step` = Vmic）。
    pub fn choose_reboot(&mut self) {
        if self.phase == VmicPhase::DeviceMissing {
            self.phase = VmicPhase::RebootRequired;
        }
    }

    /// 点 [测试虚拟麦克风]。
    pub fn run_loopback(&mut self, io: &dyn VmicSetup) {
        if !self.accepts_loopback() {
            return;
        }
        let result = io.loopback_test();
        self.apply_loopback(result);
    }

    /// 回环测试结果已在锁外拿到：只做状态迁移（判据同 [`run_loopback`]）。
    pub fn apply_loopback(&mut self, result: LoopbackResult) {
        if !self.accepts_loopback() {
            return;
        }
        self.phase = match result {
            LoopbackResult::Level(p) if p.is_finite() && p >= LOOPBACK_MIN_PEAK_DBFS => {
                VmicPhase::Ready
            }
            LoopbackResult::Level(_) | LoopbackResult::Silent => VmicPhase::LoopbackFailed,
            LoopbackResult::NoDevice => {
                self.waited_ms = DEVICE_WAIT_MS;
                VmicPhase::DeviceMissing
            }
        };
    }

    /// 当前阶段是否要提示“声音会中断 1–2 秒”（修复前）。
    pub fn warns_interruption(&self) -> bool {
        self.phase == VmicPhase::DeviceMissing
    }
}

// ───────────────────────── 演练模式 ─────────────────────────

/// 演练的 6 步（UI设计 §21）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RehearsalStep {
    Speak,
    RawText,
    Translation,
    Playback,
    VmicMeter,
    MeetingGuide,
}

pub const REHEARSAL_STEPS: [RehearsalStep; 6] = [
    RehearsalStep::Speak,
    RehearsalStep::RawText,
    RehearsalStep::Translation,
    RehearsalStep::Playback,
    RehearsalStep::VmicMeter,
    RehearsalStep::MeetingGuide,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputTarget {
    Subtitle,
    /// 自己耳机
    OwnHeadphones,
    /// 虚拟麦克风（会议软件选它时对方会听到）
    VirtualMic,
    /// 任何真正发给会议的动作
    MeetingSend,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateDecision {
    Pass,
    /// 只驱动电平条，不写出任何声音
    MeterOnly,
    Drop,
}

#[derive(Debug, Clone, Default)]
pub struct Rehearsal {
    active: bool,
    results: [Option<bool>; 6],
}

impl Rehearsal {
    pub fn start() -> Self {
        Self {
            active: true,
            results: [None; 6],
        }
    }
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// 演练中：字幕与自己耳机放行；虚拟麦只给电平条（不出声）；发往会议一律丢弃。非演练不干预。
    pub fn gate(&self, target: OutputTarget) -> GateDecision {
        if !self.active {
            return GateDecision::Pass;
        }
        match target {
            OutputTarget::Subtitle | OutputTarget::OwnHeadphones => GateDecision::Pass,
            OutputTarget::VirtualMic => GateDecision::MeterOnly,
            OutputTarget::MeetingSend => GateDecision::Drop,
        }
    }

    pub fn record(&mut self, step: RehearsalStep, ok: bool) {
        if let Some(i) = REHEARSAL_STEPS.iter().position(|s| *s == step) {
            self.results[i] = Some(ok);
        }
    }

    pub fn result(&self, step: RehearsalStep) -> Option<bool> {
        REHEARSAL_STEPS
            .iter()
            .position(|s| *s == step)
            .and_then(|i| self.results[i])
    }

    /// 6 步全部通过才算演练完成（写 `ui.rehearsal_done=true`）。
    pub fn complete(&self) -> bool {
        self.results.iter().all(|r| *r == Some(true))
    }

    /// 失败步骤的修复入口：虚拟麦电平→回 Vmic 步；播放无声/说话失败→授权或录音由前端按文案处理，返回 None。
    pub fn fix_entry(step: RehearsalStep) -> Option<StepId> {
        match step {
            RehearsalStep::VmicMeter => Some(StepId::Vmic),
            RehearsalStep::Speak => Some(StepId::Perms),
            RehearsalStep::Translation => Some(StepId::Ai),
            _ => None,
        }
    }

    /// 结束演练，恢复正常输出。
    pub fn finish(&mut self) {
        self.active = false;
    }
}

pub const REHEARSAL_REMIND_AFTER_MS: u64 = 7 * 24 * 3600 * 1000;
pub const REHEARSAL_REMIND_WINDOW_MS: u64 = 10 * 60 * 1000;

/// 会前温和提示：会议 10 分钟内开始，且从未演练或距上次 >7 天，且本场还没提示过。
pub fn should_remind_rehearsal(
    last_done_ms: Option<u64>,
    now_ms: u64,
    starts_in_ms: u64,
    reminded: bool,
) -> bool {
    if reminded || starts_in_ms > REHEARSAL_REMIND_WINDOW_MS {
        return false;
    }
    last_done_ms.is_none_or(|t| now_ms.saturating_sub(t) > REHEARSAL_REMIND_AFTER_MS)
}

// ───────────────────────── 测试 ─────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    fn ctx(usage: Usage) -> WizardCtx {
        WizardCtx {
            usage,
            tier: Some(Tier::A),
            needs_vmic_driver: true,
        }
    }

    fn pass_ai() -> AiTestOutcome {
        AiTestOutcome {
            stage: AiTestStage::Translate,
            ok: true,
            translated_nonempty: true,
        }
    }

    /// 全新状态走最短路径到试听页（云，默认预选）。
    fn run_minimal_cloud(w: &mut Wizard) {
        use WizardAction as A;
        w.apply(A::CheckFinished(CheckOutcome::Passed)).unwrap();
        w.apply(A::Next).unwrap();
        w.apply(A::PermAuthorize).unwrap();
        w.apply(A::PermsUpdated(true)).unwrap();
        w.apply(A::Next).unwrap();
        w.apply(A::EditApiKey {
            filled: true,
            fingerprint: 1,
        })
        .unwrap();
        w.apply(A::TestConnection).unwrap();
        w.apply(A::AiTestResult(pass_ai())).unwrap();
        w.apply(A::Next).unwrap();
        w.apply(A::StartPreview).unwrap();
    }

    #[test]
    fn wizard_steps_fresh_to_preview_within_click_budget_and_one_required_field() {
        let mut w = Wizard::new(ctx(Usage::SubtitleOnly));
        assert_eq!(w.required_fields(), 1, "全新状态必填项只有 1 个（Key）");
        assert_eq!(w.ai_choice(), Some(AiChoice::Cloud), "云为推荐，默认预选");
        run_minimal_cloud(&mut w);
        assert_eq!(w.current(), StepId::Preview);
        assert!(
            w.clicks() + SYSTEM_PERM_CLICKS <= MAX_CLICKS_TO_PREVIEW,
            "含系统设置点击共 {} 次",
            w.clicks() + SYSTEM_PERM_CLICKS
        );
        assert_eq!(w.preview_mode(), PreviewMode::Live);
    }

    #[test]
    fn wizard_steps_later_ai_path_has_zero_required_fields_and_demo_preview() {
        use WizardAction as A;
        let mut w = Wizard::new(ctx(Usage::SubtitleOnly));
        w.apply(A::CheckFinished(CheckOutcome::Passed)).unwrap();
        w.apply(A::Next).unwrap();
        w.apply(A::PermsUpdated(true)).unwrap();
        w.apply(A::Next).unwrap();
        w.apply(A::ChooseAi(AiChoice::Later)).unwrap();
        assert_eq!(w.required_fields(), 0);
        w.apply(A::Next).unwrap();
        w.apply(A::StartPreview).unwrap();
        assert_eq!(
            w.preview_mode(),
            PreviewMode::Demo,
            "稍后配置 AI 走内置译文并标演示"
        );
        w.apply(A::Next).unwrap();
        assert!(w.listen_ready());
        assert!(w.clicks() + SYSTEM_PERM_CLICKS <= MAX_CLICKS_TO_PREVIEW);
        // 完成后首页常驻“去设置 AI”，配好后消失。
        assert_eq!(
            home_banner(w.listen_ready(), false),
            Some(HomeBanner::SetupAi)
        );
        assert_eq!(home_banner(w.listen_ready(), true), None);
        assert_eq!(
            home_banner(false, false),
            None,
            "向导未完成时由向导自己引导，不显示首页横幅"
        );
    }

    #[test]
    fn wizard_steps_required_steps_block_until_satisfied() {
        use WizardAction as A;
        // 版本过低只作诊断：自检结束即可继续，不出现禁用状态。
        let mut w = Wizard::new(ctx(Usage::SubtitleOnly));
        assert_eq!(
            w.apply(A::Next),
            Err(WizardError::Blocked(Block::CheckPending))
        );
        w.apply(A::CheckFinished(CheckOutcome::OsUnsupported))
            .unwrap();
        assert_eq!(w.can_advance(), Ok(()), "版本过低不阻断");
        w.apply(A::Next).unwrap();

        // 自检失败仍要显式“用保守设置继续”。
        let mut w = Wizard::new(ctx(Usage::SubtitleOnly));
        w.apply(A::CheckFinished(CheckOutcome::Failed)).unwrap();
        assert_eq!(
            w.apply(A::Next),
            Err(WizardError::Blocked(Block::CheckPending))
        );
        w.apply(A::UseConservative).unwrap();
        w.apply(A::Next).unwrap();
        assert_eq!(
            w.apply(A::Next),
            Err(WizardError::Blocked(Block::PermsMissing))
        );
        w.apply(A::PermsUpdated(true)).unwrap();
        w.apply(A::Next).unwrap();
        assert_eq!(
            w.apply(A::Next),
            Err(WizardError::Blocked(Block::KeyMissing))
        );
        assert_eq!(
            w.apply(A::Later),
            Err(WizardError::LaterNotAllowed),
            "必需段不能“稍后”"
        );
        assert_eq!(
            w.apply(A::Open(StepId::Vmic)),
            Err(WizardError::RequiredNotDone)
        );
    }

    #[test]
    fn wizard_steps_key_or_provider_change_voids_previous_pass() {
        use WizardAction as A;
        let mut w = Wizard::new(ctx(Usage::SubtitleOnly));
        w.apply(A::CheckFinished(CheckOutcome::Passed)).unwrap();
        w.apply(A::Next).unwrap();
        w.apply(A::PermsUpdated(true)).unwrap();
        w.apply(A::Next).unwrap();
        let edit = |fp| A::EditApiKey {
            filled: true,
            fingerprint: fp,
        };
        w.apply(edit(1)).unwrap();
        w.apply(A::AiTestResult(pass_ai())).unwrap();
        w.apply(edit(1)).unwrap();
        assert_eq!(w.can_advance(), Ok(()), "指纹不变，测试结果保留");
        // 非空改非空（或换服务商）：指纹变了，旧结果作废。
        w.apply(edit(2)).unwrap();
        assert_eq!(w.can_advance(), Err(Block::AiNotTested));
    }

    /// 读取双端共用金样例的极简解析（不引入 JSON 依赖）：按出现顺序取字符串，后跟冒号的是键。
    fn golden_cases(src: &str) -> Vec<(String, Vec<String>, String)> {
        let b: Vec<char> = src.chars().collect();
        let (mut i, mut in_cases) = (0, false);
        let mut mode = "";
        let mut out: Vec<(String, Vec<String>, String)> = Vec::new();
        while i < b.len() {
            if b[i] != '"' {
                i += 1;
                continue;
            }
            let mut j = i + 1;
            let mut s = String::new();
            while j < b.len() && b[j] != '"' {
                s.push(b[j]);
                j += 1;
            }
            let mut k = j + 1;
            while k < b.len() && b[k].is_whitespace() {
                k += 1;
            }
            let is_key = k < b.len() && b[k] == ':';
            i = j + 1;
            if is_key {
                match s.as_str() {
                    "cases" => in_cases = true,
                    "name" if in_cases => {
                        mode = "name";
                    }
                    "events" if in_cases => mode = "events",
                    "expect" if in_cases => mode = "expect",
                    _ => {}
                }
            } else if in_cases {
                match mode {
                    "name" => out.push((s, Vec::new(), String::new())),
                    "events" => {
                        if let Some(c) = out.last_mut() {
                            c.1.push(s);
                        }
                    }
                    "expect" => {
                        if let Some(c) = out.last_mut() {
                            c.2 = s;
                        }
                    }
                    _ => {}
                }
            }
        }
        out
    }

    fn golden_event(e: &str) -> WizardAction {
        use WizardAction as A;
        let p: Vec<&str> = e.split(':').collect();
        match p.as_slice() {
            ["set_usage", u] => A::SetUsage(Usage::parse(u).unwrap()),
            ["check_finished", o] => A::CheckFinished(match *o {
                "passed" => CheckOutcome::Passed,
                "failed" => CheckOutcome::Failed,
                _ => CheckOutcome::OsUnsupported,
            }),
            ["use_conservative"] => A::UseConservative,
            ["perm_authorize"] => A::PermAuthorize,
            ["perms_updated", v] => A::PermsUpdated(*v == "true"),
            ["choose_ai", c] => A::ChooseAi(AiChoice::parse(c).unwrap()),
            ["edit_key", f, fp] => A::EditApiKey {
                filled: *f == "true",
                fingerprint: fp.parse().unwrap(),
            },
            ["test_connection"] => A::TestConnection,
            ["ai_test_result", r] => A::AiTestResult(match *r {
                "pass" => pass_ai(),
                "auth" => AiTestOutcome {
                    stage: AiTestStage::Auth,
                    ok: true,
                    translated_nonempty: false,
                },
                _ => AiTestOutcome {
                    stage: AiTestStage::Connect,
                    ok: true,
                    translated_nonempty: false,
                },
            }),
            ["start_preview"] => A::StartPreview,
            ["next"] => A::Next,
            ["back"] => A::Back,
            other => panic!("金样例里有未知事件：{other:?}"),
        }
    }

    #[test]
    fn wizard_steps_golden_matches_frontend_state_machine() {
        let src = include_str!("../../../apps/desktop/src/lib/wizard/golden.json");
        let cases = golden_cases(src);
        assert!(cases.len() >= 8, "金样例至少 8 条，实际 {}", cases.len());
        for (name, events, expect) in cases {
            let mut w = Wizard::new(ctx(Usage::SubtitleOnly));
            let mut last = "ok";
            for e in &events {
                last = if w.apply(golden_event(e)).is_ok() {
                    "ok"
                } else {
                    "err"
                };
            }
            let got = format!(
                "step={} ai={} key={} tested={} preview={} done={} clicks={} last={}",
                w.current().as_str(),
                w.ai.map_or("none", |c| c.as_str()),
                w.key_filled,
                w.ai_tested,
                w.preview_shown,
                w.required_done,
                w.clicks(),
                last
            );
            assert_eq!(got, expect, "金样例 {name}");
        }
    }

    #[test]
    fn wizard_steps_ai_test_must_translate_a_sentence() {
        use WizardAction as A;
        let connect_only = AiTestOutcome {
            stage: AiTestStage::Connect,
            ok: true,
            translated_nonempty: false,
        };
        let auth_only = AiTestOutcome {
            stage: AiTestStage::Auth,
            ok: true,
            translated_nonempty: false,
        };
        let empty = AiTestOutcome {
            stage: AiTestStage::Translate,
            ok: true,
            translated_nonempty: false,
        };
        assert!(!connect_only.passed() && !auth_only.passed() && !empty.passed());
        assert!(pass_ai().passed());

        let mut w = Wizard::new(ctx(Usage::SubtitleOnly));
        w.apply(A::CheckFinished(CheckOutcome::Passed)).unwrap();
        w.apply(A::Next).unwrap();
        w.apply(A::PermsUpdated(true)).unwrap();
        w.apply(A::Next).unwrap();
        assert_eq!(
            w.apply(A::TestConnection),
            Err(WizardError::Blocked(Block::KeyMissing))
        );
        w.apply(A::EditApiKey {
            filled: true,
            fingerprint: 1,
        })
        .unwrap();
        w.apply(A::TestConnection).unwrap();
        w.apply(A::AiTestResult(auth_only)).unwrap();
        assert_eq!(
            w.apply(A::Next),
            Err(WizardError::Blocked(Block::AiNotTested))
        );
        w.apply(A::AiTestResult(pass_ai())).unwrap();
        // 改 Key 或换选项后测试结果作废。
        w.apply(A::EditApiKey {
            filled: false,
            fingerprint: 0,
        })
        .unwrap();
        w.apply(A::EditApiKey {
            filled: true,
            fingerprint: 1,
        })
        .unwrap();
        assert_eq!(
            w.apply(A::Next),
            Err(WizardError::Blocked(Block::AiNotTested))
        );
        w.apply(A::AiTestResult(pass_ai())).unwrap();
        w.apply(A::ChooseAi(AiChoice::Local)).unwrap();
        assert_eq!(
            w.apply(A::Next),
            Err(WizardError::Blocked(Block::AiNotTested))
        );
    }

    #[test]
    fn wizard_steps_optional_later_never_blocks_listening() {
        use WizardAction as A;
        let mut w = Wizard::new(ctx(Usage::Careful));
        run_minimal_cloud(&mut w);
        w.apply(A::Next).unwrap();
        assert!(w.listen_ready());
        // 发言预设有 5 个可选步：模型、虚拟麦、录音、指引、演练。
        assert_eq!(w.checklist_progress(), (0, 5));
        for s in [
            StepId::Models,
            StepId::Vmic,
            StepId::Voice,
            StepId::Guide,
            StepId::Rehearsal,
        ] {
            w.apply(A::Open(s)).unwrap();
            w.apply(A::Later).unwrap();
            assert_eq!(w.status(s), StepStatus::Later);
            assert!(w.listen_ready(), "稍后 {s:?} 不影响旁听");
        }
        assert_eq!(w.checklist_progress(), (0, 5));
        assert!(w.setup_incomplete(), "仍有未完成项，菜单栏保留黄点");
        w.apply(A::MarkDone(StepId::Vmic)).unwrap();
        assert_eq!(w.checklist_progress(), (1, 5));
        assert_eq!(w.status(StepId::Vmic), StepStatus::Done);
    }

    #[test]
    fn wizard_steps_subtitle_only_hides_speak_steps() {
        use WizardAction as A;
        let mut w = Wizard::new(ctx(Usage::SubtitleOnly));
        run_minimal_cloud(&mut w);
        w.apply(A::Next).unwrap();
        assert_eq!(w.checklist_progress(), (0, 0));
        assert!(!w.setup_incomplete());
        assert_eq!(
            w.apply(A::Open(StepId::Vmic)),
            Err(WizardError::NotApplicable(StepId::Vmic))
        );
        assert_eq!(w.status(StepId::Voice), StepStatus::Hidden);
        // 平台不需要驱动：发言预设也没有虚拟麦步骤。
        let c = WizardCtx {
            needs_vmic_driver: false,
            ..ctx(Usage::Fast)
        };
        assert!(!step_applicable(StepId::Vmic, &c));
        assert!(step_applicable(StepId::Voice, &c));
        // C 档不推荐大模型下载。
        let c = WizardCtx {
            tier: Some(Tier::C),
            ..ctx(Usage::Fast)
        };
        assert!(!step_applicable(StepId::Models, &c));
    }

    #[test]
    fn wizard_steps_persist_and_restore_resumes_unfinished_step() {
        use WizardAction as A;
        let mut w = Wizard::new(ctx(Usage::Careful));
        w.apply(A::CheckFinished(CheckOutcome::Passed)).unwrap();
        w.apply(A::Next).unwrap();
        let p = w.persisted();
        assert_eq!((p.step, p.done), (2, false));
        let r = Wizard::restore(ctx(Usage::Careful), &p);
        assert_eq!(r.current(), StepId::Perms);
        assert!(!r.listen_ready());

        let mut w = Wizard::new(ctx(Usage::Careful));
        run_minimal_cloud(&mut w);
        w.apply(A::Next).unwrap();
        w.apply(A::Open(StepId::Voice)).unwrap();
        w.apply(A::Later).unwrap();
        w.apply(A::MarkDone(StepId::Guide)).unwrap();
        let p = w.persisted();
        assert!(
            p.done && p.later_steps == vec![StepId::Voice] && p.done_steps.contains(&StepId::Guide)
        );
        let r = Wizard::restore(ctx(Usage::Careful), &p);
        assert!(r.listen_ready());
        assert_eq!(r.status(StepId::Voice), StepStatus::Later);
        assert_eq!(r.status(StepId::Guide), StepStatus::Done);
        assert_eq!(StepId::parse("vmic"), Some(StepId::Vmic));
        assert_eq!(Usage::parse("custom"), None);
        assert_eq!(AiChoice::parse("realtime"), Some(AiChoice::Realtime));
        assert_eq!(AiChoice::Realtime.as_str(), "realtime");
    }

    #[test]
    fn perm7_listen_only_does_not_owe_the_microphone_foundation() {
        // 有效发言模式 off（只听）：麦克风没授权也不算缺口，不能被永久送回权限步。
        let listen_only = Foundations {
            system_audio: true,
            microphone: false,
            translate: true,
            models: true,
        };
        assert!(listen_only.missing(false).is_empty());
        assert!(listen_only.all_ok(false));
        let c = onboarding_completion(listen_only, false, false);
        assert!(c.done, "只听用户不应被麦克风地基挡住");
        assert!(c.missing.is_empty());
        assert_eq!(
            c.resume_step,
            OnboardingStep::LanguagePair,
            "不听不说不该回到修不好的权限步"
        );

        // 含发言（hold / auto）：麦克风仍必需。
        assert_eq!(
            listen_only.missing(true),
            vec![Foundation::Microphone],
            "含发言时麦克风地基仍参与判定"
        );
        let c = onboarding_completion(listen_only, false, true);
        assert!(!c.done);
        assert_eq!(c.resume_step, OnboardingStep::Permissions);
    }

    #[test]
    fn wizard_steps_perms_satisfied_needs_granted_and_mic_only_for_speak() {
        let e = |kind, state| PermEntry { kind, state };
        let sys_only = [e(PermKind::SystemAudio, PermState::Granted)];
        assert!(perms_satisfied(Usage::SubtitleOnly, &sys_only));
        assert!(
            !perms_satisfied(Usage::Careful, &sys_only),
            "发言需要麦克风"
        );
        let all = [
            e(PermKind::SystemAudio, PermState::Granted),
            e(PermKind::Microphone, PermState::Granted),
        ];
        assert!(perms_satisfied(Usage::Careful, &all));
        let nd = [e(PermKind::SystemAudio, PermState::NotDetermined)];
        assert!(!perms_satisfied(Usage::SubtitleOnly, &nd), "未确定不算授权");
        assert!(!perms_satisfied(Usage::SubtitleOnly, &[]));
    }

    // ── 磁盘 ──

    fn need(id: &str, size: u64, installed: bool) -> ModelNeed {
        ModelNeed {
            id: id.into(),
            size_bytes: size,
            installed,
        }
    }

    #[test]
    fn wizard_steps_download_checks_free_disk_before_starting() {
        let qwen = need("tts_extra", 1_991_299_138, false);
        // 需要 = 2.0GB + 20% + 1GiB
        let v = plan_download(std::slice::from_ref(&qwen), &StaticDisk(Some(100 << 30)));
        assert!(matches!(v, DownloadVerdict::Ok { .. }));
        let DownloadVerdict::Insufficient {
            need_bytes,
            free_bytes,
            short_by,
        } = plan_download(std::slice::from_ref(&qwen), &StaticDisk(Some(2 << 30)))
        else {
            panic!("应判空间不足")
        };
        assert_eq!(need_bytes - free_bytes, short_by);
        assert!(need_bytes > 1_991_299_138 + (1 << 30));
        // 恰好等于需要量：够。
        let exact = 1_991_299_138 + 1_991_299_138 / 100 * EXTRACT_OVERHEAD_PCT + DISK_RESERVE_BYTES;
        assert!(matches!(
            plan_download(std::slice::from_ref(&qwen), &StaticDisk(Some(exact))),
            DownloadVerdict::Ok { .. }
        ));
        assert!(matches!(
            plan_download(std::slice::from_ref(&qwen), &StaticDisk(Some(exact - 1))),
            DownloadVerdict::Insufficient { .. }
        ));
        assert!(matches!(
            plan_download(std::slice::from_ref(&qwen), &StaticDisk(None)),
            DownloadVerdict::Unknown { .. }
        ));
    }

    #[test]
    fn wizard_steps_download_skips_installed_and_handles_overflow() {
        let done = [need("a", 5 << 30, true)];
        assert_eq!(
            plan_download(&done, &StaticDisk(Some(0))),
            DownloadVerdict::NothingToDownload
        );
        assert_eq!(
            plan_download(&[], &StaticDisk(Some(0))),
            DownloadVerdict::NothingToDownload
        );
        let huge = [need("a", u64::MAX, false), need("b", u64::MAX, false)];
        assert!(matches!(
            plan_download(&huge, &StaticDisk(Some(1))),
            DownloadVerdict::Insufficient { .. }
        ));
    }

    // ── BlackHole ──

    struct MockVmic {
        detect_seq: RefCell<Vec<VmicStatus>>,
        last: Cell<VmicStatus>,
        install: InstallOutcome,
        restart: AdminResult,
        restart_appears: bool,
        loopback: LoopbackResult,
        restarts: Cell<u32>,
        installs: Cell<u32>,
        present_after_restart: Cell<bool>,
    }
    impl MockVmic {
        fn new(detect: Vec<VmicStatus>) -> Self {
            Self {
                detect_seq: RefCell::new(detect),
                last: Cell::new(VmicStatus::Missing),
                install: InstallOutcome::Installed,
                restart: AdminResult::Ok,
                restart_appears: true,
                loopback: LoopbackResult::Level(-20.0),
                restarts: Cell::new(0),
                installs: Cell::new(0),
                present_after_restart: Cell::new(false),
            }
        }
    }
    impl VmicSetup for MockVmic {
        fn detect(&self) -> VmicStatus {
            if self.present_after_restart.get() {
                return VmicStatus::Present;
            }
            let mut q = self.detect_seq.borrow_mut();
            if !q.is_empty() {
                self.last.set(q.remove(0));
            }
            self.last.get()
        }
        fn install(&self) -> InstallOutcome {
            self.installs.set(self.installs.get() + 1);
            self.install
        }
        fn restart_audio_service(&self) -> AdminResult {
            self.restarts.set(self.restarts.get() + 1);
            if self.restart == AdminResult::Ok && self.restart_appears {
                self.present_after_restart.set(true);
            }
            self.restart
        }
        fn loopback_test(&self) -> LoopbackResult {
            self.loopback
        }
    }

    #[test]
    fn wizard_steps_vmic_install_then_loopback_closes_the_loop() {
        let io = MockVmic::new(vec![
            VmicStatus::Missing,
            VmicStatus::Missing,
            VmicStatus::Present,
        ]);
        let mut f = VmicFlow::default();
        f.start(&io);
        assert_eq!(f.phase(), VmicPhase::Explain);
        f.install(&io); // 内部 tick(0) 消耗第 2 个 Missing
        assert_eq!(f.phase(), VmicPhase::WaitingDevice);
        f.tick(&io, 2_000);
        assert_eq!(f.phase(), VmicPhase::ReadyToTest);
        assert!(!f.is_ready(), "装上设备还不算完成，必须回环测试通过");
        f.run_loopback(&io);
        assert!(f.is_ready());
    }

    #[test]
    fn wizard_steps_vmic_wait_limit_can_be_extended() {
        let io = MockVmic::new(vec![VmicStatus::Missing]);
        let mut f = VmicFlow::default().with_wait_limit(120_000);
        f.start(&io);
        f.install(&io);
        f.tick(&io, DEVICE_WAIT_MS + 1);
        assert_eq!(f.phase(), VmicPhase::WaitingDevice, "放宽后 30 秒不判缺失");
        f.tick(&io, 120_000);
        assert_eq!(f.phase(), VmicPhase::DeviceMissing);
    }

    #[test]
    fn hardware_check_flags_old_os_without_tier() {
        use crate::tier::{Chip, HardwareInfo, OsVersion, TierRules};
        let hw = |chip, gb: u64, os| HardwareInfo {
            chip,
            cores: 8,
            ram_bytes: gb << 30,
            os,
        };
        let r = TierRules::default();
        let old = hw(Chip::AppleSilicon, 16, OsVersion::new(14, 5, 0));
        assert_eq!(
            hardware_check(&old, &r),
            (CheckOutcome::OsUnsupported, None)
        );
        // 更早的 14 系版本也已低于 15.0 下限：同样是诊断结果，且不给档位。
        let fourteen_six = hw(Chip::AppleSilicon, 16, OsVersion::new(14, 6, 0));
        assert_eq!(
            hardware_check(&fourteen_six, &r),
            (CheckOutcome::OsUnsupported, None)
        );
        let b = hw(Chip::AppleSilicon, 8, OsVersion::new(15, 0, 0));
        assert_eq!(
            hardware_check(&b, &r),
            (CheckOutcome::Passed, Some(Tier::B))
        );
        let c = hw(Chip::Intel, 32, OsVersion::new(15, 0, 0));
        assert_eq!(
            hardware_check(&c, &r),
            (CheckOutcome::Passed, Some(Tier::C))
        );
    }

    #[test]
    fn wizard_steps_vmic_install_cancelled_returns_to_idle_and_can_retry() {
        let mut io = MockVmic::new(vec![VmicStatus::Missing]);
        io.install = InstallOutcome::Cancelled;
        let mut f = VmicFlow::default();
        f.start(&io);
        f.install(&io);
        assert_eq!(
            f.phase(),
            VmicPhase::Explain,
            "取消密码框回到初始页，不报错"
        );
        assert_eq!(f.last_failure(), None, "用户取消不是失败");
        io.install = InstallOutcome::Installed;
        io.present_after_restart.set(true);
        f.install(&io);
        assert_eq!(f.phase(), VmicPhase::ReadyToTest);
    }

    #[test]
    fn wizard_steps_vmic_install_failure_records_reason() {
        let mut io = MockVmic::new(vec![VmicStatus::Missing]);
        io.install = InstallOutcome::Failed(InstallFailure::Verify);
        let mut f = VmicFlow::default();
        f.start(&io);
        f.install(&io);
        assert_eq!(f.phase(), VmicPhase::InstallFailed);
        assert_eq!(f.last_failure(), Some(InstallFailure::Verify));
        // 重试成功后失败原因清空。
        io.install = InstallOutcome::Installed;
        io.present_after_restart.set(true);
        f.install(&io);
        assert_eq!(f.phase(), VmicPhase::ReadyToTest);
        assert_eq!(f.last_failure(), None);
    }

    #[test]
    fn wizard_steps_vmic_install_when_already_ready_is_noop() {
        let mut io = MockVmic::new(vec![VmicStatus::Present]);
        io.install = InstallOutcome::Failed(InstallFailure::Download);
        let mut f = VmicFlow::default();
        f.start(&io);
        assert_eq!(f.phase(), VmicPhase::ReadyToTest);
        f.install(&io);
        assert_eq!(f.phase(), VmicPhase::ReadyToTest);
        assert_eq!(io.installs.get(), 0, "已就绪不得再走安装/下载");
    }

    #[test]
    fn wizard_steps_vmic_driver_on_disk_offers_repair() {
        // 驱动在盘但系统没枚举到：进入可修复态，先说明声音会中断。
        let io = MockVmic::new(vec![VmicStatus::Installing]);
        let mut f = VmicFlow::default();
        f.start(&io);
        assert_eq!(f.phase(), VmicPhase::DeviceMissing);
        assert!(f.warns_interruption());
    }

    #[test]
    fn wizard_steps_vmic_repair_cancel_keeps_state() {
        let mut io = MockVmic::new(vec![VmicStatus::Installing]);
        io.restart = AdminResult::Cancelled;
        let mut f = VmicFlow::default();
        f.start(&io);
        f.repair(&io);
        assert_eq!(f.phase(), VmicPhase::DeviceMissing, "取消密码框状态不变");
        assert!(!f.is_ready());
    }

    #[test]
    fn wizard_steps_vmic_repair_from_driver_on_disk_reaches_ready() {
        let io = MockVmic::new(vec![VmicStatus::Installing]);
        let mut f = VmicFlow::default();
        f.start(&io);
        assert_eq!(f.phase(), VmicPhase::DeviceMissing);
        f.repair(&io);
        assert_eq!(io.restarts.get(), 1);
        assert_eq!(f.phase(), VmicPhase::ReadyToTest, "设备重新可见");
        assert!(!f.is_ready(), "修复只让设备可见，回环测试仍要通过");
        f.run_loopback(&io);
        assert_eq!(f.phase(), VmicPhase::Ready);
    }

    #[test]
    fn wizard_steps_vmic_device_missing_after_30s_offers_repair_then_reboot() {
        // 装完 30 秒没出现 -> 提示重启 coreaudiod（会中断 1–2 秒）。
        let mut io = MockVmic::new(vec![]);
        io.restart_appears = false;
        let mut f = VmicFlow::default();
        f.start(&io);
        f.install(&io);
        assert_eq!(f.phase(), VmicPhase::WaitingDevice);
        f.tick(&io, DEVICE_WAIT_MS - 1);
        assert_eq!(f.phase(), VmicPhase::WaitingDevice, "29.999 秒仍在等");
        f.tick(&io, 1);
        assert_eq!(f.phase(), VmicPhase::DeviceMissing);
        assert!(f.warns_interruption());
        f.repair(&io);
        assert_eq!(io.restarts.get(), 1);
        assert!(f.repaired());
        // 修复后仍没出现，再等 30 秒后只剩“重启电脑”。
        assert_eq!(f.phase(), VmicPhase::WaitingDevice);
        f.tick(&io, DEVICE_WAIT_MS);
        assert_eq!(f.phase(), VmicPhase::DeviceMissing);
        f.choose_reboot();
        assert_eq!(f.phase(), VmicPhase::RebootRequired);
        assert!(!f.is_ready());
    }

    #[test]
    fn wizard_steps_vmic_repair_failure_requires_reboot_and_repair_works_when_device_appears() {
        let mut io = MockVmic::new(vec![]);
        io.restart = AdminResult::Failed;
        let mut f = VmicFlow::default();
        f.start(&io);
        f.install(&io);
        f.tick(&io, DEVICE_WAIT_MS);
        f.repair(&io);
        assert_eq!(f.phase(), VmicPhase::RebootRequired);

        let io = MockVmic::new(vec![]);
        let mut f = VmicFlow::default();
        f.start(&io);
        f.install(&io);
        f.tick(&io, DEVICE_WAIT_MS);
        f.repair(&io);
        assert_eq!(f.phase(), VmicPhase::ReadyToTest, "重启服务后设备出现");
    }

    #[test]
    fn wizard_steps_vmic_loopback_silent_does_not_pass() {
        for lb in [
            LoopbackResult::Silent,
            LoopbackResult::Level(-80.0),
            LoopbackResult::Level(f32::NAN),
        ] {
            let mut io = MockVmic::new(vec![VmicStatus::Present]);
            io.loopback = lb;
            let mut f = VmicFlow::default();
            f.start(&io);
            assert_eq!(f.phase(), VmicPhase::ReadyToTest);
            f.run_loopback(&io);
            assert_eq!(f.phase(), VmicPhase::LoopbackFailed);
            assert!(!f.is_ready());
        }
        let mut io = MockVmic::new(vec![VmicStatus::Present]);
        io.loopback = LoopbackResult::NoDevice;
        let mut f = VmicFlow::default();
        f.start(&io);
        f.run_loopback(&io);
        assert_eq!(f.phase(), VmicPhase::DeviceMissing);
        // 平台不需要驱动：直接就绪。
        let io = MockVmic::new(vec![VmicStatus::NotApplicable]);
        let mut f = VmicFlow::default();
        f.start(&io);
        assert!(f.is_ready());
        // 状态未知不当作已存在。
        let io = MockVmic::new(vec![VmicStatus::Unknown]);
        let mut f = VmicFlow::default();
        f.start(&io);
        assert_eq!(f.phase(), VmicPhase::Explain);
    }

    // ── 演练 ──

    #[test]
    fn wizard_steps_rehearsal_gates_outputs_before_meeting() {
        let mut r = Rehearsal::start();
        assert_eq!(r.gate(OutputTarget::Subtitle), GateDecision::Pass);
        assert_eq!(r.gate(OutputTarget::OwnHeadphones), GateDecision::Pass);
        assert_eq!(r.gate(OutputTarget::VirtualMic), GateDecision::MeterOnly);
        assert_eq!(r.gate(OutputTarget::MeetingSend), GateDecision::Drop);
        assert!(!r.complete());
        for s in REHEARSAL_STEPS {
            r.record(s, true);
        }
        assert!(r.complete());
        r.record(RehearsalStep::VmicMeter, false);
        assert!(!r.complete());
        assert_eq!(
            Rehearsal::fix_entry(RehearsalStep::VmicMeter),
            Some(StepId::Vmic)
        );
        r.finish();
        assert_eq!(
            r.gate(OutputTarget::VirtualMic),
            GateDecision::Pass,
            "演练结束后恢复正常输出"
        );
        assert_eq!(
            Rehearsal::default().gate(OutputTarget::MeetingSend),
            GateDecision::Pass,
            "未进入演练不干预"
        );
    }

    #[test]
    fn wizard_steps_rehearsal_reminder_rules() {
        let day = 24 * 3600 * 1000u64;
        let now = 100 * day;
        assert!(should_remind_rehearsal(None, now, 5 * 60 * 1000, false));
        assert!(
            !should_remind_rehearsal(None, now, 11 * 60 * 1000, false),
            "还早"
        );
        assert!(
            !should_remind_rehearsal(None, now, 60_000, true),
            "只提示一次"
        );
        assert!(!should_remind_rehearsal(
            Some(now - 3 * day),
            now,
            60_000,
            false
        ));
        assert!(should_remind_rehearsal(
            Some(now - 8 * day),
            now,
            60_000,
            false
        ));
        assert!(
            !should_remind_rehearsal(Some(now - 7 * day), now, 60_000, false),
            "恰好 7 天不提示"
        );
    }

    // ───── 票 35：四步骨架 + done 只看四项地基 + 降级完成 ─────

    #[test]
    fn wizard_steps_onboarding_has_exactly_four_steps_in_order() {
        assert_eq!(ONBOARDING_STEP_COUNT, 4);
        let names: Vec<&str> = OnboardingStep::ALL.iter().map(|s| s.as_str()).collect();
        assert_eq!(
            names,
            vec!["welcome", "permissions", "translate", "language_pair"]
        );
        let numbers: Vec<u8> = OnboardingStep::ALL.iter().map(|s| s.number()).collect();
        assert_eq!(numbers, vec![1, 2, 3, 4]);
    }

    #[test]
    fn wizard_steps_done_requires_all_four_foundations() {
        let all = Foundations {
            system_audio: true,
            microphone: true,
            translate: true,
            models: true,
        };
        let c = onboarding_completion(all, false, true);
        assert!(c.done, "四项全通即 done，虚拟麦未装不拦");
        assert!(c.missing.is_empty());
        assert_eq!(c.resume_step, OnboardingStep::LanguagePair);

        for (flags, want_missing) in [
            (
                Foundations {
                    system_audio: false,
                    ..all
                },
                vec![Foundation::SystemAudio],
            ),
            (
                Foundations {
                    microphone: false,
                    ..all
                },
                vec![Foundation::Microphone],
            ),
            (
                Foundations {
                    translate: false,
                    ..all
                },
                vec![Foundation::Translate],
            ),
            (
                Foundations {
                    models: false,
                    ..all
                },
                vec![Foundation::Models],
            ),
        ] {
            let c = onboarding_completion(flags, true, true);
            assert!(!c.done, "任一地基缺失即不是 done");
            assert_eq!(c.missing, want_missing);
        }
    }

    #[test]
    fn wizard_steps_virtual_mic_never_changes_done() {
        let all = Foundations {
            system_audio: true,
            microphone: true,
            translate: true,
            models: true,
        };
        assert_eq!(
            onboarding_completion(all, false, true),
            onboarding_completion(all, true, true),
            "虚拟麦装没装都不参与 done 判定（WA-1 / WA-3）"
        );
    }

    #[test]
    fn wizard_steps_degraded_does_not_write_done_and_resumes_from_first_gap() {
        // 系统声音与翻译缺失：第一个缺口在权限步。
        let c = onboarding_completion(
            Foundations {
                system_audio: false,
                microphone: true,
                translate: false,
                models: true,
            },
            true,
            true,
        );
        assert!(!c.done, "done-degraded 不写 onboarding.done");
        assert_eq!(
            c.missing,
            vec![Foundation::SystemAudio, Foundation::Translate]
        );
        assert_eq!(c.resume_step, OnboardingStep::Permissions);

        // 只有翻译缺失：续走到翻译服务步。
        let c = onboarding_completion(
            Foundations {
                system_audio: true,
                microphone: true,
                translate: false,
                models: true,
            },
            false,
            true,
        );
        assert_eq!(c.resume_step, OnboardingStep::Translate);

        // 只有随包组件缺失：在权限步就地补下（§4.2）。
        let c = onboarding_completion(
            Foundations {
                system_audio: true,
                microphone: true,
                translate: true,
                models: false,
            },
            false,
            true,
        );
        assert_eq!(c.resume_step, OnboardingStep::Permissions);
    }

    #[test]
    fn wizard_steps_progress_shows_reached_steps_out_of_four() {
        assert_eq!(reached_progress(1), (1, 4));
        assert_eq!(reached_progress(3), (3, 4));
        assert_eq!(reached_progress(4), (4, 4));
        assert_eq!(reached_progress(0), (1, 4), "非法值不写成 0/4");
        assert_eq!(reached_progress(9), (4, 4));
    }
}
