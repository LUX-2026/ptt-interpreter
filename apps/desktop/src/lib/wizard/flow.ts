// 首次引导的纯逻辑：4 步（1 欢迎 / 2 权限 / 3 翻译服务 / 4 语言对；完成页不占步骤编号，票 35）、
// 旧步骤号兜底、四项地基与 `onboarding.done` 判定、权限/BlackHole/Key 的判定。
// `done` 只看四项地基（系统声音、麦克风、翻译服务、随包组件），虚拟麦不参与（WA-1 / WA-3）。
// 不含 IO、不含 Svelte：组件只做渲染与调用 `WizardServices`。
import type {
  AdcState,
  AiTestOutcome,
  PermEntry,
  PermKind,
  PermState,
  RealtimeAuth,
  RealtimeProvider,
  RealtimeSaved,
  VmicPhase,
} from './types';

export const WIZARD_TOTAL_STEPS = 4 as const;
export type WizardStepNo = 1 | 2 | 3 | 4;

/** 四个步骤的稳定标识（与 Rust `OnboardingStep::as_str` 一致）。 */
export const WIZARD_STEP_IDS = ['welcome', 'permissions', 'translate', 'language_pair'] as const;
export type WizardStepId = (typeof WIZARD_STEP_IDS)[number];

/** 旧 V1 步骤号 → 四步号（02 §5.3；`onboarding.step` 迁移，v3→v4 在 Rust 侧做一次，这里只用于兜底与测试对照）。 */
export function mapLegacyOnboardingStep(old: number): 1 | 2 | 3 | 4 | null {
  switch (old) {
    case 1:
      return 4;
    case 2:
      return 1;
    case 3:
      return 2;
    case 4:
      return 3;
    default:
      return null;
  }
}

/** 落盘的 `onboarding.step` → 界面步骤；缺省/非法 = 第 1 步（不凭空跳步）。
 *  合法取值 1..4；更大/更小的旧值一律回到欢迎页。 */
export function clampStepNo(n: unknown): WizardStepNo {
  return n === 2 ? 2 : n === 3 ? 3 : n === 4 ? 4 : 1;
}

/** 「已走 N/4」的 N：按实际到达步数，跳过或未走的不计入；越界收敛到 1。 */
export function reachedStep(reached: number): number {
  return Number.isFinite(reached) ? Math.min(WIZARD_TOTAL_STEPS, Math.max(1, Math.trunc(reached))) : 1;
}

/** 四项地基（与 Rust `Foundations` 同义）。 */
export interface Foundations {
  systemAudio: boolean;
  microphone: boolean;
  translate: boolean;
  models: boolean;
}

export type FoundationKey = 'system_audio' | 'microphone' | 'translate' | 'models';

/**
 * 完成页「试一试」的实况出口（票 22）：只看看说话相关的地基。
 * 系统声音只影响字幕，不影响说一句试试；多缺口按说话链路取第一个真实出口。
 */
export type TrialState = 'ready' | 'need_microphone' | 'need_translate' | 'need_models';

export function trialState(missing: readonly FoundationKey[]): TrialState {
  if (missing.includes('microphone')) return 'need_microphone';
  if (missing.includes('translate')) return 'need_translate';
  if (missing.includes('models')) return 'need_models';
  return 'ready';
}

export interface OnboardingCompletion {
  /** 四项地基全通：写 `onboarding.done`；虚拟麦装没装都不参与（WA-1 / WA-3）。 */
  done: boolean;
  missing: FoundationKey[];
  /** 下次启动的续走步骤：第一个未满足的地基所在步；全通则回到语言对。 */
  resume: WizardStepNo;
}

