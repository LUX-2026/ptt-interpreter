// 设计令牌守护（v3，docs/design/令牌.md §2）：从 styles/tokens.css + hud.css 读真实令牌，用成熟库 wcag-contrast 计算。
// v3 是固定暗色（不提供浅色主题、不跟随系统外观）：主窗只有一套令牌；HUD 固定深色半透明，按“叠在纯白画面”的最坏情形计算。
// 正文 ≥4.5:1；分隔线/边框/状态点/图形 ≥3:1。danger-ink 是错误文字档（≥4.5），accent-danger 只作图形（≥3）。
// 同口径的命令行版本：scripts/contrast-check.py。改令牌导致不达标会在这里变红。
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import { hex } from 'wcag-contrast';

// vitest 从 apps/desktop 运行（pnpm -C apps/desktop …）；jsdom 下 import.meta.url 不是 file: 协议。
const css = ['src/styles/tokens.css', 'src/styles/hud.css']
  .map((f) => readFileSync(resolve(process.cwd(), f), 'utf8'))
  .join('\n');

/** [r,g,b,a]，rgb 0–255。 */
type Rgba = [number, number, number, number];

function parseColor(v: string): Rgba | null {
  const h = /^#([0-9a-fA-F]{6})$/.exec(v.trim());
  if (h) {
    const n = h[1] as string;
    return [parseInt(n.slice(0, 2), 16), parseInt(n.slice(2, 4), 16), parseInt(n.slice(4, 6), 16), 1];
  }
  const r = /^rgba?\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)\s*(?:,\s*([\d.]+)\s*)?\)$/.exec(v.trim());
  if (r) return [Number(r[1]), Number(r[2]), Number(r[3]), r[4] === undefined ? 1 : Number(r[4])];
  return null;
}

function blockText(start: RegExp): string {
  const m = start.exec(css);
  if (!m) throw new Error(`styles/*.css 里找不到 ${start}`);
  const open = css.indexOf('{', m.index);
  let depth = 0;
  let end = open;
  for (let i = open; i < css.length; i += 1) {
    if (css[i] === '{') depth += 1;
    else if (css[i] === '}') {
      depth -= 1;
      if (depth === 0) {
        end = i;
        break;
      }
    }
  }
  return css.slice(open + 1, end);
}

/** 原生声明：令牌名 → 未解析的值（保留 var() 引用以便检查旧名别名）。 */
function rawBlock(start: RegExp): Record<string, string> {
  const out: Record<string, string> = {};
  for (const d of blockText(start).matchAll(/(--[\w-]+)\s*:\s*([^;]+);/g)) {
    out[d[1] as string] = (d[2] as string).trim();
  }
  return out;
}

/** 跟 var() 别名链，返回最终色值；不是颜色返回 null。 */
function resolveColor(name: string, vars: Record<string, string>, seen = new Set<string>()): Rgba | null {
  const raw = vars[name];
  if (raw === undefined || seen.has(name)) return null;
  const ref = /^var\(\s*(--[\w-]+)\s*\)$/.exec(raw);
  if (ref) {
    seen.add(name);
    return resolveColor(ref[1] as string, vars, seen);
  }
  return parseColor(raw);
}

function colors(start: RegExp): Record<string, Rgba> {
  const raw = rawBlock(start);
  const out: Record<string, Rgba> = {};
  for (const k of Object.keys(raw)) {
    const c = resolveColor(k, raw);
    if (c) out[k] = c;
  }
  return out;
}

function toHex(c: number[]): string {
  return `#${c
    .slice(0, 3)
    .map((x) => Math.round(x).toString(16).padStart(2, '0'))
    .join('')}`;
}
/** 前景（可带 alpha）叠在不透明背景上，得不透明色。 */
function over(fg: Rgba, bg: Rgba, alpha = fg[3]): Rgba {
  return [0, 1, 2].map((i) => (fg[i] as number) * alpha + (bg[i] as number) * (1 - alpha)).concat(1) as Rgba;
}
function ratio(fg: Rgba, bg: Rgba): number {
  return hex(toHex(over(fg, bg)), toHex(bg));
}

