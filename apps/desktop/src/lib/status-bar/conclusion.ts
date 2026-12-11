// 主窗口全局状态条（票 24，主窗口 §1.5 / §2.4）：只读既有体检结果（`SelftestDoneData.items/issues`）汇总成一行结论。
// 不新建状态机、不缓存真值：输入就是体检 store 的当前结果 + 是否仍在检查 + 共享事实。
// 优先级（主窗口口径，与面板的「共享优先」不同）：受限 > 翻译断了 > 还差一步 > 正在检查 > 可以开会了。
// 共享屏幕是**次级事实**：显示在结论下方，不改变结论、不进入「还有 N 项」。
import type { CheckItem, SelftestIssue } from '$lib/bindings';
import { t, tf } from '$lib/i18n';
import {
  isTranslateUnsetItem,
  translateInlineProblem,
  type TranslateInlineState,
} from '$lib/settings/ai/logic';
import {
  conclusionText,
  STATUS_BAR_PRIORITY,
  type ConclusionLevel,
  type ProblemLevel,
} from '$lib/stores/conclusion-core';

export type StatusBarLevel = ConclusionLevel | 'checking';

/**
 * 结论 / 检查级别 → 状态点颜色（令牌 §2.3）：主窗状态条与快捷面板运行组共用这一份，不各写一版。
 * `sharing` 统一为 `--accent`（中性浅色），不再是 `state-ok` 绿；`checking` 按「无法确认」用 unknown。
 */
export const DOT_COLOR: Record<StatusBarLevel, string> = {
  ready: 'var(--state-ok)',
  sharing: 'var(--accent)',
  restricted: 'var(--state-limited)',
  translate_down: 'var(--state-warn)',
  permission_unknown: 'var(--state-warn)',
  setup_incomplete: 'var(--state-warn)',
  checking: 'var(--state-unknown)',
};

export function dotColor(level: StatusBarLevel): string {
  return DOT_COLOR[level];
}

export type StatusBarAction = 'fix' | 'recheck' | null;

export interface StatusBarInput {
  /** 体检尚未跑完（运行中 / 结果还没读回来 / 从未测过）。此时不得提前承诺「可以开会了」。 */
  checking: boolean;
  /** 最近一次体检的结构化检查项（spec/ipc/18）。空/缺省时回退到旧 `issues`。 */
  items?: readonly CheckItem[] | null;
  /** 旧存档里的 `issues[]`（没有 `items` 时用）。 */
  issues?: readonly SelftestIssue[] | null;
  /** 正在共享屏幕（`tray_state.health === "sharing_hidden"`）。只作次级事实。 */
  sharing?: boolean;
  /** 与设备状态页同源的翻译服务实时配置状态；`null`/缺省 = 配置尚未加载，不覆盖旧自测结论。 */
  translateKind?: TranslateInlineState['kind'] | null;
  /** 运行关（`run.enabled = false`）：结论仍是「可以开会了」，但要带上「已停止」，否则首屏说了不实的话。
   *  可选，缺省 `false` = 维持原文本；只影响 `ready` 这一档，其它结论逐字不变。 */
  runOff?: boolean;
}

export interface StatusBarState {
  level: StatusBarLevel;
  /** 结论主文案（不含动作词；动作由界面按 `action` 渲染）。 */
  text: string;
  action: StatusBarAction;
  /** 除当前结论外还有几项待修（0 = 不显示「还有 N 项」）。 */
  extraCount: number;
  /** 当前结论对应的第一处问题行 id（供「去修」聚焦）；可能为 null（只能落到页面）。 */
  firstProblemId: string | null;
  /** 共享屏幕的次级事实文案；null = 不显示。 */
  sharingText: string | null;
}

type ProblemKind = ProblemLevel;

interface Problem {
  kind: ProblemKind;
  id: string;
}

/** 同传箱麦克风未安装/写不进去只属于「会前缺口」：唯一缺口时给固定串，不写成「受限」。 */
function onlyVmicGap(problems: readonly Problem[]): boolean {
  return problems.length > 0 && problems.every((p) => p.kind === 'setup_incomplete' && p.id === 'vmic');
}

