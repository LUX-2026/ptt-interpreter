<script lang="ts">
  import { onDestroy } from 'svelte';
  import { t, tf } from '$lib/i18n';
  import { Button } from '$lib/components/ui/button';
  import { cn } from '$lib/utils';
  import { keycaps, liveModifiers, recordCombo, spokenHotkey } from './rules';

  // 快捷键录入器（自写，T-0051B；行为借鉴 KeyboardShortcuts：Esc 取消、Delete 清除，见调研 §4.3）。
  // 只负责“按键 → 规格串”和录入中的即时提示；校验、保存、撤销由上层决定（`onCommit` 之后给出结论）。
  let {
    value = '',
    name,
    clearMode = 'reset',
    invalid = false,
    disabled = false,
    testid,
    onCommit,
    onClear,
    onUnsupported,
    onRecordingChange,
    suggestions = [],
  }: {
    /** 录入中显示的“常用组合”chip（S13）；点一个等同按下该组合。 */
    suggestions?: string[];
    /** 当前规格（`Ctrl+Alt+G`）；空串=未设置。 */
    value?: string;
    /** 动作名，给读屏用。 */
    name: string;
    /** 单独按 Delete 的含义：`clear`=取消绑定，`reset`=恢复默认。 */
    clearMode?: 'clear' | 'reset';
    /** 该行有问题（边框变红）。 */
    invalid?: boolean;
    disabled?: boolean;
    testid?: string;
    /** 录到一个完整组合（规范规格串，不保证合法）。 */
    onCommit: (spec: string) => void;
    onClear?: () => void;
    /** 按到了不支持的键（媒体键等）。 */
    onUnsupported?: () => void;
    /** 进入/退出录入：上层据此暂停/恢复应用自己的全局热键。 */
    onRecordingChange?: (recording: boolean) => void;
  } = $props();

  let recording = $state(false);
  let live = $state<{ glyphs: string; warn: 'option_only' | 'shift_only' | null }>({ glyphs: '', warn: null });
  let silent = $state(false);
  let button = $state<HTMLButtonElement | null>(null);
  let silentTimer: ReturnType<typeof setTimeout> | undefined;
  let idleTimer: ReturnType<typeof setTimeout> | undefined;

  /** 等了这么久还没收到任何按键：提示可能被应用自己的全局热键吃掉。 */
  const SILENT_HINT_MS = 6000;
  /** 录入这么久没有任何按键就自动结束（恢复全局热键，不让录入态停在页面上）。 */
  const RECORD_TIMEOUT_MS = 30000;

  function armIdle() {
    clearTimeout(idleTimer);
    idleTimer = setTimeout(stop, RECORD_TIMEOUT_MS);
  }

  /** 键帽：等宽小方块，底边加粗。 */
  const capCls = 'inline-flex h-6 min-w-6 items-center justify-center rounded-[var(--radius-sm)] border border-b-2 border-[var(--line-strong)] bg-[var(--surface)] px-1.5 text-body font-semibold text-[var(--ink)]';
  const caps = $derived(keycaps(value));
  const spoken = $derived(spokenHotkey(value));

  export function start() {
    if (disabled || recording) return;
    recording = true;
    live = { glyphs: '', warn: null };
    silent = false;
    clearTimeout(silentTimer);
    silentTimer = setTimeout(() => (silent = true), SILENT_HINT_MS);
    armIdle();
    onRecordingChange?.(true);
    button?.focus();
  }

  function stop() {
    if (!recording) return;
    recording = false;
    clearTimeout(silentTimer);
    clearTimeout(idleTimer);
    live = { glyphs: '', warn: null };
    silent = false;
    onRecordingChange?.(false);
  }

  function keydown(e: KeyboardEvent) {
    if (!recording || e.isComposing) return;
    // 单独 Tab：让焦点正常移走（等同放弃录入）；带修饰键的 Tab 是合法组合，继续往下录。
    if (e.code === 'Tab' && !e.ctrlKey && !e.altKey && !e.metaKey) {
      stop();
      return;
    }
    e.preventDefault();
    e.stopPropagation();
    if (e.repeat) return;
    clearTimeout(silentTimer);
    armIdle();
    silent = false;
    live = liveModifiers(e);
    const r = recordCombo(e);
    switch (r.kind) {
      case 'pending':
        return;
      case 'cancel':
        stop();
        return;
      case 'clear':
        stop();
        onClear?.();
        return;
      case 'unsupported':
        stop();
        onUnsupported?.();
        return;
      case 'combo':
        stop();
        onCommit(r.spec);
        return;
    }
  }

  function keyup(e: KeyboardEvent) {
    if (!recording) return;
    live = liveModifiers(e);
  }

  onDestroy(() => {
    clearTimeout(silentTimer);
    clearTimeout(idleTimer);
    if (recording) onRecordingChange?.(false);
  });

  const label = $derived(
    recording
      ? tf('settings.hotkeys.rec.aria_recording', { name })
      : tf('settings.hotkeys.rec.aria', { name, keys: spoken || t('settings.hotkeys.rec.none') }),
  );
  const hint = $derived(
    live.warn
      ? t(`settings.hotkeys.invalid.${live.warn}`)
      : silent
        ? t('settings.hotkeys.rec.silent')
        : clearMode === 'clear'
          ? t('settings.hotkeys.rec.prompt_clear')
          : t('settings.hotkeys.rec.prompt_reset'),
  );