// v3：tokens.css 的第一个 :root 即唯一令牌集（无浅/深切換）。
const tokens = colors(/^:root\s*\{/m);

type Pair = [fg: string, bg: string, min: number];
const PAIRS: Pair[] = [
  // 中性灰阶：正文/辅助/占位在三种底色上
  ['--ink', '--canvas', 4.5],
  ['--ink', '--surface', 4.5],
  ['--ink', '--raised', 4.5],
  ['--ink-2', '--canvas', 4.5],
  ['--ink-2', '--surface', 4.5],
  ['--ink-2', '--raised', 4.5],
  ['--ink-3', '--canvas', 4.5],
  ['--ink-3', '--surface', 4.5],
  ['--ink-3', '--raised', 4.5],
  // 语义色：听/说的文字与图形
  ['--accent-listen', '--canvas', 4.5],
  ['--accent-listen', '--surface', 4.5],
  ['--accent-listen', '--raised', 4.5],
  ['--accent-speak', '--surface', 3], // 说话橙用于激活态图形/波形
  ['--accent-speak', '--canvas', 3],
  // 主操作：浅色实心 + 暗色前景
  ['--accent-primary', '--surface', 3], // 主按钮填充
  ['--on-accent-primary', '--accent-primary', 4.5],
  // 危险：文字档 ≥4.5；图形档只要求 ≥3（令牌.md §2.2 已登记 4.42/4.00）
  ['--danger-ink', '--surface', 4.5],
  ['--danger-ink', '--raised', 4.5],
  ['--accent-danger', '--surface', 3],
  // 焦点环 = accent-listen，非文本 ≥3（surface / raised 两种底都要够；设置搜索焦点项落在 raised 叠底上）
  ['--focus-ring', '--surface', 3],
  ['--focus-ring', '--raised', 3],
  // 控件边界/开关（中性档，不是强调色）
  ['--line-strong', '--surface', 3],
  ['--line-strong', '--raised', 3],
  ['--switch-thumb', '--surface', 3],
  // 状态点/标签（只作图形，不用于文字）
  ['--state-ok', '--surface', 3],
  ['--state-warn', '--surface', 3],
  ['--state-limited', '--surface', 3],
];

describe('v3 主窗令牌对比度（固定暗色）', () => {
  it.each(PAIRS)('%s 在 %s 上 ≥ %s:1', (fg, bg, min) => {
    const f = tokens[fg];
    const b = tokens[bg];
    expect(f, `缺令牌 ${fg}`).toBeTruthy();
    expect(b, `缺令牌 ${bg}`).toBeTruthy();
    expect(ratio(f as Rgba, b as Rgba), `${fg} on ${bg}`).toBeGreaterThanOrEqual(min);
  });

  it('v3 语义值逐项落地（旧 v2 色值会让本组断言变红）', () => {
    const expected: Record<string, string> = {
      '--canvas': '#0c1214',
      '--surface': '#141c1e',
      '--raised': '#1b2528',
      '--ink': '#e8f0ee',
      '--ink-2': '#a3b5b0',
      '--ink-3': '#7c8f8a',
      '--accent-listen': '#3ecfb2',
      '--accent-speak': '#e8a33d',
      '--accent-primary': '#ededed',
      '--accent-danger': '#e5484d',
      '--danger-ink': '#ec5d5e',
    };
    for (const [name, value] of Object.entries(expected)) {
      expect(toHex(tokens[name] as Rgba), name).toBe(value);
    }
    expect(tokens['--focus-ring']).toEqual(tokens['--accent-listen']);
  });

  it('旧变量名保留为 v3 别名（逐条指向新语义）', () => {
    expect(tokens['--bg']).toEqual(tokens['--canvas']);
    expect(tokens['--surface-2']).toEqual(tokens['--raised']);
    expect(tokens['--accent']).toEqual(tokens['--accent-primary']);
    expect(tokens['--on-accent']).toEqual(tokens['--on-accent-primary']);
    expect(tokens['--sw-knob']).toEqual(tokens['--switch-thumb']);
    expect(tokens['--tr']).toEqual(tokens['--accent-listen']);
    expect(tokens['--bad']).toEqual(tokens['--danger-ink']);
    expect(tokens['--bad-solid']).toEqual(tokens['--accent-danger']);
    expect(tokens['--ok']).toEqual(tokens['--state-ok']);
    expect(tokens['--warn']).toEqual(tokens['--state-warn']);
    expect(tokens['--mute']).toEqual(tokens['--ink-3']);
  });

  it('禁止旧 v2 色板（蓝/紫/绿原声）残留在令牌文件', () => {
    expect(css).not.toMatch(/#(?:085ad8|6945ee|4cc77f|b4a2ff|ececf0|1d1d1f)\b/i);
  });
});

// ---- HUD 固定深色令牌：叠在任意会议画面上，按“纯白画面”最坏情形算 ----
// 第二个 :root 块是 HUD 令牌（以 --hud-bg 起头）。
const hud = colors(/^:root\s*\{\s*\n\s*--hud-bg/m);
const HUD_IDLE = Number(/--hud-idle-opacity\s*:\s*([\d.]+)\s*;/.exec(css)?.[1]);
const WHITE: Rgba = [255, 255, 255, 1];
const HUD_BG = hud['--hud-bg'] as Rgba;
const CHIP_BASE = hud['--hud-chip-base'] as Rgba;
const panelAt = (a: number): Rgba => over(HUD_BG, WHITE, a);
const ALPHAS: [string, number][] = [
  ['默认 0.82', HUD_BG[3]],
  ['下限 0.70', 0.7],
];

describe('HUD 令牌对比度（最坏：面板叠在纯白画面）', () => {
  it('HUD 令牌固定深色（不在任何 prefers-color-scheme 块里换色）', () => {
    expect(css).not.toMatch(/@media \(prefers-color-scheme: dark\)\s*\{\s*:root/);
  });
  it('默认 α 保持 0.82（07 §C-7）', () => {
    expect(HUD_BG[3]).toBeCloseTo(0.82, 2);
  });

  describe.each(ALPHAS)('面板 α %s', (_n, a) => {
    const panel = panelAt(a);
    it.each([
      ['--hud-ink', 4.5],
      ['--hud-ink-2', 4.5],
      ['--hud-ink-sub', 4.5],
    ] as [string, number][])('%s 文字 ≥ %s:1', (fg, min) => {
      expect(ratio(hud[fg] as Rgba, panel)).toBeGreaterThanOrEqual(min);
    });
    it('--hud-err 错误文字 ≥ 4.5:1', () => {
      expect(ratio(hud['--hud-err'] as Rgba, panel)).toBeGreaterThanOrEqual(4.5);
    });
    // 状态点/图标/焦点环属非文本 ≥3（--hud-ink-3 仅限非文本）
    it.each(['--hud-orig', '--hud-tr', '--hud-bad', '--hud-speak', '--hud-warn', '--hud-ink-3'])('%s 非文本 ≥ 3:1', (fg) => {
      expect(ratio(hud[fg] as Rgba, panel)).toBeGreaterThanOrEqual(3);
    });
  });

  // 译文行是正文文字：默认透明度必须过 4.5；用户把面板调到最透明 0.70 时按大号字幕 ≥3 守（令牌固定值不改）。
  it('--hud-tr 译文青绿在默认 α 0.82 下 ≥ 4.5:1', () => {
    expect(ratio(hud['--hud-tr'] as Rgba, panelAt(HUD_BG[3]))).toBeGreaterThanOrEqual(4.5);
  });

  it('反例守卫：--hud-ink-3 在面板 α 0.70 下 < 4.5:1（仅限非文本）', () => {
    expect(ratio(hud['--hud-ink-3'] as Rgba, panelAt(0.7))).toBeLessThan(4.5);
  });

  // 胶囊/标签/积压条：先垫不透明 chip-base，再叠半透明底，与 α 无关
  const CHIPS: [string, string, [number, number, number, number]][] = [
    ['原声胶囊（中性）', '--hud-orig-ink', [255, 255, 255, 0.1]],
    ['译音胶囊（青绿）', '--hud-tr-ink', [62, 207, 178, 0.22]],
    ['错误胶囊', '--hud-bad-ink', [229, 72, 77, 0.24]],
    ['积压条', '--hud-warn', [255, 255, 255, 0]],
  ];
  it.each(CHIPS)('%s 垫 chip-base 后 ≥ 4.5:1', (_n, key, tint) => {
    const bg = over(tint as Rgba, CHIP_BASE);
    expect(ratio(hud[key] as Rgba, bg)).toBeGreaterThanOrEqual(4.5);
  });

  it('闲置图标不透明度令牌 ≥ 0.7（0.6 时 --hud-ink-2 在 0.70 面板只有 2.71:1）', () => {
    expect(HUD_IDLE).toBeGreaterThanOrEqual(0.7);
  });
  it.each([
    ['--hud-ink', 0.7],
    ['--hud-ink', HUD_BG[3]],
    ['--hud-ink-2', 0.7],
    ['--hud-ink-2', HUD_BG[3]],
  ] as [string, number][])('%s 在闲置不透明度、面板 α=%s 下 ≥ 3:1', (fg, a) => {
    const panel = panelAt(a);
    expect(hex(toHex(over(hud[fg] as Rgba, panel, HUD_IDLE)), toHex(panel))).toBeGreaterThanOrEqual(3);
  });
  it('反例守卫：35% 闲置确实不达标（说明上面的 ≥70% 约束有意义）', () => {
    const panel = panelAt(0.7);
    expect(hex(toHex(over(hud['--hud-ink'] as Rgba, panel, 0.35)), toHex(panel))).toBeLessThan(3);
  });

  it('HUD 旧名映射到 v3 语义：tr→accent-listen、orig→中性 ink-2、speak→accent-speak', () => {
    expect(toHex(hud['--hud-tr'] as Rgba)).toBe('#3ecfb2');
    expect(toHex(hud['--hud-orig'] as Rgba)).toBe('#a3b5b0');
    expect(toHex(hud['--hud-speak'] as Rgba)).toBe('#e8a33d');
    expect(hud['--hud-orig']).toEqual(tokens['--ink-2']);
  });
});

// ---- 破坏性自检：把 v2 旧值喂进 v3 判据，必须变红（防止令牌被改回去） ----
describe('破坏性自检：v2 旧值必须不通过 v3 判据', () => {
  it('旧紫译音 #6945ee 不是 accent-listen，且在 v3 surface 上不是听语义', () => {
    expect(parseColor('#6945ee')).not.toEqual(tokens['--accent-listen']);
  });
  it('旧绿原声 #4cc77f 不是中性 ink-2（v3 已删除原声绿）', () => {
    expect(parseColor('#4cc77f')).not.toEqual(tokens['--ink-2']);
  });
  it('旧浅色正文 #1d1d1f 放到 v3 canvas 上不达 4.5:1', () => {
    expect(ratio(parseColor('#1d1d1f') as Rgba, tokens['--canvas'] as Rgba)).toBeLessThan(4.5);
  });
  it('旧蓝主色 #085ad8 不是 v3 主操作（accent-primary）', () => {
    expect(parseColor('#085ad8')).not.toEqual(tokens['--accent-primary']);
  });
});
