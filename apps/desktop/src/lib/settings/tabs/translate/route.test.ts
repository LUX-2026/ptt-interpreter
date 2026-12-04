import { describe, expect, it } from 'vitest';
import { backends, deriveMixStrategy, mixPatch, pickMixBackends } from './route';
import type { ConfigView } from '$lib/settings/types';

function cfg(llm: Record<string, unknown>): ConfigView {
  return { llm } as ConfigView;
}

const bothBackends = {
  openai: { kind: 'openai_compat', base_url: 'https://api.deepseek.com/v1/', model: 'deepseek-chat', api_key: '********' },
  ollama: { kind: 'ollama', base_url: 'http://127.0.0.1:11434/', model: 'qwen3:4b', api_key: '' },
};

describe('并用策略：后端挑选', () => {
  it('只把本机后端算本地，系统翻译不参与并用备选', () => {
    const list = backends(
      cfg({
        backends: {
          ...bothBackends,
          system_mt: { kind: 'system_mt' },
        },
      }),
    );
    expect(list).toEqual([
      { id: 'openai', local: false },
      { id: 'ollama', local: true },
    ]);
  });

  it('优先用当前 primary / fallback 里的本机与云端后端', () => {
    const picked = pickMixBackends(
      cfg({
        backends: bothBackends,
        tasks: { translate: { mode: 'primary_fallback', primary: 'ollama', fallback: 'openai' } },
      }),
    );
    expect(picked).toEqual({ local: 'ollama', cloud: 'openai' });
  });

  it('缺一个本地或云端后端时返回 null（不能凑并用）', () => {
    expect(pickMixBackends(cfg({ backends: { openai: bothBackends.openai } }))).toBeNull();
    expect(pickMixBackends(cfg({ backends: { ollama: bothBackends.ollama } }))).toBeNull();
  });
});

describe('并用策略：识别当前策略', () => {
  it('本地主、云备用 = 稳妥', () => {
    expect(
      deriveMixStrategy(
        cfg({
          backends: bothBackends,
          tasks: { translate: { mode: 'primary_fallback', primary: 'ollama', fallback: 'openai' } },
        }),
      ),
    ).toBe('steady');
  });

  it('云主、本地备用，且纪要/背景走本地 = 省钱', () => {
    expect(
      deriveMixStrategy(
        cfg({
          backends: bothBackends,
          tasks: {
            translate: { mode: 'primary_fallback', primary: 'openai', fallback: 'ollama' },
            minutes: { mode: 'local' },
            background: { mode: 'local' },
          },
        }),
      ),
    ).toBe('frugal');
  });

  it('不是并用或后端对不上时返回 null', () => {
    expect(deriveMixStrategy(cfg({ backends: bothBackends, tasks: { translate: { mode: 'cloud', primary: 'openai' } } }))).toBeNull();
  });
});

describe('并用策略：写入补丁', () => {
  it('稳妥：翻译本地优先、云端兜底', () => {
    const patch = mixPatch(
      cfg({
        backends: bothBackends,
        tasks: { translate: { mode: 'primary_fallback', primary: 'openai', fallback: 'ollama' } },
      }),
      'steady',
    );
    expect(patch).toEqual({
      tasks: { translate: { mode: 'primary_fallback', primary: 'ollama', fallback: 'openai' } },
    });
  });

  it('省钱：翻译云优先、本地兜底，并把纪要和会议背景改走本地', () => {
    const patch = mixPatch(
      cfg({
        backends: bothBackends,
        tasks: { translate: { mode: 'primary_fallback', primary: 'ollama', fallback: 'openai' } },
      }),
      'frugal',
    );
    expect(patch).toEqual({
      tasks: {
        translate: { mode: 'primary_fallback', primary: 'openai', fallback: 'ollama' },
        minutes: { mode: 'local' },
        background: { mode: 'local' },
      },
    });
  });

  it('缺少本机或云端后端时不写补丁', () => {
    expect(mixPatch(cfg({ backends: { openai: bothBackends.openai } }), 'steady')).toBeNull();
  });
});
