// 票 09：翻译方式适配层的纯函数——状态判定、每方向当前方式、保存补丁与校验。
// 核心口径：三种方式各一份全局配置；切换只写本方向 scheme；保存只组一个补丁，秘密只写新值。
import { describe, expect, it } from 'vitest';
import type { CloudStatusDto } from '$lib/bindings';
import type { ConfigView } from '../types';
import {
  cloudConfigured,
  cloudDraft,
  cloudSavePatch,
  localConfigured,
  localDraft,
  localMethodState,
  localSavePatch,
  methodOf,
  selectMethodPatch,
  textConfigured,
  textDraft,
  textSavePatch,
  validateCloudDraft,
  validateTextDraft,
} from './translateSettings';

const status = (gemini: boolean, doubao = false): CloudStatusDto =>
  ({
    gemini: { available: gemini, reason: gemini ? null : 'adc_missing' },
    doubao: { available: doubao, reason: doubao ? null : 'credentials_missing' },
  }) as CloudStatusDto;

type LinkPatch = {
  cloud: {
    provider: string;
    consent: Record<string, boolean>;
    doubao: Record<string, unknown>;
    gemini: Record<string, unknown>;
  };
};
const asLink = (p: { value: Record<string, unknown> }): LinkPatch => p.value as unknown as LinkPatch;

const cfg = (over: Record<string, unknown> = {}): ConfigView => ({
  link: {
    listen: { scheme: 'local' },
    speak: { scheme: 'local' },
    cloud: {
      provider: 'gemini',
      consent: { gemini: true, doubao: false },
      gemini: { auth: 'adc', project: 'proj', location: 'global', model: 'gemini-2.5-flash', mode: 'translate' },
      doubao: { mode: 's2s', voice: '' },
    },
  },
  llm: {
    backends: {
      deepseek: { kind: 'deepseek', base_url: 'https://api.deepseek.com/v1/', model: 'deepseek-chat', api_key: '********' },
      ollama: { kind: 'ollama', base_url: 'http://127.0.0.1:11434', model: 'qwen3:8b', api_key: '' },
    },
    tasks: { translate: { mode: 'cloud', primary: 'deepseek', fallback: null } },
    local: { primary: 'ollama', system_mt_fallback: true },
    fallback: { system_mt: true },
  },
  ...over,
});

