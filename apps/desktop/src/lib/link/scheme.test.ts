// 双同传方案（ADR-0020 / 票 05）：两方向独立、运行中 link_state 优先、字幕窗标识四种形态、原因映射。
import { describe, expect, it } from 'vitest';
import type { LinkStateData } from '$lib/bindings';
import {
  DEFAULT_LINK_CONFIG,
  badgeText,
  canConfigure,
  consentPatch,
  directionScheme,
  modePatch,
  providerPatch,
  readLinkConfig,
  schemePatch,
  translateCoverage,
  unavailableReason,
} from './scheme';

const cfg = (over: Record<string, unknown> = {}): Record<string, unknown> => ({
  link: {
    listen: { scheme: 'local' },
    speak: { scheme: 'local' },
    cloud: {
      provider: 'gemini',
      gemini: { mode: 'translate' },
      doubao: { mode: 's2s' },
    },
    ...over,
  },
});

const state = (over: Partial<LinkStateData>): LinkStateData => ({
  direction: 'listen',
  scheme: 'cloud',
  provider: 'gemini',
  mode: 'translate',
  phase: 'live',
  ...over,
});

describe('link 配置读取', () => {
  it('两方向各读各的 scheme，互不串', () => {
    const view = readLinkConfig(cfg({ listen: { scheme: 'cloud' }, speak: { scheme: 'local' } }));
    expect(view.listenScheme).toBe('cloud');
    expect(view.speakScheme).toBe('local');
  });

  it('缺省 = 本地 / Gemini / translate / s2s', () => {
    expect(readLinkConfig(null)).toEqual(DEFAULT_LINK_CONFIG);
  });
});

describe('翻译方案覆盖（N-1298）', () => {
  it('两方向都本地 / 单方向云端 / 双方向云端', () => {
    expect(translateCoverage(DEFAULT_LINK_CONFIG)).toBe('local');
    expect(translateCoverage({ ...DEFAULT_LINK_CONFIG, listenScheme: 'cloud' })).toBe('listen_cloud');
    expect(translateCoverage({ ...DEFAULT_LINK_CONFIG, speakScheme: 'cloud' })).toBe('speak_cloud');
    expect(translateCoverage({ ...DEFAULT_LINK_CONFIG, listenScheme: 'cloud', speakScheme: 'cloud' })).toBe('both_cloud');
  });
});

describe('两方向独立写入（破坏性自检锚点）', () => {
  it('听写云端只产生 link.listen.scheme，不碰说', () => {
    const p = schemePatch('listen', 'cloud');
    expect(JSON.stringify(p)).not.toContain('speak');
    expect(p).toEqual({ link: { listen: { scheme: 'cloud' } } });
  });

  it('说写本地只产生 link.speak.scheme，不碰听', () => {
    const p = schemePatch('speak', 'local');
    expect(JSON.stringify(p)).not.toContain('listen');
    expect(p).toEqual({ link: { speak: { scheme: 'local' } } });
  });

  it('告知确认一次写入记账 + 本方向，不改另一方向', () => {
    const p = consentPatch('listen', 'gemini', 'cloud');
    expect(p).toEqual({
      link: {
        listen: { scheme: 'cloud' },
        cloud: { provider: 'gemini', consent: { gemini: true } },
      },
    });
    expect(JSON.stringify(p)).not.toContain('speak');
  });

  it('provider / 模式只写链路级键', () => {
    expect(providerPatch('doubao')).toEqual({ link: { cloud: { provider: 'doubao' } } });
    expect(modePatch('doubao', 's2t')).toEqual({ link: { cloud: { doubao: { mode: 's2t' } } } });
  });
});

describe('运行中方案以 link_state 为准', () => {
  it('配置云端但链路已降级为本地 → 显示本地（不停留在配置值）', () => {
    const view = readLinkConfig(cfg({ listen: { scheme: 'cloud' } }));
    expect(directionScheme(view, 'listen', { listen: state({ scheme: 'local', phase: 'live' }) })).toBe('local');
  });

  it('stopped 不算在跑：回落到配置', () => {
    const view = readLinkConfig(cfg({ listen: { scheme: 'cloud' } }));
    expect(directionScheme(view, 'listen', { listen: state({ scheme: 'local', phase: 'stopped' }) })).toBe('cloud');
  });
});

