<script lang="ts" generics="V extends string">
  // 票 09：翻译方式三选一。未配置的选项不能切，但**必须可点**——点它给一句「先去配置」，
  // 所以不能用原生 disabled（原生 disabled 不派发 click，也没有可访问的提示）。
  // 视觉与 Segmented 保持同一套令牌；键盘左右移动焦点，空格 / 回车选择。
  let {
    value,
    options,
    label,
    onchange,
    ondisabled,
  }: {
    value: V;
    options: { value: V; label: string; disabled?: boolean }[];
    label: string;
    onchange?: (v: V) => void;
    /** 点到未配置项：给轻提示，不写配置。 */
    ondisabled?: (v: V) => void;
  } = $props();

  let root: HTMLDivElement | null = $state(null);

  function choose(option: { value: V; disabled?: boolean }) {
    if (option.disabled) {
      ondisabled?.(option.value);
      return;
    }
    if (option.value === value) return;
    onchange?.(option.value);
  }

  function onKeydown(e: KeyboardEvent, index: number) {
    if (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight' && e.key !== 'Home' && e.key !== 'End') return;
    e.preventDefault();
    const buttons = root ? Array.from(root.querySelectorAll<HTMLButtonElement>('[role="radio"]')) : [];
    if (buttons.length === 0) return;
    const next =
      e.key === 'Home'
        ? 0
        : e.key === 'End'
          ? buttons.length - 1
          : (index + (e.key === 'ArrowRight' ? 1 : -1) + buttons.length) % buttons.length;
    buttons[next]?.focus();
  }
</script>

<div class="method-select" role="radiogroup" aria-label={label} bind:this={root} data-testid="method-select">
  {#each options as option, index (option.value)}
    <button
      type="button"
      role="radio"
      class="method-option"
      aria-checked={option.value === value}
      aria-disabled={option.disabled ? 'true' : undefined}
      data-state={option.value === value ? 'on' : 'off'}
      data-disabled={option.disabled ? 'true' : undefined}
      tabindex={option.value === value ? 0 : -1}
      onclick={() => choose(option)}
      onkeydown={(e) => onKeydown(e, index)}
    >
      {option.label}
    </button>
  {/each}
</div>

<style>
  .method-select {
    display: inline-flex;
    gap: 2px;
    padding: 2px;
    border: 1px solid var(--line-strong);
    border-radius: var(--radius);
    background: var(--surface-2);
  }
  .method-option {
    display: inline-flex;
    min-height: 28px;
    align-items: center;
    padding: 0 10px;
    border: 0;
    border-radius: calc(var(--radius) - 2px);
    background: transparent;
    color: var(--ink-2);
    font: inherit;
    font-size: var(--fs-small, 12px);
    white-space: nowrap;
    cursor: pointer;
  }
  .method-option:hover:not([aria-disabled='true']) {
    background: var(--surface);
  }
  .method-option[data-state='on'] {
    background: var(--surface);
    color: var(--accent);
    font-weight: 600;
    box-shadow: var(--shadow-card);
  }
  /* 未配置：次级色 + 说明性光标；不压到看不见，用户仍能点出「先去配置」。 */
  .method-option[aria-disabled='true'] {
    color: var(--ink-3);
    cursor: help;
  }
  .method-option[aria-disabled='true'][data-state='on'] {
    color: var(--ink-2);
    background: var(--surface);
    box-shadow: none;
  }
  .method-option:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 1px;
  }
</style>
