<script lang="ts">
  // 设置 · 更多 · 同网络看字幕（见 `docs/design/DESIGN.md`；ADR-0022）：
  // 就地开关，不是二级页；开启后在同一行下方展开访问地址与二维码。
  // 唯一真值在后端（`lan_captions.enabled` + `lan_captions_state`），与快捷面板出口组共用。
  import { onDestroy, onMount, untrack } from 'svelte';
  import { t, tf } from '$lib/i18n';
  import Button from '$lib/components/Button.svelte';
  import Switch from '$lib/components/Switch.svelte';
  import SettingRow from '$lib/settings/SettingRow.svelte';
  import LanCaptionsDetails from './LanCaptionsDetails.svelte';
  import {
    LanCaptionsFlow,
    lanReasonKey,
    tauriLanCaptionsApi,
    type LanCaptionsApi,
  } from './flow.svelte';

  let { api = tauriLanCaptionsApi }: { api?: LanCaptionsApi } = $props();

  // 注入的 API 只在构造时取一次（测试用）；生产走默认 Tauri API。
  const flow = untrack(() => new LanCaptionsFlow(api));

  onMount(() => {
    void flow.init();
  });
  onDestroy(() => flow.dispose());

  const title = $derived(flow.on ? t('lan.title.close') : t('lan.title.open'));
</script>

<SettingRow {title} testid="set-more-lan">
  <Switch
    label={title}
    controlled
    checked={flow.on}
    disabled={flow.busy}
    data-testid="set-more-lan-switch"
    onchange={(v) => void flow.setEnabled(v)}
  />
  {#snippet below()}
    {#if flow.on}
      <LanCaptionsDetails {flow} />
    {:else if flow.failed}
      <div class="lan-failed" role="status" data-testid="lan-failed">
        <span>{tf('lan.failed', { reason: t(lanReasonKey(flow.reason)) })}</span>
        <Button
          size="sm"
          variant="ghost"
          data-testid="lan-retry"
          disabled={flow.busy}
          onclick={() => void flow.retry()}
        >
          {t('lan.retry')}
        </Button>
      </div>
    {/if}
  {/snippet}
</SettingRow>

<style>
  .lan-failed {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-small);
    color: var(--bad);
  }
</style>
