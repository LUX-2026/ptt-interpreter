// 状态胶囊的唯一判定：`derivePill(inputs)` 纯函数（无时钟、无状态、不读 store），12 行表见 07-功能配置IPC映射 §A0。
// 与旧 `lib/status.ts`（primaryStatus）共存，旧模型由 V2-14 退役；新代码一律走 `$lib/pill/*`。
// 红行 1 秒去抖 / waking 10 秒窗口 / aria-live 节流不在这里，归 `store.ts` 的 createPillStore。
// 文案只陈述“同传箱自己送出了什么”，不对外部收听情况下任何断言（D56）。
import { t, tf, type MessageKey } from '$lib/i18n';

export type PillK =
  | 'stopped'
  | 'mute_user'
  | 'no_input'
  | 'cannot_send'
  | 'lang_pending'
  | 'await_send'
  | 'tr'
  | 'translating'
  | 'wait'
  | 'standby'
  | 'orig';
export type PillSub = 'no_driver' | 'translate_down' | 'booting' | 'wake';
export type PillTone = 'ok' | 'tr' | 'mute' | 'bad' | 'warn';
export type PillActionId = 'resume' | 'unmute' | 'pick_mic' | 'open_mic_perm' | 'install_driver' | 'open_translate';
export type PillPhase =
  | 'idle'
  | 'capturing'
  | 'locked'
  | 'recognizing'
  | 'translating'
  | 'await_confirm'
  | 'synthesizing'
  | 'holding'
  | 'outputting'
  | 'unknown';

export interface PillState {
  k: PillK;
  sub?: PillSub;
  /** 完整胶囊文案（不含「· 翻译开」后缀，后缀由 showTranslateOn 决定）。 */
  text: string;
  /** 窄宽（<480px）文案。 */
  short: string;
  /** 一句原因，仅菜单头/Popover。 */
  why?: string;
  tone: PillTone;
  /** 仅 standby：灰虚线。 */
  dashed: boolean;
  /** 仅 wait：转圈。 */
  spinner: boolean;
  progress?: { done: number; total: number };
  /** 后缀「· 翻译开」：speakMode≠off 且 k≠stopped。 */
  showTranslateOn: boolean;
  action?: { id: PillActionId; label: string };
}

export interface PillInputs {
  stopped: boolean;
  muted: boolean;
  micReady: boolean;
  micPerm: 'granted' | 'denied' | 'unknown';
  driver: 'ok' | 'missing' | 'unknown';
  llm: 'ok' | 'down' | 'unknown';
  speakMode: 'off' | 'hold' | 'auto';
  /** 仅取 speak 链（StateEvent.chain==='speak'）。 */
  phase: PillPhase;
  passthrough: 'on' | 'off' | 'unknown';
  voicedRecent: boolean;
  langPending: boolean;
  confirmPending: boolean;
  undoOpen: boolean;
  preparing: { done: number; total: number } | null;
  /** 由 store 派生：power_event{wake} 后 ≤10 秒且旁听未恢复。 */
  waking: boolean;
}

/** 缺项一律取最保守值（07 §A0 括号内默认）；与 Rust 镜像 PillInputsDto 的默认一致。 */
export const DEFAULT_PILL_INPUTS: PillInputs = {
  stopped: false,
  muted: false,
  micReady: false,
  micPerm: 'unknown',
  driver: 'unknown',
  llm: 'unknown',
  speakMode: 'off',
  phase: 'unknown',
  passthrough: 'unknown',
  voicedRecent: false,
  langPending: false,
  confirmPending: false,
  undoOpen: false,
  preparing: null,
  waking: false,
};

/** 红行（没收到声音 / 无法送出）：进入需持续 ≥1 秒才显示，由 store 处理。 */
export const isRedPill = (s: Pick<PillState, 'tone'>): boolean => s.tone === 'bad';

const TEXT: Record<string, MessageKey> = {
  stopped: 'status.pill.not_sending.stopped',
  mute_user: 'status.pill.not_sending.muted',
  no_input: 'status.pill.not_sending.no_input',
  'cannot_send:no_driver': 'status.pill.not_sending.no_driver',
  'cannot_send:translate_down': 'status.pill.not_sending.tr_down',
  lang_pending: 'status.pill.not_sending.await_lang',
  await_send: 'status.pill.not_sending.await_send',
  tr: 'status.pill.sending_tr',
  translating: 'status.pill.not_sending.translating',
  'wait:booting': 'status.pill.preparing',
  'wait:wake': 'status.pill.resuming',
  standby: 'status.pill.standby',
  orig: 'status.pill.sending_orig',
};
const SHORT: Record<PillK, MessageKey> = {
  stopped: 'status.pill.short.stopped',
  mute_user: 'status.pill.short.mute_user',
  no_input: 'status.pill.short.no_input',
  cannot_send: 'status.pill.short.cannot_send',
  lang_pending: 'status.pill.short.lang_pending',
  await_send: 'status.pill.short.await_send',
  tr: 'status.pill.short.tr',
  translating: 'status.pill.short.translating',
  wait: 'status.pill.short.wait',
  standby: 'status.pill.short.standby',
  orig: 'status.pill.short.orig',
};
const ACTION: Record<PillActionId, MessageKey> = {
  resume: 'status.action.resume',
  unmute: 'status.action.unmute',
  pick_mic: 'status.action.pick_mic',
  open_mic_perm: 'status.action.open_mic_perm',
  install_driver: 'status.action.install_driver',
  open_translate: 'status.action.open_translate',
};

