<script lang="ts">
  import { onMount } from 'svelte';
  import { t, tf } from '$lib/i18n';
  import Button from '$lib/components/Button.svelte';
  import InlineConfirm from '$lib/components/InlineConfirm.svelte';
  import Segmented from '$lib/components/Segmented.svelte';
  import SelectField from '$lib/components/SelectField.svelte';
  import Switch from '$lib/components/Switch.svelte';
  import NumberField from '../NumberField.svelte';
  import Slider from '$lib/components/Slider.svelte';
  import { VOICE_RANGES } from '../ranges';
  import ChevronRight from '@lucide/svelte/icons/chevron-right';
  import { getPath, getString } from '../logic';
  import { realSubpageServices, type VmicStatusView } from '../subpages/services';
  import type { ConfigView, PatchFn } from '../types';
  import SettingRow from '../SettingRow.svelte';
  import LanCaptionsSettingsRow from '$lib/lan-captions/LanCaptionsSettingsRow.svelte';
  import AppScopeRow from './AppScopeRow.svelte';
  import SettingsGroupSection from './SettingsGroupSection.svelte';

  // 组三「更多」（主窗口 §4.5）：7 个入口（6 个二级页 + 1 个快捷键跳转）+ 5 个就地设置 + 同网络看字幕，共 13 行
  //（「只翻译这些应用」按平台能力另计，显示时 14 行）。
  // 票 25：「常用方案」恢复为二级页入口（内置常用方案条 + 场景管理，见 ScenesPage）。
  // N-1179：「快捷键」不再独立成页，跳到高级设置·快捷键标签（热键录入只剩一处）。
  // A6（2026-11-28）：新增「只翻译这些应用」，仅平台支持按应用采集时显示（AppScopeRow 内按 platform_caps 判）。
  let {
    view,
    ready,
    patch,
    onNavigate,
    virtualMicStatus = () => realSubpageServices.virtualMicStatus(),
    virtualMicSetTarget = (uid, name) => realSubpageServices.virtualMicSetTarget(uid, name),
  }: {
    view: ConfigView | null;
    ready: boolean;
    patch: PatchFn;
    onNavigate?: (route: string) => void;
    /** 虚拟麦真实探测（测试可注入）：与设备状态页 / 麦克风指引同源，`devices.virtual_mic` 只是选中的设备名。 */
    virtualMicStatus?: () => Promise<VmicStatusView>;
    /** 选另一台虚拟麦：走后端同一套 uid 解析与物理输出拦截。 */
    virtualMicSetTarget?: (uid: string, name: string) => Promise<VmicStatusView>;
  } = $props();

  const disabled = $derived(!ready);
  const ENTRIES = [
    { id: 'scenes', title: 'settings.v3.more.scenes', route: 'settings/sub/scenes' },
    { id: 'terms', title: 'settings.v3.more.terms', route: 'settings/sub/terms' },
    { id: 'phrases', title: 'settings.v3.more.phrases', route: 'settings/sub/phrases' },
    { id: 'models', title: 'settings.v3.more.models', route: 'settings/sub/models' },
    { id: 'shortcuts', title: 'settings.v3.more.shortcuts', route: 'settings/adv/keys' },
    { id: 'advanced', title: 'settings.v3.more.advanced', route: 'settings/adv' },
    { id: 'mic-guide', title: 'settings.v3.more.mic_guide', route: 'settings/sub/mic-guide' },
    { id: 'about', title: 'settings.v3.more.about', route: 'settings/sub/about' },
  ] as const;

  // ---- 同传箱麦克风（真实设备探测 + 设备选择）----
  let micPhase = $state<'loading' | 'ready' | 'failed'>('loading');
  let micStatus = $state<VmicStatusView | null>(null);

  async function checkVirtualMic(): Promise<void> {
    micPhase = 'loading';
    try {
      micStatus = await virtualMicStatus();
      micPhase = 'ready';
    } catch {
      micStatus = null;
      micPhase = 'failed';
    }
  }

  onMount(() => {
    void checkVirtualMic();
  });
  const micName = $derived(getString(view, 'devices.virtual_mic'));
  // 唯一判断来自后端四态：只有 `ready` 才算装好；`device_on_disk`/读失败都不冒充。
  const installed = $derived(micPhase === 'ready' && micStatus?.state === 'ready');
  const micOptions = $derived.by(() =>
    (micStatus?.devices ?? []).map((d) => ({
      value: d.uid || d.name,
      label: d.known_virtual ? `${d.name} · ${t('vmic.device.virtual')}` : d.name,
    })),
  );
  let micError = $state<string | null>(null);
  async function pickMic(value: string) {
    micError = null;
    const d = micStatus?.devices.find((x) => (x.uid || x.name) === value);
    if (!d) return;
    if (!d.known_virtual) {
      micError = t('vmic.device.physical_blocked');
      return;
    }
    try {
      micStatus = await virtualMicSetTarget(d.uid, d.name);
    } catch {
      micError = t('vmic.selected_missing');
    }
  }

  // ---- 朗读（票 23）：语速 / 追赶倍率 / 跳过旧句收拢到同一小节 ----
  function num(path: string, fallback: number): number {
    const v = getPath(view, path);
    return typeof v === 'number' ? v : fallback;
  }
  // 语速界面 0.8–1.3、步长 0.05；库里超出区间的旧值夹进区间显示，拖动中只改草稿、松手才写盘。
  const speed = $derived(Math.min(1.3, Math.max(0.8, num('voice.speed', 1))));
  let speedDraft = $state<number | null>(null);
  const speedShown = $derived(speedDraft ?? speed);
  const skipOld = $derived(getPath(view, 'voice.catchup.skip_to_latest') !== false);

  // ---- 性能（票面口径：1 行，含两项设置 + 恢复推荐）----
  const share = $derived((getPath(view, 'perf.asr_share') as string) ?? 'auto');
  const idleMin = $derived(Number(getPath(view, 'perf.idle_unload_min') ?? 10));
  let restoreAsk = $state(false);

  function toggleIdle(on: boolean) {
    void patch('perf.idle_unload_min', on ? 10 : 0, 'set-more-perf');
  }
  function restorePerf() {
    restoreAsk = false;
    void patch('perf', { asr_share: 'auto', idle_unload_min: 10 }, 'set-more-perf');
  }
