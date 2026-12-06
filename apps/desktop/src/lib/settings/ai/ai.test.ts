import { describe, expect, it, vi } from 'vitest';
import {
  aiConfigured,
  backendEntry,
  buildClearKeyPatch,
  buildDefaultPatch,
  buildSavePatch,
  nowUsingLine,
  currentTranslateName,
  currentTranslateMethodName,
  formProblem,
  formatSeconds,
  initialProviderId,
  isDefaultTranslate,
  providerForDisplay,
  SECRET_MASK,
  translateInlineState,
  translateLine,
  urlProblem,
  wizardTranslateName,
} from './logic';
import { loadSetupState } from './services';
import {
  CLOUD_PROVIDERS,
  DEFAULT_PROVIDER_ID,
  LOCAL_PROVIDERS,
  PROVIDERS,
  SELECTABLE_PROVIDER_IDS,
  SELECTABLE_PROVIDERS,
  keyHintHost,
  providerById,
  providerForBackend,
  selectableOptions,
  showsEndpoint,
} from './providers';
import type { AiServices } from './types';
import type { ConfigView } from '../types';
import { localMethodState } from '../page/translateSettings';

const SECRET = 'sk-TEST-SECRET-123';

/** schema 默认：只有 deepseek 后端，Key 为空，翻译走它。 */
const defaults = (): ConfigView => ({
  onboarding: { guided: true, done: true },
  llm: {
    backends: { deepseek: { kind: 'deepseek', base_url: 'https://api.deepseek.com/v1/', model: 'deepseek-chat', api_key: '' } },
    tasks: { translate: { mode: 'cloud', primary: 'deepseek', fallback: null } },
  },
});

function merge(dst: Record<string, unknown>, patch: Record<string, unknown>): Record<string, unknown> {
  const out = { ...dst };
  for (const [k, v] of Object.entries(patch)) {
    const cur = out[k];
    out[k] =
      v && typeof v === 'object' && !Array.isArray(v) && cur && typeof cur === 'object'
        ? merge(cur as Record<string, unknown>, v as Record<string, unknown>)
        : v;
  }
  return out;
}

/** 模拟后端：保存明文，回传脱敏（空串保持空串，非空 → 占位；patch 里的占位视为不改）。 */
function fake(initial: ConfigView = defaults(), over: Partial<AiServices> = {}) {
  let real: Record<string, unknown> = JSON.parse(JSON.stringify(initial));
  const mask = (v: unknown): unknown => {
    if (Array.isArray(v)) return v.map(mask);
    if (v && typeof v === 'object')
      return Object.fromEntries(
        Object.entries(v).map(([k, x]) => [k, k === 'api_key' && typeof x === 'string' && x !== '' ? SECRET_MASK : mask(x)]),
      );
    return v;
  };
  const strip = (v: unknown): unknown => {
    if (v && typeof v === 'object' && !Array.isArray(v))
      return Object.fromEntries(
        Object.entries(v)
          .filter(([k, x]) => !(k === 'api_key' && x === SECRET_MASK))
          .map(([k, x]) => [k, strip(x)]),
      );
    return v;
  };
  const services = {
    getConfig: vi.fn<AiServices['getConfig']>(async () => mask(real) as ConfigView),
    patchConfig: vi.fn<AiServices['patchConfig']>(async (p) => {
      real = merge(real, strip(p) as Record<string, unknown>);
      return mask(real) as ConfigView;
    }),
    testBackend: vi.fn<AiServices['testBackend']>(async () => ({ ok: true, ms: 912, error: null })),
    listModels: vi.fn<AiServices['listModels']>(async () => ({ state: 'empty', models: [], hint: '' })),
    probeLocal: vi.fn<AiServices['probeLocal']>(
      async () => ({ reachable: true, state: 'ready', models: [{ name: 'qwen3:4b', size_b: 4, load: 'loaded' }], hint: '本地模型已就绪' }),
    ),
    translateResponse: vi.fn<AiServices['translateResponse']>(async () => ({ grade: null, firstTokenMs: null })),
    memoryInfo: vi.fn(async (): Promise<{ memGb: number | null; headroomGb: number | null }> => ({ memGb: 16, headroomGb: null })),
    systemMtStatus: vi.fn<AiServices['systemMtStatus']>(async () => ({
      state: 'installed',
      pair: { src: 'zh-Hans', dst: 'en' },
      forward_state: 'installed',
      reverse_state: 'installed',
      reverse_pair: { src: 'en', dst: 'zh-Hans' },
    })),
    systemMtPrepare: vi.fn<AiServices['systemMtPrepare']>(async () => ({
      outcome: 'installed',
      state: {
        state: 'installed',
        pair: { src: 'zh-Hans', dst: 'en' },
        forward_state: 'installed',
        reverse_state: 'installed',
        reverse_pair: { src: 'en', dst: 'zh-Hans' },
      },
    })),
  };
  if (over.getConfig) services.getConfig = over.getConfig as typeof services.getConfig;
  return { services, real: () => real };
}


