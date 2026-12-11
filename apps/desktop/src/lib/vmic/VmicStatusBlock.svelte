<script lang="ts">
  // 虚拟麦状态块（工单 21）：向导第 2 步、完成页、设置 › 同传箱麦克风共用。
  // 唯一状态来源是后端 `virtual_mic_status` 的四态快照；这里只做呈现与动作。
  import { t, tf } from '$lib/i18n';
  import Button from '$lib/components/Button.svelte';
  import SelectField from '$lib/components/SelectField.svelte';
  import {
    deviceLabel,
    deviceValue,
    isFocused,
    needsInstall,
    pickVerdict,
    restartOf,
    selectedDevice,
    stateDetailKey,
    stateTitleKey,
    stateTone,
    targetIsPhysical,
    type VmicStatus,
  } from './logic';

  let {
    status = null,
    phase = 'ready',
    message = null,
    busy = false,
    focus = null,
    compact = false,
    showPickHint = true,
    onRecheck = () => {},
    onInstall = () => {},
    onSetTarget = () => {},
    onOpenSound = () => {},
    onRestartApp = () => {},
  }: {
    status?: VmicStatus | null;
    phase?: 'loading' | 'ready' | 'failed';
    message?: string | null;
    busy?: boolean;
    focus?: string | null;
    compact?: boolean;
    /** 已就绪时的就地选麦指引；同屏已有确认卡时可关掉，避免同一动作说两遍。 */
    showPickHint?: boolean;
    onRecheck?: () => void;
    onInstall?: () => void;
    onSetTarget?: (uid: string, name: string) => void;
    onOpenSound?: () => void;
    onRestartApp?: () => void;
  } = $props();

  let pickError = $state<string | null>(null);
  let copied = $state<string | null>(null);
  let row = $state<HTMLElement | null>(null);

  const tone = $derived(stateTone(status?.state));
  const titleKey = $derived(stateTitleKey(status?.state));
  const detailKey = $derived(stateDetailKey(status?.state));
  const selected = $derived(status ? selectedDevice(status) : null);
  const highlighted = $derived(isFocused(focus, status));
  const value = $derived(selected ? deviceValue(selected) : status?.target_uid || '');
  /** 系统里的真实设备名（如 `BlackHole 2ch`）；只能在引用「会议软件里选哪个」时用。 */
  const deviceName = $derived(status ? status.device_name || status.display_name : '');
  /** 票 133：统一叫「同传箱麦克风」，系统设备名放在括号里（下拉里的系统设备名照旧）。 */
  const shownName = $derived(status ? tf('vmic.name_with_device', { name: deviceName }) : '');

  function show(err: unknown): string {
    return err instanceof Error ? err.message : t('common.load_failed');
  }

  function onPick(e: Event) {
    if (!status) return;
    pickError = null;
    const select = e.currentTarget as HTMLSelectElement;
    const verdict = pickVerdict(status, select.value);
    // 还原到当前目标，避免物理输出看起来被“选中”了。
    select.value = value;
    if (!verdict) return;
    if (verdict.kind === 'physical') {
      pickError = t('vmic.device.physical_blocked');
      return;
    }
    onSetTarget(verdict.device.uid, verdict.device.name);
  }

  async function copy(cmd: string) {
    try {
      await navigator.clipboard.writeText(cmd);
      copied = cmd;
      setTimeout(() => (copied = null), 1500);
    } catch (e) {
      pickError = show(e);
    }
  }

  // 深链高亮只抢一次焦点：不是每次状态快照刷新都重新夺焦。
  let focusedForHighlight = false;
  $effect(() => {
    if (highlighted && !focusedForHighlight && row) {
      row.focus();
      focusedForHighlight = true;
    } else if (!highlighted) {
      focusedForHighlight = false;
    }
  });
</script>

<section
  class="flex flex-col gap-2"
  class:compact
  aria-labelledby="vmic-title"
  data-testid="vmic-block"
  data-state={status?.state ?? 'unknown'}
  data-focus={highlighted ? 'true' : undefined}