describe('方式是否已配置', () => {
  it('纯本地只读 llm.local.primary：system_mt 内置可用；Ollama 需地址 + 模型；空 / 云端后端不算', () => {
    expect(localConfigured(cfg())).toBe(true);
    const empty = cfg({ llm: { backends: { ollama: { kind: 'ollama', base_url: 'http://127.0.0.1:11434/', model: 'q' } }, local: { primary: '', system_mt_fallback: true } } });
    expect(localConfigured(empty)).toBe(false);
    expect(localConfigured(cfg({ llm: { local: { primary: 'system_mt', system_mt_fallback: true } } }))).toBe(true);
    expect(localConfigured(cfg({ llm: { local: { primary: 'ollama', system_mt_fallback: true }, backends: { ollama: { kind: 'ollama', base_url: '', model: '' } } } }))).toBe(false);
    expect(localConfigured(cfg({ llm: { local: { primary: 'deepseek', system_mt_fallback: true }, backends: { deepseek: { kind: 'deepseek', base_url: 'https://api.deepseek.com/v1/', model: 'm', api_key: '********' } } } }))).toBe(false);
  });

  it('P2-5：空 llm.local.primary = 运行时系统翻译兜底，按语言包状态判定，不误报未配置', () => {
    const empty = cfg({
      llm: { backends: { ollama: { kind: 'ollama', base_url: 'http://127.0.0.1:11434/', model: 'q' } }, local: { primary: '', system_mt_fallback: true } },
    });
    // 状态读不到：不冒充未配置，显示 unknown；读到「已装」= 已配置；读到「未装 / 不支持」= 未配置。
    expect(localMethodState(empty, null)).toBe('unknown');
    expect(localMethodState(empty, true)).toBe('configured');
    expect(localMethodState(empty, false)).toBe('unconfigured');
    expect(localConfigured(empty, true)).toBe(true);
    expect(localConfigured(empty, false)).toBe(false);
    // 配置弹框的默认预填与运行时同源：空 = 系统翻译，不再预填 Ollama。
    expect(localDraft(empty).providerId).toBe('system_mt');
  });

  it('云端文字只读 llm.tasks.translate：主 / 备任一是可用云后端才算', () => {
    expect(textConfigured(cfg())).toBe(true);
    expect(textConfigured(cfg({ llm: { backends: { deepseek: { kind: 'deepseek', base_url: 'https://api.deepseek.com/v1/', model: 'm', api_key: '' } } } }))).toBe(false);
    const base = cfg().llm as Record<string, unknown>;
    expect(
      textConfigured(
        cfg({ llm: { ...base, tasks: { translate: { mode: 'primary_fallback', primary: 'ollama', fallback: 'deepseek' } } } }),
      ),
    ).toBe(true);
    expect(
      textConfigured(cfg({ llm: { ...base, tasks: { translate: { mode: 'local', primary: 'ollama', fallback: null } } } })),
    ).toBe(false);
  });

  it('云端音到音：先要确认告知，再看 cloud_status；状态没到时不冒充已配置（ADC）', () => {
    const base = cfg();
    const link = base.link as Record<string, unknown>;
    const noConsent = cfg({ link: { ...link, cloud: { ...(link.cloud as Record<string, unknown>), consent: { gemini: false, doubao: false } } } });
    expect(cloudConfigured(noConsent, status(true))).toBe(false);
    expect(cloudConfigured(cfg(), status(true))).toBe(true);
    expect(cloudConfigured(cfg(), status(false))).toBe(false);
    expect(cloudConfigured(cfg(), null)).toBe(false);
  });
});

describe('每方向当前方式', () => {
  it('只认 scheme 三值；text / cloud 原样返回，缺失按 local，不按别的配置猜', () => {
    expect(methodOf(cfg({ link: { listen: { scheme: 'text' }, speak: { scheme: 'cloud' } } }), 'listen')).toBe('text');
    expect(methodOf(cfg({ link: { listen: { scheme: 'text' }, speak: { scheme: 'cloud' } } }), 'speak')).toBe('cloud');
    expect(methodOf(cfg({ link: {} }), 'listen')).toBe('local');
  });

  it('切换补丁只有本方向 scheme，值就是三值之一', () => {
    expect(selectMethodPatch('listen', 'text')).toEqual({ path: 'link.listen.scheme', value: 'text' });
    expect(selectMethodPatch('speak', 'cloud')).toEqual({ path: 'link.speak.scheme', value: 'cloud' });
  });
});