describe('厂商清单', () => {
  it('下拉 4 项：OpenAI 兼容（默认，预填 DeepSeek）、Ollama、LM Studio、系统翻译', () => {
    expect(SELECTABLE_PROVIDER_IDS).toEqual(['openai', 'ollama', 'lmstudio', 'system_mt']);
    expect(SELECTABLE_PROVIDERS.map((p) => p.id)).toEqual(['openai', 'ollama', 'lmstudio', 'system_mt']);
    expect(CLOUD_PROVIDERS.map((p) => p.id)).toEqual(['openai']);
    expect(LOCAL_PROVIDERS.map((p) => p.id)).toEqual(['ollama', 'lmstudio']);
    const compat = providerById('openai');
    expect(compat?.display).toBe('OpenAI 兼容');
    expect([compat?.kind, compat?.baseUrl, compat?.model]).toEqual(['openai_compat', 'https://api.deepseek.com/v1/', 'deepseek-chat']);
    expect(DEFAULT_PROVIDER_ID).toBe('openai');
    expect(providerById('system_mt')?.display).toBe('系统翻译');
    expect(providerById('system_mt')?.kind).toBe('system_mt');
    // 历史项仍能解析（旧配置可读可用），但不在可选清单里。
    for (const id of ['deepseek', 'anthropic', 'gemini', 'cohere', 'bigmodel', 'aliyun']) {
      expect(providerById(id)).toBeDefined();
      expect(SELECTABLE_PROVIDER_IDS).not.toContain(id);
    }
  });

  it('每家都带展示名、默认地址（以 / 结尾，http(s)）；本地只指向回环；id 唯一', () => {
    for (const p of PROVIDERS) {
      expect(p.display).not.toBe('');
      if (p.kind === 'system_mt') {
        expect(p.baseUrl).toBe('');
      } else {
        expect(p.baseUrl).toMatch(/^https?:\/\/.+\/$/);
        if (p.local) expect(urlProblem(p.baseUrl, true)).toBeNull();
        else expect(p.baseUrl.startsWith('https://')).toBe(true);
      }
    }
    expect(new Set(PROVIDERS.map((p) => p.id)).size).toBe(PROVIDERS.length);
    // 云厂商有默认模型；本地/系统翻译的模型名必须由用户选或不存在。
    for (const p of PROVIDERS) expect(p.model === '').toBe(p.local || p.kind === 'system_mt');
  });

  it('deepseek 的默认值与 schema 默认后端一致', () => {
    const e = backendEntry(defaults(), 'deepseek');
    const p = providerById('deepseek');
    expect([e?.baseUrl, e?.model, e?.kind]).toEqual([p?.baseUrl, p?.model, p?.kind]);
  });

  it('配置里的后端按名字再按协议对应到服务商', () => {
    expect(providerForBackend('openai', 'openai_compat')?.id).toBe('openai');
    expect(providerForBackend('my-proxy', 'openai_compat')?.id).toBe('openai');
    expect(providerForBackend('x', 'nope')).toBeUndefined();
  });
});

