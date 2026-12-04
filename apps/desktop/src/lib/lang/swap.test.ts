// 票 08：语言对 canonical 语义（设置 / 首页 / 面板 / 字幕窗共用）——自动识别只由 per_sentence 表示，
// peer 永远是真实语言码；选具体语言或对调都清 per_sentence。
import { describe, expect, it } from 'vitest';
import { peerDisplay, peerLangCode, peerLangPatch, swapLangPatch } from './swap';

describe('语言对 canonical 语义', () => {
  it('自动识别：保留真实 peer，只写 per_sentence=true', () => {
    expect(peerLangPatch('auto', 'en')).toEqual({ lang: { per_sentence: true } });
    expect(peerLangPatch('auto', 'ja')).toEqual({ lang: { per_sentence: true } });
  });

  it('旧配置 peer=auto：再选自动识别时补回真实语言码，不把 auto 留在 peer', () => {
    expect(peerLangPatch('auto', 'auto')).toEqual({ lang: { peer: 'en', per_sentence: true } });
    expect(peerLangPatch('auto', '')).toEqual({ lang: { peer: 'en', per_sentence: true } });
  });

  it('选具体语言：写 peer 并清 per_sentence', () => {
    expect(peerLangPatch('zh', 'en')).toEqual({ lang: { peer: 'zh', per_sentence: false } });
  });

  it('显示：per_sentence 或旧 peer=auto 都显示自动识别', () => {
    expect(peerDisplay(true, 'en')).toBe('auto');
    expect(peerDisplay(false, 'auto')).toBe('auto');
    expect(peerDisplay(false, 'en')).toBe('en');
  });

  it('对调：互换真实语言码并清 per_sentence；旧 peer=auto 回落到 en', () => {
    expect(swapLangPatch('zh', 'en')).toEqual({ lang: { mine: 'en', peer: 'zh', per_sentence: false } });
    expect(swapLangPatch('zh', 'auto')).toEqual({ lang: { mine: 'en', peer: 'zh', per_sentence: false } });
    expect(peerLangCode('auto')).toBe('en');
  });
});
