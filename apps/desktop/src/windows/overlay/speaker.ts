// 字幕行的说话人称呼与标记（docs/design/DESIGN.md §5.1、帧 L2-02/L2-07）：
// 未达门槛 → 「对方」；达到门槛且会话里 ≥2 人 → 「发言人 N」；无法区分 → 「发言人 ?」；我方 → 「我」。
// 圆形代号（字母/编号）与称呼是两件事：代号继续按 `lib/speakers/palette.ts` 生成，称呼只在这里解析。
import { t, tf } from '$lib/i18n';
import { labelIndex, speakerMark, type SpeakerStyle } from '$lib/speakers/palette';

/** 卡 13（移植 Cicada `SpeakerID.swift` `SpeakerLabels.shownAfter`）：同一说话人 ≥5 句才编号。 */
export const SPEAKER_SHOWN_AFTER = 5;

/** 一行是否“够长到能认人”：英文 ≥3 个含字母的词，或中日韩表意/假名/韩文 ≥4 字（Cicada `substantive`）。 */
export function substantive(text: string): boolean {
  const words = text
    .split(/\s+/)
    .filter((w) => [...w].some((c) => /\p{L}/u.test(c)));
  if (words.length >= 3) return true;
  const cjk = [...text].filter((c) => /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Hangul}]/u.test(c));
  return cjk.length >= 4;
}

/** 编号所需的行视图（不只字幕窗：记录/导出也用同一份）。 */
export interface SpeakerLine {
  chain: string;
  speaker: string;
  rawText: string;
  stage: string;
}

/**
 * 原始标签 → 1-based 发言人编号（Cicada `SpeakerLabels.voiceNumbers` 的门槛部分）。
 *
 * - 只数旁听链、已定稿、够长的句子；
 * - 同一标签累计到第 5 句时“达到”，编号按达到顺序给，一旦给出就不变；
 * - 已知声纹（`known`）第一句就“达到”（Cicada `SpeakerID.swift:257`：老客户第一句就能有编号），
 *   且单独一个已知声纹也可以编号（1 对 1 例外）；
 * - 达到门槛的标签不足 2 个且没有已知声纹 → 不编号（1 对 1 保持「对方」）。
 */
export function speakerNumbers(
  rows: readonly SpeakerLine[],
  known: ReadonlySet<string> = new Set(),
): Map<string, number> {
  const count = new Map<string, number>();
  const reached = new Map<string, number>();
  for (const [i, row] of rows.entries()) {
    if (row.chain === 'speak' || row.stage !== 'final') continue;
    const label = row.speaker;
    if (label === '' || label === 'me' || label === 'unknown' || labelIndex(label) === null) continue;
    if (!substantive(row.rawText)) continue;
    const n = (count.get(label) ?? 0) + 1;
    count.set(label, n);
    if (!reached.has(label)) {
      if (known.has(label)) reached.set(label, i);
      else if (n === SPEAKER_SHOWN_AFTER) reached.set(label, i);
    }
  }
  if (reached.size < 2 && known.size === 0) return new Map();
  const ordered = [...reached.entries()].sort((a, b) => a[1] - b[1]).map(([label]) => label);
  return new Map(ordered.map((label, i) => [label, i + 1]));
}

/**
 * 锁存编号（spec §5.1「编号一旦出现不再变动」）：本轮达到门槛的标签按顺序补号，
 * 已分配的不变、不回收；即使旧行被 `prune()` 掉，编号也不会回退或改给别人。
 */
export function lockSpeakerNumbers(
  provisional: ReadonlyMap<string, number>,
  locked: Map<string, number>,
  next: { value: number },
): Map<string, number> {
  for (const [label] of [...provisional.entries()].sort((a, b) => a[1] - b[1])) {
    if (!locked.has(label)) {
      locked.set(label, next.value);
      next.value += 1;
    }
  }
  return new Map(locked);
}

/** 称呼：`spk0`→“发言人 1”；未达编号门槛的 `spkN`→“对方”；`unknown`→“发言人 ?”；`me`→“我”；空串→空；其它原样。 */
export function speakerName(raw: string, numbers: ReadonlyMap<string, number> = new Map()): string {
  if (raw === '') return '';
  if (raw === 'me') return t('overlay.speaker.me');
  if (raw === 'unknown') return t('overlay.speaker.unknown');
  const idx = labelIndex(raw);
  if (idx === null) return raw;
  const n = numbers.get(raw);
  return n === undefined ? t('overlay.speaker.peer_unshown') : tf('overlay.speaker.peer', { n: String(n) });
}

/** 屏上显示的称呼：归属不确定时后面加 ` ?`（`发言人 ?` 已自带问号，不重复添加）。 */
export function speakerText(
  raw: string,
  uncertain: boolean,
  numbers: ReadonlyMap<string, number> = new Map(),
): string {
  const name = speakerName(raw, numbers);
  if (name === '') return '';
  return uncertain && !name.endsWith('?') ? `${name} ?` : name;
}

/** 读屏用的称呼（`?` 换成白话）。 */
export function speakerSpoken(
  raw: string,
  uncertain: boolean,
  numbers: ReadonlyMap<string, number> = new Map(),
): string {
  const name = speakerName(raw, numbers);
  return name !== '' && uncertain ? `${name}${t('overlay.speaker.uncertain')}` : name;
}

/** 行首色条/色点的颜色：只给旁听里有稳定标签的人换色，其余沿用通道色（听=青绿、说=琥珀）。`null` = 用通道色。 */
export function speakerColor(raw: string, style: SpeakerStyle): string | null {
  if (labelIndex(raw) === null) return null;
  return speakerMark(raw, style, 'auto').color;
}
