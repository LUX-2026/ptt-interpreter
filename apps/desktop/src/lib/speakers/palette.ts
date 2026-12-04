// 说话人颜色与字母标记（UI设计 §5/§12、功能设计 §18）：Okabe-Ito 色盲友好色板 + 字母 A–F，二者并用，
// 不单靠颜色区分。字幕窗与主窗口共用（overlay 可直接引用，勿复制色值）。

export const OKABE_ITO = {
  orange: '#E69F00',
  skyBlue: '#56B4E9',
  bluishGreen: '#009E73',
  yellow: '#F0E442',
  blue: '#0072B2',
  vermillion: '#D55E00',
  reddishPurple: '#CC79A7',
} as const;

/** 对方 A–F 依次取色；“我”固定琥珀（橙），所以对方色板不含橙。第 7 位起循环（字母继续 G…，颜色回到第 1 个）。 */
export const PEER_COLORS: readonly string[] = [
  OKABE_ITO.skyBlue,
  OKABE_ITO.bluishGreen,
  OKABE_ITO.yellow,
  OKABE_ITO.blue,
  OKABE_ITO.vermillion,
  OKABE_ITO.reddishPurple,
];
export const ME_COLOR: string = OKABE_ITO.orange;
/** 归属不确定（标签 `?`）：中性灰，仅靠 `?` 字符区分。 */
export const UNKNOWN_COLOR = '#8A9490';

export type SpeakerStyle = 'color' | 'letter' | 'color+letter';
export type SpeakerColors = 'auto' | 'off';

export interface SpeakerMark {
  /** 色条/色块；`null` 表示不显示颜色。 */
  color: string | null;
  /** 字母标记（A–Z）、`我`、`?`；`null` 表示不显示字母。 */
  letter: string | null;
}

/** 解析 `spkN` 标签的序号；`me`/`unknown`/其他返回 null。 */
export function labelIndex(label: string): number | null {
  const m = /^spk(\d{1,6})$/.exec(label);
  return m ? Number(m[1]) : null;
}

/** 0→A … 25→Z，之后 A..Z 循环。 */
export function letterOf(index: number): string {
  const i = Number.isFinite(index) && index >= 0 ? Math.floor(index) : 0;
  return String.fromCharCode(65 + (i % 26));
}

/** 色块上文字取黑或白，取对比度更高者。 */
export function textOn(hex: string): '#000000' | '#FFFFFF' {
  const l = relativeLuminance(hex);
  // 与黑的对比 (l+0.05)/0.05，与白的对比 1.05/(l+0.05)
  return (l + 0.05) / 0.05 >= 1.05 / (l + 0.05) ? '#000000' : '#FFFFFF';
}

export function relativeLuminance(hex: string): number {
  const [r, g, b] = hexToRgb(hex).map((v) => {
    const c = v / 255;
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  }) as [number, number, number];
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

export function hexToRgb(hex: string): [number, number, number] {
  const m = /^#?([0-9a-f]{6})$/i.exec(hex);
  const n = m?.[1] ? parseInt(m[1], 16) : 0;
  return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
}

/**
 * 某个说话人的标记。`colors=off` 时不显示颜色（只剩字母，保证仍可区分）；
 * `style` 为 `color` 且 `colors=off` 时退回字母，避免什么标记都没有。
 */
export function speakerMark(
  label: string,
  style: SpeakerStyle = 'color+letter',
  colors: SpeakerColors = 'auto',
): SpeakerMark {
  let color: string;
  let letter: string;
  if (label === 'me') {
    color = ME_COLOR;
    letter = '我';
  } else {
    const idx = labelIndex(label);
    if (idx === null) {
      color = UNKNOWN_COLOR;
      letter = '?';
    } else {
      color = PEER_COLORS[idx % PEER_COLORS.length] ?? UNKNOWN_COLOR;
      letter = letterOf(idx);
    }
  }
  let showColor = style !== 'letter' && colors === 'auto';
  let showLetter = style !== 'color';
  if (!showColor && !showLetter) showLetter = true;
  if (style === 'letter') showColor = false;
  return { color: showColor ? color : null, letter: showLetter ? letter : null };
}
