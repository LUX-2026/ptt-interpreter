<script lang="ts">
  import { t, tf } from '$lib/i18n';
  import SelectField from '$lib/components/SelectField.svelte';
  import Switch from '$lib/components/Switch.svelte';
  import { Button } from '$lib/components/ui/button';
  import SettingGroup from '../../SettingGroup.svelte';
  import SettingRow from '../../SettingRow.svelte';
  import NumberField from '../../NumberField.svelte';
  import { deriveContextChars, getPath } from '../../logic';
  import { TRANSLATE_RANGES } from '../../ranges';
  import { isWizardDraftBackend, providerName, translatePrimary } from '../../ai/logic';
  import type { ConfigView, LangOption, PatchFn } from '../../types';

  // 高级设置·会话记忆（票 24）：纪要的间隔/语言与任务路由、固定会议背景（多行）、背景开关、上下文轮数。
  // 纪要开关 `llm.tasks.minutes.enabled` 的唯一主位置在纪要面板（MinutesScreen），这里不重复。
  // 全部经外壳 patch → set_config，行内保存状态按 SettingRow 的 testid 显式归属。
  let {
    view = null,
    ready = false,
    patch,
    languages = [],
  }: {
    view?: ConfigView | null;
    ready?: boolean;
    patch: PatchFn;
    languages?: LangOption[];
  } = $props();

  type Route = 'cloud' | 'local' | 'primary_fallback';
  type Task = 'minutes' | 'background';
  const disabled = $derived(!ready);

  function flag(path: string, fallback = false): boolean {
    const v = getPath(view, path);
    return typeof v === 'boolean' ? v : fallback;
  }
  function num(path: string, fallback: number): number {
    const v = getPath(view, path);
    return typeof v === 'number' ? v : fallback;
  }
  function text(path: string, fallback = ''): string {
    const v = getPath(view, path);
    return typeof v === 'string' ? v : fallback;
  }

  const modeOptions = [
    { value: 'cloud', label: t('settings.tr.route.cloud') },
    { value: 'local', label: t('settings.tr.route.local') },
    { value: 'primary_fallback', label: t('settings.tr.route.both') },
  ];

  // ---- 任务路由（纪要 / 背景）：跟随主服务，或各自指定方式与后端 ----
  function taskFollow(task: Task): boolean {
    return flag(`llm.tasks.${task}.follow`);
  }
  function taskMode(task: Task): Route {
    return text(`llm.tasks.${task}.mode`, 'cloud') as Route;
  }
  function taskPrimary(task: Task): string | null {
    const v = getPath(view, `llm.tasks.${task}.primary`);
    return typeof v === 'string' && v !== '' ? v : null;
  }
  function taskFallback(task: Task): string | null {
    const v = getPath(view, `llm.tasks.${task}.fallback`);
    return typeof v === 'string' && v !== '' ? v : null;
  }
  function backendChoices(current: string | null, none = false): { value: string; label: string }[] {
    const raw = getPath(view, 'llm.backends');
    const ids = raw !== null && typeof raw === 'object' && !Array.isArray(raw)
      ? Object.keys(raw as Record<string, unknown>).filter((id) => !isWizardDraftBackend(id))
      : [];
    const opts = ids.map((id) => ({ value: id, label: providerName(id) }));
    if (current !== null && !ids.includes(current)) opts.push({ value: current, label: providerName(current) });
    if (none) opts.unshift({ value: 'none', label: t('settings.tr.tasks.none') });
    return opts;
  }
  const followingLine = $derived(tf('settings.tr.tasks.following', { backend: providerName(translatePrimary(view)) || '—' }));

  // ---- 会议背景固定段 ----
  let fixedDraft = $state<string | null>(null);
  const fixedText = $derived(text('background.fixed'));
  const fixedMax = $derived(num('background.fixed_max_chars', 80));
  const fixedCount = $derived(fixedDraft ?? fixedText);
  function saveFixed() {
    if (fixedDraft === null) return;
    const next = fixedDraft.slice(0, fixedMax);
    fixedDraft = null;
    if (next !== fixedText) void patch('background.fixed', next, 'set-adv-memory-bg-fixed');
  }

  // ---- 翻译上下文（票 136）：句数控件 + 只读字数上限 + 高级字段 + 改回自动 ----
  // 自动态判据：存值 == derive(存值句数)。盘上没有第三种状态；「改回自动」与清空字段是同一条写。
  const ctxTurns = $derived(num('llm.tasks.translate.ctx_turns', 8));
  const ctxBudget = $derived(num('llm.tasks.translate.ctx_max_chars', deriveContextChars(ctxTurns)));
  const ctxAutomatic = $derived(ctxBudget === deriveContextChars(ctxTurns));
  const ctxKnown = $derived(ready && view !== null);
  // 轮数正在保存、视图还没跟上时，`ctxTurns` 仍是旧值；这时「改回自动」不能拿它推预算。
  let pendingTurns = $state<number | null>(null);
  const turnsPending = $derived(pendingTurns !== null);
  $effect(() => {
    if (pendingTurns !== null && ctxTurns === pendingTurns) pendingTurns = null;
  });
  async function saveCtxTurns(n: number) {
    pendingTurns = n;
    try {
      // 生产 `patch` 保存失败时不抛错、resolve false，视图回滚到旧值：这时必须自己放开挂起，
      // 否则「改回自动」与清空字数上限会一直禁用，直到重开设置页。
      const ok = await patch('llm.tasks.translate.ctx_turns', n, 'set-adv-memory-ctx');
      if (ok === false) pendingTurns = null;
    } catch {
      pendingTurns = null;
    }
  }
  const ctxBudgetText = $derived(
    !ctxKnown
      ? '—'
      : ctxAutomatic
        ? tf('settings.tr.ctx.budget.auto', { n: String(ctxBudget) })
        : tf('settings.tr.ctx.budget.manual', { n: String(ctxBudget) }),
  );
  function saveCtxBudget(n: number | null) {
    // 清空/改回自动要用当前轮数推预算；轮数还在保存时等视图跟上再点。
    if (n === null && turnsPending) return;
    const next = n === null ? deriveContextChars(ctxTurns) : n;
    void patch('llm.tasks.translate.ctx_max_chars', next, 'set-adv-memory-ctx');
  }
