<script lang="ts" generics="T extends string | number | boolean">
  import { t, tf } from '$lib/i18n';
  import Badge from './Badge.svelte';
  import HelpTip from './HelpTip.svelte';
  import Button from './Button.svelte';
  import SelectField from './SelectField.svelte';

  // 自动决策可覆盖（自动决策必须可见、可覆盖、可恢复；清单见 PRODUCT.md）。
  // 只负责显示与回调，不做平台判断。覆盖值 null / undefined / 字面量 "auto" 都当“自动”。
  // 自动态：显示“自动选择：X”与原因；手动态：显示“已手动设置”徽标 + [恢复自动]（只清这一项，不动其他设置）。
  let {
    label = '',
    labelledby = undefined,
    autoValue = null,
    autoLabel,
    autoReason = '',
    options,
    override = null,
    onChange,
    disabled = false,
    testid = 'auto-field',
    hint,
  }: {
    /** 行标题；放在 `SettingRow` 里时留空（标题由设置行提供）。 */
    label?: string;
    /** 读屏名的来源 id；放在 `SettingRow` 里时传 `lbl-<行 testid>` 指向行标题。 */
    labelledby?: string;
    /** 程序当前自动选定的值；未知（后端还没给）传 null/省略，界面显示“由程序自动决定”。 */
    autoValue?: T | null;
    /** 自动值的白话显示；省略时按 options 找 label，再退回 String(autoValue)。 */
    autoLabel?: string;
    /** 自动选择的原因，白话一句。 */
    autoReason?: string;
    /** 可选项；省略时按布尔处理（开/关两态），非布尔又无选项则只能恢复自动。 */
    options?: { value: T; label: string }[];
    /** 当前覆盖值；null/缺省/"auto" = 自动。 */
    override?: T | null | undefined | 'auto';
    /** 传 null 即恢复自动；传值即手动覆盖。 */
    onChange: (next: T | null) => void;
    disabled?: boolean;
    testid?: string;
    hint?: string;
  } = $props();

  const AUTO_KEY = '__auto__';
  const isAuto = $derived(override === null || override === undefined || (override as unknown) === 'auto');
  const effOptions = $derived<{ value: T; label: string }[]>(
    options ??
      (typeof autoValue === 'boolean' || typeof override === 'boolean'
        ? ([
            { value: true, label: t('auto.on') },
            { value: false, label: t('auto.off') },
          ] as unknown as { value: T; label: string }[])
        : []),
  );
  const labelOf = (v: T | null | undefined): string => {
    if (v === null || v === undefined) return '';
    return effOptions.find((o) => o.value === v)?.label ?? String(v);
  };
  const autoText = $derived(
    autoValue === null || autoValue === undefined ? t('auto.unknown') : (autoLabel ?? labelOf(autoValue)),
  );
  const selectedKey = $derived(isAuto ? AUTO_KEY : String(effOptions.findIndex((o) => o.value === override)));
  // 提示正文：自动原因 + 补充 hint
  const noteTip = $derived(
    [(isAuto || (autoValue !== null && autoValue !== undefined)) && autoReason ? autoReason : '', hint ?? ''].filter(Boolean).join(' '),
  );
  const selectId = $derived(`${testid}-select`);

  function onSelect(e: Event) {
    const key = (e.currentTarget as HTMLSelectElement).value;
    if (key === AUTO_KEY) return onChange(null);
    const opt = effOptions[Number(key)];
    if (opt) onChange(opt.value);
  }
</script>

<div class="flex flex-col gap-1" data-testid={testid}>
  <div class="flex flex-wrap items-center gap-x-3 gap-y-1.5">
    {#if label}<label for={selectId} class="min-w-0 flex-1 basis-40 text-body font-medium">{label}</label>{/if}
    {#if effOptions.length > 0}
      <SelectField
        id={selectId}
        aria-labelledby={labelledby}
        class="w-44"
        {disabled}
        value={selectedKey}
        onchange={onSelect}
        data-testid={`${testid}-select`}
      >
        <option value={AUTO_KEY}>{t('auto.mode_auto')}</option>
        {#each effOptions as o, i (i)}
          <option value={String(i)}>{o.label}</option>
        {/each}
      </SelectField>
    {/if}
    {#if !isAuto}
      <Badge tone="warn" data-testid={`${testid}-badge`}>{t('auto.badge')}</Badge>
      <Button size="sm" variant="ghost" {disabled} data-testid={`${testid}-restore`} onclick={() => onChange(null)}>
        {t('auto.restore')}
      </Button>
    {/if}
  </div>
  <!-- 主行只写“自动选择：X”；原因与补充说明放进问号提示（N-805：页面不常驻长说明） -->
  <p class="m-0 flex flex-wrap items-center gap-x-1 text-small" style="color: var(--ink-2)" data-testid={`${testid}-note`}>
    {#if isAuto}
      {tf('auto.auto_now', { value: autoText })}
    {:else if autoValue !== null && autoValue !== undefined}
      {tf('auto.auto_would', { value: autoText })}
    {/if}
    {#if noteTip}<HelpTip text={noteTip} testid={`${testid}-tip`} />{/if}
  </p>
</div>
