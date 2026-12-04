// 票 28：语言与翻译三层（翻译方式 / 文字翻译来源 / 失败策略）的纯派生与补丁。
// 不新增配置键：纯本地 = scheme=local + mode=local（system_mt 例外，路由器要求 mode=cloud）；
// 云端文字 = scheme=local + mode=cloud + 云端 primary；云端音到音 = scheme=cloud。
import { describe, expect, it } from 'vitest';
import type { ConfigView } from '../types';
import {
  directionMethod,
  failurePatch,
  failureStrategy,
  hasLocalLeg,
  textLayerPatch,
  textMethod,
  textRouteCanReachCloud,
} from './translateLayers';

const base = (over: Record<string, unknown> = {}): ConfigView =>
  ({
    lang: { peer: 'en', mine: 'zh', per_sentence: false },
    link: { listen: { scheme: 'local' }, speak: { scheme: 'local' }, cloud: { provider: 'gemini' } },
    llm: {
      tasks: { translate: { mode: 'cloud', primary: 'openai', fallback: null } },
      backends: {
        openai: { kind: 'openai_compat', base_url: 'https://api.deepseek.com/v1/', model: 'deepseek-chat', api_key: '********' },
      },
    },
    ...over,
  }) as ConfigView;

const withBackends = (backends: Record<string, unknown>, tasks: Record<string, unknown> = {}): ConfigView =>
  base({
    llm: {
      tasks: { translate: { mode: 'cloud', primary: 'openai', fallback: null, ...tasks } },
      backends,
    },
  });

const ollama = { kind: 'ollama', base_url: 'http://127.0.0.1:11434/', model: 'qwen3:4b', api_key: '' };
const sysmt = { kind: 'system_mt', base_url: '', model: '', api_key: '' };

describe('翻译方式派生（每方向）', () => {
  it('scheme=cloud → 云端音到音；scheme=local + 云端 primary → 云端文字', () => {
    expect(directionMethod(base(), 'listen')).toBe('text');
    expect(directionMethod(base({ link: { listen: { scheme: 'cloud' }, speak: { scheme: 'local' } } }), 'listen')).toBe('s2s');
  });

  it('mode=local → 纯本地；系统翻译 primary 的 mode=cloud 也按纯本地', () => {
    expect(
      directionMethod(
        withBackends({ ollama }, { mode: 'local', primary: 'ollama' }),
        'listen',
      ),
    ).toBe('local');
    expect(
      directionMethod(
        withBackends({ system_mt: sysmt }, { mode: 'cloud', primary: 'system_mt' }),
        'listen',
      ),
    ).toBe('local');
  });

  it('主备按正常路径的主后端归类；本机为主云端兜底仍是纯本地', () => {
    const localPrimary = withBackends(
      { ollama, openai: { kind: 'openai_compat', base_url: 'https://api.deepseek.com/v1/', model: 'deepseek-chat', api_key: '' } },
      { mode: 'primary_fallback', primary: 'ollama', fallback: 'openai' },
    );
    expect(textMethod(localPrimary)).toBe('local');
    expect(textRouteCanReachCloud(localPrimary)).toBe(true);
    const cloudPrimary = withBackends(
      { ollama, openai: { kind: 'openai_compat', base_url: 'https://api.deepseek.com/v1/', model: 'deepseek-chat', api_key: '' } },
      { mode: 'primary_fallback', primary: 'openai', fallback: 'ollama' },
    );
    expect(textMethod(cloudPrimary)).toBe('text');
  });

  it('hasLocalLeg：任方向 scheme=local 才显示文字翻译；两方向都音到音为 false', () => {
    expect(hasLocalLeg(base())).toBe(true);
    expect(
      hasLocalLeg(base({ link: { listen: { scheme: 'cloud' }, speak: { scheme: 'cloud' } } })),
    ).toBe(false);
  });

  it('未知 primary 按云端兜底分类，不冒充纯本地', () => {
    const unknown = withBackends({ 'my-proxy': { kind: 'openai_compat', base_url: 'https://p.example/', model: 'm' } }, { primary: 'my-proxy' });
    expect(textMethod(unknown)).toBe('text');
  });
});

// 票 29 P1-2：承诺「不联网」必须计入主备与 `never_cloud_fallback`——
// 本机主 + 云端备且允许兜底时，文字失败后会出网；`never_cloud_fallback=true` 才真的不出网。
// 注意 `system_mt` 虽是离线后端，但不是路由器 `is_local()`，`never_cloud_fallback` 不拦它后面的云端备。
describe('文字是否会出网（票 29 P1-2）', () => {
  const cloud = { kind: 'openai_compat', base_url: 'https://api.deepseek.com/v1/', model: 'deepseek-chat', api_key: '********' };
  const route = (
    translate: Record<string, unknown>,
    backends: Record<string, unknown> = { ollama, openai: cloud },
    neverCloud?: boolean,
  ): ConfigView =>
    base({
      llm: {
        tasks: { translate },
        backends,
        ...(neverCloud === undefined ? {} : { never_cloud_fallback: neverCloud }),
      },
    });

  it('本机主 + 云端备：允许兜底时文字会出网，never_cloud_fallback=true 时不出网', () => {
    const allow = route({ mode: 'primary_fallback', primary: 'ollama', fallback: 'openai' });
    expect(textRouteCanReachCloud(allow)).toBe(true);
    const deny = route({ mode: 'primary_fallback', primary: 'ollama', fallback: 'openai' }, undefined, true);
    expect(textRouteCanReachCloud(deny)).toBe(false);
  });

  it('系统翻译单独不出网；系统翻译主 + 云端备仍会出网（路由器不把 system_mt 当本机）', () => {
    expect(textRouteCanReachCloud(route({ mode: 'cloud', primary: 'system_mt' }, { system_mt: sysmt }))).toBe(false);
    expect(
      textRouteCanReachCloud(
        route(
          { mode: 'primary_fallback', primary: 'system_mt', fallback: 'openai' },
          { system_mt: sysmt, openai: cloud },
          true,
        ),
      ),
    ).toBe(true);
  });

  it('云端主任何时候都可能出网；本机备 / 纯本机 mode=local 不出网', () => {
    expect(textRouteCanReachCloud(route({ mode: 'cloud', primary: 'openai' }))).toBe(true);
    expect(
      textRouteCanReachCloud(
        route(
          { mode: 'primary_fallback', primary: 'openai', fallback: 'ollama' },
          { ollama, openai: cloud },
          true,
        ),
      ),
    ).toBe(true);
    expect(textRouteCanReachCloud(route({ mode: 'local', primary: 'ollama' }, { ollama }))).toBe(false);
    expect(
      textRouteCanReachCloud(
        route(
          { mode: 'primary_fallback', primary: 'ollama', fallback: 'system_mt' },
          { ollama, system_mt: sysmt },
        ),
      ),
    ).toBe(false);
  });
});

