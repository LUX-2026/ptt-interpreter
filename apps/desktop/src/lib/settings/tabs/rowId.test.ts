// N-413 守卫：设置标签里每一次 `patch(path, value, rowId)` 都显式带行 id，且该 id 对应本文件里某个 SettingRow 的 testid
// （行内保存状态按它归属，不再靠“最近交互行”推断）。新增 patch 调用漏传 rowId 会在这里红。
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';

const DIR = join(process.cwd(), 'src/lib/settings/tabs');
// 逐个 tab / 分组覆盖：每个会写配置的设置行都必须把 SettingRow 的 testid 当 rowId 传回外壳。
const FILES = [
  'subtitle/SubtitleTab.svelte',
  'adv/LocalServiceSection.svelte',
  'adv/SessionMemorySection.svelte',
  'adv/GeneralSection.svelte',
  '../page/LanguageGroup.svelte',
  '../page/SpeakGroup.svelte',
  '../page/MoreGroup.svelte',
];

/** 取 `patch(` 后到配平右括号为止的整段参数文本（跳过字符串里的括号）。 */
function callArgs(src: string, from: number): string {
  let depth = 1;
  let i = from;
  let quote: string | null = null;
  for (; i < src.length && depth > 0; i++) {
    const c = src[i]!;
    if (quote) {
      if (c === '\\') i++;
      else if (c === quote) quote = null;
      continue;
    }
    if (c === "'" || c === '"' || c === '`') quote = c;
    else if (c === '(') depth++;
    else if (c === ')') depth--;
  }
  return src.slice(from, i - 1);
}

describe('设置标签：patch 调用显式带 rowId（N-413）', () => {
  for (const f of FILES) {
    it(f, () => {
      const src = readFileSync(join(DIR, f), 'utf8');
      const rowTestids = new Set([...src.matchAll(/testid="(set-[a-z0-9-]+)"/g)].map((m) => m[1]!));
      const calls = [...src.matchAll(/(?<![\w.:])patch\(/g)].map((m) => callArgs(src, m.index! + m[0].length));
      expect(calls.length).toBeGreaterThan(0);
      for (const args of calls) {
        // 转发形式 patch(path, v, rowId) / patch('llm', built, rowId)（辅助函数）不是具体调用；
        // 只要求这里确实带了 rowId，具体归属由组件测试按行断言。
        if (/,\s*rowId$/.test(args.trim())) continue;
        const m = /,\s*'(set-[a-z0-9-]+)'\s*$/.exec(args.trim());
        expect(m, `没带 rowId：patch(${args.slice(0, 60)}…)`).not.toBeNull();
        expect(rowTestids.has(m![1]!), `rowId ${m![1]} 不是本文件里 SettingRow 的 testid`).toBe(true);
      }
      // 经 `save(path, value, rowId)` 转发的调用同样要带本文件 SettingRow 的字面量 rowId（动态 rowId 由组件测试按 id 断言）
      for (const args of [...src.matchAll(/(?<![\w.])save\(/g)].map((m) => callArgs(src, m.index! + m[0].length))) {
        const m = /,\s*'(set-[a-z0-9-]+)'\s*$/.exec(args.trim());
        if (m) expect(rowTestids.has(m[1]!), `rowId ${m[1]} 不是本文件里 SettingRow 的 testid`).toBe(true);
      }
    });
  }
});