/** 完成判定：只看四项地基；`virtualMicInstalled` 仅为调用方显式说明“不参与”，不进入判定。 */
export function foundationCompletion(f: Foundations, _virtualMicInstalled = false): OnboardingCompletion {
  // 第二参数只为在调用点显式声明“虚拟麦不参与”，判定里不读它（WA-1 / WA-3 / WA-14）。
  void _virtualMicInstalled;
  const pairs: [FoundationKey, boolean][] = [
    ['system_audio', f.systemAudio],
    ['microphone', f.microphone],
    ['translate', f.translate],
    ['models', f.models],
  ];
  const missing = pairs.filter(([, ok]) => !ok).map(([k]) => k);
  const first = missing[0];
  const resume: WizardStepNo = first === 'translate' ? 3 : first ? 2 : 4;
  return { done: missing.length === 0, missing, resume };
}

/** 完成页的呈现分支（WA-9 / WA-10 / WA-12，票 37）。 */
export interface CompletionView {
  /** 四项地基全通：主结论「可以开会了」。 */
  ready: boolean;
  /** 按固定顺序（系统声音 → 麦克风 → 翻译 → 组件）只列缺失的地基。 */
  rows: FoundationKey[];
  /** 「试一试」的实况出口（票 22）：麦克风 → 翻译 → 组件；系统声音不参与。 */
  trial: TrialState;
  /** 同传箱麦克风未装：能力提示行（不改主结论）。 */
  vmicHint: boolean;
  /** 仅虚拟麦未装分支：会前建议 + 就地安装入口。 */
  vmicSuggestion: boolean;
  /** 模型行是否为「损坏到无法识别」的重新安装分支。 */
  reinstallModels: boolean;
  /** 系统声音刚授权、还没重启：系统声音行给「重启同传箱」而不是重复授权。 */
  systemAudioRestart: boolean;
  /** 当前翻译服务商显示名（运行事实卡只读行）；稍后再填 / 没配置为 null。 */
  translateProvider: string | null;
  /** 翻译缺口若来自本机 AI：具体缺口（去装 / 去启动 / 去下模型 / 重检）；云端或未配置为 null。 */
  localGap: LocalGap | null;
  /** 本机 AI 后端（给安装 / 启动 / 下载说明选命令）。 */
  localKind: 'ollama' | 'lmstudio' | null;
  /** 本机 AI 已可用时的当前模型名。 */
  localModel: string | null;
}

// ───── 本机 AI 探测（2026-11-25） ─────
// 只在渲染层把 `local_llm_probe` 的真实结果收成「可行动状态」；不新造探测通道。

export type LocalProbeState = 'not_installed' | 'not_running' | 'no_model' | 'loading' | 'ready' | 'unknown';
/** 每种状态唯一的下一步动作。 */
export type LocalAction = 'install' | 'start' | 'download_model' | 'recheck' | 'wait';
/** 完成页需要区分、且可行动的本地缺口。 */
export type LocalGap = Exclude<LocalProbeState, 'loading' | 'ready'>;

/** `local_llm_probe` 的最小前端形状（与 bindings 的 LocalLlmProbe 同形，便于测试注入）。 */
export interface LocalProbeResult {
  state: string;
  hint?: string;
  reachable?: boolean;
  models?: { name: string; load?: string }[];
}

export interface LocalProbeView {
  state: LocalProbeState;
  /** 真可用：连得上且有模型。 */
  ready: boolean;
  /** 可用时的第一个模型名。 */
  model: string | null;
  /** 该状态下唯一该做的一步；可用时为 null。 */
  action: LocalAction | null;
}

const LOCAL_STATES: readonly LocalProbeState[] = ['not_installed', 'not_running', 'no_model', 'loading', 'ready', 'unknown'];

/** 把后端探测结果收成三态 + 未启动 / 加载中 / 未知的可行动视图。后端给不认识的值按未知处理，不冒充可用。 */
export function localProbeView(p: LocalProbeResult | null | undefined): LocalProbeView {
  if (!p) return { state: 'unknown', ready: false, model: null, action: 'recheck' };
  const state: LocalProbeState = (LOCAL_STATES as readonly string[]).includes(p.state) ? (p.state as LocalProbeState) : 'unknown';
  if (state === 'ready') return { state, ready: true, model: p.models?.[0]?.name ?? null, action: null };
  const action: LocalAction =
    state === 'not_installed'
      ? 'install'
      : state === 'not_running'
        ? 'start'
        : state === 'no_model'
          ? 'download_model'
          : state === 'loading'
            ? 'wait'
            : 'recheck';
  return { state, ready: false, model: null, action };
}

