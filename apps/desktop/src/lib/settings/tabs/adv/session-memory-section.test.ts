// 票 24：高级设置 · 会话记忆。纪要间隔/语言与任务路由、固定背景（多行）、背景开关、上下文轮数。
import { afterEach, describe, expect, it } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import '@testing-library/jest-dom/vitest';
import SessionMemorySection from './SessionMemorySection.svelte';
import type { ConfigView, LangOption, PatchFn } from '$lib/settings/types';

afterEach(cleanup);

const LANGS: LangOption[] = [
  { code: 'zh', name: '中文' },
  { code: 'en', name: 'English' },
];

const cfg = (over: Record<string, unknown> = {}): ConfigView => ({
  background: { fixed: '产品评审', fixed_max_chars: 80 },
  llm: {
    backends: {
      ollama: { kind: 'ollama', base_url: 'http://127.0.0.1:11434/', model: 'qwen3:4b', api_key: '' },
      openai: { kind: 'openai_compat', base_url: 'https://api.deepseek.com/v1/', model: 'deepseek-chat', api_key: '' },
    },
    tasks: {
      translate: { mode: 'cloud', primary: 'openai', fallback: null, ctx_turns: 4, use_background: true },
      minutes: { enabled: true, mode: 'cloud', primary: 'openai', fallback: null, follow: false, interval_min: 5, lang: 'follow_subtitle' },
      background: { enabled: true, mode: 'cloud', primary: 'openai', fallback: null, follow: false, pinned: false },
    },
  },
  ...over,
});

function patchSpy(): { patch: PatchFn; calls: [string, unknown, string | undefined][] } {
  const calls: [string, unknown, string | undefined][] = [];
  const patch: PatchFn = async (path, value, rowId) => {
    calls.push([path, value, rowId]);
  };
  return { patch, calls };
}

const renderSection = (props: { view?: ConfigView | null; ready?: boolean; patch?: PatchFn; languages?: LangOption[] } = {}) =>
  render(SessionMemorySection, {
    props: { view: cfg(), ready: true, patch: patchSpy().patch, languages: LANGS, ...props },
  });

describe('会议纪要', () => {
  it('间隔与语言读写既有键；纪要开关不在这里重复', async () => {
    const { patch, calls } = patchSpy();
    renderSection({ patch });
    await fireEvent.change(screen.getByTestId('set-adv-memory-minutes-interval-select'), { target: { value: '10' } });
    await waitFor(() =>
      expect(calls[0]).toEqual(['llm.tasks.minutes.interval_min', 10, 'set-adv-memory-minutes-interval']),
    );
    await fireEvent.change(screen.getByTestId('set-adv-memory-minutes-lang-select'), { target: { value: 'en' } });
    await waitFor(() => expect(calls[1]).toEqual(['llm.tasks.minutes.lang', 'en', 'set-adv-memory-minutes-lang']));
    expect(screen.queryByTestId('set-adv-memory-minutes-enabled')).toBeNull();
  });

  it('任务路由：跟随主服务；不跟随时可指方式与后端', async () => {
    const { patch, calls } = patchSpy();
    renderSection({ patch });
    await fireEvent.click(screen.getByTestId('set-adv-memory-minutes-task-follow'));
    await waitFor(() => expect(calls[0]).toEqual(['llm.tasks.minutes.follow', true, 'set-adv-memory-minutes-task']));
    await fireEvent.change(screen.getByTestId('set-adv-memory-minutes-task-mode-select'), { target: { value: 'local' } });
    await waitFor(() =>
      expect(calls[1]).toEqual(['llm.tasks.minutes.mode', 'local', 'set-adv-memory-minutes-task']),
    );
    await fireEvent.change(screen.getByTestId('set-adv-memory-minutes-task-primary-select'), {
      target: { value: 'ollama' },
    });
    await waitFor(() =>
      expect(calls[2]).toEqual(['llm.tasks.minutes.primary', 'ollama', 'set-adv-memory-minutes-task']),
    );
  });

  it('引导测试的草稿后端不进入可选后端列表（票 15 P2-4）', () => {
    const base = cfg();
    const llm = base.llm as Record<string, unknown>;
    const withDraft = cfg({
      llm: {
        ...llm,
        backends: {
          ...(llm.backends as Record<string, unknown> | undefined),
          __wizard_draft: { kind: 'openai_compat', base_url: '', model: '', api_key: '' },
        },
      },
    });
    renderSection({ view: withDraft });
    const labels = screen
      .getAllByRole('option')
      .map((o) => o.textContent ?? '');
    expect(labels).not.toContain('__wizard_draft');
    expect(labels.some((x) => x.includes('__wizard_draft'))).toBe(false);
  });

  it('并用时可选备选后端；选“不用”写 null', async () => {
    const { patch, calls } = patchSpy();
    const both = cfg({
      llm: {
        backends: { ollama: { kind: 'ollama', base_url: 'http://127.0.0.1:11434/', model: 'qwen3:4b', api_key: '' } },
        tasks: {
          translate: { mode: 'cloud', primary: 'openai' },
          minutes: { enabled: true, mode: 'primary_fallback', primary: 'openai', fallback: 'ollama', follow: false },
          background: { enabled: true, mode: 'cloud', primary: 'openai', follow: false },
        },
      },
    });
    renderSection({ view: both, patch });
    await fireEvent.change(screen.getByTestId('set-adv-memory-minutes-task-fallback-select'), {
      target: { value: 'none' },
    });
    await waitFor(() =>
      expect(calls[0]).toEqual(['llm.tasks.minutes.fallback', null, 'set-adv-memory-minutes-task']),
    );
  });
});

