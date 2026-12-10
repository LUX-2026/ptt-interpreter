// 跨窗口派生状态公共层（批 0，原 T-0090）：主窗 / 字幕窗 / 快捷面板读同一份「在听 / 结论 / 一直说开着」。
// 事实来源在 Rust（`tray_state` 事件 + `get_config` 快照）；这里只做只读派生，不缓存真值、不判断平台。
// 判定口径见 docs/design/DESIGN.md §4.1「在听行」：消费者并集（字幕 / 听译文 / 记录 / 及时总结），
// 固定顺序；受限且实际没跑时不列进原因；运行关 = 没在听。结论行优先级见同节「结论行」。
import { t, tf } from '$lib/i18n';
import type { ListenHealth } from '$lib/bindings';
import { conclusionText, PANEL_PRIORITY, type ConclusionLevel } from './conclusion-core';

export type { ConclusionLevel } from './conclusion-core';

/** 「在听」的四个消费者，顺序即原因行的固定顺序（字幕 → 听译文 → 记录 → 及时总结）。 */
export const LISTEN_CONSUMERS = ['subtitle', 'listen_voice', 'record', 'minutes'] as const;
export type ListenConsumer = (typeof LISTEN_CONSUMERS)[number];

const REASON_KEY = {
  subtitle: 'listen.reason.subtitle',
  listen_voice: 'listen.reason.listen_voice',
  record: 'listen.reason.record',
  minutes: 'listen.reason.minutes',
} as const;

/** 单个消费者开关：`on` 是用户意愿（Rust 配置 / 会话真值），`available` 是采集地基能不能真跑。 */
export interface ConsumerInput {
  on: boolean;
  /** 地基可用（未被受限挡住）。受限且实际没跑时传 false，不进原因。 */
  available: boolean;
}

export interface ProblemSignals {
  /** 共享中：最高优先，且不进入「还有 N 项」计数。 */
  sharing: boolean;
  /** 受限：地基能力不可用。 */
  restricted: boolean;
  /** 权限行「无法确认」。 */
  permissionUnknown: boolean;
  /** 翻译服务不可用。 */
  translateDown: boolean;
  /** 首次配置未完成 / 引导跳过的步骤。 */
  setupIncomplete: boolean;
}

export interface SharedDerivedInput {
  /** 运行总开关；关着 = 不采集，在听行一律 `没在听`。 */
  runEnabled: boolean;
  consumers: Record<ListenConsumer, ConsumerInput>;
  /** 发言工作模式；`auto` = 一直说开着。 */
  speakMode: 'off' | 'hold' | 'auto';
  /** 同传箱麦克风没装（`tray_state.banner.kind === "vmic"`，票 16 WC-2）。 */
  vmicMissing: boolean;
  /** `both` 听源下房间影子腿运行时失效（`tray_state.room_leg.state === "failed"`，N-1293）。 */
  roomLegFailed?: boolean;
  /** 系统腿没在收、房间麦兜底（#153）：在听行写「在听（麦克风）」；`room` 听源不算。 */
  micFallback?: boolean;
  problems: ProblemSignals;
}

export interface ListenDerivation {
  active: boolean;
  /** 仍在跑的消费者，固定顺序。 */
  reasons: ListenConsumer[];
  /** `在听 · 翻译字幕、记录` / `没在听`。 */
  text: string;
}

export interface ConclusionDerivation {
  level: ConclusionLevel;
  /** 结论行主文案（不含「去修」动作，动作由界面按 `fixable` 决定）。 */
  text: string;
  /** 是否给「去修」入口。 */
  fixable: boolean;
  /** 优先级（越大越严重），供需要按严重度排序的界面使用。 */
  priority: number;
  /** 还有 N 项；0 表示不显示。共享本身不计数。 */
  extraCount: number;
}

export interface SharedDerivedState {
  runEnabled: boolean;
  listen: ListenDerivation;
  conclusion: ConclusionDerivation;
  /** 一直说开着（只读事实，不是第五个开关）。 */
  onAir: boolean;
  /** 发言工作模式（`speak.mode`）；面板说组的三态控件读它，不做本地镜像。 */
  speakMode: 'off' | 'hold' | 'auto';
  /** 「听译文」开着（`listen.voice`）；面板听译文行的开关只读它，不做本地镜像。 */
  listenVoiceOn: boolean;
  /** 同传箱麦克风没装（面板「一直说」行据此出安装引导，不置灰；票 16 WC-2）。 */
  vmicMissing: boolean;
  /** `both` 房间腿运行时失效（N-1293）：面板听源行写「只听电脑声音」。 */
  roomLegFailed: boolean;
  /** 翻译字幕实际消费（`listen.enabled` ∨ 听译文 ∨ 总结）；`subtitle.enabled` 只管窗口可见性，不在这里。 */
  subtitleOn: boolean;
  /** 及时总结开着（`llm.tasks.minutes.enabled`）：面板据此出「关闭及时总结」并置灰字幕开关（票 58）。 */
  minutesOn: boolean;
  /** 记录在跑（`tray_state.record_on`）：面板「记」组据此显示「正在记录 / 停止记录」（票 47）。 */
  recording: boolean;
  /** 待修项计数（受限 / 权限无法确认 / 翻译断了 / 还差一步），不含共享。 */
  restrictionCount: number;
}

