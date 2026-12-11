<script lang="ts">
  import { tick } from 'svelte';
  import Button from '$lib/components/Button.svelte';
  import { t, tf, type MessageKey } from '$lib/i18n';
  import type { ReplayController } from './controller.svelte';
  import { failureKey, formatTimecode, modeLabelKey, abbreviatePath } from './logic';
  import type { ReplayModeId } from './services';

  let { controller }: { controller: ReplayController } = $props();

  const fileName = $derived(controller.pickedPath?.split('/').pop() ?? '');
  const fileFacts = $derived.by(() => {
    const p = controller.probe;
    if (!p || p.sample_rate === 0) return null;
    return tf('replay.file.facts', {
      duration: formatTimecode(p.duration_ms),
      rate: String(p.sample_rate),
      channels: String(p.channels),
    });
  });
  const translateOnlyAvailable = $derived(
    controller.probe?.enabled === true && controller.probe.latest_jsonl !== null,
  );
  // 完成态路径行：渲染用省略串，title/提示与复制都用原值。
  const outputPath = $derived(controller.outputJsonl);
  const outputDisplay = $derived(outputPath ? abbreviatePath(outputPath) : '');
  const startDisabled = $derived(
    controller.busy ||
      controller.probe?.enabled !== true ||
      (controller.mode === 'translate_only' && !controller.probe?.latest_jsonl),
  );
  const phaseLabel = $derived.by(() => {
    switch (controller.phase) {
      case 'running':
        return t('replay.phase.running');
      case 'interrupted':
        return t('replay.phase.interrupted');
      case 'complete':
        return t('replay.phase.complete');
      case 'failed':
        return t('replay.phase.failed');
      default:
        return '';
    }
  });
  const usageKey = (mode: ReplayModeId): MessageKey =>
    mode === 'translate_only'
      ? 'replay.usage.translate_only'
      : mode === 'everything'
        ? 'replay.usage.everything'
        : 'replay.usage.recognize_translate';

  const modes: ReplayModeId[] = ['translate_only', 'recognize_translate', 'everything'];
  // 禁用口径只有一处：模板里的单选与卡片样式都从这里取，避免两处漂移。
  const modeDisabled = (m: ReplayModeId): boolean =>
    m === 'translate_only' && !translateOnlyAvailable;

  let changeConfirmBox: HTMLDivElement | null = $state(null);
  let discardConfirmBox: HTMLDivElement | null = $state(null);

  // 确认框展开时焦点进入它的第一个按钮：焦点不留在背景按钮上，alertdialog 的句子可被播报（门 3）。
  $effect(() => {
    if (controller.pendingChange) changeConfirmBox?.querySelector<HTMLButtonElement>('button')?.focus();
  });
  $effect(() => {
    if (controller.discardOpen) discardConfirmBox?.querySelector<HTMLButtonElement>('button')?.focus();
  });

  // Esc 与「关闭」按钮同义：确认框展开时先收起确认（回中断态），否则关面板；运行不因此中止。
  function onWindowKeydown(e: KeyboardEvent): void {
    if (e.key !== 'Escape' || e.defaultPrevented || !controller.showPanel) return;
    e.preventDefault();
    if (controller.pendingChange) {
      cancelChangeConfirm();
      return;
    }
    if (controller.discardOpen) {
      cancelDiscardConfirm();
      return;
    }
    closePanel();
  }

  // 焦点回收（门 3）：关面板回入口；取消确认回触发它的动作行按钮，不落到文档体。
  function focusEntry(): void {
    document.querySelector<HTMLElement>('[data-testid="hp-replay"]')?.focus();
  }
  function closePanel(): void {
    controller.close();
    focusEntry();
  }
  function cancelChangeConfirm(): void {
    controller.cancelChange();
    void tick().then(() => document.querySelector<HTMLElement>('[data-testid="replay-change"]')?.focus());
  }
  function cancelDiscardConfirm(): void {
    controller.cancelDiscard();
    void tick().then(() => document.querySelector<HTMLElement>('[data-testid="replay-discard"]')?.focus());
  }