>
  <h3 id="vmic-title" class="sr-only">{t('vmic.title')}</h3>

  {#if phase === 'loading'}
    <p class="m-0 text-small" style="color: var(--ink-2)" data-testid="vmic-loading">{t('common.loading')}</p>
  {:else if phase === 'failed'}
    <div class="flex flex-wrap items-center gap-2" data-testid="vmic-failed">
      <p role="alert" class="m-0 text-small" style="color: var(--bad)">{message ?? t('common.load_failed')}</p>
      <Button size="sm" onclick={onRecheck}>{t('vmic.recheck')}</Button>
    </div>
  {:else if status}
    <div
      class="row"
      bind:this={row}
      tabindex="-1"
      data-testid="vmic-state-row"
      class:focused={highlighted}
    >
      <span class="dot {tone}" aria-hidden="true"></span>
      <div class="min-w-0 flex-1">
        <p class="m-0 text-title-sm font-semibold" data-testid="vmic-state">
          {tf(titleKey, { name: shownName })}
        </p>
        {#if detailKey}
          <p class="m-0 text-small" style="color: var(--ink-2)" data-testid="vmic-detail">
            {tf(detailKey, { name: shownName })}
          </p>
        {/if}
        {#if status.state === 'ready' && showPickHint}
          <p class="m-0 text-small" data-testid="vmic-pick-hint">
            <!-- 引用的是会议软件里的系统设备名，不是产品名。 -->
            {tf('vmic.pick_in_meeting', { name: deviceName })}
          </p>
        {/if}
      </div>
    </div>

    {#if status.selected_target_missing}
      <p class="note warn" role="status" data-testid="vmic-missing-selected">
        {t('vmic.selected_missing')}
      </p>
    {/if}

    {#if status.read_only}
      <p class="note" role="status" data-testid="vmic-read-only">{t('vmic.read_only')}</p>
    {/if}

    {#if targetIsPhysical(status)}
      <p class="note warn" role="alert" data-testid="vmic-physical-target">
        {t('vmic.device.physical_selected')}
      </p>
    {/if}

    {#if needsInstall(status.state)}
      {#if (status.steps ?? []).length > 0}
        <div class="flex flex-col gap-1" data-testid="vmic-steps">
          <p class="m-0 text-body font-medium">{t('vmic.steps.title')}</p>
          {#if status.needs_admin}
            <p class="m-0 text-small" style="color: var(--ink-2)" data-testid="vmic-steps-admin">
              {t('vmic.steps.admin')}
            </p>
          {/if}
          <ol class="m-0 flex list-decimal flex-col gap-1 pl-5">
            {#each status.steps ?? [] as step, i (i)}
              <li class="text-body" data-testid="vmic-step-{i}">{step}</li>
            {/each}
          </ol>
        </div>
      {/if}
      <div class="flex flex-wrap gap-2">
        <Button size="sm" disabled={busy || status.read_only} onclick={onInstall} data-testid="vmic-install">
          {t('vmic.install')}
        </Button>
        <Button size="sm" variant="secondary" disabled={busy} onclick={onRecheck} data-testid="vmic-recheck">
          {t('vmic.recheck')}
        </Button>
      </div>
    {:else if status.state === 'ready'}
      <div class="flex flex-wrap gap-2">
        <Button size="sm" variant="secondary" disabled={busy} onclick={onOpenSound} data-testid="vmic-open-sound">
          {t('vmic.open_sound')}
        </Button>
        <!-- spec 04a：就绪态固定给「打开系统声音设置」+「重新检查」，向导第 2 步也一样。 -->
        <Button size="sm" variant="secondary" disabled={busy} onclick={onRecheck} data-testid="vmic-recheck">
          {t('vmic.recheck')}
        </Button>
      </div>
    {:else if status.state === 'read_failed'}
      <div class="flex flex-wrap gap-2">
        <Button size="sm" disabled={busy} onclick={onRecheck} data-testid="vmic-recheck">
          {t('vmic.recheck')}
        </Button>
      </div>
    {/if}

    {#if status.state === 'ready' && (status.devices ?? []).length > 0}
      <div class="flex flex-col gap-1" data-testid="vmic-device-picker">
        <label class="text-small font-medium" for="vmic-device-select">{t('vmic.select_label')}</label>
        <SelectField
          id="vmic-device-select"
          value={value}
          disabled={busy || status.read_only}
          onchange={onPick}
          data-testid="vmic-select"
        >
          {#if !selected && status.target_name}
            <option value={status.target_uid || status.target_name}>{status.target_name}</option>
          {/if}
          {#each status.devices ?? [] as d (d.uid || d.id)}
            <option value={deviceValue(d)}>{deviceLabel(d, t('vmic.device.virtual'))}</option>
          {/each}
        </SelectField>
        {#if pickError}
          <p role="alert" class="m-0 text-small" style="color: var(--bad)" data-testid="vmic-pick-error">
            {pickError}
          </p>
        {/if}
      </div>
    {/if}

    {#if (status.suggestions ?? []).length > 0 && needsInstall(status.state)}
      <div class="flex flex-col gap-1" data-testid="vmic-suggestions">
        <p class="m-0 text-small font-medium">{t('vmic.suggestions')}</p>
        <div class="flex flex-wrap gap-2">
          {#each status.suggestions ?? [] as d (d.uid || d.id)}
            <Button
              size="sm"
              variant="ghost"
              disabled={busy || status.read_only}
              onclick={() => onSetTarget(d.uid, d.name)}
              data-testid="vmic-suggest-{d.uid || d.id}"
            >
              {tf('vmic.use_device', { name: d.name })}
            </Button>
          {/each}
        </div>
      </div>
    {/if}

    {#if status.state === 'driver_on_disk_not_visible' || status.state === 'not_installed'}
      <div class="restarts" data-testid="vmic-restarts">
        <p class="m-0 text-small font-medium">{t('vmic.restart.title')}</p>
        {#if restartOf(status, 'app')}
          <div class="restart-row">
            <Button size="sm" variant="secondary" onclick={onRestartApp} data-testid="vmic-restart-app">
              {t('perm.restart_action')}
            </Button>
          </div>
        {/if}
        {#if restartOf(status, 'audio_service')?.command}
          {@const cmd = restartOf(status, 'audio_service')!.command!}
          <div class="restart-row">
            <code class="cmd" data-testid="vmic-restart-audio-cmd">{cmd}</code>
            <Button size="sm" variant="ghost" onclick={() => void copy(cmd)} data-testid="vmic-restart-copy">
              {copied === cmd ? t('vmic.restart.copied') : t('vmic.restart.copy')}
            </Button>
          </div>
        {/if}
        {#if restartOf(status, 'computer')}
          <p class="m-0 text-small" style="color: var(--ink-2)" data-testid="vmic-restart-computer">
            {t('vmic.restart.computer')}
          </p>
        {/if}
      </div>
    {/if}

    {#if message}
      <p role="alert" class="m-0 text-small" style="color: var(--bad)" data-testid="vmic-message">{message}</p>
    {/if}
  {/if}
</section>

<style>
  .row {
    display: flex;
    align-items: flex-start;
    gap: 10px;
    border-radius: var(--radius);
    outline: none;
  }
  .row.focused {
    box-shadow: 0 0 0 2px var(--accent);
    background: var(--accent-soft);
    padding: 8px;
  }
  .dot {
    width: 6px;
    height: 6px;
    border-radius: 2px;
    margin-top: 6px;
    flex-shrink: 0;
    background: var(--ink-3);
  }
  .dot.ok {
    background: var(--ok);
  }
  .dot.warn {
    background: var(--warn);
  }
  .dot.bad {
    background: var(--bad);
  }
  .note {
    margin: 0;
    padding: 8px 10px;
    border-radius: var(--radius);
    background: var(--surface-2);
    color: var(--ink-2);
    font-size: var(--text-small);
  }
  .note.warn {
    color: var(--ink);
    border-inline-start: 3px solid var(--warn);
  }
  .select {
    max-width: 100%;
    min-height: 32px;
    border: 1px solid var(--line);
    border-radius: var(--radius);
    background: var(--surface);
    color: var(--ink);
    padding: 4px 8px;
  }
  .restarts {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .restart-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }
  .cmd {
    font-size: var(--text-small);
    background: var(--surface-2);
    border: 1px solid var(--line);
    border-radius: var(--radius);
    padding: 2px 6px;
  }
  .compact .row {
    gap: 8px;
  }
</style>