/** 缺项时最保守的输入：不采集、无消费者、无问题信号。 */
export const EMPTY_SHARED_INPUT: SharedDerivedInput = {
  runEnabled: false,
  consumers: {
    subtitle: { on: false, available: true },
    listen_voice: { on: false, available: true },
    record: { on: false, available: true },
    minutes: { on: false, available: true },
  },
  speakMode: 'off',
  vmicMissing: false,
  roomLegFailed: false,
  micFallback: false,
  problems: {
    sharing: false,
    restricted: false,
    permissionUnknown: false,
    translateDown: false,
    setupIncomplete: false,
  },
};

function deriveListen(input: SharedDerivedInput): ListenDerivation {
  // 运行关 = 不采集；此时配置里的消费者意愿值不算「在听」（U-18）。
  if (!input.runEnabled) {
    return { active: false, reasons: [], text: t('listen.text.off') };
  }
  const reasons = LISTEN_CONSUMERS.filter((c) => input.consumers[c].on && input.consumers[c].available);
  if (reasons.length === 0) {
    return { active: false, reasons, text: t('listen.text.off') };
  }
  const labels = reasons.map((c) => t(REASON_KEY[c])).join('、');
  // #153：麦克风兜底仍是「在听」，但必须带来源；room 听源是用户自己选的，不加括注。
  const key = input.micFallback ? 'listen.text.on_mic' : 'listen.text.on';
  return { active: true, reasons, text: tf(key, { reasons: labels }) };
}

function deriveConclusion(problems: ProblemSignals): ConclusionDerivation {
  const level: ConclusionLevel = problems.sharing
    ? 'sharing'
    : problems.restricted
      ? 'restricted'
      : problems.permissionUnknown
        ? 'permission_unknown'
        : problems.translateDown
          ? 'translate_down'
          : problems.setupIncomplete
            ? 'setup_incomplete'
            : 'ready';

  const restrictionCount = [
    problems.restricted,
    problems.permissionUnknown,
    problems.translateDown,
    problems.setupIncomplete,
  ].filter(Boolean).length;

  // 共享不是待修项：它当主结论时，其余问题全部算「还有 N 项」；其它主结论显示一条，剩余问题计 N-1。
  const extraCount = level === 'sharing' ? restrictionCount : Math.max(0, restrictionCount - 1);

  return {
    level,
    text: conclusionText(level),
    fixable: level !== 'sharing' && level !== 'ready',
    priority: PANEL_PRIORITY[level],
    extraCount,
  };
}

/**
 * 唯一派生函数：同一组输入必须产出逐字相同的结果。
 * 三个窗口各自实例化 store，但都调用它，禁止各窗口另写一套判断。
 */
export function deriveSharedState(input: SharedDerivedInput): SharedDerivedState {
  return {
    runEnabled: input.runEnabled,
    listen: deriveListen(input),
    conclusion: deriveConclusion(input.problems),
    onAir: input.runEnabled && input.speakMode === 'auto',
    speakMode: input.speakMode,
    listenVoiceOn: input.consumers.listen_voice.on,
    vmicMissing: input.vmicMissing,
    roomLegFailed: input.roomLegFailed ?? false,
    subtitleOn: input.consumers.subtitle.on,
    minutesOn: input.consumers.minutes.on,
    recording: input.consumers.record.on,
    restrictionCount: [
      input.problems.restricted,
      input.problems.permissionUnknown,
      input.problems.translateDown,
      input.problems.setupIncomplete,
    ].filter(Boolean).length,
  };
}

/** 影响本派生结论的配置键（票 02）：只有这些路径变化才需要重读配置、重算派生。 */
export const DERIVED_CONFIG_PATHS = [
  'run.enabled',
  'listen.enabled',
  'listen.voice',
  'llm.tasks.minutes.enabled',
  // 票 A4：听源控件在首页与面板各渲染一份、共读同一快照；别处改了要触发重读（红线 12）。
  'link.listen.source',
  'link.listen.room_mic',
] as const;