describe('会议背景与上下文', () => {
  it('固定背景：多行输入，失焦保存并按上限截断；计数可见', async () => {
    const { patch, calls } = patchSpy();
    renderSection({ patch });
    const input = screen.getByTestId('set-adv-memory-bg-fixed-input');
    expect(input).toHaveValue('产品评审');
    expect(screen.getByTestId('set-adv-memory-bg-fixed-count')).toHaveTextContent('4/80');
    await fireEvent.input(input, { target: { value: '产品评审与排期' } });
    expect(screen.getByTestId('set-adv-memory-bg-fixed-count')).toHaveTextContent('7/80');
    await fireEvent.blur(input);
    await waitFor(() =>
      expect(calls[0]).toEqual(['background.fixed', '产品评审与排期', 'set-adv-memory-bg-fixed']),
    );
  });

  it('参考会议背景 / 自动整理 / 固定自动段：各写既有键', async () => {
    const { patch, calls } = patchSpy();
    renderSection({ patch });
    await fireEvent.click(screen.getByTestId('set-adv-memory-bg-use-switch'));
    await waitFor(() =>
      expect(calls[0]).toEqual(['llm.tasks.translate.use_background', false, 'set-adv-memory-bg-use']),
    );
    await fireEvent.click(screen.getByTestId('set-adv-memory-bg-auto-switch'));
    await waitFor(() =>
      expect(calls[1]).toEqual(['llm.tasks.background.enabled', false, 'set-adv-memory-bg-auto']),
    );
    await fireEvent.click(screen.getByTestId('set-adv-memory-bg-pin-switch'));
    await waitFor(() =>
      expect(calls[2]).toEqual(['llm.tasks.background.pinned', true, 'set-adv-memory-bg-pin']),
    );
  });

  it('上下文轮数：合法值才写 llm.tasks.translate.ctx_turns', async () => {
    const { patch, calls } = patchSpy();
    renderSection({ patch });
    await fireEvent.change(screen.getByTestId('set-adv-memory-ctx-input'), { target: { value: '8' } });
    await waitFor(() =>
      expect(calls[0]).toEqual(['llm.tasks.translate.ctx_turns', 8, 'set-adv-memory-ctx']),
    );
    await fireEvent.change(screen.getByTestId('set-adv-memory-ctx-input'), { target: { value: '99' } });
    await waitFor(() =>
      expect(screen.getByTestId('set-adv-memory-ctx-input-error')).toHaveTextContent('范围 0–20'),
    );
    expect(calls).toHaveLength(1);
  });

  it('背景任务路由：跟随时显示实际跟随的主服务；不跟随可指方式与后端', async () => {
    const follow = cfg({
      llm: {
        backends: { openai: { kind: 'openai_compat', base_url: 'https://api.deepseek.com/v1/', model: 'deepseek-chat', api_key: '' } },
        tasks: {
          translate: { mode: 'cloud', primary: 'openai' },
          minutes: { enabled: true, mode: 'cloud', primary: 'openai', follow: false },
          background: { enabled: true, mode: 'cloud', primary: 'openai', follow: true },
        },
      },
    });
    renderSection({ view: follow });
    expect(screen.getByTestId('set-adv-memory-bg-task-following')).toHaveTextContent('OpenAI 兼容');
    cleanup();

    const { patch, calls } = patchSpy();
    const both = cfg({
      llm: {
        backends: {
          ollama: { kind: 'ollama', base_url: 'http://127.0.0.1:11434/', model: 'qwen3:4b', api_key: '' },
          openai: { kind: 'openai_compat', base_url: 'https://api.deepseek.com/v1/', model: 'deepseek-chat', api_key: '' },
        },
        tasks: {
          translate: { mode: 'cloud', primary: 'openai' },
          minutes: { enabled: true, mode: 'cloud', primary: 'openai', follow: false },
          background: { enabled: true, mode: 'primary_fallback', primary: 'openai', fallback: 'ollama', follow: false },
        },
      },
    });
    renderSection({ view: both, patch });
    await fireEvent.change(screen.getByTestId('set-adv-memory-bg-task-mode-select'), {
      target: { value: 'local' },
    });
    await waitFor(() => expect(calls[0]).toEqual(['llm.tasks.background.mode', 'local', 'set-adv-memory-bg-task']));
    await fireEvent.change(screen.getByTestId('set-adv-memory-bg-task-fallback-select'), {
      target: { value: 'none' },
    });
    await waitFor(() => expect(calls[1]).toEqual(['llm.tasks.background.fallback', null, 'set-adv-memory-bg-task']));
  });

  it('未就绪：控件灰显', () => {
    renderSection({ view: null, ready: false });
    expect(screen.getByTestId('set-adv-memory-minutes-interval-select')).toBeDisabled();
    expect(screen.getByTestId('set-adv-memory-bg-fixed-input')).toBeDisabled();
  });
});
