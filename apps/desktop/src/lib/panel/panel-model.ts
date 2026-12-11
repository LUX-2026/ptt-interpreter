// 快捷面板 8 段结构（票 47 / 快捷面板 §3–§4）：只放可单测的纯判据，界面与测试共用。
// 顺序、置灰例外、七态、在听、结论、术语表摘要与展开、高度随内容——都从这里出，组件不另写一套。
import { t, tf, type MessageKey } from '$lib/i18n';
import type { SharedDerivedState } from '$lib/stores/shared-derived';

/** 8 段固定顺序（快捷面板 §3）：运行 → 设备 → 听 → 说 → 记 → 语言 → 术语表 → 出口。 */
export const PANEL_GROUP_ORDER = [
  'run',
  'device',
  'listen',
  'speak',
  'record',
  'language',
  'glossary',
  'exit',
] as const;
export type PanelGroup = (typeof PANEL_GROUP_ORDER)[number];

/**
 * 运行关时该组是否置灰（U-07）。
 * 例外：设备组仍可改（先配设备再开运行）；出口组是离开面板的通道，始终可用。
 */
export function groupMuted(runEnabled: boolean, group: PanelGroup): boolean {
  return !runEnabled && group !== 'device' && group !== 'exit';
}

/** 运行开关行的名字：开 = 运行中，关 = 运行（L3-01）。 */
export function runRowLabel(runEnabled: boolean): MessageKey {
  return runEnabled ? 'panel.run.on' : 'panel.run.off';
}

/** 运行开关的动作词（UX-4：不叫「关闭 / 打开运行」）。 */
export function runActionKey(runEnabled: boolean): MessageKey {
  return runEnabled ? 'panel.run.stop' : 'panel.run.start';
}

/** 只读七态（R11/U-11）：与字幕窗顶栏同一套词。 */
export type SevenState =
  | 'run_off'
  | 'standby'
  | 'translating'
  | 'raw_out'
  | 'raw_in'
  | 'raw_both'
  | 'limited';

/**
 * 七态派生：运行关 = 未运行；受限优先；翻译断了按降级侧给原声箭头；否则有消费者 = 翻译中、没有 = 待命。
 * 箭头方向（文案 §原声状态）：→ 发言侧往外送、← 旁听侧往里收、↔ 两侧都没翻译。
 */
export function sevenState(
  derived: Pick<SharedDerivedState, 'runEnabled' | 'listen' | 'conclusion' | 'onAir'>,
): SevenState {
  if (!derived.runEnabled) return 'run_off';
  if (derived.conclusion.level === 'restricted') return 'limited';
  if (derived.conclusion.level === 'translate_down') {
    const speak = derived.onAir;
    const listen = derived.listen.active;
    if (speak && listen) return 'raw_both';
    if (speak) return 'raw_out';
    if (listen) return 'raw_in';
  }
  return derived.listen.active ? 'translating' : 'standby';
}

const SEVEN_STATE_KEY: Record<SevenState, MessageKey> = {
  run_off: 'panel.state.run_off',
  standby: 'panel.state.standby',
  translating: 'panel.state.translating',
  raw_out: 'panel.state.raw_out',
  raw_in: 'panel.state.raw_in',
  raw_both: 'panel.state.raw_both',
  limited: 'panel.state.limited',
};

/** 七态文案；同一输入必须逐字一致。 */
export function sevenStateText(
  derived: Pick<SharedDerivedState, 'runEnabled' | 'listen' | 'conclusion' | 'onAir'>,
): string {
  return t(SEVEN_STATE_KEY[sevenState(derived)]);
}

/** 票 76：七态只在异常态常驻（受限 / 原声三态）；正常运行态折叠进结论行，首屏还给开关。 */
export function sevenStateAbnormal(
  derived: Pick<SharedDerivedState, 'runEnabled' | 'listen' | 'conclusion' | 'onAir'>,
): SevenState | null {
  const s = sevenState(derived);
  return s === 'limited' || s === 'raw_out' || s === 'raw_in' || s === 'raw_both' ? s : null;
}

/** 在听行：消费者并集，固定顺序；运行关 = 没在听（与派生层同源，不在这里重算）。 */
export function listeningText(derived: Pick<SharedDerivedState, 'listen'>): string {
  return derived.listen.text;
}

/** 结论行：只显示最严重的一条；其余折成「还有 N 项」。 */
export interface ConclusionLine {
  text: string;
  fixable: boolean;
  extra: string | null;
}

