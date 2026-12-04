// 票 02「前端显示真值表」：结论级别/优先级/文案只有一份真源。
// 判据：
// 1. 状态条与面板两张优先级表都覆盖全部问题级别（新增级别漏一张表 → 编译期 Record 缺键 + 本测试）;
// 2. 两张表对同一级别的相对顺序与产品口径一致（面板：权限无法确认 > 翻译断了；状态条：翻译断了 > 权限无法确认）;
// 3. 文案键逐个非空且互不相同（避免复制粘贴把两级写成同一句）。
import { describe, expect, it } from 'vitest';
import {
  conclusionText,
  PANEL_PRIORITY,
  PROBLEM_LEVELS,
  STATUS_BAR_PRIORITY,
  type ConclusionLevel,
} from './conclusion-core';

describe('结论级别单一真源', () => {
  it('每张优先级表都覆盖全部问题级别，且没有重复名次', () => {
    for (const level of PROBLEM_LEVELS) {
      expect(typeof STATUS_BAR_PRIORITY[level]).toBe('number');
      expect(typeof PANEL_PRIORITY[level]).toBe('number');
    }
    expect(new Set(Object.values(STATUS_BAR_PRIORITY)).size).toBe(PROBLEM_LEVELS.length);
    expect(new Set(Object.values(PANEL_PRIORITY)).size).toBe(Object.keys(PANEL_PRIORITY).length);
  });

  it('两个分面的刻意差异被钉死：状态条把「翻译断了」排在「权限无法确认」前，面板相反', () => {
    expect(STATUS_BAR_PRIORITY.translate_down).toBeGreaterThan(STATUS_BAR_PRIORITY.permission_unknown);
    expect(PANEL_PRIORITY.permission_unknown).toBeGreaterThan(PANEL_PRIORITY.translate_down);
    // 共同口径：受限永远最严重（共享除外）。
    expect(STATUS_BAR_PRIORITY.restricted).toBeGreaterThan(STATUS_BAR_PRIORITY.translate_down);
    expect(PANEL_PRIORITY.restricted).toBeGreaterThan(PANEL_PRIORITY.permission_unknown);
    expect(PANEL_PRIORITY.sharing).toBeGreaterThan(PANEL_PRIORITY.restricted);
  });

  it('每个级别都有唯一文案，不共用同一句', () => {
    const levels: ConclusionLevel[] = [...PROBLEM_LEVELS, 'sharing', 'ready'];
    const texts = levels.map((l) => conclusionText(l));
    for (const text of texts) expect(text.trim().length).toBeGreaterThan(0);
    expect(new Set(texts).size).toBe(levels.length);
  });
});
