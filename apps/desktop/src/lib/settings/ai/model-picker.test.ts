// 2026-12-01 模型选择：触发按钮 + Popover 的首次打开加载、列表、点选、空/失败/重试、缓存与强制刷新、
// cacheKey 变化重取、本机加载态、Esc 关闭并还焦点。页面级接入断言在 ai.test.ts 与 language-group.test.ts。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import zh from '$lib/i18n/zh-CN.json';
import type { LlmModelsResult } from '$lib/bindings';
import ModelPickerButton from './ModelPickerButton.svelte';
import { modelListCacheKey, modelListKind, resetModelListCache } from './modelList';
import { PROVIDERS } from './providers';
import type { AiServices } from './types';

afterEach(cleanup);
beforeEach(() => resetModelListCache());

const ok = (ids: string[]): LlmModelsResult => ({ state: 'ok', models: ids.map((id) => ({ id, load: null })), hint: '' });

const KEY = modelListCacheKey('openai', 'https://api.deepseek.com/v1/');

function deferred<T>() {
  let resolve!: (v: T) => void;
  const promise = new Promise<T>((r) => (resolve = r));
  return { promise, resolve };
}

function mount(listModels: AiServices['listModels'], props: { cacheKey?: string; local?: boolean } = {}) {
  const onPick = vi.fn();
  const result = render(ModelPickerButton, {
    props: {
      services: { listModels } as unknown as AiServices,
      backend: 'openai',
      cacheKey: props.cacheKey ?? KEY,
      local: props.local ?? false,
      onPick,
    },
  });
  return { onPick, ...result };
}

const trigger = () => screen.getByTestId('model-pick');
const openList = async () => {
  await fireEvent.click(trigger());
  await waitFor(() => expect(screen.getByTestId('model-list')).toBeInTheDocument());
};

describe('选择模型弹层', () => {
  it('首次打开：先显示读取中，成功后原样列出候选；点一项回调并关闭', async () => {
    const d = deferred<LlmModelsResult>();
    const listModels = vi.fn<AiServices['listModels']>(() => d.promise);
    const { onPick } = mount(listModels);

    await openList();
    expect(listModels).toHaveBeenCalledWith('openai');
    expect(screen.getByTestId('model-list-loading')).toHaveTextContent(zh['settings.ai.model.list.loading']);
    expect(screen.getByTestId('model-list-saved-hint')).toHaveTextContent(zh['settings.ai.model.list.saved_hint']);

    d.resolve({
      state: 'ok',
      models: [
        { id: 'opencode-go/deepseek-chat', load: null },
        { id: 'deepseek-reasoner', load: null },
      ],
      hint: '',
    });
    await waitFor(() => expect(screen.getByTestId('model-list-items')).toBeInTheDocument());
    const options = screen.getAllByTestId('model-option');
    expect(options.map((o) => o.textContent?.trim())).toEqual(['opencode-go/deepseek-chat', 'deepseek-reasoner']);

    await fireEvent.click(options[1]!);
    expect(onPick).toHaveBeenCalledWith('deepseek-reasoner');
    await waitFor(() => expect(screen.queryByTestId('model-list')).toBeNull());
  });

  it('本机后端：逐项显示「已加载 / 加载中 / 未加载」', async () => {
    const listModels = vi.fn<AiServices['listModels']>(async () => ({
      state: 'ok',
      models: [
        { id: 'qwen3:4b', load: 'loaded' },
        { id: 'llama3:8b', load: 'loading' },
        { id: 'mistral:7b', load: 'unloaded' },
      ],
      hint: '',
    }));
    mount(listModels, { local: true });
    await openList();
    await waitFor(() => expect(screen.getByTestId('model-list-items')).toBeInTheDocument());
    expect(screen.getAllByTestId('model-load').map((el) => el.textContent?.trim())).toEqual([
      zh['settings.ai.model.list.loaded'],
      zh['settings.ai.model.list.loading_state'],
      zh['settings.ai.model.list.unloaded'],
    ]);
  });

  const states: Array<[string, keyof typeof zh]> = [
    ['empty', 'settings.ai.model.list.empty'],
    ['ok', 'settings.ai.model.list.empty'],
    ['no_key', 'settings.ai.model.list.no_key'],
    ['unauthorized', 'settings.ai.model.list.unauthorized'],
    ['unreachable', 'settings.ai.model.list.unreachable'],
    ['http_error', 'settings.ai.model.list.http_error'],
    ['bad_response', 'settings.ai.model.list.bad_response'],
    ['unsupported', 'settings.ai.model.list.unsupported'],
  ];

  it.each(states)('状态 %s：按逐字文案显示并给「重新获取」', async (state, key) => {
    const listModels = vi.fn<AiServices['listModels']>(async () => ({ state, models: [], hint: '后端兜底句' }));
    mount(listModels);
    await openList();
    await waitFor(() => expect(screen.getByTestId('model-list-message')).toHaveTextContent(zh[key]));
    expect(screen.getByTestId('model-list-message')).toHaveAttribute('data-state', state);
    expect(screen.getByTestId('model-list-retry')).toHaveTextContent(zh['settings.ai.model.list.retry']);
  });

  it('命令本身失败：按连不上给白话，仍可重新获取', async () => {
    const listModels = vi.fn<AiServices['listModels']>(async () => {
      throw new Error('not_ready:llm_list_models');
    });
    mount(listModels);
    await openList();
    await waitFor(() =>
      expect(screen.getByTestId('model-list-message')).toHaveTextContent(zh['settings.ai.model.list.unreachable']),
    );
    await fireEvent.click(screen.getByTestId('model-list-retry'));
    await waitFor(() => expect(listModels).toHaveBeenCalledTimes(2));
  });

  it('「重新获取」强制刷新：失败后取到列表；列表态再点仍会再请求', async () => {
    const listModels = vi
      .fn<AiServices['listModels']>()
      .mockResolvedValueOnce({ state: 'no_key', models: [], hint: '' })
      .mockResolvedValue(ok(['m1']));
    mount(listModels);
    await openList();
    await waitFor(() => expect(screen.getByTestId('model-list-message')).toBeInTheDocument());

    await fireEvent.click(screen.getByTestId('model-list-retry'));
    await waitFor(() => expect(screen.getByTestId('model-list-items')).toBeInTheDocument());
    expect(listModels).toHaveBeenCalledTimes(2);

    await fireEvent.click(screen.getByTestId('model-list-retry'));
    await waitFor(() => expect(listModels).toHaveBeenCalledTimes(3));
    expect(screen.getByTestId('model-list-items')).toBeInTheDocument();
  });

  it('同一 cacheKey 复用缓存：关掉重开不重复请求；cacheKey 变化（打开中/关闭后）都重取', async () => {
    const listModels = vi.fn<AiServices['listModels']>(async () => ok(['m1']));
    const { rerender } = mount(listModels);
    await openList();
    await waitFor(() => expect(screen.getByTestId('model-list-items')).toBeInTheDocument());

    await fireEvent.keyDown(screen.getByTestId('popover'), { key: 'Escape' });
    await waitFor(() => expect(screen.queryByTestId('model-list')).toBeNull());
    await openList();
    await waitFor(() => expect(screen.getByTestId('model-list-items')).toBeInTheDocument());
    expect(listModels).toHaveBeenCalledTimes(1);

    // 打开中已保存地址变了：立即按新 cacheKey 重取。
    await rerender({
      services: { listModels } as unknown as AiServices,
      backend: 'openai',
      cacheKey: modelListCacheKey('openai', 'https://other.example/v1/'),
      local: false,
      onPick: vi.fn(),
    });
    await waitFor(() => expect(listModels).toHaveBeenCalledTimes(2));

    // 关闭后 cacheKey 再变：下次打开按新键取（旧键缓存不复用）。
    await fireEvent.keyDown(screen.getByTestId('popover'), { key: 'Escape' });
    await waitFor(() => expect(screen.queryByTestId('model-list')).toBeNull());
    await rerender({
      services: { listModels } as unknown as AiServices,
      backend: 'openai',
      cacheKey: modelListCacheKey('openai', 'https://third.example/v1/'),
      local: false,
      onPick: vi.fn(),
    });
    await openList();
    await waitFor(() => expect(listModels).toHaveBeenCalledTimes(3));
  });

  it('Esc 关闭并把焦点还给触发按钮', async () => {
    mount(vi.fn<AiServices['listModels']>(async () => ok(['m1'])));
    const trg = trigger();
    trg.focus();
    await openList();
    await fireEvent.keyDown(screen.getByTestId('popover'), { key: 'Escape' });
    await waitFor(() => expect(screen.queryByTestId('model-list')).toBeNull());
    await waitFor(() => expect(trg).toHaveFocus());
  });

  it('入口资格只覆盖 OpenAI 兼容与本机后端，其它 kind 不渲染入口', () => {
    const supported = PROVIDERS.filter((p) => modelListKind(p.kind) !== null)
      .map((p) => p.id)
      .sort();
    expect(supported).toEqual(['aliyun', 'bigmodel', 'deepseek', 'lmstudio', 'ollama', 'openai']);
    for (const kind of ['anthropic', 'gemini', 'cohere', 'system_mt', 'unknown']) {
      expect(modelListKind(kind)).toBeNull();
    }
  });
});