/** `config://changed` 的 `paths` 是否触及本派生所需的键（支持父/子路径前缀）。 */
export function affectsDerived(paths: readonly string[]): boolean {
  return paths.some((p) =>
    DERIVED_CONFIG_PATHS.some((key) => p === key || p.startsWith(`${key}.`) || key.startsWith(`${p}.`)),
  );
}

/** `tray_state` 里派生需要的最小字段；完整 `TrayState` 结构上可直接传入。 */
export interface BackendTray {
  /** 运行总闸（`tray_state.run_enabled`，票 10）：面板与菜单栏图标读同一份派生状态。缺省按开（U-12）。 */
  readonly run_enabled?: boolean;
  readonly health: ListenHealth;
  readonly ai_unconfigured: boolean;
  readonly degraded?: { readonly reason: string } | null;
  readonly record_on?: boolean;
  readonly speak_mode?: string;
  readonly pill?: { readonly micPerm?: 'granted' | 'denied' | 'unknown' } | null;
  /** 缺项横幅（票 16：`kind === "vmic"` = 同传箱麦克风没装；面板「一直说」行据此出安装引导）。 */
  readonly banner?: { readonly kind?: string } | null;
  /** `both` 房间腿运行时状态（N-1293）；非 both / 采集未跑时省略。 */
  readonly room_leg?: { readonly state?: string; readonly reason?: string | null } | null;
  /** #153 听状态快照：权限 / 实际来源腿 / 来源腿帧事实；没在听时整组省略。 */
  readonly permission?: { readonly system_audio?: string } | null;
  readonly source?: string | null;
  readonly stream?: {
    readonly frames_1s?: number;
    readonly silent_ms?: number | null;
    readonly silent_frames_after_ms?: number;
  } | null;
}

export interface BackendSnapshot {
  tray: BackendTray;
  /** `get_config` 快照（嵌套 JSON）；读不到传 null，取 schema 缺省。 */
  config: Record<string, unknown> | null;
}

/** 旁听采集地基坏掉的健康态：此时四个听类消费者都实际没跑，不进「在听」原因。 */
const CAPTURE_BLOCKED: ReadonlySet<ListenHealth> = new Set([
  'perm_lost',
  'silent_frames',
  'asr_down',
  'capture_failed',
]);

/** #153 权限快照的取值（Rust `SystemAudioPermission`）。 */
export type SystemAudioPermissionState =
  | 'granted'
  | 'denied'
  | 'not_determined'
  | 'unknown'
  | 'not_applicable';

/** #153 实际在收的来源腿（Rust `ListenSourceActual`）。 */
export type ListenSourceState = 'system_audio' | 'microphone' | 'none';

export interface ListenStatusFacts {
  /** 快照是否携带权限/来源；旧快照为 false，前端维持旧行为。 */
  present: boolean;
  permission: SystemAudioPermissionState | null;
  source: ListenSourceState | null;
  /** 系统腿没在收、也不存在麦克风兜底：S2「听不到系统声音」+ 去授权。 */
  permissionMissing: boolean;
  /** 权限未知/缺失（含麦克风兜底）：接 `permissionUnknown`，兜底时结论「还差一步」。 */
  permissionUnknown: boolean;
  /** `both` 兜底：系统腿没在收、房间麦在收（`room` 听源不算）。 */
  micFallback: boolean;
  /** 解析出来的来源腿在收（未越静音阈值 / 未中断）。`restricted = !captureOk || micDenied`。 */
  captureOk: boolean;
}

const PERMISSIONS: ReadonlySet<string> = new Set([
  'granted',
  'denied',
  'not_determined',
  'unknown',
  'not_applicable',
]);
const SOURCES: ReadonlySet<string> = new Set(['system_audio', 'microphone', 'none']);

/**
 * #153：只读 `tray_state` 的 permission / source / stream，给 HUD 与派生层同一份判据。
 * 不在同一界面混读第二个权限信号（`perm_ok(SystemAudio)`）。
 */