</script>

<SettingsGroupSection title={t('settings.v3.group.more')} testid="settings-group-more" id="sec-more">
  {#each ENTRIES as entry (entry.id)}
    <SettingRow title={t(entry.title)} testid={`set-more-entry-${entry.id}`}>
      <Button
        size="sm"
        variant="ghost"
        data-testid={`set-more-entry-${entry.id}-go`}
        aria-label={tf('settings.v3.entry.aria', { name: t(entry.title) })}
        onclick={() => onNavigate?.(entry.route)}
      >
        <ChevronRight size={16} aria-hidden="true" />
      </Button>
    </SettingRow>
  {/each}

  <!-- 票 A6：只翻译这些应用（按应用采集系统声音）；平台不支持时整行不显示。 -->
  <AppScopeRow {view} {ready} {patch} />

  <SettingRow title={t('settings.v3.row.virtual_mic')} testid="set-more-mic" path="devices.virtual_mic,devices.virtual_mic_uid">
    {#if micPhase === 'loading'}
      <span class="text-small" style="color: var(--ink-2)" data-testid="set-more-mic-loading">{t('common.loading')}</span>
    {:else if micPhase === 'failed'}
      <span class="text-small" style="color: var(--ink-2)" data-testid="set-more-mic-unknown">{t('settings.v3.virtual_mic.unknown')}</span>
      <Button size="sm" variant="secondary" data-testid="set-more-mic-recheck" onclick={() => void checkVirtualMic()}>{t('common.retry')}</Button>
    {:else if !installed}
      <span class="text-small" style="color: var(--ink-2)" data-testid="set-more-mic-missing">{t('settings.v3.virtual_mic.missing')}</span>
      <Button size="sm" variant="secondary" data-testid="set-more-mic-install" onclick={() => onNavigate?.('settings/sub/mic-guide')}>{t('settings.v3.virtual_mic.install')}</Button>
    {:else}
      <SelectField
        class="w-56"
        aria-label={t('settings.v3.row.virtual_mic')}
        data-testid="set-more-mic-select"
        disabled={disabled}
        value={micName}
        options={micOptions}
        onchange={(e) => void pickMic(e.currentTarget.value)}
      />
      {#if micError}
        <span class="text-small" style="color: var(--bad)" role="alert" data-testid="set-more-mic-error">{micError}</span>
      {/if}
    {/if}
  </SettingRow>

  <!-- 票 23：朗读小节（主窗口 §4.5）——语速 / 追赶倍率 / 跳过旧句，原「声音页」的消费者归到此处。 -->
  <div data-testid="set-more-readaloud">
    <div class="border-b border-[var(--line)] pb-1 pt-3 text-small font-medium" style="color: var(--ink-2)">
      {t('settings.v3.more.readaloud')}
    </div>

    <SettingRow title={t('settings.voice.speed.row')} description={t('settings.voice.speed.desc')} testid="set-voice-speed" path="voice.speed" applies="next">
      <div class="flex w-full min-w-[200px] max-w-xs items-center gap-3">
        <Slider
          label={t('settings.voice.speed.row')}
          hideLabel
          min={0.8}
          max={1.3}
          step={0.05}
          value={speedShown}
          format={(v: number) => `${v.toFixed(2)}×`}
          disabled={disabled}
          onchange={(v: number) => (speedDraft = v)}
          oncommit={(v: number) => {
            speedDraft = null;
            void patch('voice.speed', Math.round(v * 100) / 100, 'set-voice-speed');
          }}
          data-testid="set-voice-speed-slider"
        />
      </div>
    </SettingRow>

    <SettingRow
      title={t('settings.voice.catchup.row')}
      description={t('settings.voice.catchup.desc')}
      testid="set-voice-catchup-rate"
      path="voice.catchup.max_rate"
      applies="next"
    >
      <NumberField
        value={num('voice.catchup.max_rate', 1.3)}
        min={VOICE_RANGES.catchupMaxRate.minimum}
        max={VOICE_RANGES.catchupMaxRate.maximum}
        step={0.05}
        integer={false}
        testid="set-voice-catchup-rate-input"
        ariaLabelledby="lbl-set-voice-catchup-rate"
        {disabled}
        onSave={(n) => (n === null || n === num('voice.catchup.max_rate', 1.3) ? undefined : patch('voice.catchup.max_rate', n, 'set-voice-catchup-rate'))}
      />
    </SettingRow>

    <SettingRow title={t('settings.v3.row.skip_old')} testid="set-more-skip-old" path="voice.catchup.skip_to_latest" applies="next">
      <Switch
        label={t('settings.v3.row.skip_old')}
        controlled
        checked={skipOld}
        {disabled}
        data-testid="set-more-skip-old-switch"
        onchange={(v) => void patch('voice.catchup.skip_to_latest', v, 'set-more-skip-old')}
      />
    </SettingRow>
  </div>

  <!-- 主窗口 §4.8：省内存模式 / 空闲时释放只在开始会议时快照，下一场会议生效（会中不换识别槽）。 -->
  <SettingRow
    title={t('settings.v3.row.perf')}
    testid="set-more-perf"
    path="perf.asr_share,perf.idle_unload_min"
    applies="session"
  >
    <div class="flex w-full max-w-xl flex-col items-end gap-3">
      <div class="flex flex-wrap items-center justify-end gap-2">
        <span class="text-small" style="color: var(--ink-2)">{t('settings.v3.perf.share')}</span>
        <Segmented
          label={t('settings.v3.perf.share')}
          options={[
            { value: 'auto', label: t('settings.v3.perf.share.auto') },
            { value: 'on', label: t('settings.v3.perf.share.on') },
            { value: 'off', label: t('settings.v3.perf.share.off') },
          ]}
          value={share}
          onchange={(v) => void patch('perf.asr_share', v, 'set-more-perf')}
          {...{ 'data-testid': 'set-more-perf-share', disabled }}
        />
      </div>
      <div class="flex flex-wrap items-center justify-end gap-2">
        <span class="text-small" style="color: var(--ink-2)">{t('settings.v3.perf.idle')}</span>
        <Switch
          label={t('settings.v3.perf.idle')}
          controlled
          checked={idleMin > 0}
          {disabled}
          data-testid="set-more-perf-idle-switch"
          onchange={toggleIdle}
        />
      </div>
      {#if restoreAsk}
        <InlineConfirm
          prompt={t('settings.v3.perf.restore.prompt')}
          confirmLabel={t('settings.v3.perf.restore.yes')}
          cancelLabel={t('settings.v3.perf.restore.no')}
          onconfirm={restorePerf}
          oncancel={() => (restoreAsk = false)}
        />
      {:else}
        <Button size="sm" variant="secondary" data-testid="set-more-perf-restore" {disabled} onclick={() => (restoreAsk = true)}>
          {t('settings.v3.perf.restore')}
        </Button>
      {/if}
    </div>
  </SettingRow>

  <!-- 票 09：同网络看字幕（ADR-0022）在「更多」最末；开态在同一行下方就地展开地址与二维码。 -->
  <LanCaptionsSettingsRow />
</SettingsGroupSection>