describe('文字翻译补丁（不新增键）', () => {
  it('切纯本地：沿用已选本机后端，mode=local，清 fallback', () => {
    const cfg = withBackends({ openai: { kind: 'openai_compat', base_url: 'https://api.deepseek.com/v1/', model: 'deepseek-chat', api_key: '' }, ollama });
    expect(textLayerPatch(cfg, 'local')).toEqual({
      llm: { tasks: { translate: { mode: 'local', primary: 'ollama', fallback: null } } },
    });
  });

  it('切纯本地且无本机后端：落到系统翻译，按路由器要求写 mode=cloud 并补后端定义', () => {
    expect(textLayerPatch(base(), 'local')).toEqual({
      llm: {
        tasks: { translate: { mode: 'cloud', primary: 'system_mt', fallback: null } },
        backends: { system_mt: { kind: 'system_mt' } },
      },
    });
  });

  it('切纯本地且已有系统翻译后端：不重复写后端定义', () => {
    const cfg = withBackends({ system_mt: sysmt }, { primary: 'system_mt' });
    expect(textLayerPatch(cfg, 'local')).toEqual({
      llm: { tasks: { translate: { mode: 'cloud', primary: 'system_mt', fallback: null } } },
    });
  });

  it('切云端文字：沿用云端 primary；从本机切回时选已存在的云端后端', () => {
    const cfg = withBackends(
      { ollama, openai: { kind: 'openai_compat', base_url: 'https://api.deepseek.com/v1/', model: 'deepseek-chat', api_key: '' } },
      { mode: 'local', primary: 'ollama' },
    );
    expect(textLayerPatch(cfg, 'text')).toEqual({
      llm: { tasks: { translate: { mode: 'cloud', primary: 'openai', fallback: null } } },
    });
  });

  it('切云端文字且无云端后端：补 OpenAI 兼容默认后端，避免写一个不存在的 primary', () => {
    const cfg = withBackends({ ollama }, { mode: 'local', primary: 'ollama' });
    expect(textLayerPatch(cfg, 'text')).toEqual({
      llm: {
        tasks: { translate: { mode: 'cloud', primary: 'openai', fallback: null } },
        backends: {
          openai: { kind: 'openai_compat', base_url: 'https://api.deepseek.com/v1/', model: 'deepseek-chat' },
        },
      },
    });
  });
});

describe('失败策略（只写 llm.tasks.translate）', () => {
  const both = withBackends(
    {
      ollama,
      openai: { kind: 'openai_compat', base_url: 'https://api.deepseek.com/v1/', model: 'deepseek-chat', api_key: '' },
    },
    { mode: 'cloud', primary: 'openai' },
  );

  it('识别：非主备都是「单用一个」；两种主备按主/备类型识别', () => {
    expect(failureStrategy(both)).toBe('single');
    expect(
      failureStrategy(withBackends({ ollama, openai: { kind: 'openai_compat' } }, { mode: 'primary_fallback', primary: 'openai', fallback: 'ollama' })),
    ).toBe('cloud_primary');
    expect(
      failureStrategy(withBackends({ ollama, openai: { kind: 'openai_compat' } }, { mode: 'primary_fallback', primary: 'ollama', fallback: 'openai' })),
    ).toBe('local_primary');
  });

  it('云端为主本机兜底：只写 mode/primary/fallback，不动纪要/背景', () => {
    expect(failurePatch(both, 'cloud_primary')).toEqual({
      tasks: { translate: { mode: 'primary_fallback', primary: 'openai', fallback: 'ollama' } },
    });
  });

  it('本机为主云端兜底：同样只写翻译三键', () => {
    expect(failurePatch(both, 'local_primary')).toEqual({
      tasks: { translate: { mode: 'primary_fallback', primary: 'ollama', fallback: 'openai' } },
    });
  });

  it('单用一个：按当前主后端回到 cloud / local，清 fallback', () => {
    const pf = withBackends(
      { ollama, openai: { kind: 'openai_compat' } },
      { mode: 'primary_fallback', primary: 'ollama', fallback: 'openai' },
    );
    expect(failurePatch(pf, 'single')).toEqual({
      tasks: { translate: { mode: 'local', primary: 'ollama', fallback: null } },
    });
  });

  it('缺一端时主备补丁为 null，界面应禁用而不是写跑不起来的配置', () => {
    expect(failurePatch(base(), 'cloud_primary')).toBeNull();
    expect(failurePatch(withBackends({ ollama }, { mode: 'local', primary: 'ollama' }), 'local_primary')).toBeNull();
  });
});
