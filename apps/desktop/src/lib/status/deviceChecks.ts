// 设备状态页的六核心检查行（票 26，主窗口 §2.2/§2.3/§2.4/§2.9）。
// 输入是后端结构化检查项（spec/ipc/18），输出是用户看得懂的六行：麦克风 / 系统声音 / 同传箱麦克风 / 模型 / 翻译服务 / 权限。
// 纯函数、无副作用；对外四态固定为 正常 / 需处理 / 无法确认 / 受限（进度另用 检查中 / 等待检查）。
// 关键口径（走查裁定）：
// - 同传箱麦克风只有 未安装 / 已安装 两态；未安装 = 需处理（还不是受限），且不读系统默认输入作判据；任何位置不写「已接通」。
// - 权限行只聚合麦克风 / 系统声音；输入监控不需要（热键走 Carbon），不参与聚合；读不到授权 = 无法确认 + 再检查。
// - 模型行正常态不出现任何模型名；只有缺项时才给白话组件名（v1 后端尚未给组件分解，见票末偏差）。
// - 检查进行中只出现「检查中 / 等待检查」；「正在检查」只属于顶部状态条。
import type { CheckItem, DeviceWarningDto, ModelRowDto, SelftestAction } from '$lib/bindings';
import { t, tf, type MessageKey } from '$lib/i18n';
import { ISSUES, type StageProgress } from '$lib/selftest/logic';
import {
  hasTranslateUnset,
  translateInlineProblem,
  type TranslateInlineState,
} from '$lib/settings/ai/logic';

export type CheckRowKey = 'mic' | 'system' | 'vmic' | 'models' | 'translate' | 'permission';

/** 设备设反提醒（票 71）：只渲染后端明确判出的两项；未知 code 不猜、不显示。 */
export type DeviceWarningCode = 'system_output_is_virtual' | 'system_input_is_virtual';

export interface DeviceWarning {
  code: DeviceWarningCode;
  text: string;
  action: SelftestAction;
}

const WARNING_KEY: Record<DeviceWarningCode, MessageKey> = {
  system_output_is_virtual: 'device.warning.system_output_is_virtual',
  system_input_is_virtual: 'device.warning.system_input_is_virtual',
};

/** 后端 warnings → 界面提醒（含出口动作）。未知 code 丢弃：宁可不提示，不可误报。 */
export function deriveDeviceWarnings(
  warnings?: readonly DeviceWarningDto[] | null,
): DeviceWarning[] {
  const out: DeviceWarning[] = [];
  for (const w of warnings ?? []) {
    const code = w.code as DeviceWarningCode;
    const key = WARNING_KEY[code];
    if (!key) continue;
    out.push({
      code,
      text: t(key),
      action: { label: t('device.warning.fix'), action: w.action },
    });
  }
  return out;
}

/** 行的对外状态：四态 + 进行中（下载等）+ 两个进行中词。 */
export type CheckRowState = 'ok' | 'needs' | 'unknown' | 'limited' | 'progress' | 'checking' | 'waiting';

export interface CheckSubRow {
  key: string;
  title: string;
  state: Exclude<CheckRowState, 'checking' | 'waiting'>;
  status: string;
  conclusion: string;
  fix: SelftestAction | null;
}

export interface CheckRow {
  key: CheckRowKey;
  title: string;
  state: CheckRowState;
  /** 状态词：正常 / 需处理 / 无法确认 / 受限 / 检查中 / 等待检查。 */
  status: string;
  /** 一句结论（不含设备名、模型名）。 */
  conclusion: string;
  /** 行内只读事实（次要样式，不抢状态词）：翻译服务行的「现在用」三态，或权限被拒时的重启提示。 */
  fact: string | null;
  action: 'fix' | 'retest' | 'recheck' | 'restart' | null;
  fix: SelftestAction | null;
  retest: boolean;
  retestLabel: string;
  /** 未安装或不可测时禁用行内重测（点了没反应的按钮等于骗人）。 */
  retestEnabled: boolean;
  /** 同传箱麦克风已安装时的固定确认指引。 */
  guidance: string | null;
  /** 权限行的展开子行（仅在缺权限时出现）。 */
  subrows: CheckSubRow[];
  /** 缺项时的白话组件名；正常态必须为空。 */
  components: string[];
  /** 供「去修」聚焦：该行覆盖的后端检查项 id。 */
  itemIds: string[];
}

