// 首页（02 §3）的纯逻辑：页标题、问题卡、停止记录回执、“上次自测”一行、静音+全停的回执文案。不读 store、不碰时钟（now 由调用方传入）。
import { t, tf, type MessageKey } from '$lib/i18n';
import type { RecordSetResultDto, SelfTestResult } from '$lib/bindings';

export type SpeakMode = 'off' | 'hold' | 'auto';
export const SPEAK_MODES: readonly SpeakMode[] = ['off', 'hold', 'auto'];
export const asSpeakMode = (m: string | null | undefined): SpeakMode => (m === 'hold' || m === 'auto' ? m : 'off');

/** 停止记录回执（02 §3.4，取 `record_set` 返回值）：有句子=「已保存 N 句 · M 分钟」；0 句不建记录。 */
export function recordReceipt(r: RecordSetResultDto | null | undefined): { text: string; saved: boolean } {
  const n = r?.count ?? 0;
  if (n <= 0) return { text: t('home.rec.empty'), saved: false };
  const min = Math.max(1, Math.round((r?.duration_s ?? 0) / 60));
  return { text: tf('home.rec.saved', { n: String(n), min: String(min) }), saved: true };
}

const hhmm = (d: Date): string => `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`;

/** 「今天 10:02 / 昨天 10:02 / 11月2日 10:02」。 */
export function whenText(atMs: number, now: Date): string {
  const d = new Date(atMs);
  const day = (x: Date) => new Date(x.getFullYear(), x.getMonth(), x.getDate()).getTime();
  const diff = Math.round((day(now) - day(d)) / 86400000);
  if (diff === 0) return tf('home.when.today', { t: hhmm(d) });
  if (diff === 1) return tf('home.when.yesterday', { t: hhmm(d) });
  return tf('home.when.date', { m: String(d.getMonth() + 1), d: String(d.getDate()), t: hhmm(d) });
}

export type MicTag = 'none' | 'ok' | 'step' | 'unverified';
export function micTag(last: Pick<SelfTestResult, 'verdict' | 'unverified'> | null): MicTag {
  if (!last) return 'none';
  if (last.verdict === 'ok') return last.unverified.length > 0 ? 'unverified' : 'ok';
  return 'step';
}
export const MIC_TAG_KEY: Record<MicTag, MessageKey> = {
  none: 'home.mic.tag_none',
  ok: 'home.mic.tag_ok',
  step: 'home.mic.tag_step',
  unverified: 'home.mic.tag_unverified',
};

/** 从全停恢复后的反馈：全停前静音 → 明说“仍是静音”（C-P2-2）并给 [取消静音]。 */
export const resumeToastKey = (mutedNow: boolean): MessageKey => (mutedNow ? 'home.resume.still_muted' : 'toast.stop.restored');

/** 发言方式 → toast 里的名字。 */
export const MODE_LABEL: Record<SpeakMode, MessageKey> = { off: 'menu.speak.off', hold: 'menu.speak.hold', auto: 'menu.speak.auto' };

/** 05 文案表用 `[按钮]` 标注 toast 里的动作按钮；按钮由组件渲染，正文去掉末尾的 `[…]`。 */
export const stripBtn = (s: string): string => s.replace(/(\s*\[[^\]]*\])+\s*$/, '');

// ───────── 首页六组控制区（票 25，主窗口 §2.5）的只读派生 ─────────
// 只读同一份配置快照；不另存镜像（GF-4 / U-15）。设备名取「实际在用」，不是系统默认值本身。

function at(raw: Record<string, unknown> | null, path: string): unknown {
  let cur: unknown = raw;
  for (const seg of path.split('.')) {
    if (cur === null || typeof cur !== 'object') return undefined;
    cur = (cur as Record<string, unknown>)[seg];
  }
  return cur;
}

export const cfgBool = (raw: Record<string, unknown> | null, path: string, fallback: boolean): boolean => {
  const v = at(raw, path);
  return typeof v === 'boolean' ? v : fallback;
};

export const cfgStr = (raw: Record<string, unknown> | null, path: string): string | null => {
  const v = at(raw, path);
  return typeof v === 'string' && v !== '' ? v : null;
};

export interface DeviceLike {
  name: string;
  uid?: string;
}
export interface DevicesLike {
  inputs: DeviceLike[];
  outputs: DeviceLike[];
  auto_selected_output?: DeviceLike | null;
}

/** 输入设备行：配置指定了哪台就显示哪台；跟随系统时显示系统当前默认输入（列表首项），读不到才退回通用词。 */
export function inputDeviceName(config: Record<string, unknown> | null, devices: DevicesLike | null): string {
  return cfgStr(config, 'devices.mic') ?? devices?.inputs?.[0]?.name ?? t('home.device.follow_input');
}

/** 输出设备行：配置指定了哪台就显示哪台；跟随系统时显示后端探测到的系统默认输出（`auto_selected_output`）。 */
export function outputDeviceName(config: Record<string, unknown> | null, devices: DevicesLike | null): string {
  return cfgStr(config, 'devices.tts_out') ?? devices?.auto_selected_output?.name ?? t('home.device.follow_output');
}

/** 听译文开关的开态 = `listen.voice`（独立布尔，不再有 `listen.output` 三态）。 */
export const listenVoiceOn = (config: Record<string, unknown> | null): boolean =>
  cfgBool(config, 'listen.voice', false);

/** 翻译字幕的实际取值：手动意愿 ∨ 听译文 ∨ 及时总结（与后端 `Consumers::subtitle_effective` 同口径）。 */
export const subtitleEffective = (config: Record<string, unknown> | null): boolean =>
  cfgBool(config, 'listen.enabled', false) ||
  listenVoiceOn(config) ||
  cfgBool(config, 'llm.tasks.minutes.enabled', false);

/** 运行组的一句当前影响范围：运行开时列出真在跑的通道；一个都没有 = 待命。 */
export function runScopeText(config: Record<string, unknown> | null, recording: boolean): string {
  const paths: string[] = [];
  if (subtitleEffective(config)) paths.push(t('home.path.subtitle'));
  if (listenVoiceOn(config)) paths.push(t('home.path.listen_voice'));
  if (recording) paths.push(t('home.path.record'));
  if (cfgBool(config, 'llm.tasks.minutes.enabled', false)) paths.push(t('home.path.minutes'));
  if (paths.length === 0) return t('home.run.scope_idle');
  return tf('home.run.scope_on', { paths: paths.join('、') });
}

/** 「正在记录 · 已记 N 分钟」；不足 1 分钟按 1 分钟（与历史页一致）。 */
export function recordedMinutes(sinceMs: number | null, nowMs: number): number {
  if (sinceMs === null) return 0;
  return Math.max(1, Math.floor(Math.max(0, nowMs - sinceMs) / 60000));
}
