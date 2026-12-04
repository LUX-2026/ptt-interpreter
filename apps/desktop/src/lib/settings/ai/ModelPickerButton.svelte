<script lang="ts">
  import { untrack } from 'svelte';
  import { t, tOr, type MessageKey } from '$lib/i18n';
  import Button from '$lib/components/Button.svelte';
  import Popover from '$lib/components/Popover.svelte';
  import type { LlmModelsResult } from '$lib/bindings';
  import type { AiServices } from './types';
  import { cacheModelList, cachedModelList } from './modelList';

  /** 静态内置候选（票 03）：来历已在调用方标注，组件不发请求。 */
  export interface ModelPickPreset {
    value: string;
    /** 已翻译的候选主文案。 */
    label: string;
    /** 次行补充（内置推荐显示模型名）。 */
    detail?: string;
    builtin?: boolean;
    disabled?: boolean;
    /** 禁用原因（已翻译），仅在 disabled 时显示。 */
    reason?: string;
  }

  // 模型行的「选择模型」入口（2026-12-01）：触发按钮 + 既有 Popover。
  // 首次打开取一次；同一 cacheKey（后端 + 已保存地址）复用页面会话内的结果；「重新获取」强制刷新。
  // 票 03 起也承接静态内置推荐（`presets`）：不联网、不调 IPC、不显示「重新获取」。
  // 失败只在弹层里给逐字白话，不阻塞手填、不清空输入、不弹全局错误。
  let {
    services,
    backend = '',
    cacheKey = '',
    local = false,
    disabled = false,
    presets = null,
    hint = '',
    onPick,
  }: {
    services?: AiServices;
    backend?: string;
    /** 「后端 + 已保存地址」；变化即视为换了列表来源，下次打开或当前打开都重取。 */
    cacheKey?: string;
    /** 本机后端：候选项逐项显示已加载 / 加载中 / 未加载。 */
    local?: boolean;
    disabled?: boolean;
    /** 静态内置候选：给了就不再请求，也不显示「重新获取」。 */
    presets?: ModelPickPreset[] | null;
    /** 静态候选的常驻说明（已翻译），用于与实时拉取区分。 */
    hint?: string;
    onPick: (model: string) => void;
  } = $props();

  let open = $state(false);
  let result = $state<LlmModelsResult | null>(null);
  let loading = $state(false);
  let failed = $state(false);
  /** 迟到的请求按代际丢弃（与页面里的 probeSeq / sysmtSeq 同一做法）。 */
  let seq = 0;

  /** 本机模型加载状态 → 逐字文案键（`loading` 的键是 `loading_state`，不能按值拼）。 */
  const LOAD_KEY: Record<string, MessageKey> = {
    loaded: 'settings.ai.model.list.loaded',
    loading: 'settings.ai.model.list.loading_state',
    unloaded: 'settings.ai.model.list.unloaded',
  };

  /** 本机模型的加载状态文案；云端或未知状态不显示。 */
  function loadText(load: string | null): string | null {
    if (!local || !load) return null;
    const key = LOAD_KEY[load];
    return key ? t(key) : null;
  }

  const listMessage = $derived(
    result === null
      ? null
      : result.state === 'empty' || (result.state === 'ok' && result.models.length === 0)
        ? t('settings.ai.model.list.empty')
        : tOr(`settings.ai.model.list.${result.state}`, 'settings.ai.model.list.unsupported'),
  );

  async function load(force: boolean): Promise<void> {
    if (presets || !services) return;
    const key = cacheKey;
    const mine = ++seq; // 先作废在途请求：迟到的结果不能覆盖这次的状态
    if (!force) {
      const hit = cachedModelList(key);
      if (hit) {
        result = hit;
        failed = false;
        loading = false;
        return;
      }
    }
    loading = true;
    failed = false;
    try {
      const r = await services.listModels(backend);
      if (mine !== seq) return;
      cacheModelList(key, r);
      result = r;
    } catch {
      if (mine !== seq) return;
      result = null;
      failed = true;
    } finally {
      if (mine === seq) loading = false;
    }
  }

  // 打开即取；缓存命中不重复请求。请求在 untrack 里发起，避免把 loading/result 写成 effect 依赖。
  // 静态候选模式不发起任何请求；`presets` 只在 untrack 里读，避免重渲染时 prop 形态变化误触发请求。
  $effect(() => {
    if (!open) return;
    untrack(() => {
      if (!presets) void load(false);
    });
  });

  let lastKey = untrack(() => cacheKey);
  $effect(() => {
    if (cacheKey === lastKey) return;
    lastKey = cacheKey;
    if (open) {
      untrack(() => {
        if (!presets) void load(true);
      });
    }
  });

  function pick(id: string) {
    onPick(id);
    open = false;
  }