export interface DeviceChecksInput {
  items?: readonly CheckItem[] | null;
  /** 真实 `models_status` 行：缺项时按 `role` 精确到组件（V4 / U-20）；null/未加载时退回「识别」。 */
  models?: readonly ModelRowDto[] | null;
  running?: boolean;
  stages?: Record<string, StageProgress>;
  /** 翻译服务行的只读事实（票 76 三态：还没填 Key / 没用通 / 现在用：{模型}）。 */
  translateInline?: string | null;
  /** 与 translateInline 同源的结构化状态，避免依赖文案字面比对。 */
  translateKind?: TranslateInlineState['kind'] | null;
}

const STATE_KEY: Record<Exclude<CheckRowState, 'checking' | 'waiting'>, MessageKey> = {
  ok: 'device.state.ok',
  needs: 'device.state.needs',
  unknown: 'device.state.unknown',
  limited: 'device.state.limited',
  // 有进度但还不到可用的状态（如模型下载中）：用「进行中」，不冒充「需处理」。
  progress: 'device.state.progress',
};

const PROGRESS_KEY: Record<'checking' | 'waiting', MessageKey> = {
  checking: 'device.progress.checking',
  waiting: 'device.progress.waiting',
};

const ROW_TITLE: Record<CheckRowKey, MessageKey> = {
  mic: 'device.row.mic',
  system: 'device.row.system',
  vmic: 'device.row.vmic',
  models: 'device.row.models',
  translate: 'device.row.translate',
  permission: 'device.row.permission',
};

const permissionIds = ['auth.microphone', 'auth.system_audio'] as const;
const TRANSLATE_FIX_ACTION = ISSUES.key_invalid!.action;

const ROW_STAGE: Record<CheckRowKey, string> = {
  mic: 'mic',
  system: 'listen',
  vmic: 'out',
  models: 'asr_tr',
  translate: 'asr_tr',
  // 权限在引擎里随麦克风阶段一起读，但界面上不跟着「声音进入」跑：未出结果前保持「等待检查」。
  permission: 'permission',
};

/** 模型行「查看模型」的深链锚点：按缺项 role 落到对应组，全就绪/读不到时落到「听懂」。 */
export function modelsFocusTarget(models?: readonly ModelRowDto[] | null): string {
  const groups = new Set(
    (models ?? [])
      .filter((r) => r.in_plan && (r.status === 'missing' || r.status === 'corrupt'))
      .map((r) => (r.role === 'tts' ? 'speak' : r.role === 'other' ? 'helper' : 'listen')),
  );
  if (groups.has('listen')) return 'models-listen';
  if (groups.has('speak')) return 'models-speak';
  if (groups.has('helper')) return 'models-helper';
  return 'models-listen';
}

function find(items: readonly CheckItem[], id: string): CheckItem | undefined {
  return items.find((i) => i.id === id);
}

function stateText(state: CheckRowState): string {
  return state === 'checking' || state === 'waiting' ? t(PROGRESS_KEY[state]) : t(STATE_KEY[state]);
}

/** 单检查项 → 对外四态。`not_determined` 是权限读不到，归「无法确认」而不是「需处理」。 */
export function itemState(item: CheckItem): Exclude<CheckRowState, 'checking' | 'waiting'> {
  if (item.state === 'pass') return 'ok';
  if (item.state === 'na') return 'unknown';
  if (item.reason === 'not_determined') return 'unknown';
  if (item.id.startsWith('auth.') && item.state === 'fail') return 'limited';
  return 'needs';
}

function progressState(row: CheckRowKey, input: DeviceChecksInput): 'checking' | 'waiting' | null {
  if (!input.running) return null;
  const stage = input.stages?.[ROW_STAGE[row]]?.state;
  return stage === 'running' ? 'checking' : 'waiting';
}

function text(key: MessageKey): string {
  return t(key);
}