</script>

<div class="flex flex-col gap-6" data-testid="session-memory-section">
  <SettingGroup>
    <SettingRow
      title={t('settings.tr.minutes.interval')}
      description={t('settings.tr.minutes.interval_desc')}
      testid="set-adv-memory-minutes-interval"
      path="llm.tasks.minutes.interval_min"
    >
      <SelectField
        class="w-28"
        aria-labelledby="lbl-set-adv-memory-minutes-interval"
        data-testid="set-adv-memory-minutes-interval-select"
        disabled={disabled}
        value={String(num('llm.tasks.minutes.interval_min', 5))}
        options={[3, 5, 10, 15].map((n) => ({ value: String(n), label: `${n} ${t('settings.tr.minutes.unit')}` }))}
        onchange={(e) => void patch('llm.tasks.minutes.interval_min', Number(e.currentTarget.value), 'set-adv-memory-minutes-interval')}
      />
    </SettingRow>
    <SettingRow
      title={t('settings.tr.minutes.lang')}
      description={t('settings.tr.minutes.lang_desc')}
      testid="set-adv-memory-minutes-lang"
      path="llm.tasks.minutes.lang"
    >
      <SelectField
        class="w-40"
        aria-labelledby="lbl-set-adv-memory-minutes-lang"
        data-testid="set-adv-memory-minutes-lang-select"
        disabled={disabled}
        value={text('llm.tasks.minutes.lang', 'follow_subtitle')}
        options={[
          { value: 'follow_subtitle', label: t('settings.tr.minutes.lang.follow') },
          ...languages.map((l) => ({ value: l.code, label: l.name })),
        ]}
        onchange={(e) => void patch('llm.tasks.minutes.lang', e.currentTarget.value, 'set-adv-memory-minutes-lang')}
      />
    </SettingRow>
    <SettingRow
      title={t('settings.tr.tasks.minutes')}
      description={t('settings.tr.tasks.minutes_desc')}
      testid="set-adv-memory-minutes-task"
      path="llm.tasks.minutes.mode,llm.tasks.minutes.primary,llm.tasks.minutes.fallback"
    >
      <div class="flex w-full flex-col items-end gap-2">
        <div class="flex items-center gap-2">
          <span class="text-small" style="color: var(--ink-2)">{t('settings.tr.tasks.follow')}</span>
          <Switch
            label={t('settings.tr.tasks.follow')}
            checked={taskFollow('minutes')}
            controlled
            disabled={disabled}
            data-testid="set-adv-memory-minutes-task-follow"
            onchange={(v) => void patch('llm.tasks.minutes.follow', v, 'set-adv-memory-minutes-task')}
          />
        </div>
        {#if taskFollow('minutes')}
          <p class="m-0 text-small" style="color: var(--ink-2)" data-testid="set-adv-memory-minutes-task-following">{followingLine}</p>
        {:else}
          <div class="flex flex-wrap items-center justify-end gap-2">
            <SelectField
              class="w-36"
              aria-label={t('settings.tr.tasks.minutes')}
              data-testid="set-adv-memory-minutes-task-mode-select"
              disabled={disabled}
              value={taskMode('minutes')}
              options={modeOptions}
              onchange={(e) => void patch('llm.tasks.minutes.mode', e.currentTarget.value, 'set-adv-memory-minutes-task')}
            />
            <SelectField
              class="w-36"
              aria-label={t('settings.tr.tasks.primary')}
              data-testid="set-adv-memory-minutes-task-primary-select"
              disabled={disabled}
              value={taskPrimary('minutes') ?? ''}
              options={backendChoices(taskPrimary('minutes'))}
              onchange={(e) => void patch('llm.tasks.minutes.primary', e.currentTarget.value, 'set-adv-memory-minutes-task')}
            />
            {#if taskMode('minutes') === 'primary_fallback'}
              <SelectField
                class="w-36"
                aria-label={t('settings.tr.tasks.fallback')}
                data-testid="set-adv-memory-minutes-task-fallback-select"
                disabled={disabled}
                value={taskFallback('minutes') ?? 'none'}
                options={backendChoices(taskFallback('minutes'), true)}
                onchange={(e) => void patch('llm.tasks.minutes.fallback', e.currentTarget.value === 'none' ? null : e.currentTarget.value, 'set-adv-memory-minutes-task')}
              />
            {/if}
          </div>
        {/if}
      </div>
    </SettingRow>

    <SettingRow
      title={t('settings.tr.bg.fixed.row')}
      description={t('settings.tr.bg.fixed.desc')}
      testid="set-adv-memory-bg-fixed"
      path="background.fixed"
    >
      <div class="flex w-full max-w-md flex-col gap-1">
        <textarea
          class="field w-full text-body"
          aria-labelledby="lbl-set-adv-memory-bg-fixed"
          rows={2}
          maxlength={fixedMax}
          placeholder={t('settings.tr.bg.fixed.placeholder')}
          disabled={disabled}
          value={fixedDraft ?? fixedText}
          data-testid="set-adv-memory-bg-fixed-input"
          oninput={(e) => (fixedDraft = e.currentTarget.value)}
          onblur={saveFixed}
        ></textarea>
        <span class="text-small" style="color: var(--ink-2)" data-testid="set-adv-memory-bg-fixed-count">{fixedCount.length}/{fixedMax}</span>
      </div>
    </SettingRow>
    <SettingRow
      title={t('settings.tr.bg.use.row')}
      description={t('settings.tr.bg.use.desc')}
      testid="set-adv-memory-bg-use"
      path="llm.tasks.translate.use_background"
    >
      <Switch
        label={t('settings.tr.bg.use.row')}
        checked={flag('llm.tasks.translate.use_background', true)}
        controlled
        disabled={disabled}
        data-testid="set-adv-memory-bg-use-switch"
        onchange={(v) => void patch('llm.tasks.translate.use_background', v, 'set-adv-memory-bg-use')}
      />
      <span class="text-small" style="color: var(--ink-2)" data-testid="set-adv-memory-bg-use-note">{t('settings.tr.bg.use.note')}</span>
    </SettingRow>
    <SettingRow
      title={t('settings.tr.bg.auto.row')}
      description={t('settings.tr.bg.auto.desc')}
      testid="set-adv-memory-bg-auto"
      path="llm.tasks.background.enabled"
    >
      <Switch
        label={t('settings.tr.bg.auto.row')}
        checked={flag('llm.tasks.background.enabled', true)}
        controlled
        disabled={disabled}
        data-testid="set-adv-memory-bg-auto-switch"
        onchange={(v) => void patch('llm.tasks.background.enabled', v, 'set-adv-memory-bg-auto')}
      />
    </SettingRow>
    <SettingRow
      title={t('settings.tr.bg.pin.row')}
      description={t('settings.tr.bg.pin.desc')}
      testid="set-adv-memory-bg-pin"
      path="llm.tasks.background.pinned"
    >
      <Switch
        label={t('settings.tr.bg.pin.row')}
        checked={flag('llm.tasks.background.pinned')}
        controlled
        disabled={disabled}
        data-testid="set-adv-memory-bg-pin-switch"
        onchange={(v) => void patch('llm.tasks.background.pinned', v, 'set-adv-memory-bg-pin')}
      />
    </SettingRow>
    <SettingRow
      title={t('settings.tr.ctx.row')}
      description={t('settings.tr.ctx.desc')}
      testid="set-adv-memory-ctx"
      path="llm.tasks.translate.ctx_turns,llm.tasks.translate.ctx_max_chars"
    >
      {#snippet descriptionSnippet()}
        <span class="block">{t('settings.tr.ctx.desc')}</span>
        <span class="block" data-testid="set-adv-memory-ctx-budget">{ctxBudgetText}</span>
      {/snippet}
      <NumberField
        value={ctxTurns}
        min={TRANSLATE_RANGES.ctxTurns.minimum}
        max={TRANSLATE_RANGES.ctxTurns.maximum}
        testid="set-adv-memory-ctx-input"
        ariaLabelledby="lbl-set-adv-memory-ctx"
        {disabled}
        onSave={(n) => (n === null ? undefined : saveCtxTurns(n))}
      />
      {#snippet below()}
        <div class="flex flex-wrap items-start justify-between gap-3 pt-1" data-testid="set-adv-memory-ctx-budget-row">
          <div class="min-w-0">
            <span id="lbl-set-adv-memory-ctx-budget" class="block text-body font-medium">{t('settings.tr.ctx.budget.advanced')}</span>
            <span class="block text-small" style="color: var(--ink-2)">{t('settings.tr.ctx.budget.advanced_desc')}</span>
          </div>
          <div class="flex items-center gap-2">
            <NumberField
              value={ctxAutomatic ? null : ctxBudget}
              min={TRANSLATE_RANGES.ctxMaxChars.minimum}
              max={TRANSLATE_RANGES.ctxMaxChars.maximum}
              nullable
              placeholder={t('settings.tr.ctx.budget.auto_placeholder')}
              testid="set-adv-memory-ctx-budget-input"
              ariaLabelledby="lbl-set-adv-memory-ctx-budget"
              {disabled}
              onSave={saveCtxBudget}
            />
            {#if ctxKnown && !ctxAutomatic}
              <Button
                type="button"
                variant="link"
                size="xs"
                class="h-auto px-0 text-small"
                data-testid="set-adv-memory-ctx-budget-reset"
                disabled={disabled || turnsPending}
                onclick={() => saveCtxBudget(null)}
              >
                {t('settings.tr.ctx.budget.reset')}
              </Button>
            {/if}
          </div>
        </div>
      {/snippet}
    </SettingRow>

    <SettingRow
      title={t('settings.tr.tasks.background')}
      description={t('settings.tr.tasks.background_desc')}
      testid="set-adv-memory-bg-task"
      path="llm.tasks.background.mode,llm.tasks.background.primary,llm.tasks.background.fallback"
    >
      <div class="flex w-full flex-col items-end gap-2">
        <div class="flex items-center gap-2">
          <span class="text-small" style="color: var(--ink-2)">{t('settings.tr.tasks.follow')}</span>
          <Switch
            label={t('settings.tr.tasks.follow')}
            checked={taskFollow('background')}
            controlled
            disabled={disabled}
            data-testid="set-adv-memory-bg-task-follow"
            onchange={(v) => void patch('llm.tasks.background.follow', v, 'set-adv-memory-bg-task')}
          />
        </div>
        {#if taskFollow('background')}
          <p class="m-0 text-small" style="color: var(--ink-2)" data-testid="set-adv-memory-bg-task-following">{followingLine}</p>
        {:else}
          <div class="flex flex-wrap items-center justify-end gap-2">
            <SelectField
              class="w-36"
              aria-label={t('settings.tr.tasks.background')}
              data-testid="set-adv-memory-bg-task-mode-select"
              disabled={disabled}
              value={taskMode('background')}
              options={modeOptions}
              onchange={(e) => void patch('llm.tasks.background.mode', e.currentTarget.value, 'set-adv-memory-bg-task')}
            />
            <SelectField
              class="w-36"
              aria-label={t('settings.tr.tasks.primary')}
              data-testid="set-adv-memory-bg-task-primary-select"
              disabled={disabled}
              value={taskPrimary('background') ?? ''}
              options={backendChoices(taskPrimary('background'))}
              onchange={(e) => void patch('llm.tasks.background.primary', e.currentTarget.value, 'set-adv-memory-bg-task')}
            />
            {#if taskMode('background') === 'primary_fallback'}
              <SelectField
                class="w-36"
                aria-label={t('settings.tr.tasks.fallback')}
                data-testid="set-adv-memory-bg-task-fallback-select"
                disabled={disabled}
                value={taskFallback('background') ?? 'none'}
                options={backendChoices(taskFallback('background'), true)}
                onchange={(e) => void patch('llm.tasks.background.fallback', e.currentTarget.value === 'none' ? null : e.currentTarget.value, 'set-adv-memory-bg-task')}
              />
            {/if}
          </div>
        {/if}
      </div>
    </SettingRow>
  </SettingGroup>
</div>

<style>
  .field {
    min-height: 32px;
    border: 1px solid var(--line-strong);
    border-radius: var(--radius);
    background: var(--surface-2);
    color: var(--ink);
    padding: 6px 8px;
    font-size: var(--fs-body, 13px);
    resize: vertical;
  }
  .field:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 1px;
  }
</style>