/** 动作 → 按钮文案键（引导与完成页共用一套词）。加载中 / 未知 / 重检都落到「重新检测」。 */
export function localActionLabelKey(action: LocalAction | null): string | null {
  switch (action) {
    case 'install':
      return 'wizard.tr.local.action.install';
    case 'start':
      return 'wizard.tr.local.action.start';
    case 'download_model':
      return 'wizard.tr.local.action.download_model';
    case 'recheck':
    case 'wait':
      return 'wizard.tr.local.action.recheck';
    default:
      return null;
  }
}

/** 动作 + 后端 → 就地说明键（官网 / 终端命令 / 下载方式）；不可行动作返回 null。 */
export function localGuideKey(
  kind: 'ollama' | 'lmstudio' | null | undefined,
  action: LocalAction | null,
): string | null {
  if (!kind) return null;
  const step = action === 'install' ? 'install' : action === 'start' ? 'start' : action === 'download_model' ? 'model' : null;
  return step ? `local.guide.${step}.${kind}` : null;
}

/** 本机探测结果 → 完成页缺口；可用 / 加载中 → null（加载中按未知缺口处理，让用户能重检）。 */
export function localGapOf(view: LocalProbeView | null | undefined): LocalGap | null {
  // 选了本机却还没拿到结果（探测失败 / 尚未返回）也算缺口：不能冒充「已就绪」。
  if (!view) return 'unknown';
  if (view.ready) return null;
  return view.state === 'not_installed' || view.state === 'not_running' || view.state === 'no_model'
    ? view.state
    : 'unknown';
}

const FOUNDATION_ORDER: readonly FoundationKey[] = ['system_audio', 'microphone', 'translate', 'models'];

export function completionView(input: {
  missing: readonly FoundationKey[];
  vmicInstalled: boolean | null;
  /** 模型清单读不出来（无法识别），只能重新安装整包。 */
  modelsUnreadable?: boolean;
  /** 系统声音刚授权、还没重启：完成页给重启动作。 */
  systemAudioRestart?: boolean;
  /** 当前翻译服务商显示名；稍后再填 / 没配置为 null（完成页写「当前翻译：还没设置」）。 */
  translateProviderName?: string | null;
  /** 选的是本机 AI 且未就绪：按真实探测结果给出具体缺口。 */
  localGap?: LocalGap | null;
  /** 本机 AI 后端；给安装 / 启动 / 下载说明选命令。 */
  localKind?: 'ollama' | 'lmstudio' | null;
  /** 本机 AI 已可用时的当前模型名。 */
  localModel?: string | null;
}): CompletionView {
  const rows = FOUNDATION_ORDER.filter((k) => input.missing.includes(k));
  const ready = rows.length === 0;
  const vmicHint = input.vmicInstalled === false;
  return {
    ready,
    rows,
    trial: trialState(rows),
    vmicHint,
    // 只有「四项全通、仅虚拟麦未装」这一支才提前建议装机（WA-9 / WA-12）。
    vmicSuggestion: ready && vmicHint,
    reinstallModels: rows.includes('models') && input.modelsUnreadable === true,
    systemAudioRestart: input.systemAudioRestart === true,
    translateProvider: input.translateProviderName ?? null,
    // 只有翻译服务确实缺失、且选的是本机 AI 时才带本地缺口；可用或云端不参与。
    localGap: rows.includes('translate') ? (input.localGap ?? null) : null,
    localKind: rows.includes('translate') && input.localGap ? (input.localKind ?? null) : null,
    localModel: input.localModel ?? null,
  };
}