function micRow(items: readonly CheckItem[]): CheckRow {
  const item = find(items, 'env.mic_path');
  // 没有结果 = 还没跑：用进度词，不拿内部“没测”当用户文案（§2.2/§2.3）。
  if (!item) {
    return baseRow('mic', 'waiting', '', { retest: true, retestEnabled: false, itemIds: ['env.mic_path'] });
  }
  let state = itemState(item);
  let conclusion: string;
  if (state === 'ok') {
    conclusion = text('device.conclusion.mic.ok');
  } else if (state === 'unknown') {
    // 麦克风这一行没有「无法确认」态（§2.2）：被占用时按正常算（正在用的麦就是有声音进来），
    // 其余未真正探测的情况只留进度词，等下一次检查。
    if (item.reason === 'busy') {
      state = 'ok';
      conclusion = text('device.conclusion.mic.ok');
    } else {
      return baseRow('mic', 'waiting', '', { retest: true, retestEnabled: true, itemIds: ['env.mic_path'] });
    }
  } else if (item.reason === 'too_noisy') {
    conclusion = text('device.conclusion.mic.noisy');
  } else {
    conclusion = text('device.conclusion.mic.silent');
  }
  return baseRow('mic', state, conclusion, {
    action: item.fix ? 'fix' : 'retest',
    fix: item.fix ?? null,
    retest: true,
    retestEnabled: true,
    itemIds: ['env.mic_path'],
  });
}

function systemRow(items: readonly CheckItem[]): CheckRow {
  const item = find(items, 'env.capture_path');
  if (!item) {
    return baseRow('system', 'waiting', '', {
      retest: true,
      retestEnabled: false,
      itemIds: ['env.capture_path', 'env.output_device'],
    });
  }
  let state = itemState(item);
  let conclusion: string;
  if (state === 'ok') {
    conclusion = text('device.conclusion.system.ok');
  } else if (state === 'unknown') {
    // §2.2：系统声音没有「无法确认」态。设备与权限读得到、只是这次没放测试音 → 设备就绪；
    // 真正的听不到 / 设备不在由需处理表达，权限问题由权限行表达。
    state = 'ok';
    conclusion = text('device.conclusion.system.ok');
  } else {
    conclusion = text('device.conclusion.system.silent');
  }
  return baseRow('system', state, conclusion, {
    action: item.fix ? 'fix' : 'retest',
    fix: item.fix ?? null,
    retest: true,
    retestEnabled: true,
    itemIds: ['env.capture_path', 'env.output_device'],
  });
}

/** 虚拟麦检查行是否已在报「有问题」：首页据此避免与页内检查行重复同一条事实。 */
export function vmicCheckShowsIssue(items: readonly CheckItem[] | null | undefined): boolean {
  if (!items) return false;
  const driver = find(items, 'env.vmic_driver');
  if (!driver || driver.state === 'na') return false;
  if (driver.state !== 'pass') return true;
  const path = find(items, 'env.vmic_path');
  return !!path && path.state !== 'pass' && path.state !== 'na';
}

function vmicRow(items: readonly CheckItem[]): CheckRow {
  const driver = find(items, 'env.vmic_driver');
  const path = find(items, 'env.vmic_path');
  if (!driver) {
    return baseRow('vmic', 'waiting', '', {
      retest: true,
      retestEnabled: false,
      retestLabel: 'device.action.send_test_tone',
      itemIds: ['env.vmic_driver', 'env.vmic_path'],
    });
  }
  const installed = driver.state === 'pass';
  let state: Exclude<CheckRowState, 'checking' | 'waiting'>;
  let conclusion: string;
  if (driver.state === 'pass') {
    // 已装驱动但路径没写 = 需处理；与首页去重共用同一条判据。
    const pathIssue = vmicCheckShowsIssue(items);
    state = pathIssue ? 'needs' : 'ok';
    conclusion = pathIssue ? text('device.conclusion.vmic.not_written') : text('device.conclusion.vmic.installed');
  } else if (driver.reason === 'driver_restart') {
    state = 'needs';
    conclusion = text('device.conclusion.vmic.restart');
  } else if (driver.state === 'na') {
    // spec/ipc/04a:14：读失败 → 可重试，不冒充未安装。
    state = 'unknown';
    conclusion = text('device.conclusion.vmic.unknown');
  } else {
    state = 'needs';
    conclusion = text('device.conclusion.vmic.missing');
  }
  const fix =
    driver.reason === 'driver_restart'
      ? driver.fix
      : driver.state === 'fail'
        ? driver.fix
        : path?.state === 'fail'
          ? path.fix
          : null;
  return baseRow('vmic', state, conclusion, {
    action: state === 'unknown' ? 'retest' : !installed && fix ? 'fix' : path?.state === 'fail' && fix ? 'fix' : 'retest',
    fix,
    retest: true,
    retestLabel: state === 'unknown' ? 'device.action.retest' : 'device.action.send_test_tone',
    retestEnabled: state === 'unknown' || (installed && path?.state !== 'fail'),
    guidance: installed ? text('device.vmic.guidance') : null,
    itemIds: ['env.vmic_driver', 'env.vmic_path'],
  });
}