describe('AI 服务页逻辑', () => {
  it('Key 是否已保存只看有没有占位/非空，永不读明文', () => {
    const c = defaults();
    expect(backendEntry(c, 'deepseek')?.hasKey).toBe(false);
    const withKey = merge(c as Record<string, unknown>, { llm: { backends: { deepseek: { api_key: SECRET_MASK } } } });
    expect(backendEntry(withKey, 'deepseek')?.hasKey).toBe(true);
    expect(backendEntry(c, 'ghost')).toBeNull();
  });

  it('“已配好”：默认云后端没 Key=未配好；有 Key=已配好；本地主后端已保存=已配好；路由指向不存在的后端=未配好', () => {
    expect(aiConfigured(defaults())).toBe(false);
    // P2-4 起「已配好」按方向 scheme 判：云端文字要先选中 text 方案，Key 才有意义。
    const cloudText = merge(defaults() as Record<string, unknown>, {
      link: { listen: { scheme: 'text' }, speak: { scheme: 'text' } },
      llm: { backends: { deepseek: { api_key: SECRET_MASK } } },
    });
    expect(aiConfigured(cloudText)).toBe(true);
    const local = merge(defaults() as Record<string, unknown>, {
      link: { listen: { scheme: 'local' }, speak: { scheme: 'local' } },
      llm: {
        backends: { ollama: { kind: 'ollama', base_url: 'http://127.0.0.1:11434/', model: 'qwen3:4b', api_key: '' } },
        local: { primary: 'ollama', system_mt_fallback: true },
      },
    });
    expect(aiConfigured(local)).toBe(true);
    expect(aiConfigured(merge(defaults() as Record<string, unknown>, { llm: { tasks: { translate: { primary: 'ghost' } } } }))).toBe(false);
    expect(aiConfigured(null)).toBe(false);
  });

  it('P2-4：按方向 scheme 取主后端——纯本地读 llm.local.primary，云端文字读 llm.tasks.translate', () => {
    // 纯本地：两个方向都 local，llm.local.primary=ollama 已配好；旧判据读 llm.tasks.translate（无 Key）会误报。
    const pureLocal = merge(defaults() as Record<string, unknown>, {
      link: { listen: { scheme: 'local' }, speak: { scheme: 'local' } },
      llm: {
        backends: { ollama: { kind: 'ollama', base_url: 'http://127.0.0.1:11434/', model: 'qwen3:4b', api_key: '' } },
        local: { primary: 'ollama', system_mt_fallback: true },
      },
    });
    expect(aiConfigured(pureLocal)).toBe(true);
    // 纯本地但空 llm.local.primary：运行时会落到系统翻译，但用户没显式配置，不冒充「已配置」。
    expect(
      aiConfigured(merge(defaults() as Record<string, unknown>, { link: { listen: { scheme: 'local' }, speak: { scheme: 'local' } } })),
    ).toBe(false);
    // 一个方向云端文字、一个方向纯本地：两边都要有可用的主后端。
    const mixed = merge(defaults() as Record<string, unknown>, {
      link: { listen: { scheme: 'text' }, speak: { scheme: 'local' } },
      llm: {
        backends: { deepseek: { api_key: SECRET_MASK } },
        local: { primary: 'ollama', system_mt_fallback: true },
      },
    });
    expect(aiConfigured(mixed)).toBe(false);
    const mixedLocal = merge(mixed, {
      llm: { backends: { ollama: { kind: 'ollama', base_url: 'http://127.0.0.1:11434/', model: 'qwen3:4b', api_key: '' } } },
    });
    expect(aiConfigured(mixedLocal)).toBe(true);
    // 双方向云端音到音：本地文字后端不是必设项。
    expect(
      aiConfigured(merge(defaults() as Record<string, unknown>, { link: { listen: { scheme: 'cloud' }, speak: { scheme: 'cloud' } } })),
    ).toBe(true);
  });

  it('两套判定边界：scheme=local + tasks 有 Key + local.primary 空 → 提示层未配置，显示层才按语言包', () => {
    const cfg = merge(defaults() as Record<string, unknown>, {
      link: { listen: { scheme: 'local' }, speak: { scheme: 'local' } },
      llm: {
        // tasks 里有一个完全可用的云端 Key：运行时 scheme=local 根本不会用它。
        backends: { deepseek: { api_key: SECRET_MASK } },
        local: { primary: '', system_mt_fallback: true },
      },
    }) as ConfigView;
    // 提示层（首页 / 状态条 / 设置页状态点判据）：没有显式纯本地主后端 = 未配置。
    expect(aiConfigured(cfg)).toBe(false);
    expect(translateInlineState(cfg)).toEqual({ kind: 'missing_key', text: '还没填 Key' });
    // 显示层：空主后端运行时落到系统翻译，语言包已装时设置页照实显示为已配置（不混回提示层判据）。
    expect(localMethodState(cfg, true)).toBe('configured');
  });

  it('默认翻译后端与初始选中服务商', () => {
    expect(isDefaultTranslate(defaults(), 'deepseek')).toBe(true);
    expect(isDefaultTranslate(defaults(), 'openai')).toBe(false);
    // schema 默认的 deepseek 没有 Key：收敛到唯一的「OpenAI 兼容」出口，不静默丢东西。
    expect(initialProviderId(defaults())).toBe('openai');
    expect(initialProviderId(null)).toBe('openai');
    expect(initialProviderId(merge(defaults() as Record<string, unknown>, { llm: { tasks: { translate: { primary: 'ghost' } } } }))).toBe(
      'openai',
    );
  });

  it('历史项：已保存 Key 的旧后端继续作为「已保存 · 仅保留」显示，不静默丢 Key', () => {
    const withKey = merge(defaults() as Record<string, unknown>, { llm: { backends: { deepseek: { api_key: SECRET_MASK } } } });
    expect(initialProviderId(withKey)).toBe('deepseek');
    expect(selectableOptions('deepseek')).toEqual([
      { value: 'openai', label: 'OpenAI 兼容' },
      { value: 'ollama', label: 'Ollama（本机）' },
      { value: 'lmstudio', label: 'LM Studio（本机）' },
      { value: 'system_mt', label: '系统翻译' },
      { value: 'deepseek', label: 'DeepSeek（已保存 · 仅保留）' },
    ]);
    // 可选清单里的当前项不重复追加。
    expect(selectableOptions('ollama').map((o) => o.value)).toEqual(['openai', 'ollama', 'lmstudio', 'system_mt']);
  });

  it('地址/模型必填校验：空地址、格式错、本地非回环、空模型各给一个原因', () => {
    const cloud = providerById('openai')!;
    const local = providerById('ollama')!;
    expect(formProblem(cloud, { baseUrl: '', model: 'deepseek-chat' })).toBe('url_required');
    expect(formProblem(cloud, { baseUrl: 'api.example.com', model: 'deepseek-chat' })).toBe('url_invalid');
    expect(formProblem(local, { baseUrl: 'http://192.168.1.5:11434/', model: 'qwen3:4b' })).toBe('url_not_loopback');
    expect(formProblem(cloud, { baseUrl: 'https://api.deepseek.com/v1/', model: '  ' })).toBe('model_required');
    expect(formProblem(cloud, { baseUrl: 'https://api.anthropic.com/v1/', model: 'claude-haiku-4-5' })).toBeNull();
  });

  it('地址与模型常显：OpenAI 兼容与两个本机后端都不折进「高级」；系统翻译不需要地址', () => {
    for (const id of ['openai', 'ollama', 'lmstudio'] as const) expect(showsEndpoint(providerById(id)!)).toBe(true);
    expect(showsEndpoint(providerById('system_mt')!)).toBe(false);
    expect(showsEndpoint(providerById('deepseek')!)).toBe(false); // 历史项保持原样
  });

  it('Key 提示随地址：DeepSeek 地址显示其平台，其它地址不冒充', () => {
    const p = providerById('openai')!;
    expect(keyHintHost(p, 'https://api.deepseek.com/v1/')).toBe('platform.deepseek.com');
    expect(keyHintHost(p, 'https://api.openai.com/v1/')).toBe('platform.openai.com');
    expect(keyHintHost(p, 'https://api.anthropic.com/v1/')).toBeNull();
    expect(keyHintHost(providerById('ollama')!, 'http://127.0.0.1:11434/')).toBeNull();
  });

  it('地址校验：云要 http(s)；本地只允许回环', () => {
    expect(urlProblem('https://api.example.com/v1/', false)).toBeNull();
    expect(urlProblem('api.example.com', false)).toBe('invalid');
    expect(urlProblem('', false)).toBe('invalid');
    expect(urlProblem('ftp://x/', false)).toBe('invalid');
    for (const u of ['http://127.0.0.1:11434/', 'http://localhost:1234/v1/', 'http://[::1]:11434/']) expect(urlProblem(u, true)).toBeNull();
    expect(urlProblem('http://192.168.1.5:11434/', true)).toBe('not_loopback');
    expect(urlProblem('https://api.openai.com/v1/', true)).toBe('not_loopback');
  });

  it('保存补丁：只带用户新敲的 Key；不改 Key 时补丁里根本没有 api_key；清除是空串', () => {
    const p = providerById('openai')!;
    const form = { baseUrl: p.baseUrl, model: p.model };
    expect(buildSavePatch(p, form, null)).toEqual({
      llm: { backends: { openai: { kind: 'openai_compat', base_url: p.baseUrl, model: p.model } } },
    });
    const withKey = buildSavePatch(p, form, ' sk-abc ');
    expect(withKey).toEqual({
      llm: { backends: { openai: { kind: 'openai_compat', base_url: p.baseUrl, model: p.model, api_key: 'sk-abc' } } },
    });
    expect(buildClearKeyPatch(p)).toEqual({ llm: { backends: { openai: { api_key: '' } } } });
  });

  it('本机后端不填 Key：即使误贴了 Key 也不写进补丁；模型名仍必填', () => {
    for (const id of ['ollama', 'lmstudio'] as const) {
      const p = providerById(id)!;
      const form = { baseUrl: p.baseUrl, model: 'qwen3:4b' };
      // 本机后端只需要地址（回环）与模型名，Key 永不落配置。
      expect(formProblem(p, form)).toBeNull();
      expect(buildSavePatch(p, form, 'sk-should-not-be-saved')).toEqual({
        llm: { backends: { [id]: { kind: p.kind, base_url: p.baseUrl, model: 'qwen3:4b' } } },
      });
      expect(buildSavePatch(p, form, null)).not.toHaveProperty(`llm.backends.${id}.api_key`);
      expect(formProblem(p, { baseUrl: p.baseUrl, model: '  ' })).toBe('model_required');
    }
  });

  it('旧配置兼容：清单里不存在的后端名按协议解析；自定义/未知 id 保留原 id 不回退默认商', () => {
    // 协议按 kind 解析（配置编辑复用 OpenAI 兼容协议）。
    expect(providerForBackend('my-proxy', 'openai_compat')?.display).toBe('OpenAI 兼容');
    const proxy = {
      llm: {
        backends: { 'my-proxy': { kind: 'openai_compat', base_url: 'https://proxy.example/v1/', model: 'x', api_key: SECRET_MASK } },
        tasks: { translate: { mode: 'cloud', primary: 'my-proxy', fallback: null } },
      },
    } as unknown as ConfigView;
    // 但显示与真值必须是原 id，不得回退成默认商（票 03）。
    expect(initialProviderId(proxy)).toBe('my-proxy');
    expect(providerForDisplay(proxy, 'my-proxy').display).toBe('自定义（my-proxy）');
    expect(selectableOptions('my-proxy').map((o) => o.value)).toEqual([...SELECTABLE_PROVIDER_IDS, 'my-proxy']);
  });

  it('设为默认：云=cloud、本地=local，备用清空；不引入新配置键', () => {
    expect(buildDefaultPatch(providerById('anthropic')!)).toEqual({
      llm: { tasks: { translate: { mode: 'cloud', primary: 'anthropic', fallback: null } } },
    });
    expect(buildDefaultPatch(providerById('ollama')!)).toEqual({
      llm: { tasks: { translate: { mode: 'local', primary: 'ollama', fallback: null } } },
    });
  });

  it('耗时显示：一位小数秒，不足 0.1 秒显示 0.1', () => {
    expect(formatSeconds(912)).toBe('0.9');
    expect(formatSeconds(1250)).toBe('1.3');
    expect(formatSeconds(3)).toBe('0.1');
  });

  it('首页横幅数据：引导流程走完 + AI 是否配好', async () => {
    // 向导选云端文字后 link 两个方向都是 text；空 Key 仍未配好，填上 Key 才算好。
    const f = fake(
      merge(defaults() as Record<string, unknown>, {
        link: { listen: { scheme: 'text' }, speak: { scheme: 'text' } },
      }) as ConfigView,
    );
    expect(await loadSetupState(f.services)).toEqual({ onboardingGuided: true, aiConfigured: false });
    await f.services.patchConfig({ llm: { backends: { deepseek: { api_key: SECRET } } } });
    expect(await loadSetupState(f.services)).toEqual({ onboardingGuided: true, aiConfigured: true });
    // `guided=false` 才是“引导流程没走完”；`done=false`（例如点稍后）不再误报。
    const notGuided = fake({ ...defaults(), onboarding: { guided: false } });
    expect((await loadSetupState(notGuided.services)).onboardingGuided).toBe(false);
    const guidedButNotDone = fake({ ...defaults(), onboarding: { guided: true, done: false } });
    expect((await loadSetupState(guidedButNotDone.services)).onboardingGuided).toBe(true);
  });
});

