<script lang="ts">
  // Listen-source control (ADR-0023 / ticket A4; main window §2.5, quick panel §4.2): one copy
  // shared by the home listen group and the panel group, reading and writing the same
  // `link.listen.source` + `link.listen.room_mic` (red line 12: one control, one source of truth).
  // No local value: the host passes the config snapshot in and owns every write.
  import { t } from '$lib/i18n';
  import SelectField from '$lib/components/SelectField.svelte';
  import {
    onlySystemLeg,
    roomMicAvailable,
    type ListenSource,
    type ListenSourceView,
  } from './source';

  let {
    view,
    inputs = [],
    disabled = false,
    roomLegFailed = false,
    onSetSource,
    onSetRoomMic,
  }: {
    view: ListenSourceView;
    /** 本机输入设备（含 uid）；房间麦只按 UID 引用，不按名称回落。 */
    inputs?: readonly { readonly name: string; readonly uid?: string }[];
    /** 运行关着 / 面板整组置灰时只显示不响应（仍显示配置真值）。 */
    disabled?: boolean;
    /** `tray_state.room_leg.state === "failed"`（N-1293）：both 下房间腿运行时失效，行上写降级事实。 */
    roomLegFailed?: boolean;
    onSetSource: (next: ListenSource) => void;
    onSetRoomMic: (uid: string | null) => void;
  } = $props();

  const deviceOptions = $derived(
    inputs.filter((d): d is { name: string; uid: string } => typeof d.uid === 'string' && d.uid !== ''),
  );
  const roomMissing = $derived(view.roomMic !== null && !roomMicAvailable(view.roomMic, deviceOptions));
  const onlySystem = $derived(onlySystemLeg(view.source, view.roomMic, deviceOptions, roomLegFailed));
</script>

<div class="source" data-testid="listen-source" data-listen-source-row>
  <div class="row">
    <span class="label">{t('listen.source.label')}</span>
    <SelectField
      class="min-w-0 flex-1 max-w-64"
      aria-label={t('listen.source.label')}
      data-testid="listen-source-select"
      {disabled}
      value={view.source}
      onchange={(e) => onSetSource(e.currentTarget.value as ListenSource)}
    >
      <option value="system">{t('listen.source.system')}</option>
      <option value="room">{t('listen.source.room')}</option>
      <option value="both">{t('listen.source.both')}</option>
    </SelectField>
  </div>

  {#if view.source !== 'system'}
    <div class="row" data-testid="listen-room-mic-row">
      <span class="label">{t('listen.source.room_mic')}</span>
      <SelectField
        class="min-w-0 flex-1 max-w-64"
        aria-label={t('listen.source.room_mic_aria')}
        data-testid="listen-room-mic-select"
        {disabled}
        value={view.roomMic ?? ''}
        onchange={(e) => onSetRoomMic(e.currentTarget.value === '' ? null : e.currentTarget.value)}
      >
        <option value="">{t('listen.source.room_mic_unset')}</option>
        {#each deviceOptions as d (d.uid)}
          <option value={d.uid}>{d.name}</option>
        {/each}
        {#if roomMissing && view.roomMic}
          <option value={view.roomMic}>{t('listen.source.room_mic_unavailable')}</option>
        {/if}
      </SelectField>
    </div>
    {#if onlySystem}
      <p class="note" data-testid="listen-source-only-system">{t('listen.source.only_system')}</p>
    {/if}
  {/if}
</div>

<style>
  .source {
    display: flex;
    flex-direction: column;
    gap: 2px;
    border-radius: var(--radius-sm);
  }
  /* 错误出口落点：source.ts 运行时写 data-flash（≈2 秒）；全局属性选择器避开 Svelte 静态「未使用」误报。 */
  .source:global([data-flash='1']) {
    outline: 2px solid var(--focus-ring);
    outline-offset: 4px;
  }
  .row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    min-height: 28px;
  }
  .label {
    /* The panel can be as narrow as 280px: pin the label on one line and let the select take the rest (same as DeviceGroup). */
    flex: none;
    white-space: nowrap;
    font-size: var(--fs-body);
    color: var(--ink-2);
  }
  .note {
    margin: 2px 0 0;
    color: var(--ink-2);
    font-size: var(--fs-small);
  }
</style>
