<script lang="ts">
  import { onMount } from 'svelte';
  import { t } from '$lib/i18n';
  import Button from '$lib/components/Button.svelte';

  // 行内二次确认（D27：不弹模态、不遮挡其它内容）。Esc = 取消；出现时焦点落在“更安全”的那个钮
  // （danger 或需要输入确认词 → 取消 / 输入框；否则 → 确认），关闭后焦点归还由调用方在 oncancel/onconfirm 里处理。
  // requireText：必须原样输入该词（如“清除”）才能点确认。文案（prompt/confirmLabel）由调用方传入。
  let {
    prompt,
    confirmLabel,
    cancelLabel,
    danger = false,
    requireText,
    onconfirm,
    oncancel,
  }: {
    prompt: string;
    confirmLabel: string;
    cancelLabel?: string;
    danger?: boolean;
    requireText?: string;
    onconfirm: () => void | Promise<void>;
    oncancel: () => void;
  } = $props();

  const uid = $props.id();
  let typed = $state('');
  let busy = $state(false);
  let boxEl: HTMLDivElement | undefined = $state();
  let inputEl: HTMLInputElement | undefined = $state();
  const ready = $derived(!requireText || typed === requireText);
  const focusButton = (id: 'inline-confirm-ok' | 'inline-confirm-cancel') =>
    boxEl?.querySelector<HTMLButtonElement>(`[data-testid="${id}"]`)?.focus();

  onMount(() => {
    if (requireText) inputEl?.focus();
    else if (danger) focusButton('inline-confirm-cancel');
    else focusButton('inline-confirm-ok');
  });

  async function confirm() {
    if (!ready || busy) return;
    busy = true;
    try {
      await onconfirm();
    } finally {
      busy = false;
    }
  }
  function onkeydown(e: KeyboardEvent) {
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      oncancel();
    }
  }
</script>

<!-- Esc 取消是对整组控件的键盘约定（APG），容器本身不可交互 -->
<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<div bind:this={boxEl} role="group" aria-labelledby="{uid}-p" class="box" class:danger data-testid="inline-confirm" {onkeydown}>
  <p id="{uid}-p" class="prompt">{prompt}</p>
  {#if requireText}
    <input
      bind:this={inputEl}
      bind:value={typed}
      class="input"
      type="text"
      autocomplete="off"
      aria-label={prompt}
      data-testid="inline-confirm-input"
      onkeydown={(e) => {
        if (e.key === 'Enter') {
          e.preventDefault();
          void confirm();
        }
      }}
    />
  {/if}
  <div class="actions">
    <Button
      type="button"
      variant={danger ? 'danger-solid' : 'primary'}
      class="h-7"
      disabled={!ready || busy}
      loading={busy}
      data-testid="inline-confirm-ok"
      onclick={() => void confirm()}
    >
      {confirmLabel}
    </Button>
    <Button type="button" variant="secondary" class="h-7" data-testid="inline-confirm-cancel" onclick={oncancel}>{cancelLabel ?? t('common.cancel')}</Button>
  </div>
</div>

<style>
  .box {
    display: grid;
    gap: 8px;
    padding: 10px 12px;
    border-radius: var(--radius);
    border: 1px solid var(--line-strong);
    background: var(--surface-2);
    color: var(--ink);
    font-size: var(--fs-body);
  }
  .box.danger {
    border-color: var(--accent-danger);
    background: var(--bad-soft);
  }
  .prompt {
    margin: 0;
  }
  .input {
    min-height: var(--hit-min);
    padding: 0 10px;
    border-radius: var(--radius);
    border: 1px solid var(--line-strong);
    background: var(--surface);
    color: var(--ink);
    font-size: var(--fs-body);
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }
  .input:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 2px;
  }
</style>