describe('「现在用：{服务商}」标准句（2026-11-27）', () => {
  it('云端：已存 Key 显示服务商；没填 Key 一律「还没设置」', () => {
    expect(nowUsingLine(defaults())).toBe('现在用：还没设置');
    const withKey = merge(defaults(), {
      link: { listen: { scheme: 'text' }, speak: { scheme: 'text' } },
      llm: { backends: { deepseek: { api_key: 'sk-x' } } },
    });
    expect(currentTranslateName(withKey)).toBe('DeepSeek');
    expect(nowUsingLine(withKey)).toBe('现在用：云端 DeepSeek');
  });

  it('云端音到音：完成页/概览显示真实方式，不拿文字后端冒充（票 15 P2-5）', () => {
    const realtime = merge(defaults(), {
      link: { listen: { scheme: 'cloud' }, speak: { scheme: 'cloud' }, cloud: { provider: 'doubao' } },
      llm: { backends: { deepseek: { api_key: 'sk-x' } } },
    });
    expect(currentTranslateName(realtime)).toBe('DeepSeek');
    expect(currentTranslateMethodName(realtime)).toBe('豆包 实时同传');
    // 只有文字方式时仍按文字后端显示。
    expect(currentTranslateMethodName(defaults())).toBeNull();
    const text = merge(defaults(), {
      link: { listen: { scheme: 'text' }, speak: { scheme: 'text' } },
      llm: { backends: { deepseek: { api_key: 'sk-x' } } },
    });
    expect(currentTranslateMethodName(text)).toBe('DeepSeek');
  });

  it('本机：保存即可用，显示「本机 Ollama」', () => {
    const local = merge(defaults(), {
      link: { listen: { scheme: 'local' }, speak: { scheme: 'local' } },
      llm: {
        local: { primary: 'ollama', system_mt_fallback: true },
        backends: { ollama: { kind: 'ollama', base_url: 'http://127.0.0.1:11434/', model: 'qwen3:4b' } },
      },
    });
    expect(nowUsingLine(local)).toBe('现在用：本机 Ollama');
  });

  it('引导：云端 → OpenAI 兼容；本机 → Ollama/LM Studio；系统翻译；稍后/未选 → 还没设置', () => {
    expect(wizardTranslateName('cloud')).toBe('OpenAI 兼容');
    expect(wizardTranslateName('cloud', 'openai')).toBe('OpenAI 兼容');
    expect(wizardTranslateName('local')).toBe('Ollama（本机）');
    expect(wizardTranslateName('local', 'lmstudio')).toBe('LM Studio（本机）');
    expect(wizardTranslateName('system_mt')).toBe('系统翻译');
    expect(wizardTranslateName('realtime', 'gemini')).toBe('Gemini 实时同传');
    expect(wizardTranslateName('realtime', 'doubao')).toBe('豆包 实时同传');
    expect(currentTranslateName(systemConfig())).toBe('系统翻译');
    expect(translateLine(wizardTranslateName('later'))).toBe('现在用：还没设置');
    expect(translateLine(wizardTranslateName(null))).toBe('现在用：还没设置');
  });
});