describe('内置候选模式（票 03）', () => {
  it('给 presets 时不请求、不显示「重新获取」；禁用项带原因，选中回调并关闭', async () => {
    const listModels = vi.fn<AiServices['listModels']>(async () => ok(['unused']));
    const onPick = vi.fn();
    render(ModelPickerButton, {
      props: {
        services: { listModels } as unknown as AiServices,
        presets: [
          { value: '', label: '默认翻译模型（留空）', disabled: true, reason: '通用模式需要填写模型' },
          { value: 'm1', label: '翻译专用（内置推荐）', detail: 'm1', builtin: true },
        ],
        hint: '内置推荐，不是实时拉取。',
        onPick,
      },
    });
    await openList();
    expect(listModels).not.toHaveBeenCalled();
    expect(screen.queryByTestId('model-list-retry')).toBeNull();
    expect(screen.getByTestId('model-list-hint')).toHaveTextContent('内置推荐，不是实时拉取。');
    const opts = screen.getAllByTestId('model-option');
    expect(opts[0]).toBeDisabled();
    expect(within(opts[0]!).getByTestId('model-option-reason')).toHaveTextContent('通用模式需要填写模型');
    expect(opts[1]).toHaveAttribute('data-builtin', 'true');
    expect(within(opts[1]!).getByTestId('model-option-detail')).toHaveTextContent('m1');
    await fireEvent.click(opts[1]!);
    expect(onPick).toHaveBeenCalledWith('m1');
    await waitFor(() => expect(screen.queryByTestId('model-list')).toBeNull());
  });
});

// 票 20：模型选择是设置行尾动作——描边次级按钮，命中区 ≥28。
describe('票 20：触发按钮恢复描边次级按钮', () => {
  it('「选择模型」带描边与 h-7 命中区', () => {
    mount(vi.fn());
    expect(trigger().className).toContain('border-[var(--line-strong)]');
    expect(trigger().className).toContain('h-7');
  });
});
