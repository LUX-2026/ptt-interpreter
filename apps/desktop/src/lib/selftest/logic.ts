// 自测卡的纯逻辑（02 §4、07 §D3/§D5）：阶段表、issues id→文案/按钮/动作映射（表驱动）、结论视图推导。
// 约定：后端只发 id，用户可见的“原因｜位置｜按钮”一律按 id 查 05 §5b 的 `selftest.issue/where/btn.<id>`（前端不以后端 title/where/label 为准，仅作未知 id 的兜底）。
// 键写成完整字符串字面量（i18n 无孤儿键守卫与 `i18n-sync --used` 只认字面量）。
import type { SelfTestResult, SelftestIssue, SelftestProgressData } from '$lib/bindings';
import { t, tf, type MessageKey } from '$lib/i18n';
import { whenText } from '$lib/home/logic';
import type { Stage, StageState } from '$lib/components/PipelineProgress.svelte';

export type StageId = 'mic' | 'out' | 'listen' | 'asr_tr' | 'bench';
export const STAGE_IDS: readonly StageId[] = ['mic', 'out', 'listen', 'asr_tr', 'bench'];
export const STAGE_LABEL: Record<StageId, MessageKey> = {
  mic: 'selftest.stage.input',
  out: 'selftest.stage.output',
  listen: 'selftest.stage.listen',
  asr_tr: 'selftest.stage.asr_tr',
  bench: 'selftest.stage.bench',
};

/** 阶段的实时读数（只放后端真给的数据；没有就不显示，不得装饰）。 */
export interface StageProgress {
  state: string;
  level_dbfs: number | null;
  vmic: { cb_age_ms: number | null; underruns: number; dropped: number; is_alive: boolean } | null;
}

/** 后端 `SelftestProgressData.state` → 管线节点状态。 */
export const NODE_STATE: Record<string, StageState> = {
  pending: 'pending',
  running: 'running',
  ok: 'pass',
  warn: 'warn',
  bad: 'fail',
  unverified: 'unverified',
  skipped: 'skipped',
};

export function toProgress(d: SelftestProgressData): StageProgress {
  const v = d.detail?.vmic ?? null;
  return {
    state: d.state,
    level_dbfs: d.level_dbfs ?? null,
    vmic: v ? { cb_age_ms: v.cb_age_ms, underruns: v.underruns, dropped: v.dropped, is_alive: v.is_alive } : null,
  };
}

// ───────── 动作（07 §D5 `primary.action` 取值集合）
export type SettingsKind = 'microphone' | 'system_audio' | 'input_monitoring';
export type SimpleAction =
  | 'driver_install'
  | 'driver_recheck'
  | 'driver_repair'
  | 'models_repair'
  | 'selftest_retry'
  | 'unmute'
  | 'resume_and_test'
  | 'listen_resume'
  | 'speak_off';
export type ParsedAction =
  | { kind: 'open_settings'; target: SettingsKind }
  | { kind: 'open_sound' }
  | { kind: 'open_sound_input' }
  | { kind: 'open_route'; route: string }
  | { kind: SimpleAction }
  | { kind: 'none' };

const SIMPLE: readonly string[] = [
  'driver_install',
  'driver_recheck',
  'driver_repair',
  'models_repair',
  'selftest_retry',
  'unmute',
  'resume_and_test',
  'listen_resume',
];

export function parseAction(a: string): ParsedAction {
  if (a === 'open_settings:microphone') return { kind: 'open_settings', target: 'microphone' };
  if (a === 'open_settings:screen_audio') return { kind: 'open_settings', target: 'system_audio' };
  if (a === 'open_settings:input_monitoring') return { kind: 'open_settings', target: 'input_monitoring' };
  if (a === 'open_settings:sound_output') return { kind: 'open_sound' };
  if (a === 'open_settings:sound_input') return { kind: 'open_sound_input' };
  if (a.startsWith('open_route:')) return { kind: 'open_route', route: a.slice('open_route:'.length) };
  if (a === 'speak_mode_set:off') return { kind: 'speak_off' };
  if (SIMPLE.includes(a)) return { kind: a as SimpleAction };
  return { kind: 'none' };
}

/** 做完后应自动再测一轮的动作（会改变被测状态）；打开系统设置/去设置页不在此列（回来靠 `perm_changed` 等后端自动复检）。 */
export const RETEST_AFTER = (a: ParsedAction): boolean => a.kind !== 'none' && a.kind !== 'open_settings' && a.kind !== 'open_sound' && a.kind !== 'open_sound_input' && a.kind !== 'open_route';

export interface IssueRow {
  issue: MessageKey;
  where: MessageKey;
  /** 主按钮文案；`null` = 只有文字指引、无按钮（如 `need_restart_app`）。 */
  btn: MessageKey | null;
  action: string;
  /** 次级办法（折叠在「其他办法」里，不并排第二个按钮）。 */
  alt?: { label: MessageKey; action: string };
}