</script>

<!-- 录入框是 ui/button（outline）：键帽 <kbd> 用 Tailwind 画；录入中边框与底色换成强调色，出错换成红色。 -->
<div class="flex min-w-0 flex-col gap-1">
  <Button
    bind:ref={button}
    variant="outline"
    {disabled}
    data-testid={testid}
    aria-label={label}
    class={cn(
      'h-9 w-[200px] max-w-full justify-start gap-1 border-[var(--line-strong)] bg-[var(--surface)] px-3 text-body font-normal text-[var(--ink)]',
      invalid && 'border-[var(--accent-danger)] bg-[var(--bad-soft)]',
      recording && 'border-[var(--accent)] bg-[var(--accent-soft)] ring-3 ring-[color-mix(in_srgb,var(--accent)_22%,transparent)]',
    )}
    data-recording={recording ? 'true' : undefined}
    onclick={start}
    onkeydown={keydown}
    onkeyup={keyup}
    onblur={stop}
  >
    {#if recording}
      {#if live.glyphs}
        <span class="inline-flex items-center gap-1" aria-hidden="true">
          {#each [...live.glyphs] as g, i (i)}<kbd class={cn(capCls, 'border-[var(--accent)]', live.warn && 'border-[var(--accent-danger)] text-[var(--danger-ink)]')}>{g}</kbd>{/each}
          <span class="text-body text-[var(--ink-2)]">…</span>
        </span>
      {:else}
        <span class="text-body text-[var(--ink-2)]">{t('settings.hotkeys.recording')}</span>
      {/if}
    {:else if caps.length}
      <span class="inline-flex items-center gap-1" aria-hidden="true">
        {#each caps as c, i (i)}<kbd class={capCls}>{c}</kbd>{/each}
      </span>
    {:else}
      <span class="text-body text-[var(--ink-2)]">{t('settings.hotkeys.rec.none')}</span>
    {/if}
  </Button>
  {#if recording}
    <p
      class={cn('m-0 w-[384px] max-w-[calc(100vw-64px)] text-small leading-normal text-[var(--ink-2)]', live.warn && 'text-[var(--bad)]')}
      role="status"
      data-testid={testid ? `${testid}-hint` : undefined}
    >{hint}</p>
    {#if suggestions.length > 0}
      <div class="flex flex-wrap items-center gap-1" role="group" aria-label={t('settings.hotkeys.rec.suggest')} data-testid={testid ? `${testid}-chips` : undefined}>
        <span class="text-small text-[var(--ink-2)]">{t('settings.hotkeys.rec.suggest')}</span>
        {#each suggestions as s (s)}
          <!-- mousedown 不抢焦点：否则录入按钮失焦会先结束录入，点击落空 -->
          <Button
            variant="outline"
            size="xs"
            class="border-[var(--line-strong)] bg-[var(--surface)] text-small font-normal"
            data-testid={testid ? `${testid}-chip` : undefined}
            aria-label={spokenHotkey(s)}
            onmousedown={(e: MouseEvent) => e.preventDefault()}
            onclick={() => {
              stop();
              onCommit(s);
            }}>{keycaps(s).join('')}</Button
          >
        {/each}
      </div>
    {/if}
  {/if}
</div>