/** `models_status.role` → 白话组件名（V4 / U-20）；`other` 不猜组件。 */
const MODEL_COMPONENT: Record<ModelRowDto['role'], MessageKey | null> = {
  asr: 'device.component.asr',
  tts: 'device.component.tts',
  punct: 'device.component.punct',
  speaker: 'device.component.speaker',
  other: null,
};
const MODEL_COMPONENT_ORDER: readonly ModelRowDto['role'][] = ['asr', 'tts', 'punct', 'speaker'];

/** 缺项的计划成员 → 组件名（固定顺序、去重）。没有可用归因时返回空，由调用方退回「识别」。 */
function missingModelComponents(models: readonly ModelRowDto[] | null | undefined): string[] {
  const roles = new Set(
    (models ?? [])
      .filter((m) => m.in_plan && m.status !== 'ready')
      .map((m) => m.role),
  );
  return MODEL_COMPONENT_ORDER.filter((r) => roles.has(r))
    .map((r) => MODEL_COMPONENT[r])
    .filter((k): k is MessageKey => k !== null)
    .map((k) => text(k));
}

function modelsRow(items: readonly CheckItem[], models: readonly ModelRowDto[] | null | undefined): CheckRow {
  const item = find(items, 'env.models');
  if (!item) {
    return baseRow('models', 'waiting', '', { retest: true, retestEnabled: false, itemIds: ['env.models'] });
  }
  let state = itemState(item);
  let conclusion: string;
  let components: string[] = [];
  switch (item.reason) {
    case 'loaded':
    case 'files_ok':
      conclusion = text('device.conclusion.models.ok');
      break;
    case 'downloading':
      // §2.2：下载中是「进行中 · 正在下载 + 进度」且给「取消」，不是「无法确认」也不是「需处理」。
      state = 'progress';
      conclusion = text('device.conclusion.models.downloading');
      break;
    case 'missing':
      conclusion = text('device.conclusion.models.missing');
      components = missingModelComponents(models);
      // 归因拿不到（明细未加载/旧数据）时保持原口径：识别模型缺失。
      if (components.length === 0) components = [text('device.component.asr')];
      break;
    case 'load_failed':
      // 引擎加载失败来自识别验证，明确是识别组件；文案保持不变。
      conclusion = text('device.conclusion.models.load_failed');
      components = [text('device.component.asr')];
      break;
    default:
      // 未探测：留进度词，等下一次检查（这一行没有无归属的「无法确认」）。
      return baseRow('models', 'waiting', '', { retest: true, retestEnabled: true, itemIds: ['env.models'] });
  }
  const noRetest = item.reason === 'downloading';
  return baseRow('models', state, conclusion, {
    // 下载中只报进度：这一行不给修复/重测动作，取消在模型页（spec/ipc/04:18）。
    action: noRetest ? null : item.fix ? 'fix' : 'retest',
    fix: noRetest ? null : (item.fix ?? null),
    retest: !noRetest,
    retestEnabled: true,
    components: state === 'ok' ? [] : components,
    itemIds: ['env.models'],
  });
}