/** 07 §D5 的 16 行（顺序 = 优先级）。 */
export const ISSUES: Readonly<Record<string, IssueRow>> = {
  perm_mic: { issue: 'selftest.issue.perm_mic', where: 'selftest.where.perm_mic', btn: 'selftest.btn.perm_mic', action: 'open_settings:microphone' },
  perm_sys: { issue: 'selftest.issue.perm_sys', where: 'selftest.where.perm_sys', btn: 'selftest.btn.perm_sys', action: 'open_settings:screen_audio' },
  need_restart_app: { issue: 'selftest.issue.need_restart_app', where: 'selftest.where.need_restart_app', btn: null, action: 'none' },
  bh_missing: { issue: 'selftest.issue.bh_missing', where: 'selftest.where.bh_missing', btn: 'selftest.btn.bh_missing', action: 'driver_install' },
  bh_restart: { issue: 'selftest.issue.bh_restart', where: 'selftest.where.bh_restart', btn: 'selftest.btn.bh_restart', action: 'driver_recheck' },
  loop_broken: { issue: 'selftest.issue.loop_broken', where: 'selftest.where.loop_broken', btn: 'selftest.btn.loop_broken', action: 'driver_repair' },
  mic_silent: { issue: 'selftest.issue.mic_silent', where: 'selftest.where.mic_silent', btn: 'selftest.btn.mic_silent', action: 'open_route:settings/adv/devices' },
  out_is_bh: { issue: 'selftest.issue.out_is_bh', where: 'selftest.where.out_is_bh', btn: 'selftest.btn.out_is_bh', action: 'open_settings:sound_output' },
  models_broken: { issue: 'selftest.issue.models_broken', where: 'selftest.where.models_broken', btn: 'selftest.btn.models_broken', action: 'models_repair' },
  net_down: { issue: 'selftest.issue.net_down', where: 'selftest.where.net_down', btn: 'selftest.btn.net_down', action: 'selftest_retry' },
  key_invalid: {
    issue: 'selftest.issue.key_invalid',
    where: 'selftest.where.key_invalid',
    btn: 'selftest.btn.key_invalid',
    action: 'open_route:settings/translate',
    alt: { label: 'selftest.alt.speak_off', action: 'speak_mode_set:off' },
  },
  muted: { issue: 'selftest.issue.muted', where: 'selftest.where.muted', btn: 'selftest.btn.muted', action: 'unmute' },
  stopped: { issue: 'selftest.issue.stopped', where: 'selftest.where.stopped', btn: 'selftest.btn.stopped', action: 'resume_and_test' },
  listen_paused: { issue: 'selftest.issue.listen_paused', where: 'selftest.where.listen_paused', btn: 'selftest.btn.listen_paused', action: 'listen_resume' },
  quota_out: {
    issue: 'selftest.issue.quota_out',
    where: 'selftest.where.quota_out',
    btn: 'selftest.btn.quota_out',
    action: 'open_route:settings/translate',
    alt: { label: 'selftest.alt.speak_off', action: 'speak_mode_set:off' },
  },
};

export interface IssueView {
  id: string;
  stage: string;
  /** 「还差一步：{problem}」里的 problem。 */
  problem: string;
  /** 位置一行；没有可操作位置（—）= null。 */
  where: string | null;
  /** 唯一主按钮；无 = null（只有文字指引）。 */
  btn: string | null;
  action: ParsedAction;
  alt: { label: string; action: ParsedAction } | null;
  known: boolean;
}

export function issueView(i: SelftestIssue): IssueView {
  const row = ISSUES[i.id];
  if (!row) {
    // 未知 id（后端新增而前端未登记）：只做兜底显示，动作取后端给的；不发明文案
    const action = parseAction(i.primary.action);
    return {
      id: i.id,
      stage: i.stage,
      problem: i.title,
      where: i.where && i.where !== '—' ? i.where : null,
      btn: action.kind === 'none' ? null : i.primary.label,
      action,
      alt: null,
      known: false,
    };
  }
  const where = t(row.where);
  const action = parseAction(row.action);
  const problem = t(row.issue);
  return {
    id: i.id,
    stage: i.stage,
    problem,
    where: where === '—' ? null : where,
    btn: row.btn ? t(row.btn) : null,
    action,
    alt: row.alt ? { label: t(row.alt.label), action: parseAction(row.alt.action) } : null,
    known: true,
  };
}

// ───────── 结论视图
export type ViewKind = 'none' | 'stopped' | 'running' | 'ok' | 'fixed' | 'unverified' | 'step' | 'fail';

export interface ViewInput {
  running: boolean;
  rejected: string | null;
  result: SelfTestResult | null;
  /** 本次运行内的阶段读数（读自事件；只读到的才有）。 */
  stages: Readonly<Record<string, StageProgress>>;
}

