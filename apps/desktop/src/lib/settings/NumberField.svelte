<script lang="ts">
  import { t, tf } from '$lib/i18n';

  // 数值输入的唯一组件（03 §0.3 / §0.4-8，票 74）：
  // 越界或非法时保留用户输入、行内红字给范围，不写配置、不回写夹取后的值；只有合法值才 onSave。
  let {
    value,
    min,
    max,
    step = 1,
    integer = true,
    nullable = false,
    placeholder = '',
    testid,
    ariaLabelledby = undefined,
    ariaLabel = undefined,
    disabled = false,
    inputClass = 'w-24',
    onSave,
  }: {
    value: number | null;
    min: number;
    max: number;
    step?: number;
    integer?: boolean;
    /** 允许空串 = null（如云端 keepalive/idle 的“按供应商默认”）。 */
    nullable?: boolean;
    /** 空值时的提示（如会话记忆上限的「自动」）；不改变 null 的语义。 */
    placeholder?: string;
    testid: string;
    ariaLabelledby?: string;
    ariaLabel?: string;
    disabled?: boolean;
    inputClass?: string;
    onSave: (n: number | null) => void | Promise<unknown>;
  } = $props();

  function initialText(): string {
    return value === null ? '' : String(value);
  }

  let text = $state(initialText());
  let error = $state<string | null>(null);
  // 非响应式：只用于同步外部值时不覆盖用户正在编辑的文本。
  let focused = false;

  $effect(() => {
    const v = value;
    if (!focused) {
      text = v === null ? '' : String(v);
      error = null;
    }
  });

  type Parsed = { ok: true; n: number | null } | { ok: false };

  function parse(): Parsed {
    const raw = text.trim();
    if (raw === '' && nullable) {
      error = null;
      return { ok: true, n: null };
    }
    const n = Number(raw);
    if (raw === '' || !Number.isFinite(n) || n < min || n > max) {
      error = tf('settings.num.range', { min: String(min), max: String(max) });
      return { ok: false };
    }
    if (integer && !Number.isInteger(n)) {
      error = t('settings.num.integer');
      return { ok: false };
    }
    error = null;
    return { ok: true, n: integer ? Math.round(n) : n };
  }

  function oninput(e: Event) {
    text = (e.currentTarget as HTMLInputElement).value;
  }

  function commit(e?: Event) {
    if (e) text = (e.currentTarget as HTMLInputElement).value;
    const r = parse();
    if (!r.ok) return;
    if (r.n !== value) void onSave(r.n);
  }

  function onkeydown(e: KeyboardEvent) {
    if (e.key === 'Escape') {
      text = value === null ? '' : String(value);
      error = null;
    }
  }
</script>

<div class="flex flex-col items-end gap-1">
  <input
    class="field {inputClass}"
    class:bad={error !== null}
    type="number"
    {min}
    {max}
    {step}
    placeholder={placeholder || undefined}
    aria-labelledby={ariaLabelledby}
    aria-label={ariaLabel}
    aria-invalid={error !== null ? 'true' : undefined}
    aria-describedby={error !== null ? `${testid}-error` : undefined}
    {disabled}
    value={text}
    data-testid={testid}
    onfocus={() => (focused = true)}
    oninput={oninput}
    onchange={commit}
    onblur={() => {
      focused = false;
      commit();
    }}
    onkeydown={onkeydown}
  />
  {#if error}
    <span class="text-small" style="color: var(--bad)" role="alert" id="{testid}-error" data-testid="{testid}-error">{error}</span>
  {/if}
</div>

<style>
  .field {
    min-height: 32px;
    border: 1px solid var(--line-strong);
    border-radius: var(--radius);
    background: var(--surface-2);
    color: var(--ink);
    padding: 0 8px;
    font-size: var(--fs-body, 13px);
  }
  .field:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 1px;
  }
  .field.bad {
    border-color: var(--bad);
  }
</style>