/** 旧 `issues[]` 里不属于「能不能用」的用户运行态（全停 / 静音 / 暂停旁听）：不进状态条。 */
const NON_READINESS_ISSUES = new Set(['muted', 'stopped', 'listen_paused']);
const TRANSLATE_ISSUES = new Set(['net_down', 'key_invalid', 'quota_out']);
const RESTRICTED_ISSUES = new Set(['perm_mic', 'perm_sys']);

/**
 * 单个检查项 → 全局问题类别。
 * - `proof=hint`（软件测不了、只给指引）与 `na` 不改变结论（spec/ipc/18 verdict 规则）。
 * - 权限行 `not_determined` = WD-15 的「无法确认」，降为「还差一步 · 去确认权限」，绝不升级成「受限」。
 * - 权限被拒、麦克风打不开/没声音 = 地基不可用 → 受限。
 * - 翻译服务已配置但测不通 = 翻译断了；没填 Key/没选语言等 = 还差一步。
 * - 同传箱麦克风未安装/驱动异常 = 需处理（还差一步），不是受限（主窗口 §2.2、WD-12）。
 */
export function itemProblem(item: CheckItem): ProblemKind | null {
  if (item.state === 'pass' || item.state === 'na') return null;
  if (item.proof === 'hint') return null;
  if (item.id.startsWith('auth.')) {
    if (item.reason === 'not_determined') return 'permission_unknown';
    return item.state === 'fail' ? 'restricted' : 'setup_incomplete';
  }
  if (item.id === 'env.mic_path' && item.state === 'fail') return 'restricted';
  if (item.id === 'env.translate' && item.state === 'fail') return 'translate_down';
  return 'setup_incomplete';
}

function issueProblem(issue: SelftestIssue): ProblemKind | null {
  if (NON_READINESS_ISSUES.has(issue.id)) return null;
  if (RESTRICTED_ISSUES.has(issue.id)) return 'restricted';
  if (TRANSLATE_ISSUES.has(issue.id)) return 'translate_down';
  return 'setup_incomplete';
}

/** 检查项 → 设备状态页的一行。权限是三合一聚合行，同传箱麦克风的驱动/通路也只是一行；「还有 N 项」按行计数。 */
export function statusRowKey(id: string): string {
  if (id.startsWith('auth.')) return 'permission';
  switch (id) {
    case 'env.mic_path':
      return 'mic';
    case 'env.capture_path':
    case 'env.output_device':
      return 'system';
    case 'env.vmic_driver':
    case 'env.vmic_path':
      return 'vmic';
    case 'env.models':
      return 'models';
    case 'env.translate':
      return 'translate';
    default:
      return id;
  }
}

/** 实时翻译三态 → 状态条问题级别（映射唯一入口在 `settings/ai/logic.ts`）。 */
function realtimeTranslateProblem(kind: TranslateInlineState['kind'] | null | undefined): ProblemKind | null {
  const problem = translateInlineProblem(kind);
  if (problem === 'missing_key') return 'setup_incomplete';
  if (problem === 'unusable') return 'translate_down';
  return null;
}

function mergeTranslateRealtime(byRow: Map<string, Problem>, rtKind: ProblemKind): void {
  const existingKey = byRow.has('translate') ? 'translate' : byRow.has('setup.translate') ? 'setup.translate' : null;
  if (existingKey) {
    const prev = byRow.get(existingKey)!;
    if (STATUS_BAR_PRIORITY[rtKind] > STATUS_BAR_PRIORITY[prev.kind]) byRow.set(existingKey, { kind: rtKind, id: existingKey });
  } else {
    byRow.set('translate', { kind: rtKind, id: 'translate' });
  }
}