/** 从权限列表派生两项权限地基（`not_applicable` 视为通）。 */
export function permFoundation(perms: readonly PermEntry[], kind: PermKind): boolean {
  const st: PermState | undefined = perms.find((p) => p.kind === kind)?.state;
  return st === 'granted' || st === 'not_applicable';
}

/** 被拒绝（或需去系统设置）的权限，用于显示红底"系统拒绝了…"块；已允许/未请求不算。 */
export function deniedPerms(perms: readonly PermEntry[]): PermKind[] {
  return perms
    .filter((p) => p.state === 'denied' || p.state === 'needs_system_settings')
    .map((p) => p.kind);
}

/** 一次系统授权请求（WA-4）后的界面走向，与 Rust `ptt_capability::permission::PermFollowUp` 同口径。 */
export type PermFollowUp = 'restart' | 'done' | 'open_settings' | 'retry';

export function permFollowUp(kind: PermKind, before: PermState, after: PermState): PermFollowUp {
  // 与 crates/capability/src/permission.rs 的 `follow_up_after_request` 同口径。
  if (after === 'not_applicable') return 'done';
  if (after === 'granted') return kind === 'system_audio' && before !== 'granted' ? 'restart' : 'done';
  if (after === 'denied' || after === 'needs_system_settings') return 'open_settings';
  return 'retry';
}

/** 权限行的两态词（界面只说「正常 / 需处理」，不出现权限系统名）。 */
export function permIsOk(st: PermState): boolean {
  return st === 'granted' || st === 'not_applicable';
}

/** BlackHole 行的呈现（02 §5.4 表）：色调 + 文案键 + 可用动作。 */
export type VmicTone = 'ok' | 'warn' | 'bad' | 'muted' | 'idle';
export interface VmicView {
  tone: VmicTone;
  /** 行标题键（`wizard.vmic.*`）。 */
  titleKey: string;
  /** 说明键；无则不显示。 */
  descKey?: string;
  /** 主动作：`install` 安装 / `repair` 一键修复 / `recheck` 重新检测 / `retry` 重试 / null 无动作。 */
  action: 'install' | 'repair' | 'recheck' | 'retry' | null;
  /** 已可用（步骤 1 可以不等它继续）。 */
  detected: boolean;
}

export function vmicView(phase: VmicPhase, opts: { installing?: boolean } = {}): VmicView {
  if (opts.installing) return { tone: 'muted', titleKey: 'wizard.vmic.installing', action: null, detected: false };
  switch (phase) {
    case 'explain':
      return { tone: 'idle', titleKey: 'wizard.vmic.title', descKey: 'wizard.vmic.install_note', action: 'install', detected: false };
    case 'waiting_device':
      return { tone: 'muted', titleKey: 'wizard.vmic.waiting', action: null, detected: false };
    case 'device_missing':
      return { tone: 'warn', titleKey: 'wizard.vmic.missing', descKey: 'wizard.vmic.missing_desc', action: 'repair', detected: false };
    case 'reboot_required':
      return { tone: 'warn', titleKey: 'wizard.vmic.restart', descKey: 'wizard.vmic.restart_desc', action: 'recheck', detected: false };
    case 'install_failed':
      return { tone: 'bad', titleKey: 'wizard.vmic.install_failed', action: 'retry', detected: false };
    case 'ready_to_test':
    case 'ready':
      return { tone: 'ok', titleKey: 'wizard.vmic.found', action: null, detected: true };
    case 'loopback_failed':
      // 本步仍显示"已检测到"；末步自测会报"还差一步：送出通道没有信号"（02 §5.4）。
      return { tone: 'ok', titleKey: 'wizard.vmic.found', action: null, detected: true };
    default:
      return { tone: 'idle', titleKey: 'wizard.vmic.title', descKey: 'wizard.vmic.install_note', action: 'install', detected: false };
  }
}

