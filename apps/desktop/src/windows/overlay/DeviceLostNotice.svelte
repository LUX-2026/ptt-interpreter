<script lang="ts">
  // 固定区上方的设备提示（字幕窗 §4 `device-lost`、§6、§12）：会中正在用的麦克风被拔掉 / 系统输入被切走时，
  // 就地一行「麦克风断了」+「去设置」；可用设备回来或用户点「去设置」后消失。不挡字幕、不参与发言流程。
  // 事件唯一来源 `device_changed`（Rust 侧策略不变：应用内可见时不发系统通知）。
  import { onMount } from 'svelte';
  import { t } from '$lib/i18n';
  import {
    deviceLostStep,
    initialDeviceLost,
    openSystemSoundSettings,
    tauriDeviceChangedFeed,
    type DeviceChangedFeed,
  } from './deviceLost';

  let {
    feed = tauriDeviceChangedFeed,
    onOpenSettings = openSystemSoundSettings,
  }: {
    feed?: DeviceChangedFeed;
    onOpenSettings?: () => void;
  } = $props();

  let tracker = $state({ ...initialDeviceLost });

  function goSettings(): void {
    tracker = { ...tracker, visible: false };
    onOpenSettings();
  }

  onMount(() => {
    let off: (() => void) | null = null;
    let alive = true;
    void feed
      .listen((d) => {
        tracker = deviceLostStep(tracker, d);
      })
      .then((u) => {
        if (alive) off = u;
        else u();
      })
      .catch(() => {});
    return () => {
      alive = false;
      off?.();
    };
  });
</script>

{#if tracker.visible}
  <div class="device-lost" data-testid="device-lost" role="status">
    <span class="text">{t('overlay.device_lost.fact')}</span>
    <button type="button" class="act" data-testid="device-lost-settings" onclick={goSettings}>
      {t('overlay.device_lost.action')}
    </button>
  </div>
{/if}

<style>
  .device-lost {
    flex: none;
    display: flex;
    align-items: center;
    gap: var(--space-2);
    padding: 4px 10px;
    border-radius: var(--hud-r);
    background: var(--hud-warn-soft);
    color: var(--hud-ink);
    font-size: var(--hud-fs);
  }
  .text {
    flex: 1 1 auto;
    min-width: 0;
  }
  .act {
    flex: none;
    min-height: 0;
    height: 24px;
    padding: 0 10px;
    border: 1px solid var(--hud-line-strong);
    border-radius: var(--hud-r-sm);
    background: transparent !important;
    color: var(--hud-ink);
    font-size: var(--hud-fs);
    cursor: pointer;
  }
  .act:hover {
    background: var(--hud-hover) !important;
  }
  .act:focus-visible {
    outline: 2px solid var(--hud-ink);
    outline-offset: 1px;
  }
</style>
