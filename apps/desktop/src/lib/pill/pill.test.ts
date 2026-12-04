// 07 §A0：derivePill 12 行判定，表驱动读共享夹具 tests/fixtures/pill/cases.json（Rust tray::pill 读同一文件）。
import { describe, expect, it } from 'vitest';
import zh from '$lib/i18n/zh-CN.json';
import fixture from '../../../../../tests/fixtures/pill/cases.json';
import { DEFAULT_PILL_INPUTS, derivePill, type PillInputs } from './pill';

interface Case {
  name: string;
  inputs: Partial<PillInputs>;
  expect: { k: string; sub: string | null; text_key: string; short_key: string; tone: string; dashed: boolean; action: string | null };
}
const cases = fixture.cases as unknown as Case[];
const dict = zh as Record<string, string>;

describe('夹具覆盖', () => {
  it('12 行各 ≥1 例 + 两个缺判组合 + 缺项最保守', () => {
    const rows = new Set(cases.map((c) => (c.expect.sub ? `${c.expect.k}/${c.expect.sub}` : c.expect.k)));
    for (const r of ['stopped', 'mute_user', 'no_input', 'cannot_send/no_driver', 'cannot_send/translate_down', 'lang_pending', 'await_send', 'tr', 'translating', 'wait/booting', 'wait/wake', 'standby', 'orig']) {
      expect(rows.has(r), r).toBe(true);
    }
    expect(cases.some((c) => c.name.startsWith('缺判①'))).toBe(true);
    expect(cases.some((c) => c.name.startsWith('缺判②'))).toBe(true);
    expect(cases.some((c) => c.name.startsWith('缺项最保守'))).toBe(true);
  });
});

describe('derivePill 表驱动', () => {
  it.each(cases.map((c) => [c.name, c] as const))('%s', (_n, c) => {
    const s = derivePill(c.inputs);
    expect(s.k).toBe(c.expect.k);
    expect(s.sub ?? null).toBe(c.expect.sub);
    expect(s.tone).toBe(c.expect.tone);
    expect(s.dashed).toBe(c.expect.dashed);
    expect(s.action?.id ?? null).toBe(c.expect.action);
    // 文案取同一组 05 键（preparing 的 {n}/{total} 由 inputs.preparing 填）
    const prep = c.inputs.preparing;
    const fill = (k: string) => dict[k]!.replace('{n}', String(prep?.done ?? '')).replace('{total}', String(prep?.total ?? ''));
    expect(s.text).toBe(fill(c.expect.text_key));
    expect(s.short).toBe(dict[c.expect.short_key]);
    expect(s.spinner).toBe(c.expect.k === 'wait');
    if (c.expect.action) expect(s.action?.label).toBe(dict[`status.action.${c.expect.action}`]);
  });
});

describe('derivePill 细节', () => {
  const ok = { micReady: true, micPerm: 'granted', driver: 'ok', llm: 'ok' } as const;

  it('优先级自上而下命中即止：已全停压过静音与红行', () => {
    expect(derivePill({ stopped: true, muted: true, micReady: false }).k).toBe('stopped');
    expect(derivePill({ muted: true, micReady: false }).k).toBe('mute_user');
  });

  it('缺项最保守：什么都不给 = 没收到声音；只有 micReady 不会被猜成“正送出”', () => {
    expect(derivePill().k).toBe('no_input');
    expect(derivePill({}).tone).toBe('bad');
    const s = derivePill({ micReady: true });
    expect(s.k).toBe('standby');
    expect(s.k).not.toBe('orig');
    expect(DEFAULT_PILL_INPUTS.passthrough).toBe('unknown');
  });

  it('showTranslateOn：speakMode≠off 且非全停；全停不显示', () => {
    expect(derivePill({ ...ok, speakMode: 'off', voicedRecent: true, passthrough: 'on' }).showTranslateOn).toBe(false);
    expect(derivePill({ ...ok, speakMode: 'auto', voicedRecent: true, passthrough: 'on' }).showTranslateOn).toBe(true);
    expect(derivePill({ ...ok, speakMode: 'hold', stopped: true }).showTranslateOn).toBe(false);
  });

  it('wait/booting 带进度；wake 无进度；待命仅 dashed', () => {
    const b = derivePill({ ...ok, preparing: { done: 3, total: 7 } });
    expect(b.progress).toEqual({ done: 3, total: 7 });
    expect(b.text).toContain('3/7');
    expect(derivePill({ ...ok, waking: true }).progress).toBeUndefined();
    expect(derivePill({ ...ok }).dashed).toBe(true);
    expect(derivePill({ ...ok, voicedRecent: true, passthrough: 'on' }).dashed).toBe(false);
  });

  it('why：总闸关与未知分别用各自的原因句；原声行随翻译开关切换', () => {
    expect(derivePill({ ...ok, voicedRecent: true, passthrough: 'off' }).why).toBe(dict['status.why.passthrough_off']);
    expect(derivePill({ ...ok, voicedRecent: true, passthrough: 'unknown' }).why).toBe(dict['status.why.standby']);
    expect(derivePill({ ...ok, voicedRecent: true, passthrough: 'on', speakMode: 'off' }).why).toBe(dict['status.why.sending_orig']);
    expect(derivePill({ ...ok, voicedRecent: true, passthrough: 'on', speakMode: 'hold' }).why).toBe(dict['status.why.sending_orig_tr_on']);
    expect(derivePill({ micReady: true, micPerm: 'denied' }).why).toBe('没有麦克风权限');
  });

  it('D56：所有可见文案（text/short/why/action）不含禁句', () => {
    const BAN = /对方听|对方将听|听不到你|对方直接听|对方正在听|别人[^，。]{0,4}听|会议里[^，。]{0,6}(听|没有|不会)|会议里的人/;
    const seen = new Set<string>();
    for (const c of cases) {
      const s = derivePill(c.inputs);
      for (const v of [s.text, s.short, s.why, s.action?.label]) if (v) seen.add(v);
    }
    expect(seen.size).toBeGreaterThan(20);
    for (const v of seen) expect(v, v).not.toMatch(BAN);
  });
});