/** 云端 Key：粘贴后的规整（去空白/换行/引号、去掉误粘的 `Bearer ` 前缀）。与 `logic.sanitizeApiKey` 同义，这里独立给向导第 2 步用。 */
export function normalizeKeyInput(raw: string): string {
  let s = raw.replace(/[\s\u200B]+/g, '').replace(/^["'\u201C\u201D\u2018\u2019]+|["'\u201C\u201D\u2018\u2019]+$/g, '');
  s = s.replace(/^Bearer/i, '');
  return s;
}

/** 满 8 位才自动验证（02 §5.5 / 05 `wizard.tr.key_hint`）。 */
export const KEY_MIN_LEN = 8;

/** Key 行的四种呈现（A-WIZ-04：空 / 验证中 / 通过 / 三类失败）。 */
export type KeyState =
  | { kind: 'empty' }
  | { kind: 'typing' }
  | { kind: 'busy' }
  | { kind: 'ok' }
  | { kind: 'fail'; reason: 'connect' | 'auth' | 'empty_result' };

/** 把一次真翻测试结果归类为 Key 失败原因（连不上 / 被拒绝 / 翻译为空）。 */
export function keyFailReason(o: AiTestOutcome): 'connect' | 'auth' | 'empty_result' {
  if (o.stage === 'connect') return 'connect';
  if (o.stage === 'auth') return 'auth';
  return 'empty_result';
}

export function keyStateOf(input: { key: string; busy: boolean; verified: boolean | null; reason?: 'connect' | 'auth' | 'empty_result' }): KeyState {
  if (input.busy) return { kind: 'busy' };
  if (input.verified === true) return { kind: 'ok' };
  if (input.verified === false) return { kind: 'fail', reason: input.reason ?? 'connect' };
  if (input.key.length === 0) return { kind: 'empty' };
  return { kind: 'typing' };
}

/** 失败原因 → 文案键（05：连不上/被拒绝/翻译为空；被拒绝的文案即"这个 Key 不对"）。 */
export const KEY_FAIL_KEY: Record<'connect' | 'auth' | 'empty_result', string> = {
  connect: 'wizard.tr.fail_connect',
  auth: 'wizard.tr.verify_failed',
  empty_result: 'wizard.tr.fail_empty',
};

/** 第 2 步能否"下一步"：选了本地 / 系统翻译（语言包已装）/ 云端同传（凭据可用 + 已告知）/ 稍后再填，或云端 Key 已验证通过。 */
export function translateReady(
  choice: 'cloud' | 'local' | 'system_mt' | 'realtime' | 'later' | null,
  keyVerified: boolean,
  systemMtInstalled = false,
  realtimeUsable = false,
): boolean {
  if (choice === 'local' || choice === 'later') return true;
  if (choice === 'system_mt') return systemMtInstalled;
  if (choice === 'realtime') return realtimeUsable;
  return choice === 'cloud' && keyVerified;
}

export type RealtimeProblem = 'project' | 'key' | 'adc' | null;

export interface RealtimeCredentialInput {
  provider: RealtimeProvider;
  auth: RealtimeAuth;
  project: string;
  keys: { geminiKey: string; doubaoApiKey: string; doubaoAppKey: string; doubaoAccessKey: string };
  saved: RealtimeSaved;
  adc: AdcState;
}

const filled = (draft: string, saved: boolean): boolean => draft.trim() !== '' || saved;

/**
 * 云端同传凭据还缺什么：`null` = 凭据齐全。只按界面可见事实判断，不联网、不冒充可用。
 * Gemini：项目必填；ADC 必须本机已登录；API Key 必须非空（新填或已保存）。
 * 豆包：API Key，或 App Key + Access Key 成对。
 */
export function realtimeCredentialProblem(input: RealtimeCredentialInput): RealtimeProblem {
  if (input.provider === 'doubao') {
    const key = filled(input.keys.doubaoApiKey, input.saved.doubaoApi);
    const pair =
      filled(input.keys.doubaoAppKey, input.saved.doubaoApp) &&
      filled(input.keys.doubaoAccessKey, input.saved.doubaoAccess);
    return key || pair ? null : 'key';
  }
  if (input.project.trim() === '') return 'project';
  if (input.auth === 'adc') return input.adc === 'logged_in' ? null : 'adc';
  return filled(input.keys.geminiKey, input.saved.gemini) ? null : 'key';
}

/** 「下一步」条件：凭据可用且已完成首次告知。 */
export function realtimeReady(input: RealtimeCredentialInput, consented: boolean): boolean {
  return realtimeCredentialProblem(input) === null && consented;
}

/** 末步的完成结论（D61⑤：模型未就绪 / 翻译未设置 / 权限没开时不得显示绿色“可以开会了”）。
 *  依据只有三件：权限状态、所选翻译服务、必需模型是否备齐；向导里不跑自测（体检在“状态与诊断”）。 */
export type FinishVerdict =
  | { kind: 'ready' }
  | { kind: 'todo'; problem: 'model' | 'translate' | 'perms' };

export function finishVerdict(input: {
  permsOk: boolean;
  modelReady: boolean;
  translateChosen: 'cloud' | 'local' | 'system_mt' | 'realtime' | 'later' | null;
}): FinishVerdict {
  if (!input.modelReady) return { kind: 'todo', problem: 'model' };
  if (!input.permsOk) return { kind: 'todo', problem: 'perms' };
  if (
    input.translateChosen !== 'cloud' &&
    input.translateChosen !== 'local' &&
    input.translateChosen !== 'system_mt' &&
    input.translateChosen !== 'realtime'
  ) {
    return { kind: 'todo', problem: 'translate' };
  }
  return { kind: 'ready' };
}

/** 完成时写入 `onboarding.done_steps` 的新值（只增不改：旧值保留，新值并入去重）。被“稍后”的项不记为完成。 */
export function doneStepsAfterFinish(prev: readonly string[], later: readonly string[] = []): string[] {
  const add = ['perms', 'ai'].filter((k) => !later.includes(k));
  return [...new Set([...prev, ...add])];
}

/** 示例字幕的"演示"标记键（A-WIZ-11）。 */
export const DEMO_BADGE_KEY = 'wizard.preview.demo_badge';

// ───── 第 2 步模型块（工单 07） ─────
// 包型判据只来自后端 `pack_status`；推荐包不出现组合选择/下载入口，最小包未就绪才出现。
export type PackType = 'recommended' | 'minimal' | 'broken';

/** 模型块的呈现分支（`hidden` = 不出现在第 2 步）。 */
export type ModelBlockKind =
  | 'hidden'
  | 'incomplete'
  | 'unreadable'
  | 'downloading'
  | 'failed'
  | 'found'
  | 'choose'
  | 'later';

export function modelBlock(input: {
  pack: PackType;
  coreReady: boolean;
  /** 推荐包缺必需成员：只报“安装包不完整”，不给下载入口。 */
  incomplete?: boolean;
  /** 有下载/校验在跑：可继续后续步骤，这里只显示进度。 */
  busy?: boolean;
  /** 失败模型数：逐条列原因与动作。 */
  failed?: number;
  /** 用户在本步选了「稍后」：仍给出下载入口，不挡下一步。 */
  later?: boolean;
  /** 用户目录已有可用模型产物：确认后写计划即可用。 */
  found?: boolean;
}): ModelBlockKind {
  if (input.pack === 'broken') return 'unreadable';
  if (input.pack === 'recommended') return input.incomplete === true ? 'incomplete' : 'hidden';
  if (input.busy === true) return 'downloading';
  if ((input.failed ?? 0) > 0) return 'failed';
  if (input.coreReady) return 'hidden';
  if (input.found === true) return 'found';
  if (input.later === true) return 'later';
  return 'choose';
}
