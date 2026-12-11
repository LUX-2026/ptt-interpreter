<script lang="ts">
  import { Switch } from '$lib/components/ui/switch';

  // 开关（N-833：内核 ui/switch，bits-ui role=switch，空格/回车切换）；label 必填（aria-label）。API 与旧版一致；尺寸钉回设计稿 38×22（shadcn 默认 32×18）。
  // 票 10：视觉仍是 38×22；命中区来自内核根节点的 `::after` 外扩（-inset-x-3/-inset-y-2），有效 62×38 ≥ 令牌 hit-min 28。
  let {
    checked = $bindable(false),
    label,
    disabled = false,
    id,
    controlled = false,
    onColor = 'var(--accent-primary)',
    onchange,
    ...rest
  }: {
    checked?: boolean;
    label: string;
    disabled?: boolean;
    id?: string;
    /** 受控：点击不自己翻转，只通知 onchange；状态由父组件回写（动作失败时开关不会停在错误位置）。 */
    controlled?: boolean;
    /** 开启时的底色（默认主色 --accent；需区分语义时可传 --tr/--mute 等令牌）。 */
    onColor?: string;
    onchange?: (v: boolean) => void;
    [key: string]: unknown;
  } = $props();

  // 开 / 关必须一眼可辨（2026-11-18 用户反馈）：开态实心 accent-primary + 深色滑块（16.1:1）；
  // 关态沿用浅灰轨道 + 浅色滑块。onColor 可传语义色，滑块始终用 on-accent-primary 保对比。
  const bg = $derived(
    checked
      ? `background: ${onColor}; --panel-switch-thumb: var(--on-accent-primary)`
      : 'background: var(--switch-track); --panel-switch-thumb: var(--switch-thumb)',
  );
</script>

{#if controlled}
  <Switch
    {...rest}
    {id}
    {disabled}
    aria-label={label}
    bind:checked={() => checked, (v) => onchange?.(v)}
    style={bg}
    class="shrink-0 data-[size=default]:h-[22px]! data-[size=default]:w-[38px]! [&_[data-slot=switch-thumb]]:size-[18px]! [&_[data-slot=switch-thumb]]:data-checked:translate-x-[18px]! [&_[data-slot=switch-thumb]]:bg-[var(--panel-switch-thumb)]"
  />
{:else}
  <Switch
    {...rest}
    {id}
    {disabled}
    aria-label={label}
    bind:checked
    onCheckedChange={(v: boolean) => onchange?.(v)}
    style={bg}
    class="shrink-0 data-[size=default]:h-[22px]! data-[size=default]:w-[38px]! [&_[data-slot=switch-thumb]]:size-[18px]! [&_[data-slot=switch-thumb]]:data-checked:translate-x-[18px]! [&_[data-slot=switch-thumb]]:bg-[var(--panel-switch-thumb)]"
  />
{/if}
