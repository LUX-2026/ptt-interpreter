<script lang="ts">
  // 快捷面板 · 记组（票 47 / 快捷面板 §4.4）：记录与及时总结两个独立开关；记录中行内写「正在记录」。
  // 面板内不用红色表达记录（令牌 R4：红点只在菜单栏图标）。
  import Switch from '$lib/components/Switch.svelte';
  import { t } from '$lib/i18n';
  import Group from './Group.svelte';

  let {
    recording,
    minutesOn,
    onToggleRecord,
    onToggleMinutes,
  }: {
    recording: boolean;
    minutesOn: boolean;
    onToggleRecord: (on: boolean) => void;
    onToggleMinutes: (on: boolean) => void;
  } = $props();
</script>

<Group id="record" title={t('panel.record.title')}>
  <div class="row" data-testid="panel-record-row">
    <span class="label">{recording ? t('panel.record.stop') : t('panel.record.start')}</span>
    <span class="tail">
      {#if recording}
        <span class="status" data-testid="panel-record-status">{t('panel.record.status')}</span>
      {/if}
      <Switch
        checked={recording}
        controlled
        label={t('panel.record.switch_aria')}
        onchange={(v: boolean) => onToggleRecord(v)}
      />
    </span>
  </div>

  <div class="row" data-testid="panel-minutes-row">
    <span class="label">{minutesOn ? t('panel.minutes.close') : t('panel.minutes.open')}</span>
    <Switch
      checked={minutesOn}
      controlled
      label={t('panel.minutes.switch_aria')}
      onchange={(v: boolean) => onToggleMinutes(v)}
    />
  </div>
</Group>

<style>
  .row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    min-height: 28px;
  }

  .label {
    font-size: var(--fs-body);
  }

  .tail {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .status {
    color: var(--ink-2);
    font-size: var(--fs-small);
  }
</style>
