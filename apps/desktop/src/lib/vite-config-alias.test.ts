import { describe, expect, it } from 'vitest';
import zh from '$lib/i18n/zh-CN.json';
import { cn } from '$lib/utils';

// 票 02 回归：检出目录含空格/中文（如集成 worktree .../UI优化）时，URL.pathname 的百分号编码会让
// $lib 别名指向不存在的路径，旧配置下 vitest 在收集阶段就报 Failed to resolve import "$lib/i18n/zh-CN.json"。
// 本用例在 ASCII 检出下也过；真正会红的场景是把 apps/desktop 放到含中文/空格的目录再跑（见票 02 Comments）。
describe('$lib 别名（非 ASCII 检出路径）', () => {
  it('shadcn utils 与 i18n JSON 都能经 $lib 解析', () => {
    expect(typeof cn).toBe('function');
    expect(cn('a', false, 'b')).toBe('a b');
    expect(zh['app.name']).toBe('同传箱');
  });
});
