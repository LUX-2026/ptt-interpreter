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
      translate: { mode: 'cloud', primary: 'openai', fallback: null, ctx_turns: 8, ctx_max_chars: 1200, use_background: true },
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

/** 只改 translate 任务（票 136 的句数与上限都在这里）。 */
function cfgWithTranslate(over: Record<string, unknown>): ConfigView {
  const base = cfg();
  const llm = base.llm as Record<string, unknown>;
  const tasks = llm.tasks as Record<string, unknown>;
  return cfg({
    llm: {
      ...llm,
      tasks: {
        ...tasks,
        translate: { mode: 'cloud', primary: 'openai', fallback: null, use_background: true, ...over },
      },
    },
  });
}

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
    await fireEvent.change(screen.getByTestId('set-adv-memory-ctx-input'), { target: { value: '12' } });
    await waitFor(() =>
      expect(calls[0]).toEqual(['llm.tasks.translate.ctx_turns', 12, 'set-adv-memory-ctx']),
    );
    await fireEvent.change(screen.getByTestId('set-adv-memory-ctx-input'), { target: { value: '99' } });
    await waitFor(() =>
      expect(screen.getByTestId('set-adv-memory-ctx-input-error')).toHaveTextContent('范围 0–20'),
    );
    expect(calls).toHaveLength(1);
  });

  it('自动态：只读行按派生值显示「约 n 字」，高级字段留空、占位「自动」，不显示改回自动', () => {
    renderSection({ view: cfgWithTranslate({ ctx_turns: 8, ctx_max_chars: 1200 }) });
    expect(screen.getByTestId('set-adv-memory-ctx-budget')).toHaveTextContent('当前上限：约 1200 字');
    const adv = screen.getByTestId('set-adv-memory-ctx-budget-input');
    expect(adv).toHaveValue(null);
    expect(adv).toHaveAttribute('placeholder', '自动');
    expect(screen.queryByTestId('set-adv-memory-ctx-budget-reset')).toBeNull();
  });

  it('自动态随句数推导：句数 20 → 约 3000 字，无校验错误（CTX-3）', () => {
    renderSection({ view: cfgWithTranslate({ ctx_turns: 20, ctx_max_chars: 3000 }) });
    expect(screen.getByTestId('set-adv-memory-ctx-budget')).toHaveTextContent('当前上限：约 3000 字');
    expect(screen.queryByTestId('set-adv-memory-ctx-budget-input-error')).toBeNull();
  });

  it('手动态：只读行标明已手动设置，字段显示存值，出现改回自动（CTX-4/CTX-8）', () => {
    renderSection({ view: cfgWithTranslate({ ctx_turns: 20, ctx_max_chars: 400 }) });
    expect(screen.getByTestId('set-adv-memory-ctx-budget')).toHaveTextContent('当前上限：400 字（已手动设置）');
    expect(screen.getByTestId('set-adv-memory-ctx-budget-input')).toHaveValue(400);
    expect(screen.getByTestId('set-adv-memory-ctx-budget-reset')).toHaveTextContent('改回自动');
  });

  it('手动态改句数不带上限：只写句数（CTX-8）', async () => {
    const { patch, calls } = patchSpy();
    renderSection({ view: cfgWithTranslate({ ctx_turns: 20, ctx_max_chars: 400 }), patch });
    await fireEvent.change(screen.getByTestId('set-adv-memory-ctx-input'), { target: { value: '5' } });
    await waitFor(() =>
      expect(calls[0]).toEqual(['llm.tasks.translate.ctx_turns', 5, 'set-adv-memory-ctx']),
    );
    expect(calls.filter(([p]) => p === 'llm.tasks.translate.ctx_max_chars')).toHaveLength(0);
  });

  it('改回自动 = 清空字段：写 derive(当前句数)（CTX-9）', async () => {
    const { patch, calls } = patchSpy();
    renderSection({ view: cfgWithTranslate({ ctx_turns: 20, ctx_max_chars: 400 }), patch });
    await fireEvent.click(screen.getByTestId('set-adv-memory-ctx-budget-reset'));
    await waitFor(() =>
      expect(calls[0]).toEqual(['llm.tasks.translate.ctx_max_chars', 3000, 'set-adv-memory-ctx']),
    );
    await fireEvent.change(screen.getByTestId('set-adv-memory-ctx-budget-input'), { target: { value: '' } });
    await waitFor(() =>
      expect(calls[1]).toEqual(['llm.tasks.translate.ctx_max_chars', 3000, 'set-adv-memory-ctx']),
    );
  });

  it('轮数保存中不改回自动：不用旧轮数推预算（CTX-10）', async () => {
    const calls: [string, unknown, string | undefined][] = [];
    let release: (() => void) | null = null;
    const patch: PatchFn = async (path, value, rowId) => {
      calls.push([path, value, rowId]);
      if (path === 'llm.tasks.translate.ctx_turns') {
        await new Promise<void>((resolve) => {
          release = resolve;
        });
      }
    };
    const { rerender } = renderSection({
      view: cfgWithTranslate({ ctx_turns: 8, ctx_max_chars: 400 }),
      patch,
    });
    await fireEvent.change(screen.getByTestId('set-adv-memory-ctx-input'), { target: { value: '20' } });
    await waitFor(() => expect(calls).toHaveLength(1));

    // 保存还没回来、视图仍是 8 轮：不能用 8 推「改回自动」。
    const reset = screen.getByTestId('set-adv-memory-ctx-budget-reset') as HTMLButtonElement;
    expect(reset.disabled).toBe(true);
    await fireEvent.click(reset);
    expect(calls.filter(([p]) => p === 'llm.tasks.translate.ctx_max_chars')).toHaveLength(0);

    // 视图跟上 20 轮后才可点，且按新轮数推预算。
    release!();
    await rerender({ view: cfgWithTranslate({ ctx_turns: 20, ctx_max_chars: 400 }), patch });
    await waitFor(() =>
      expect(screen.getByTestId('set-adv-memory-ctx-budget-reset')).not.toBeDisabled(),
    );
    await fireEvent.click(screen.getByTestId('set-adv-memory-ctx-budget-reset'));
    await waitFor(() =>
      expect(calls.at(-1)).toEqual(['llm.tasks.translate.ctx_max_chars', 3000, 'set-adv-memory-ctx']),
    );
  });

  it('轮数保存失败（patch resolve false）后不挂起：改回自动恢复可用并按旧轮数推预算（CTX-10b）', async () => {
    const calls: [string, unknown, string | undefined][] = [];
    const patch: PatchFn = async (path, value, rowId) => {
      calls.push([path, value, rowId]);
      // 生产语义：保存失败 resolve false，不抛错，视图回滚到旧值。
      if (path === 'llm.tasks.translate.ctx_turns') return false;
    };
    renderSection({ view: cfgWithTranslate({ ctx_turns: 8, ctx_max_chars: 400 }), patch });
    await fireEvent.change(screen.getByTestId('set-adv-memory-ctx-input'), { target: { value: '20' } });
    await waitFor(() => expect(calls).toHaveLength(1));

    const reset = screen.getByTestId('set-adv-memory-ctx-budget-reset') as HTMLButtonElement;
    await waitFor(() => expect(reset).not.toBeDisabled());
    await fireEvent.click(reset);
    await waitFor(() =>
      expect(calls.at(-1)).toEqual(['llm.tasks.translate.ctx_max_chars', 1200, 'set-adv-memory-ctx']),
    );
  });

  it('高级字段：合法值写入并进入手动；越界只提示范围 100–4000、不写', async () => {
    const { patch, calls } = patchSpy();
    renderSection({ patch });
    await fireEvent.change(screen.getByTestId('set-adv-memory-ctx-budget-input'), { target: { value: '500' } });
    await waitFor(() =>
      expect(calls[0]).toEqual(['llm.tasks.translate.ctx_max_chars', 500, 'set-adv-memory-ctx']),
    );
    await fireEvent.change(screen.getByTestId('set-adv-memory-ctx-budget-input'), { target: { value: '99' } });
    await waitFor(() =>
      expect(screen.getByTestId('set-adv-memory-ctx-budget-input-error')).toHaveTextContent('范围 100–4000'),
    );
    expect(calls).toHaveLength(1);
  });

  it('读不到配置：只读行「—」，控件禁用', () => {
    renderSection({ view: null, ready: false });
    expect(screen.getByTestId('set-adv-memory-ctx-budget')).toHaveTextContent('—');
    expect(screen.getByTestId('set-adv-memory-ctx-input')).toBeDisabled();
    expect(screen.getByTestId('set-adv-memory-ctx-budget-input')).toBeDisabled();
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