describe('保存补丁', () => {
  it('纯本地：只写 llm.local.* 与本机后端；不碰云端文字 llm.tasks.translate / Key / 失败策略', () => {
    const draft = localDraft(cfg());
    expect(draft.providerId).toBe('ollama');
    expect(draft.sysmtFallback).toBe(true);
    const p = localSavePatch(draft);
    expect(p.path).toBe('llm');
    const v = p.value;
    expect(v.backends).toEqual({ ollama: { kind: 'ollama', base_url: 'http://127.0.0.1:11434', model: 'qwen3:8b' } });
    expect(v.local).toEqual({ primary: 'ollama', system_mt_fallback: true });
    expect(v.tasks).toBeUndefined();
    expect(v.fallback).toBeUndefined();
    expect(JSON.stringify(p)).not.toContain('link.cloud');
  });

  it('两种文字配置的保存补丁键互不重叠（纯本地不覆盖云端文字，反之亦然）', () => {
    const view = cfg();
    const leafKeys = (v: Record<string, unknown>, prefix = ''): string[] =>
      Object.entries(v).flatMap(([k, val]) => {
        const key = prefix === '' ? k : `${prefix}.${k}`;
        return val !== null && typeof val === 'object' && !Array.isArray(val) ? leafKeys(val as Record<string, unknown>, key) : [key];
      });
    const localKeys = leafKeys(localSavePatch(localDraft(view)).value);
    const textKeys = leafKeys(textSavePatch(view, textDraft(view)).value);
    expect(localKeys.filter((k) => textKeys.includes(k))).toEqual([]);
  });

  it('云端文字：新 Key 才写；不填 Key 不覆盖旧 Key；失败策略组一次补丁', () => {
    const view = cfg();
    const draft = { ...textDraft(view), apiKey: 'sk-new', failure: 'cloud_primary' as const };
    const p = textSavePatch(view, draft);
    const v = p.value;
    expect((v.backends as Record<string, Record<string, unknown>>).deepseek!.api_key).toBe('sk-new');
    expect(v.tasks).toEqual({ translate: { mode: 'primary_fallback', primary: 'deepseek', fallback: 'ollama' } });
    expect(v.local).toBeUndefined();
    expect(v.fallback).toEqual({ system_mt: true });
    const noNewKey = textSavePatch(view, { ...draft, apiKey: '' });
    expect((noNewKey.value.backends as Record<string, Record<string, unknown>>).deepseek!.api_key).toBeUndefined();
  });

  it('云端音到音：一次 link 补丁写服务商 / 告知 / 凭据；秘密只写新值', () => {
    const view = cfg();
    const draft = cloudDraft(view);
    draft.provider = 'doubao';
    draft.consented.doubao = true;
    draft.doubao.appKey = 'app-new';
    draft.doubao.accessKey = 'access-new';
    const p = cloudSavePatch(draft);
    expect(p.path).toBe('link');
    const cloud = asLink(p).cloud;
    expect(cloud.provider).toBe('doubao');
    expect(cloud.consent).toEqual({ doubao: true });
    expect(cloud.doubao.app_key).toBe('app-new');
    expect(cloud.doubao.access_key).toBe('access-new');
    expect(cloud.doubao.api_key).toBeUndefined();
    expect(cloud.gemini.api_key).toBeUndefined();
  });
});

describe('草稿校验', () => {
  it('云端文字缺 Key / 缺失败策略对端时就地报错', () => {
    const view = cfg({ llm: { backends: { deepseek: { kind: 'deepseek', base_url: 'https://api.deepseek.com/v1/', model: 'm', api_key: '' } }, tasks: { translate: { mode: 'cloud', primary: 'deepseek' } } } });
    expect(validateTextDraft(view, textDraft(view))).toBe('settings.v3.key.missing');
    const localOnly = cfg({ llm: { ...(cfg().llm as object), backends: { deepseek: { kind: 'deepseek', base_url: 'https://api.deepseek.com/v1/', model: 'm', api_key: '********' } } } });
    expect(validateTextDraft(localOnly, { ...textDraft(localOnly), failure: 'cloud_primary' })).toBe('settings.v3.fail.missing');
  });

  it('云端音到音：未确认告知 / 豆包凭据不全 / Gemini 非 global 都拦住', () => {
    const view = cfg();
    const d = cloudDraft(view);
    d.consented.gemini = false;
    expect(validateCloudDraft(d)).toBe('settings.v3.dialog.consent_required');
    d.consented.gemini = true;
    d.gemini.location = 'us-central1';
    expect(validateCloudDraft(d)).toBe('scheme.reason.location');
    d.gemini.location = 'global';
    d.provider = 'doubao';
    d.consented.doubao = true;
    expect(validateCloudDraft(d)).toBe('settings.v3.key.missing');
    d.doubao.appKey = 'app';
    d.doubao.accessKey = 'access';
    expect(validateCloudDraft(d)).toBeNull();
  });
});