function translateRow(items: readonly CheckItem[]): CheckRow {
  const item = find(items, 'env.translate');
  const setup = find(items, 'setup.translate');
  const noKey = hasTranslateUnset(items);
  if (noKey) {
    return baseRow('translate', 'needs', text('translate.service.unconfigured'), {
      action: 'fix',
      fix: item?.fix ?? setup?.fix ?? { label: text('conclusion.fix'), action: TRANSLATE_FIX_ACTION },
      retest: false,
      retestEnabled: false,
      itemIds: ['env.translate', 'setup.translate'],
    });
  }
  if (!item) {
    return baseRow('translate', 'waiting', '', {
      retest: true,
      retestEnabled: false,
      itemIds: ['env.translate', 'setup.translate'],
    });
  }
  const state = itemState(item);
  let conclusion: string;
  if (state === 'ok') {
    conclusion = text('device.conclusion.translate.ok');
  } else if (state === 'unknown') {
    // 未探测 / 读不到配置：留进度词，等下一次检查（这一行没有「无法确认」态）。
    return baseRow('translate', 'waiting', '', {
      retest: true,
      retestEnabled: true,
      itemIds: ['env.translate', 'setup.translate'],
    });
  } else if (item.reason === 'net_down') {
    conclusion = text('device.conclusion.translate.down');
  } else {
    conclusion = text('device.conclusion.translate.bad');
  }
  return baseRow('translate', state, conclusion, {
    action: item.fix ? 'fix' : 'retest',
    fix: item.fix ?? null,
    retest: true,
    retestEnabled: true,
    itemIds: ['env.translate', 'setup.translate'],
  });
}

function permissionRow(items: readonly CheckItem[]): CheckRow {
  const perms = permissionIds.map((id) => find(items, id)).filter((i): i is CheckItem => i !== undefined);
  let state: Exclude<CheckRowState, 'checking' | 'waiting'> = perms.length === 0 ? 'unknown' : 'ok';
  // 权限行是 spec 里唯一允许「无法确认」的核心行：读不到授权就如实说读不到。
  let conclusion = perms.length === 0 ? text('device.conclusion.permission.unknown') : text('device.conclusion.permission.ok');
  const failed = perms.filter((i) => i.state === 'fail');
  // 已授权但系统要求退出重开（`need_restart_app` / 授权显示已开但自测音收不到）：
  // 这不是「被拒」，所以不去授权，只给重启；重启提示只写一行。
  const restartPending = perms.some((i) => i.reason === 'need_restart_app' || i.reason === 'not_effective');
  let action: CheckRow['action'] = null;
  let fix: SelftestAction | null = null;
  let fact: string | null = null;
  if (failed.length > 0) {
    state = 'limited';
    // 票 23：父行按实际受限子项数汇总（「1 项需处理」），具体原因留给展开后的子行，不重复同一句。
    conclusion = tf('device.conclusion.permission.denied_count', { n: String(failed.length) });
    // 被拒的权限重启修不好：父行「去修」必须带子项的授权动作（打开系统设置）。
    action = 'fix';
    fix = failed[0]?.fix ?? null;
  } else if (restartPending) {
    state = 'needs';
    conclusion = text('wizard.perm.status.restart');
    action = 'restart';
    fact = text('perm.restart_hint');
  } else if (perms.some((i) => i.reason === 'not_determined' || i.state === 'na')) {
    state = 'unknown';
    conclusion = text('device.conclusion.permission.unknown');
    action = 'recheck';
  }
  // 只有「被拒」才展开子行；「读不到」只给整行「无法确认 + 再检查」，不编造缺哪一项。
  const subrows: CheckSubRow[] = failed.map((i) => {
    const subState = itemState(i);
    return {
      key: i.id,
      title: i.id === 'auth.microphone' ? text('device.permission.mic') : text('device.permission.system_audio'),
      state: subState,
      status: text(STATE_KEY[subState]),
      conclusion: text('device.conclusion.permission.denied'),
      fix: i.fix,
    };
  });
  return baseRow('permission', state, conclusion, {
    action,
    fact,
    fix,
    retest: false,
    retestEnabled: false,
    subrows,
    itemIds: [...permissionIds],
  });
}

function baseRow(
  key: CheckRowKey,
  state: CheckRowState,
  conclusion: string,
  over: Partial<CheckRow>,
): CheckRow {
  return {
    key,
    title: text(ROW_TITLE[key]),
    state,
    status: stateText(state),
    conclusion,
    fact: null,
    action: null,
    fix: null,
    retest: false,
    retestLabel: 'device.action.retest',
    retestEnabled: false,
    guidance: null,
    subrows: [],
    components: [],
    itemIds: [],
    ...over,
  };
}

