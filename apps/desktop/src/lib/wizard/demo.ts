// 试听页内置样例：约 20 秒的英文会议片段 + 预置译文。
// “稍后配置 AI”时试听页用它（不联网、不调用翻译），界面必须标“演示”；译文取自 zh-CN.json。
import type { MessageKey } from '$lib/i18n';

export interface DemoLine {
  /** 相对开始的出现时间（毫秒）。 */
  at_ms: number;
  speaker: 'A' | 'B';
  en: string;
  /** zh-CN.json 里的预置译文键。 */
  zh: MessageKey;
}

export const DEMO_LINES: readonly DemoLine[] = [
  { at_ms: 0, speaker: 'A', en: 'Thanks everyone for joining. Let us start with the schedule.', zh: 'wizard.demo.1' },
  { at_ms: 4000, speaker: 'A', en: 'The first release is planned for the end of next month.', zh: 'wizard.demo.2' },
  { at_ms: 9000, speaker: 'B', en: 'Can we move the review meeting to Thursday afternoon?', zh: 'wizard.demo.3' },
  { at_ms: 14000, speaker: 'A', en: 'Sure. I will send an updated invite after this call.', zh: 'wizard.demo.4' },
];

/** 在 `elapsed_ms` 时已出现的句子（按出现时间）。 */
export function visibleDemoLines(elapsed_ms: number): DemoLine[] {
  return DEMO_LINES.filter((l) => l.at_ms <= elapsed_ms);
}

/** 样例总时长（最后一句出现后再留 4 秒读完）。 */
export const DEMO_DURATION_MS = (DEMO_LINES[DEMO_LINES.length - 1]?.at_ms ?? 0) + 4000;
