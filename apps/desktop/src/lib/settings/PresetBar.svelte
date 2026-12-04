<script lang="ts">
  import { t, tf } from '$lib/i18n';
  import { Button } from '$lib/components/ui/button';
  import { cn } from '$lib/utils';
  import { currentPreset, friendlyError, PRESET_IDS, presetToast, type PresetToast } from './logic';
  import type { ConfigView, PresetApplied, PresetId } from './types';

  // 预设胶囊：点一次写入全部相关开关，并即时给出“已切换到 X · 下一句生效”与前 3 项差异。
  // 真正写配置由上层回调完成（app 层 apply_preset，待接线）；未传回调时提示“还没准备好”。
  let {
    config,
    onApply,
    onApplied,
    disabled = false,
  }: {
    config: ConfigView | null;
    onApply?: (id: PresetId) => Promise<PresetApplied>;
    /** 成功后把新配置交给上层（更新界面）。 */
    onApplied?: (config: ConfigView) => void;
    disabled?: boolean;
  } = $props();

  let toast = $state<PresetToast | null>(null);
  let error = $state<string | null>(null);
  let busy = $state(false);

  let active = $derived(currentPreset(config));

  async function pick(id: PresetId) {
    toast = null;
    error = null;
    if (!onApply) {
      error = t('common.not_ready');
      return;
    }
    busy = true;
    try {
      const r = await onApply(id);
      toast = presetToast(id, r.changes);
      onApplied?.(r.config);
    } catch (e) {
      error = friendlyError(e, t('settings.preset.failed'));
    } finally {
      busy = false;
    }
  }
</script>

<div class="flex flex-col gap-2" data-testid="preset-bar">
  <div class="flex flex-wrap items-center gap-2" role="group" aria-label={t('settings.preset.label')}>
    {#each PRESET_IDS as id (id)}
      <Button
        variant="outline"
        size="sm"
        class={cn(
          'rounded-full px-3.5 text-body',
          active === id
            ? 'border-[var(--accent)] bg-[var(--accent-soft)] font-semibold text-[var(--accent)] hover:bg-[var(--accent-soft)]'
            : 'border-[var(--line-strong)] bg-[var(--surface)] font-medium text-[var(--ink)]',
        )}
        aria-pressed={active === id}
        disabled={disabled || busy}
        data-testid={`preset-${id}`}
        onclick={() => pick(id)}>{t(`settings.preset.${id}` as const)}</Button
      >
    {/each}
    <!-- “自定义”是只读状态标签，不是可点的预设 -->
    <span
      class="rounded-full px-3 py-1 text-sm"
      style:color="var(--ink-2)"
      style:font-weight={active === 'custom' ? '600' : '400'}
      data-testid="preset-custom"
      data-active={active === 'custom'}>{t('settings.preset.custom')}</span
    >
  </div>
  {#if active === 'custom'}
    <p class="text-sm" style="color: var(--ink-2)" data-testid="preset-custom-hint">
      {t('settings.preset.custom_hint')}
    </p>
  {/if}
  <div role="status" aria-live="polite" data-testid="preset-toast">
    {#if toast}
      <p>{toast.message}</p>
      {#if toast.lines.length > 0}
        <ul class="m-0 list-disc pl-5 text-sm" style="color: var(--ink-2)">
          {#each toast.lines as line (line)}
            <li>{line}</li>
          {/each}
        </ul>
        {#if toast.more > 0}
          <p class="text-sm" style="color: var(--ink-2)">{tf('settings.preset.more', { n: String(toast.more) })}</p>
        {/if}
      {/if}
    {/if}
  </div>
  {#if error}
    <p role="alert" style="color: var(--ink)" data-testid="preset-error">{error}</p>
  {/if}
</div>