/** 已测但没能得到“正常”结论的阶段：后端 `unverified[]` ∪ 本轮进度里收尾为 warn（未设置/准备中）的阶段。
 *  verdict=ok 时这些阶段绝不显示成绿色通过（D61⑤）。 */
export function unverifiedStages(r: SelfTestResult, stages: Readonly<Record<string, StageProgress>>): StageId[] {
  const set = new Set<string>(r.unverified);
  if (r.verdict === 'ok') for (const [k, v] of Object.entries(stages)) if (v.state === 'warn') set.add(k);
  return STAGE_IDS.filter((s) => set.has(s));
}

export function deriveView(v: ViewInput): ViewKind {
  if (v.running) return 'running';
  if (v.rejected === 'stopped') return 'stopped';
  const r = v.result;
  if (!r) return 'none';
  if (r.verdict === 'fail') return 'fail';
  if (r.verdict !== 'ok' || r.issues.length > 0) return 'step';
  if (unverifiedStages(r, v.stages).length > 0) return 'unverified';
  return r.fixes.length > 0 ? 'fixed' : 'ok';
}

/** 管线节点：运行中 = 实时读数；结果态 = 由结论回填（问题阶段=失败，无法确认阶段=未确认，其余沿用本轮读数）。 */
export function nodeStages(result: SelfTestResult | null, stages: Readonly<Record<string, StageProgress>>, running: boolean): Stage[] {
  const bad = new Set<string>();
  const unv = new Set<string>();
  if (!running && result) {
    for (const i of result.issues) bad.add(i.stage);
    for (const s of unverifiedStages(result, stages)) unv.add(s);
  }
  return STAGE_IDS.map((id) => {
    const live = stages[id];
    let state: StageState = live ? (NODE_STATE[live.state] ?? 'pending') : 'pending';
    if (!running) {
      if (bad.has(id)) state = 'fail';
      else if (unv.has(id)) state = 'unverified';
      else if (state === 'running') state = 'pending';
    }
    return { id, label: t(STAGE_LABEL[id]), state };
  });
}

/** 运行中说明的“当前阶段”：第一个 running，否则第一个仍 pending 的；k = 第几步（1..5）。 */
export function currentStage(stages: Readonly<Record<string, StageProgress>>): { id: StageId; k: number } | null {
  const running = STAGE_IDS.findIndex((s) => stages[s]?.state === 'running');
  const idx = running >= 0 ? running : STAGE_IDS.findIndex((s) => !stages[s] || stages[s]?.state === 'pending');
  return idx >= 0 ? { id: STAGE_IDS[idx] as StageId, k: idx + 1 } : null;
}

/** dBFS → 电平条 0..1（−90 dBFS 以下为 0）。 */
export const dbToLevel = (db: number): number => Math.min(1, Math.max(0, (db + 90) / 90));

/** 写端读数：只在写回调确在到达（≤500 ms）且设备在线时才说“正常”，否则不显示（不对没证实的东西下结论）。 */
export function vmicReadout(p: StageProgress | undefined): string | null {
  const v = p?.vmic;
  if (!v || !v.is_alive || v.cb_age_ms === null || v.cb_age_ms > 500) return null;
  return tf('selftest.vmic', { n: String(v.underruns) });
}

export const fixText = (f: { id: string; message: string }): string => {
  switch (f.id) {
    case 'listen_resume':
      return t('selftest.fix.listen_resumed');
    case 'models_repair':
      return t('selftest.fix.model_repaired');
    case 'net_retry':
      return t('selftest.fix.net_reconnected');
    default:
      return f.message;
  }
};

/** 「已自动处理：…」一行：≤3 条逐条列，多于 3 条后面折成「等 N 处」。 */
export function fixedLine(fixes: Array<{ id: string; message: string }>): string | null {
  if (fixes.length === 0) return null;
  const shown = fixes.slice(0, 3).map(fixText);
  const rest = fixes.length - 3;
  const list = rest > 0 ? `${shown.join('；')}；${tf('selftest.fixed_more', { n: String(rest) })}` : shown.join('；');
  return tf('selftest.fixed', { list });
}

export const isToday = (atMs: number, nowMs: number): boolean => new Date(atMs).toDateString() === new Date(nowMs).toDateString();
export const whenLabel = (atMs: number, now: Date): string => whenText(atMs, now);

/** 细节里每阶段的状态词（05 `selftest.state.*`）。 */
export const STATE_WORD: Record<string, MessageKey> = {
  pending: 'selftest.state.pending',
  running: 'selftest.state.running',
  ok: 'selftest.state.ok',
  warn: 'selftest.state.warn',
  bad: 'selftest.state.bad',
  unverified: 'selftest.state.unverified',
  skipped: 'selftest.state.skipped',
};
