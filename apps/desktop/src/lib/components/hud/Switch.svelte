<script lang="ts">
  import { Switch } from 'bits-ui';

  // HUD 开关（N-834：与主窗 Switch（shadcn 内核）皮肤拆分，只用 --hud-*）：bits-ui role=switch，空格/回车切换；label 必填（aria-label）。
  // 尺寸 38×22。controlled：点击不自己翻转，只通知 onchange；状态由父组件回写（动作失败时开关不会停在错误位置）。
  let {
    checked = $bindable(false),
    label,
    disabled = false,
    controlled = false,
    onchange,
    ...rest
  }: {
    checked?: boolean;
    label: string;
    disabled?: boolean;
    controlled?: boolean;
    onchange?: (v: boolean) => void;
    [key: string]: unknown;
  } = $props();
</script>

{#if controlled}
  <Switch.Root {...rest} {disabled} aria-label={label} bind:checked={() => checked, (v) => onchange?.(v)} class="hud-switch">
    <Switch.Thumb class="hud-switch-thumb" />
  </Switch.Root>
{:else}
  <Switch.Root {...rest} {disabled} aria-label={label} bind:checked onCheckedChange={(v: boolean) => onchange?.(v)} class="hud-switch">
    <Switch.Thumb class="hud-switch-thumb" />
  </Switch.Root>
{/if}

<style>
  :global(.hud-switch) {
    position: relative;
    flex: none;
    width: 38px;
    height: 22px;
    min-height: 0;
    padding: 0;
    border: 0;
    border-radius: var(--hud-r-pill);
    background: var(--hud-active);
    cursor: pointer;
    transition: background-color var(--dur-fast) var(--ease);
  }
  :global(.hud-switch[data-state='checked']) {
    background: var(--hud-orig);
  }
  :global(.hud-switch:focus-visible) {
    outline: 2px solid var(--hud-tr);
    outline-offset: 2px;
  }
  :global(.hud-switch:disabled) {
    opacity: 0.4;
    cursor: not-allowed;
  }
  :global(.hud-switch-thumb) {
    display: block;
    width: 18px;
    height: 18px;
    margin: 2px;
    border-radius: 50%;
    background: var(--hud-ink);
    box-shadow: var(--hud-shadow-thumb);
    transition: transform var(--dur-fast) var(--ease);
  }
  :global(.hud-switch-thumb[data-state='checked']) {
    transform: translateX(16px);
  }
</style>