/** 六行固定顺序（§2.2）：麦克风 → 系统声音 → 同传箱麦克风 → 模型 → 翻译服务 → 权限。 */
export function deriveDeviceChecks(input: DeviceChecksInput): CheckRow[] {
  const items = input.items ?? [];
  const rows = [
    micRow(items),
    systemRow(items),
    vmicRow(items),
    modelsRow(items, input.models),
    translateRow(items),
    permissionRow(items),
  ];
  const missingKeyText = text('translate.service.unconfigured');
  const unusableText = text('translate.inline.unusable');
  return rows.map((row) => {
    // 翻译服务行带一行只读事实（票 76）：还没填 Key / 没用通 / 现在用：{模型}。
    // 若配置真相已是「还没填 Key / 没用通」而自测结果仍停留在旧 pass，必须以实时配置兜底，避免同时出现「正常 · 能用了」与「还没填 Key」。
    let withFact = row;
    if (row.key === 'translate' && (input.translateInline || input.translateKind)) {
      // 唯一判据是结构化三态（票 02）：不再按展示文案字面比对——文案会随方案/措辞变化，字面比对必漏。
      const problem = translateInlineProblem(input.translateKind);
      const isMissingKey = problem === 'missing_key';
      const isUnusable = problem === 'unusable';
      const wasNoKey = hasTranslateUnset(items);
      if (row.state === 'ok' && isMissingKey) {
        withFact = {
          ...row,
          state: 'needs',
          status: stateText('needs'),
          conclusion: missingKeyText,
          action: 'fix',
          fix: row.fix ?? { label: text('conclusion.fix'), action: TRANSLATE_FIX_ACTION },
          retest: false,
          retestEnabled: false,
          fact: input.translateInline ?? missingKeyText,
        };
      } else if (row.state === 'ok' && isUnusable) {
        withFact = {
          ...row,
          state: 'needs',
          status: stateText('needs'),
          conclusion: text('device.conclusion.translate.bad'),
          action: 'fix',
          fix: row.fix ?? { label: text('conclusion.fix'), action: TRANSLATE_FIX_ACTION },
          retest: true,
          retestEnabled: true,
          fact: input.translateInline ?? unusableText,
        };
      } else if (wasNoKey && input.translateKind === 'in_use') {
        withFact = baseRow('translate', 'waiting', '', {
          retest: true,
          retestEnabled: true,
          fact: input.translateInline ?? null,
          itemIds: ['env.translate', 'setup.translate'],
        });
      } else if (input.translateInline) {
        withFact = { ...row, fact: input.translateInline };
      }
    }
    const progress = progressState(row.key, input);
    const final = progress ? { ...withFact, state: progress, status: stateText(progress) } : withFact;
    // 票 20：值行与描述行相同就只留值行（兜底事实与结论同句时不再重复一行）。
    return final.fact !== null && final.fact === final.conclusion ? { ...final, fact: null } : final;
  });
}

/** 行内「重测」的文案：同传箱麦克风会出声，按 GF-1 叫「送出测试音」；其余叫「重测」。 */
export function retestLabel(row: CheckRow): string {
  return t(row.retestLabel as MessageKey);
}

/** 运行与采集七态只读表（UX-7）。词表固定，顺序固定。 */
export const UX7_ROWS: readonly { label: MessageKey; meaning: MessageKey }[] = [
  { label: 'device.ux7.not_running', meaning: 'device.ux7.not_running_why' },
  { label: 'device.ux7.standby', meaning: 'device.ux7.standby_why' },
  { label: 'device.ux7.translating', meaning: 'device.ux7.translating_why' },
  { label: 'device.ux7.orig_speak', meaning: 'device.ux7.orig_speak_why' },
  { label: 'device.ux7.orig_listen', meaning: 'device.ux7.orig_listen_why' },
  { label: 'device.ux7.orig_both', meaning: 'device.ux7.orig_both_why' },
  { label: 'device.ux7.limited', meaning: 'device.ux7.limited_why' },
] as const;