describe('字幕窗方案标识（唯一一处常驻结论）', () => {
  it('两方向都本地 → 本地方案', () => {
    expect(badgeText(DEFAULT_LINK_CONFIG)).toBe('本地方案');
  });

  it('配置了旁听云端但本场还没开始 → 云端 · 待开始（不冒充在用云端）', () => {
    const view = readLinkConfig(cfg({ listen: { scheme: 'cloud' } }));
    expect(badgeText(view)).toBe('云端 · 待开始');
  });

  it('配置了发言云端但本场还没开始 → 云端 · 待开始（15b 已接线，不冒充在用）', () => {
    const view = readLinkConfig(cfg({ speak: { scheme: 'cloud' } }));
    expect(badgeText(view)).toBe('云端 · 待开始');
  });

  it('两方向都配置云端但都没开始 → 云端 · 待开始', () => {
    const view = readLinkConfig(cfg({ listen: { scheme: 'cloud' }, speak: { scheme: 'cloud' } }));
    expect(badgeText(view)).toBe('云端 · 待开始');
  });

  it('旁听云端已在跑（link_state cloud/live）→ 旁听 · 服务商 · 模式', () => {
    const view = readLinkConfig(cfg({ listen: { scheme: 'cloud' } }));
    expect(badgeText(view, { listen: state({}), speak: null })).toBe('旁听 · Gemini · 翻译');
  });

  it('两方向都在跑云端 → 云端 · 服务商 · 模式', () => {
    const view = readLinkConfig(cfg({ listen: { scheme: 'cloud' }, speak: { scheme: 'cloud' } }));
    expect(
      badgeText(view, { listen: state({}), speak: state({ direction: 'speak' }) }),
    ).toBe('云端 · Gemini · 翻译');
  });

  it('运行中的 provider / mode 覆盖配置（如换到豆包字幕）', () => {
    const view = readLinkConfig(cfg({ listen: { scheme: 'cloud' } }));
    expect(
      badgeText(view, {
        listen: state({ provider: 'doubao', mode: 's2t' }),
        speak: null,
      }),
    ).toBe('旁听 · 豆包 · 字幕');
  });

  it('发言运行时报了云端 → 发言 · 服务商 · 模式（15b 已接线）', () => {
    const view = readLinkConfig(cfg({ speak: { scheme: 'cloud' } }));
    expect(badgeText(view, { listen: null, speak: state({ direction: 'speak' }) })).toBe('发言 · Gemini · 翻译');
  });
});

describe('云端不可用原因', () => {
  it('ADC / Key / 项目 / 模型各有白话', () => {
    expect(unavailableReason('adc_missing')).toBe('未登录 ADC / 未填 Key');
    expect(unavailableReason('api_key_missing')).toBe('未登录 ADC / 未填 Key');
    expect(unavailableReason('project_missing')).toBe('未填写 Gemini 项目');
    expect(unavailableReason('model_missing')).toBe('通用模式需要填写模型');
    expect(unavailableReason('key_missing')).toBe('还没填 Key');
    expect(unavailableReason('not_wired')).toBe('当前版本还没接通');
    expect(unavailableReason(null)).toBeNull();
  });

  it('豆包凭据齐后的配置错误不再冒充缺 Key（批 D 补充）', () => {
    expect(unavailableReason('credential_incomplete')).toBe('豆包凭据没填全：App Key 和 Access Key 要一起填');
    expect(unavailableReason('lang_invalid')).toBe('语言对不支持，请检查我说 / 对方说');
    expect(unavailableReason('s2s_needs_chinese')).toBe('译音模式要求中文在一侧，可改用字幕模式');
    expect(unavailableReason('voice_unsupported')).toBe('该目标语言不支持固定音色，留空即可');
    expect(unavailableReason('voice_unknown')).toBe('音色不认识，请在云端设置里重选');
    expect(unavailableReason('config_invalid')).toBe('云端配置有误，请在云端设置里检查');
    for (const code of ['lang_invalid', 's2s_needs_chinese', 'voice_unsupported', 'voice_unknown', 'config_invalid']) {
      expect(unavailableReason(code)).not.toBe(unavailableReason('key_missing'));
    }
  });

  it('只有凭据 / 项目 / 模式缺口给「去配置」；未接通与语言对没有可配置项', () => {
    expect(canConfigure('adc_missing')).toBe(true);
    expect(canConfigure('key_missing')).toBe(true);
    expect(canConfigure('model_missing')).toBe(true);
    expect(canConfigure('voice_unknown')).toBe(true);
    expect(canConfigure('config_invalid')).toBe(true);
    expect(canConfigure('lang_invalid')).toBe(false);
    expect(canConfigure('not_wired')).toBe(false);
    expect(canConfigure(null)).toBe(false);
  });
});