/** 已保存系统翻译后端并设为默认翻译的配置。 */
function systemConfig(): ConfigView {
  return merge(defaults() as Record<string, unknown>, {
    link: { listen: { scheme: 'local' }, speak: { scheme: 'local' } },
    llm: {
      local: { primary: 'system_mt', system_mt_fallback: true },
      backends: { system_mt: { kind: 'system_mt', base_url: '', model: '', api_key: '' } },
    },
  }) as ConfigView;
}


describe('translateInlineState 按方案判定（N-1298）', () => {
  it('双方向云端实时：不需要本地翻译服务，不判 missing_key', () => {
    const cfg = merge(defaults() as Record<string, unknown>, {
      link: { listen: { scheme: 'cloud' }, speak: { scheme: 'cloud' } },
    });
    expect(translateInlineState(cfg)).toEqual({ kind: 'in_use', text: '云端实时 · 不需要本地翻译服务' });
  });

  it('单方向云端：保留本地腿的真实状态，文案带方向', () => {
    const listen = merge(defaults() as Record<string, unknown>, {
      link: { listen: { scheme: 'cloud' }, speak: { scheme: 'local' } },
    });
    expect(translateInlineState(listen)).toEqual({
      kind: 'missing_key',
      text: '云端实时（旁听）· 发言仍需本地翻译服务',
    });
    const speak = merge(defaults() as Record<string, unknown>, {
      link: { listen: { scheme: 'local' }, speak: { scheme: 'cloud' } },
    });
    expect(translateInlineState(speak)).toEqual({
      kind: 'missing_key',
      text: '云端实时（发言）· 旁听仍需本地翻译服务',
    });
  });

  it('单方向云端且本地腿已配好：仍然如实写云端 + 方向，不冒充「现在用」', () => {
    const cfg = merge(defaults() as Record<string, unknown>, {
      link: { listen: { scheme: 'cloud' }, speak: { scheme: 'local' } },
      llm: {
        // 发言走纯本地：读 llm.local.primary（不是云端文字的 tasks.translate）。
        local: { primary: 'ollama', system_mt_fallback: true },
        backends: {
          deepseek: { api_key: SECRET_MASK },
          ollama: { kind: 'ollama', base_url: 'http://127.0.0.1:11434/', model: 'qwen3:4b', api_key: '' },
        },
      },
    });
    expect(translateInlineState(cfg)).toEqual({
      kind: 'in_use',
      text: '云端实时（旁听）· 发言仍需本地翻译服务',
    });
  });
});

