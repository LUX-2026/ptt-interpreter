// 首页「最近一句」耗时（02 §3.2 P2〔V1-152〕）：把 `pipeline_stage` 事件按句累计成 识别/翻译/合成/合计 的秒数。
// 纯函数：只认 asr / translate / tts 三段已结束的阶段（t_end 有值、非取消/撤回）；`t_*` 单位毫秒（spec/ipc 01：阶段起止时间戳）。

export interface StageEvt {
  utt_id: number;
  stage: string;
  t_start: number;
  t_end: number | null;
  outcome?: string | null;
}

export interface UttTiming {
  uttId: number;
  asr: number | null;
  translate: number | null;
  tts: number | null;
}

const KEY = { asr: 'asr', translate: 'translate', tts: 'tts' } as const;

/** 折进一条事件；返回新的“最近一句”累计（换了一句就从头算）。非三段/未结束/被取消的事件原样返回。 */
export function foldStage(cur: UttTiming | null, e: StageEvt): UttTiming | null {
  const k = KEY[e.stage as keyof typeof KEY];
  if (!k || e.t_end === null || e.outcome) return cur;
  const sec = Math.max(0, (e.t_end - e.t_start) / 1000);
  const base: UttTiming = cur && cur.uttId === e.utt_id ? cur : { uttId: e.utt_id, asr: null, translate: null, tts: null };
  return { ...base, [k]: sec };
}

/** 合计 = 已有各段之和；一段都没有则 null。 */
export function totalOf(t: UttTiming): number | null {
  const parts = [t.asr, t.translate, t.tts].filter((x): x is number => x !== null);
  return parts.length === 0 ? null : parts.reduce((a, b) => a + b, 0);
}

/** 一位小数；缺的段写“—”。 */
export const fmtSec = (s: number | null): string => (s === null ? '—' : s.toFixed(1));