export function listenStatusOf(tray: BackendTray): ListenStatusFacts {
  const permission =
    typeof tray.permission?.system_audio === 'string' &&
    PERMISSIONS.has(tray.permission.system_audio)
      ? (tray.permission.system_audio as SystemAudioPermissionState)
      : null;
  const source =
    typeof tray.source === 'string' && SOURCES.has(tray.source)
      ? (tray.source as ListenSourceState)
      : null;
  const present = permission !== null || source !== null;
  // `room` 听源固定 not_applicable：永远不算权限缺失、也不算兜底。
  const micFallback = source === 'microphone' && permission !== 'not_applicable';
  const missingBySnapshot =
    (permission === 'denied' || permission === 'not_determined' || permission === 'unknown') &&
    source !== 'system_audio';
  // S2 权限行：只有“系统腿没在收且没有麦克风兜底”时出现；兜底时换兜底句。
  const permissionMissing = missingBySnapshot && !micFallback;
  // 结论层的 permissionUnknown：兜底也成立（S4「还差一步 · 去确认权限」）。
  const permissionUnknown = missingBySnapshot;

  let captureOk: boolean;
  if (!present || source === 'system_audio' || permission === 'not_applicable') {
    // 旧快照 / 系统腿主腿 / room 主腿：health 就是这条腿的健康态。
    captureOk = !CAPTURE_BLOCKED.has(tray.health);
  } else if (source === 'microphone') {
    // `both` 兜底：health 只喂系统腿，房间麦的静音只能看来源腿的 `silent_ms`。
    const threshold = tray.stream?.silent_frames_after_ms;
    // `silent_frames_after_ms` 由后端恒带，此处 `threshold == null` 只兜旧快照，不是可选字段。
    const silent = tray.stream?.silent_ms;
    captureOk = silent == null || threshold == null || silent < threshold;
  } else {
    captureOk = false;
  }

  return {
    present,
    permission,
    source,
    permissionMissing,
    permissionUnknown,
    micFallback,
    captureOk,
  };
}

function pick(raw: unknown, path: string): unknown {
  let cur: unknown = raw;
  for (const seg of path.split('.')) {
    if (cur === null || typeof cur !== 'object') return undefined;
    cur = (cur as Record<string, unknown>)[seg];
  }
  return cur;
}

function cfgBool(raw: Record<string, unknown> | null, path: string, fallback: boolean): boolean {
  const v = pick(raw, path);
  return typeof v === 'boolean' ? v : fallback;
}

function speakModeOf(raw: string | undefined): 'off' | 'hold' | 'auto' {
  return raw === 'off' || raw === 'auto' ? raw : 'hold';
}

/**
 * 真实装配点：`tray_state` + 配置快照 → 唯一派生输入。
 * 不改 Rust 状态源、不改 IPC 契约；缺失字段（如及时总结开关不在 `tray_state`）从配置快照读取。
 */
export function fromBackend(snapshot: BackendSnapshot): SharedDerivedInput {
  const { tray, config } = snapshot;
  // #153：captureOk / 权限缺失 / 麦克风兜底都从同一份听状态快照派生（旧快照维持旧行为）。
  const status = listenStatusOf(tray);
  const captureOk = status.captureOk;
  const listenIntent = cfgBool(config, 'listen.enabled', false);
  const listenVoice = cfgBool(config, 'listen.voice', false);
  const minutes = cfgBool(config, 'llm.tasks.minutes.enabled', false);
  // 翻译字幕真值：手动意愿 ∨ 听译文 ∨ 及时总结（与后端 `Consumers::subtitle_effective` 同口径）。
  const subtitleEffective = listenIntent || listenVoice || minutes;
  const micDenied = tray.pill?.micPerm === 'denied';

  return {
    // 面板/图标同源：`tray_state` 里带了运行态就用它（后端已按配置派生），否则回落配置快照。
    runEnabled: tray.run_enabled ?? cfgBool(config, 'run.enabled', true),
    consumers: {
      subtitle: { on: subtitleEffective, available: captureOk },
      listen_voice: {
        on: listenVoice,
        available: captureOk,
      },
      record: { on: tray.record_on === true, available: captureOk },
      minutes: { on: minutes, available: captureOk },
    },
    speakMode: speakModeOf(tray.speak_mode),
    // 票 16：面板「一直说」行不置灰，改成就地出安装引导（WC-2）。
    vmicMissing: tray.banner?.kind === 'vmic',
    // N-1293：房间腿运行时失效是事实字段，不在前端按错误码或横幅猜。
    roomLegFailed: tray.room_leg?.state === 'failed',
    // #153：系统腿没在收、房间麦兜底 → 在听行带「（麦克风）」。
    micFallback: status.micFallback,
    problems: {
      sharing: tray.health === 'sharing_hidden',
      restricted: !captureOk || micDenied,
      // #153：原来的保留常量接上快照；`not_determined` / `unknown` 同一句文案，快照仍区分。
      permissionUnknown: status.permissionUnknown,
      translateDown: tray.degraded?.reason === 'translate_down',
      setupIncomplete: tray.ai_unconfigured === true,
    },
  };
}