export function conclusionLine(derived: Pick<SharedDerivedState, 'conclusion'>): ConclusionLine {
  const c = derived.conclusion;
  return {
    text: c.text,
    fixable: c.fixable,
    extra: c.extraCount > 0 ? tf('conclusion.extra_count', { n: String(c.extraCount) }) : null,
  };
}

/** 运行关着且面板里做过设备改动：组尾提示「开运行后生效」（U-07）。 */
export function deviceHintVisible(runEnabled: boolean, deviceTouched: boolean): boolean {
  return !runEnabled && deviceTouched;
}

/**
 * 面板两个可见性开关各写各的键（D4 / 票 05）：
 * - `translate` = 翻译字幕，写 `listen.enabled`（开始/停止采集与翻译）；
 * - `subtitle` = 打开 / 收起字幕，只写 `subtitle.enabled`（窗口可见性，不启动翻译）。
 */
export type PanelVisibilityToggle = 'translate' | 'subtitle';

export function visibilityPatch(
  kind: PanelVisibilityToggle,
  on: boolean,
): { listen: { enabled: boolean } } | { subtitle: { enabled: boolean } } {
  return kind === 'translate' ? { listen: { enabled: on } } : { subtitle: { enabled: on } };
}

// ───────── 术语表组（§4.6 / 票 33 `glossary_*` 实体） ─────────

/** 面板只关心术语表的这几位（与 bindings.GlossaryTableDto 结构兼容）。 */
export interface GlossaryLike {
  id: string;
  name: string;
  /** `peer` / `mine` / `both`。 */
  direction: string;
  /** 整表开关。 */
  on: boolean;
  /** 词条（票 21 起为结构体；面板只数条数）。 */
  words: Array<{ on?: boolean }>;
}

/** 在用词条总数：只数已勾选的表与逐词启用的词条（折叠摘要用，不按方向分开）。 */
export function glossaryInUseWords(tables: readonly GlossaryLike[]): number {
  return tables
    .filter((x) => x.on)
    .reduce((n, x) => n + x.words.filter((w) => w.on !== false).length, 0);
}

/** Collapsed summary: "N 个词在用" when anything is ticked, "没有在用的词" when nothing is. */
export function glossarySummary(tables: readonly GlossaryLike[]): string {
  const n = glossaryInUseWords(tables);
  return n > 0 ? tf('panel.glossary.summary', { n: String(n) }) : t('panel.glossary.summary_none');
}

/** 常用语条数（`speak.phrases`）：面板只说有没有，编辑留在设置。 */
export function phraseCount(config: unknown): number {
  const speak = config && typeof config === 'object' ? (config as { speak?: unknown }).speak : null;
  const list = speak && typeof speak === 'object' ? (speak as { phrases?: unknown }).phrases : null;
  return Array.isArray(list) ? list.length : 0;
}

/** 展开后的两栏：`both` 同时在两栏出现；空栏不造占位。 */
export function glossaryColumns(tables: readonly GlossaryLike[]): {
  mine: GlossaryLike[];
  peer: GlossaryLike[];
} {
  return {
    mine: tables.filter((x) => x.direction === 'mine' || x.direction === 'both'),
    peer: tables.filter((x) => x.direction === 'peer' || x.direction === 'both'),
  };
}

// ───────── 尺寸：宽度固定 360，高度随内容；上限 = 屏幕可用高 − 48 ─────────

/** 面板与屏幕可用区上下边各留的净空（逻辑像素）。 */
const PANEL_SCREEN_MARGIN = 48;

/**
 * 面板最大高度 = 屏幕可用高度（排除菜单栏 / Dock 的 workArea）− 48：上下各留 24。
 * 拿不到可用高度（非有限值 / ≤0）时返回 Infinity：退化为「随内容」，不把面板压成 0。
 */
export function panelMaxHeight(availableHeight: number): number {
  if (!Number.isFinite(availableHeight) || availableHeight <= 0) return Number.POSITIVE_INFINITY;
  return Math.max(1, Math.floor(availableHeight - PANEL_SCREEN_MARGIN));
}

/**
 * 由内容高度得到窗口高度：向上取整、最小 1、上限为 `panelMaxHeight(availableHeight)`。
 * 不写死 480/600；内容不超过上限时不出现滚动条，超过时窗口停在上限、只有中部滚动区滚动
 * （运行 / 设备固定在顶，出口固定在底）。
 */
export function clampPanelHeight(
  contentHeight: number,
  availableHeight = Number.POSITIVE_INFINITY,
): number {
  const h = Math.ceil(Number.isFinite(contentHeight) ? contentHeight : 0);
  return Math.max(1, Math.min(h, panelMaxHeight(availableHeight)));
}