describe('translateInlineState 区分未加载与未填 Key（P2-2）', () => {
  it('config 为 null / undefined 或不含 llm 段时返回 null（尚未加载）', () => {
    expect(translateInlineState(null)).toBeNull();
    expect(translateInlineState(undefined)).toBeNull();
    expect(translateInlineState({ subtitle: { show: 'both' } })).toBeNull();
  });

  it('已加载 llm 段但未填 Key 时返回 missing_key；已填 Key 按检查结果返回 in_use / unusable', () => {
    const link = { listen: { scheme: 'text' }, speak: { scheme: 'text' } };
    const emptyKey: ConfigView = {
      link,
      llm: {
        backends: { openai: { kind: 'openai_compat', base_url: 'https://api.deepseek.com/v1/', model: 'deepseek-chat', api_key: '' } },
        tasks: { translate: { mode: 'cloud', primary: 'openai', fallback: null } },
      },
    };
    expect(translateInlineState(emptyKey)).toEqual({ kind: 'missing_key', text: '还没填 Key' });
    expect(translateInlineState({ llm: {} })).toEqual({ kind: 'missing_key', text: '还没填 Key' });

    const withKey: ConfigView = {
      link,
      llm: {
        backends: { openai: { kind: 'openai_compat', base_url: 'https://api.deepseek.com/v1/', model: 'deepseek-chat', api_key: SECRET_MASK } },
        tasks: { translate: { mode: 'cloud', primary: 'openai', fallback: null } },
      },
    };
    expect(translateInlineState(withKey, false)).toEqual({ kind: 'in_use', text: '现在用：deepseek-chat' });
    expect(translateInlineState(withKey, true)).toEqual({ kind: 'unusable', text: '没用通' });
  });
});

