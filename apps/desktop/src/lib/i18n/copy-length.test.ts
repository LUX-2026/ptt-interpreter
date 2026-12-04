// 文案长度守卫（N-805，PRODUCT.md §2 与 ia-redesign §8.1）：
// 主文案说明 ≤28 字、tooltip/ⓘ（`.tip`/`.help`）≤60 字；页内不得常驻长说明——长说明放进 HelpTip。
// 三道检查：
//   ①静态：svelte 里 `description={t('键')}` ≤28、`help={t('键')}` ≤60（占位符 {x} 按字面计，偏严）；
//   ②键名：`.tip`/`.help` 结尾的键 ≤60；
//   ③基线：说明类键（.desc/.hint/.intro/.note/.sub/.body，限界面前缀）超过 28 字的必须登记在 copy-length-baseline.json，
//     且字数只降不升；已缩到 ≤28 的要从基线删掉（防回潮）。基线里剩下的是：被当作 HelpTip 正文的旧 `.desc`、
//     只在出问题/某个状态时才出现的句子、以及未渲染的历史键——新增长说明请直接写 `.tip`。
import { describe, expect, it } from 'vitest';
import zh from './zh-CN.json';
import baseline from './copy-length-baseline.json';

const msgs = zh as Record<string, string>;
const base = baseline as Record<string, number>;
// 整个 src 下的 .svelte 源码（vite 把它们当 ?raw 文本读进来；不依赖 node:fs）
const sources = import.meta.glob('/src/**/*.svelte', { query: '?raw', import: 'default', eager: true }) as Record<string, string>;

describe('文案长度守卫（N-805）', () => {
  it('① svelte 里 description 属性 ≤28 字、help 属性 ≤60 字', () => {
    const bad: string[] = [];
    for (const [f, s] of Object.entries(sources)) {
      for (const m of s.matchAll(/\b(description|help)=\{t\('([^']+)'\)\}/g)) {
        const prop = m[1];
        const key = m[2] ?? '';
        const v = msgs[key];
        if (v === undefined) continue;
        const max = prop === 'description' ? 28 : 60;
        if ([...v].length > max) bad.push(`${f.replace('/src/', '')}：${prop}=${key}（${[...v].length}>${max}）`);
      }
    }
    expect(bad, '长说明请改写成短句并把原文放进 `.tip`（用 HelpTip / SettingRow help）').toEqual([]);
  });

  it('② `.tip` / `.help` 键 ≤60 字', () => {
    const bad = Object.entries(msgs)
      .filter(([k, v]) => /\.(tip|help)$/.test(k) && typeof v === 'string' && [...v].length > 60)
      .map(([k, v]) => `${k}（${[...v].length}）`);
    expect(bad).toEqual([]);
  });

  it('③ 说明类键超 28 字须在基线登记，且只降不升；缩短后要出基线', () => {
    const SUF = new Set(['desc', 'hint', 'intro', 'note', 'sub', 'body']);
    const PRE = /^(home|settings|wizard|selftest|status|statuspage|prep|auto|route|diagx|confirm|quick\.guide)\./;
    const unlisted: string[] = [];
    const grown: string[] = [];
    for (const [k, v] of Object.entries(msgs)) {
      if (typeof v !== 'string' || !SUF.has(k.split('.').pop() ?? '') || !PRE.test(k)) continue;
      const n = [...v].length;
      if (n <= 28) continue;
      if (!(k in base)) unlisted.push(`${k}（${n}）`);
      else if (n > (base[k] ?? 0)) grown.push(`${k}（${base[k]}→${n}）`);
    }
    expect(unlisted, '新增的长说明：拆成短主文案 + `.tip`，不要加进基线').toEqual([]);
    expect(grown).toEqual([]);
    const stale = Object.keys(base).filter((k) => !(k in msgs) || [...String(msgs[k])].length <= 28);
    expect(stale, '已缩到 ≤28 字或已删除：从 copy-length-baseline.json 删掉').toEqual([]);
  });
});