</script>

<svelte:window onkeydown={onWindowKeydown} />

{#if controller.showPanel}
  <section
    id="replay-panel"
    data-testid="replay-panel"
    aria-labelledby="replay-title"
    class="mb-3 rounded-[var(--radius-lg)] border border-[var(--line)] bg-[var(--surface)] px-4 py-3"
  >
    <div class="mb-2 flex flex-wrap items-center justify-between gap-2">
      <h2 id="replay-title" class="m-0 text-title-sm font-semibold text-[var(--ink)]">{t('replay.title')}</h2>
      {#if phaseLabel}<span class="text-small text-[var(--ink-2)]" data-testid="replay-phase">{phaseLabel}</span>{/if}
    </div>

    {#if controller.phase === 'not_ready'}
      <p class="m-0 mb-3 text-body text-[var(--ink)]" data-testid="replay-not-ready">{t('replay.not_ready')}</p>
      <div class="flex flex-wrap gap-2">
        <Button size="sm" data-testid="replay-close" onclick={closePanel}>{t('replay.action.close')}</Button>
      </div>
    {:else if controller.phase === 'selected'}
      <div class="mb-2" data-testid="replay-file">
        <p class="m-0 text-body text-[var(--ink)]" data-testid="replay-file-name">
          <span class="text-[var(--ink-2)]">{t('replay.file.name')}：</span>{fileName}
        </p>
        {#if fileFacts}<p class="m-0 text-small text-[var(--ink-2)]" data-testid="replay-file-facts">{fileFacts}</p>{/if}
      </div>
      {#if controller.selectedReasonKey}
        <p role="alert" class="m-0 mb-2 text-body text-[var(--danger-ink)]" data-testid="replay-reason">
          {t(controller.selectedReasonKey)}
        </p>
      {/if}
      {#if controller.probe?.enabled}
        <fieldset class="m-0 mb-2 border-0 p-0">
        <legend class="mb-1 text-small text-[var(--ink-2)]">{t('replay.mode.heading')}</legend>
        <div class="flex flex-col gap-1">
          {#each modes as mode (mode)}
            <div class={mode === 'translate_only' ? 'mt-2 border-t border-[var(--line)] pt-2' : ''}>
              <label
                data-testid="replay-mode-{mode}"
                class="flex w-full cursor-pointer items-start gap-2 rounded-[var(--radius-sm)] border px-2 py-1 {controller.mode === mode
                  ? 'border-[var(--line-strong)] bg-[var(--surface-2)]'
                  : 'border-[var(--line)] bg-transparent'} {modeDisabled(mode) && controller.mode !== mode
                  ? 'opacity-40'
                  : ''} has-[:disabled]:cursor-default"
              >
                <input
                  type="radio"
                  name="replay-mode"
                  class="mt-1"
                  checked={controller.mode === mode}
                  disabled={modeDisabled(mode)}
                  data-testid="replay-mode-input-{mode}"
                  onchange={() => void controller.selectMode(mode)}
                />
                <span class="min-w-0">
                  <span class="block text-body text-[var(--ink)]">{t(modeLabelKey(mode))}</span>
                  <span class="block text-small text-[var(--ink-2)]">{t(usageKey(mode))}</span>
                </span>
              </label>
              {#if mode === 'translate_only' && !translateOnlyAvailable}
                <p class="m-0 mt-1 text-small text-[var(--ink-2)]" data-testid="replay-translate-hint">
                  {t('replay.mode.translate_hint')}
                </p>
              {/if}
            </div>
          {/each}
        </div>
      </fieldset>
      {#if controller.modeNote && translateOnlyAvailable}
        <p role="status" class="m-0 mb-2 text-small text-[var(--ink-2)]" data-testid="replay-mode-note">
          {t(controller.modeNote)}
        </p>
      {/if}
      <p class="m-0 mb-3 text-small text-[var(--ink-2)]" data-testid="replay-selected-note">{t('replay.selected.note')}</p>
      {/if}
      {#if controller.notice}
        <p role="alert" class="m-0 mb-2 text-body text-[var(--danger-ink)]" data-testid="replay-notice">
          {t(controller.notice)}
        </p>
      {/if}
      <div class="flex flex-wrap gap-2">
        <Button size="sm" variant="primary" disabled={startDisabled} loading={controller.busy} data-testid="replay-start" onclick={() => void controller.start()}>
          {t('replay.action.start')}
        </Button>
        <Button size="sm" disabled={controller.busy} data-testid="replay-change" onclick={() => void controller.changeFile()}>
          {t('replay.action.change_file')}
        </Button>
        <Button size="sm" data-testid="replay-close" onclick={closePanel}>{t('replay.action.close')}</Button>
      </div>
    {:else if controller.phase === 'running'}
      <p class="m-0 mb-1 text-body text-[var(--ink)]" role="status" data-testid="replay-progress">{tf('replay.progress', { n: String(controller.done) })}</p>
      <p class="m-0 mb-1 text-small text-[var(--ink-2)]">{t('replay.running.hint')}</p>
      <p class="m-0 mb-2 text-small text-[var(--ink-2)]">{t('replay.list.cap')}</p>
      {#if controller.lines.length > 0}
        <ol class="mb-3 max-h-[40vh] list-none overflow-auto p-0" data-testid="replay-lines">
          {#each controller.lines as line (line.index)}
            <li class="border-t border-[var(--line)] py-1" data-testid="replay-line">
              <div class="flex flex-wrap items-baseline gap-2">
                <span class="text-small text-[var(--ink-2)]">{formatTimecode(line.start_ms)}</span>
                {#if line.speaker !== null}
                  <span class="text-small text-[var(--ink-2)]" data-testid="replay-line-speaker">
                    {tf('replay.speaker.line', { n: String(line.speaker) })}
                  </span>
                {/if}
              </div>
              <p class="m-0 text-body text-[var(--ink)]" data-testid="replay-line-raw">{line.raw}</p>
              <p class="m-0 text-body text-[var(--ink-2)]" data-testid="replay-line-translated">{line.translated}</p>
            </li>
          {/each}
        </ol>
      {/if}
      <div class="flex flex-wrap gap-2">
        <Button size="sm" variant="danger" disabled={controller.stopping} data-testid="replay-stop" onclick={() => void controller.stop()}>
          {t('replay.action.stop')}
        </Button>
      </div>
    {:else if controller.phase === 'interrupted'}
      <p class="m-0 mb-2 text-body text-[var(--ink)]" data-testid="replay-progress">{tf('replay.progress', { n: String(controller.done) })}</p>
      {#if controller.outputJsonl}
        <div class="mb-2 flex flex-wrap items-center gap-2">
          <span class="text-small text-[var(--ink-2)]">{t('replay.output.label')}：</span>
          <code class="break-all text-small text-[var(--ink)]" data-testid="replay-output">{controller.outputJsonl}</code>
          <Button size="sm" data-testid="replay-copy" onclick={() => void controller.copyPath()}>{t('replay.action.copy_path')}</Button>
          {#if controller.copied}<span role="status" class="text-small text-[var(--ink-2)]" data-testid="replay-copied">{t('replay.action.copied')}</span>{/if}
        </div>
      {/if}
      {#if controller.lines.length > 0}
        <ol class="mb-2 max-h-[36vh] list-none overflow-auto p-0" data-testid="replay-lines">
          {#each controller.lines as line (line.index)}
            <li class="border-t border-[var(--line)] py-1" data-testid="replay-line">
              <div class="flex flex-wrap items-baseline gap-2">
                <span class="text-small text-[var(--ink-2)]">{formatTimecode(line.start_ms)}</span>
                {#if line.speaker !== null}
                  <span class="text-small text-[var(--ink-2)]" data-testid="replay-line-speaker">
                    {tf('replay.speaker.line', { n: String(line.speaker) })}
                  </span>
                {/if}
              </div>
              <p class="m-0 text-body text-[var(--ink)]">{line.raw}</p>
              <p class="m-0 text-body text-[var(--ink-2)]">{line.translated}</p>
            </li>
          {/each}
        </ol>
      {/if}
      {#if controller.notice}
        <p role="alert" class="m-0 mb-2 text-body text-[var(--danger-ink)]" data-testid="replay-notice">{t(controller.notice)}</p>
      {/if}
      {#if controller.pendingChange || controller.discardOpen}
      {#if controller.pendingChange}
        <div
          bind:this={changeConfirmBox}
          role="alertdialog"
          aria-labelledby="replay-change-confirm-text"
          class="mb-2 rounded-[var(--radius)] border border-[var(--line-strong)] bg-[var(--surface-2)] px-3 py-2"
          data-testid="replay-change-confirm-box"
        >
          <p id="replay-change-confirm-text" class="m-0 mb-2 text-body text-[var(--ink)]" data-testid="replay-change-confirm-text">
            {tf('replay.confirm.change', { n: String(controller.done) })}
          </p>
          <div class="flex flex-wrap gap-2">
            <Button size="sm" variant="primary" disabled={controller.busy} data-testid="replay-change-confirm" onclick={() => void controller.confirmChange()}>
              {t('replay.action.change_file')}
            </Button>
            <Button size="sm" disabled={controller.busy} data-testid="replay-change-cancel" onclick={cancelChangeConfirm}>
              {t('replay.action.cancel')}
            </Button>
          </div>
        </div>
      {/if}
      {#if controller.discardOpen}
        <div
          bind:this={discardConfirmBox}
          role="alertdialog"
          aria-labelledby="replay-discard-confirm-text"
          class="mb-2 rounded-[var(--radius)] border border-[var(--accent-danger)] bg-[var(--surface)] px-3 py-2"
          data-testid="replay-discard-confirm-box"
        >
          <p id="replay-discard-confirm-text" class="m-0 mb-2 text-body text-[var(--ink)]" data-testid="replay-discard-confirm-text">{t('replay.confirm.discard')}</p>
          <div class="flex flex-wrap gap-2">
            <Button size="sm" variant="danger" disabled={controller.busy} data-testid="replay-discard-confirm" onclick={() => void controller.confirmDiscard()}>
              {t('replay.action.discard')}
            </Button>
            <Button size="sm" disabled={controller.busy} data-testid="replay-discard-cancel" onclick={cancelDiscardConfirm}>
              {t('replay.action.cancel')}
            </Button>
          </div>
        </div>
      {/if}
      {:else}
      <div class="flex flex-wrap gap-2">
        <Button size="sm" variant="primary" disabled={controller.busy} data-testid="replay-continue" onclick={() => void controller.resume()}>
          {t('replay.action.continue')}
        </Button>
        <Button size="sm" disabled={controller.busy} data-testid="replay-change" onclick={() => void controller.changeFile()}>
          {t('replay.action.change_file')}
        </Button>
        <Button size="sm" variant="danger" data-testid="replay-discard" onclick={() => controller.discard()}>
          {t('replay.action.discard')}
        </Button>
        <Button size="sm" data-testid="replay-close" onclick={closePanel}>{t('replay.action.close')}</Button>
      </div>
      {/if}
    {:else if controller.phase === 'complete'}
      <p class="m-0 mb-1 text-body text-[var(--ink)]" data-testid="replay-progress">{tf('replay.progress', { n: String(controller.done) })}</p>
      {#if controller.runMode}
        <p class="m-0 mb-1 text-small text-[var(--ink-2)]" data-testid="replay-mode-used">
          {tf('replay.mode.used', { mode: t(modeLabelKey(controller.runMode)) })}
        </p>
      {/if}
      <p class="m-0 mb-2 text-small text-[var(--ink-2)]">{t('replay.list.cap')}</p>
      {#if controller.diarization === 'unavailable'}
        <p class="m-0 mb-2 text-small text-[var(--ink-2)]" data-testid="replay-diarization">{t('replay.diarization.unavailable')}</p>
      {/if}
      {#if outputPath}
        <!-- 路径行：标签 + 单行省略路径 + 右端 ghost 复制；完整路径另由 title 与聚焦提示给出。 -->
        <div class="mb-2 flex items-center gap-2" data-testid="replay-output-row">
          <span class="shrink-0 text-small text-[var(--ink-2)]">{t('replay.output.label')}：</span>
          <span class="group relative min-w-0 flex-1">
            <!-- 路径是只读文本，但要能被键盘聚焦才看得到完整路径（门 3）；不承担点击职责。 -->
            <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
            <code
              class="block overflow-hidden rounded-[var(--radius-sm)] text-small whitespace-nowrap text-[var(--ink)]"
              title={outputPath}
              tabindex="0"
              data-testid="replay-output"
            >{outputDisplay}</code>
            <span
              class="pointer-events-none absolute top-full left-0 z-10 mt-1 hidden w-max max-w-[32rem] break-all rounded-[var(--radius-sm)] border border-[var(--line-strong)] bg-[var(--surface-2)] px-2 py-1 text-small text-[var(--ink)] shadow-[var(--shadow-float)] group-hover:block group-focus-within:block"
              data-testid="replay-output-full">{outputPath}</span>
          </span>
          <Button size="sm" variant="ghost" class="shrink-0" data-testid="replay-copy" onclick={() => void controller.copyPath()}>{t('replay.action.copy_path')}</Button>
          {#if controller.copied}<span role="status" class="shrink-0 text-small text-[var(--ink-2)]" data-testid="replay-copied">{t('replay.action.copied')}</span>{/if}
        </div>
      {/if}
      <div class="flex flex-wrap gap-2" data-testid="replay-actions">
        <Button size="sm" variant="primary" disabled={controller.busy} data-testid="replay-change" onclick={() => void controller.changeFile()}>
          {t('replay.action.change_file')}
        </Button>
        <Button size="sm" data-testid="replay-close" onclick={closePanel}>{t('replay.action.close')}</Button>
      </div>
    {:else if controller.phase === 'failed'}
      <p role="alert" class="m-0 mb-2 text-body text-[var(--danger-ink)]" data-testid="replay-failure">
        {t(failureKey(controller.failure))}
      </p>
      <p class="m-0 mb-2 text-small text-[var(--ink-2)]" data-testid="replay-progress">{tf('replay.progress', { n: String(controller.done) })}</p>
      {#if controller.outputJsonl}
        <div class="mb-2 flex flex-wrap items-center gap-2">
          <span class="text-small text-[var(--ink-2)]">{t('replay.output.label')}：</span>
          <code class="break-all text-small text-[var(--ink)]" data-testid="replay-output">{controller.outputJsonl}</code>
          <Button size="sm" data-testid="replay-copy" onclick={() => void controller.copyPath()}>{t('replay.action.copy_path')}</Button>
          {#if controller.copied}<span role="status" class="text-small text-[var(--ink-2)]" data-testid="replay-copied">{t('replay.action.copied')}</span>{/if}
        </div>
      {/if}
      <div class="flex flex-wrap gap-2">
        <Button size="sm" disabled={controller.busy} data-testid="replay-reselect" onclick={() => void controller.reselect()}>
          {t('replay.action.reselect')}
        </Button>
        <Button size="sm" data-testid="replay-close" onclick={closePanel}>{t('replay.action.close')}</Button>
      </div>
    {/if}
  </section>
{/if}
