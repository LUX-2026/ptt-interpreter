import { describe, expect, it } from 'vitest';
import { idleHint } from './idleHint';

describe('空态引导（字幕窗 §2 / 文案）', () => {
  it('两行：怎么看对方 + 怎么说话；按住与发送键位都取配置', () => {
    expect(idleHint('⌃⌥Return', '⌃⌥Y')).toEqual({
      // 票 31 P2-5：第一句自带动作，不指向窄窗里收进「⋯」的顶栏开关。
      main: '开始看对方',
      sub: '按住 ⌃⌥Return 说话，松手后点『发送』或按 ⌃⌥Y',
    });
  });

  it('第一句不再指向顶栏控件（窄窗里它可能收进「⋯」）', () => {
    expect(idleHint(undefined).main).not.toContain('顶栏');
  });

  it('键位缺失时回落契约默认 ⌃⌥↩', () => {
    expect(idleHint(undefined).sub).toBe('按住 ⌃⌥↩ 说话，松手后点『发送』');
  });

  it('发送键缺失时只教点『发送』，不编造默认键位（票 01）', () => {
    expect(idleHint('⌃⌥Return', null).sub).toBe('按住 ⌃⌥Return 说话，松手后点『发送』');
    expect(idleHint('⌃⌥Return', '').sub).not.toContain('或按');
  });
});