</script>

<Popover bind:open label={t('settings.ai.model.list.title')} align="end">
  {#snippet trigger(props)}
    <Button
      {...props}
      variant="secondary"
      size="sm"
      {disabled}
      aria-label={t('settings.ai.model.pick')}
      data-testid="model-pick">{t('settings.ai.model.pick')}</Button>
  {/snippet}
  <div class="flex flex-col gap-1" data-testid="model-list">
    {#if presets}
      {#if hint}
        <p class="m-0 text-small" style="color: var(--ink-2)" data-testid="model-list-hint">{hint}</p>
      {/if}
      <ul class="m-0 flex max-h-60 list-none flex-col overflow-y-auto p-0" data-testid="model-list-items">
        {#each presets as p, i (i)}
          <li>
            <button
              type="button"
              class="flex w-full items-start justify-between gap-2 rounded-[var(--radius-sm)] border-0 bg-transparent px-2 py-1.5 text-left text-body hover:bg-[var(--surface-2)] disabled:cursor-not-allowed disabled:opacity-50"
              style="color: var(--ink)"
              disabled={p.disabled}
              data-testid="model-option"
              data-model={p.value}
              data-builtin={p.builtin ? 'true' : 'false'}
              onclick={() => {
                if (!p.disabled) pick(p.value);
              }}
            >
              <span class="min-w-0 flex-1">
                <span class="block break-all" data-testid="model-option-label">{p.label}</span>
                {#if p.detail}
                  <span class="block break-all text-small" style="color: var(--ink-2)" data-testid="model-option-detail"
                    >{p.detail}</span
                  >
                {/if}
                {#if p.disabled && p.reason}
                  <span class="block text-small" style="color: var(--ink-2)" data-testid="model-option-reason">{p.reason}</span>
                {/if}
              </span>
            </button>
          </li>
        {/each}
      </ul>
    {:else}
      <p class="m-0 text-small" style="color: var(--ink-2)" data-testid="model-list-saved-hint">
        {t('settings.ai.model.list.saved_hint')}
      </p>
      {#if loading}
        <p class="m-0 text-small" style="color: var(--ink-2)" role="status" data-testid="model-list-loading">
          {t('settings.ai.model.list.loading')}
        </p>
      {:else if failed}
        <p class="m-0 text-small" style="color: var(--ink-2)" role="status" data-testid="model-list-message" data-state="failed">
          {t('settings.ai.model.list.unreachable')}
        </p>
      {:else if result?.state === 'ok' && result.models.length > 0}
        <ul class="m-0 flex max-h-60 list-none flex-col overflow-y-auto p-0" data-testid="model-list-items">
          {#each result.models as m (m.id)}
            {@const lt = loadText(m.load)}
            <li>
              <button
                type="button"
                class="flex w-full items-start justify-between gap-2 rounded-[var(--radius-sm)] border-0 bg-transparent px-2 py-1.5 text-left text-body hover:bg-[var(--surface-2)]"
                style="color: var(--ink)"
                data-testid="model-option"
                data-model={m.id}
                onclick={() => pick(m.id)}
              >
                <span class="min-w-0 flex-1 break-all">{m.id}</span>
                {#if lt}
                  <span class="shrink-0 text-small" style="color: var(--ink-2)" data-testid="model-load" data-load={m.load}>
                    {lt}
                  </span>
                {/if}
              </button>
            </li>
          {/each}
        </ul>
      {:else if listMessage}
        <p class="m-0 text-small" style="color: var(--ink-2)" role="status" data-testid="model-list-message" data-state={result?.state}>
          {listMessage}
        </p>
      {/if}
      {#if !loading}
        <Button
          size="sm"
          variant="ghost"
          class="w-fit"
          data-testid="model-list-retry"
          onclick={() => void load(true)}>{t('settings.ai.model.list.retry')}</Button>
      {/if}
    {/if}
  </div>
</Popover>