interface Row {
  k: PillK;
  sub?: PillSub;
  tone: PillTone;
  why?: MessageKey;
  action?: PillActionId;
}

/** 12 行判定，自上而下命中即止；返回命中行（文案另装配）。 */
function pickRow(i: PillInputs): Row {
  if (i.stopped) return { k: 'stopped', tone: 'mute', why: 'status.why.stopped', action: 'resume' };
  if (i.muted) return { k: 'mute_user', tone: 'mute', why: 'status.why.muted', action: 'unmute' };
  if (!i.micReady || i.micPerm === 'denied') {
    const denied = i.micPerm === 'denied';
    return {
      k: 'no_input',
      tone: 'bad',
      why: denied ? 'passthrough.reason.no_mic' /* 05：status.why.no_perm 沿用此键 */ : 'status.why.no_input',
      action: denied ? 'open_mic_perm' : 'pick_mic',
    };
  }
  if (i.driver === 'missing') return { k: 'cannot_send', sub: 'no_driver', tone: 'bad', why: 'status.why.no_driver', action: 'install_driver' };
  if (i.llm === 'down' && i.speakMode !== 'off') {
    return { k: 'cannot_send', sub: 'translate_down', tone: 'bad', why: 'status.why.tr_down', action: 'open_translate' };
  }
  if (i.langPending) return { k: 'lang_pending', tone: 'warn', why: 'status.why.await_lang' };
  if (i.confirmPending || i.undoOpen || i.phase === 'await_confirm' || i.phase === 'holding') {
    return { k: 'await_send', tone: 'mute', why: 'status.why.await_send' };
  }
  if (i.phase === 'outputting') return { k: 'tr', tone: 'tr', why: 'status.why.sending_tr' };
  if (i.phase === 'recognizing' || i.phase === 'translating' || i.phase === 'synthesizing') {
    return { k: 'translating', tone: 'mute', why: 'status.why.translating' };
  }
  if (i.preparing) return { k: 'wait', sub: 'booting', tone: 'mute' };
  if (i.waking) return { k: 'wait', sub: 'wake', tone: 'mute', why: 'status.why.resuming' };
  if (i.voicedRecent && i.passthrough === 'on') {
    return { k: 'orig', tone: 'ok', why: i.speakMode !== 'off' ? 'status.why.sending_orig_tr_on' : 'status.why.sending_orig' };
  }
  // 其余：无声音/无 audio_levels 数据/总闸关/未知 → 待命（绝不落 orig）。
  // 有声但总闸明确关着时，原因写“总闸关着”；其余（含 unknown）用待命说明。
  return {
    k: 'standby',
    tone: 'mute',
    why: i.voicedRecent && i.passthrough === 'off' ? 'status.why.passthrough_off' : 'status.why.standby',
  };
}

/** 纯函数：当前输入 → 当前行。缺项（Partial）取 DEFAULT_PILL_INPUTS。 */
export function derivePill(partial: Partial<PillInputs> = {}): PillState {
  const i: PillInputs = { ...DEFAULT_PILL_INPUTS, ...partial };
  const row = pickRow(i);
  const textKey = TEXT[row.sub ? `${row.k}:${row.sub}` : row.k] as MessageKey;
  const prep = row.k === 'wait' && row.sub === 'booting' ? i.preparing : null;
  const state: PillState = {
    k: row.k,
    text: prep ? tf(textKey, { n: String(prep.done), total: String(prep.total) }) : t(textKey),
    short: t(SHORT[row.k]),
    tone: row.tone,
    dashed: row.k === 'standby',
    spinner: row.k === 'wait',
    showTranslateOn: i.speakMode !== 'off' && row.k !== 'stopped',
  };
  if (row.sub) state.sub = row.sub;
  if (row.why) state.why = t(row.why);
  if (prep) state.progress = { done: prep.done, total: prep.total };
  if (row.action) state.action = { id: row.action, label: t(ACTION[row.action]) };
  return state;
}