function collectProblems(input: StatusBarInput): Problem[] {
  const items = input.items ?? [];
  const rtKind = realtimeTranslateProblem(input.translateKind);
  if (items.length > 0) {
    const byRow = new Map<string, Problem>();
    for (const item of items) {
      if (input.translateKind === 'in_use' && isTranslateUnsetItem(item)) continue;
      const kind = itemProblem(item);
      if (kind !== null) {
        const id = statusRowKey(item.id);
        const prev = byRow.get(id);
        // 同一行里只要有一项更严重，这一行就按更严重的算（例如权限行里既有读不到又有被拒 → 受限）。
        if (!prev || STATUS_BAR_PRIORITY[kind] > STATUS_BAR_PRIORITY[prev.kind]) byRow.set(id, { kind, id });
      }
      if (rtKind !== null && (item.id === 'env.translate' || item.id === 'setup.translate')) {
        mergeTranslateRealtime(byRow, rtKind);
      }
    }
    if (rtKind !== null) mergeTranslateRealtime(byRow, rtKind);
    return [...byRow.values()];
  }
  const problems = (input.issues ?? [])
    .filter((issue) => !(input.translateKind === 'in_use' && issue.id === 'translate_unset'))
    .map((issue) => ({ kind: issueProblem(issue), id: issue.id }))
    .filter((p): p is Problem => p.kind !== null);
  if (rtKind !== null) {
    const idx = problems.findIndex((p) => p.id === 'translate_unset' || TRANSLATE_ISSUES.has(p.id));
    if (idx >= 0) {
      const prev = problems[idx]!;
      if (STATUS_BAR_PRIORITY[rtKind] > STATUS_BAR_PRIORITY[prev.kind]) problems[idx] = { kind: rtKind, id: prev.id };
    } else {
      problems.push({ kind: rtKind, id: 'translate' });
    }
  }
  return problems;
}

/**
 * 唯一派生函数：同一组输入必须产出逐字相同的结果（三页共用同一个结果，不各自判断）。
 * 检查未跑完时一律「正在检查」——旧结果在重测期间不作数，不能拿过期结论误导用户。
 */
export function deriveStatusBar(input: StatusBarInput): StatusBarState {
  const sharingText = input.sharing ? t('conclusion.sharing') : null;

  if (input.checking) {
    return { level: 'checking', text: t('conclusion.checking'), action: null, extraCount: 0, firstProblemId: null, sharingText };
  }

  const problems = collectProblems(input);
  if (problems.length === 0) {
    // 运行关时「可以开会了」是实话的一半：说清楚它现在不说话（M5）。
    const readyText = input.runOff ? t('conclusion.ready_run_off') : conclusionText('ready');
    return { level: 'ready', text: readyText, action: null, extraCount: 0, firstProblemId: null, sharingText };
  }

  // 稳定排序：同级别时保留检查项展示顺序（第一处问题行）。
  const ranked = problems
    .map((p, i) => ({ ...p, i }))
    .sort((a, b) => STATUS_BAR_PRIORITY[b.kind] - STATUS_BAR_PRIORITY[a.kind] || a.i - b.i);
  const main = ranked[0]!;
  const vmicOnly = onlyVmicGap(problems);
  return {
    level: main.kind,
    text: vmicOnly ? t('conclusion.vmic_only') : conclusionText(main.kind),
    action: main.kind === 'permission_unknown' ? 'recheck' : 'fix',
    extraCount: ranked.length - 1,
    firstProblemId: main.id,
    sharingText,
  };
}

/** 「去修」的聚焦落点：优先与结论匹配的第一处问题行，否则页面里的第一行。 */
export const STATUS_ROW_SELECTOR = '[data-status-row]';

export function focusProblemRow(id: string | null): boolean {
  if (typeof document === 'undefined') return false;
  const rows = Array.from(document.querySelectorAll<HTMLElement>(STATUS_ROW_SELECTOR));
  if (rows.length === 0) return false;
  const target =
    (id !== null ? rows.find((r) => r.dataset.statusRow === id) : undefined) ??
    (id !== null
      ? rows.find((r) => (r.dataset.statusRowItem ?? '').split(/\s+/).includes(id))
      : undefined) ??
    rows[0]!;
  target.focus();
  return document.activeElement === target;
}

/** 「还有 N 项」固定串（文案 §四）。 */
export const extraCountText = (n: number): string => tf('conclusion.extra_count', { n: String(n) });
