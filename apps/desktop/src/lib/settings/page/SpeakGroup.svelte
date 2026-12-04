<script lang="ts">
  import { onMount } from 'svelte';
  import { t, tf } from '$lib/i18n';
  import { commands } from '$lib/bindings';
  import Switch from '$lib/components/Switch.svelte';
  import Segmented from '$lib/components/Segmented.svelte';
  import SelectField from '$lib/components/SelectField.svelte';
  import VmicMissingNotice from '$lib/speak/VmicMissingNotice.svelte';
  import { displayHotkey } from '../hotkeys/rules';
  import { getPath, getString } from '../logic';
  import { realAutoServices } from '../perf/services';
  import type { AutoDevices } from '../perf/types';
  import type { ConfigView, PatchFn, SpeakModeFn } from '../types';
  import SettingRow from '../SettingRow.svelte';
  import SettingsGroupSection from './SettingsGroupSection.svelte';

  // 组二「说话方式」（主窗口 §4.4）：默认原声直通说明 / 发言方式三态（关闭 / 按住说话 / 一直说）/
  // 发送前确认 / 这几种先问我（总开关 + 五条规则）/ 热键自动开运行（默认关）。
  // 发言方式与首页、面板读写同一份 `speak.mode`（N-1164）；三态是唯一入口，不再用「一直说」布尔掩盖 hold。
  let {
    view,
    ready,
    patch,
    onSpeakMode,
    speakModeBlocked = false,
    devicesService = realAutoServices,
  }: {
    view: ConfigView | null;
    ready: boolean;
    patch: PatchFn;
    onSpeakMode?: SpeakModeFn;
    speakModeBlocked?: boolean;
    /** 设备候选与自听守卫（测试可注入）。 */
    devicesService?: Pick<typeof realAutoServices, 'devices'>;
  } = $props();

  const disabled = $derived(!ready);
  const mode = $derived(getString(view, 'speak.mode', 'off'));
  const confirmOn = $derived(getPath(view, 'speak.confirm') !== false);
  // 总开关（speak.auto_send_guard）是一键全关；五条规则各自有键（speak.guard.*，N-1109）。
  const guardMaster = $derived(getPath(view, 'speak.auto_send_guard') !== false);
  const autoOpenRun = $derived(getPath(view, 'hotkeys.auto_open_run') === true);
  const passthrough = $derived(getString(view, 'speak.passthrough', 'auto'));
  const passthroughOptions = $derived([
    { value: 'auto', label: t('passthrough.auto_label') },
    { value: 'on', label: t('passthrough.mode.on') },
    { value: 'off', label: t('passthrough.mode.off') },
  ]);

  // 自我监听（票 23，N-1166 沿用）：后端按「实际播放目标是否耳机类」给守卫结果；
  // 外放/没有可用输出时置灰并写一行原因，开关按落地值显示（置灰时不冒充「已开」）。
  let devices = $state<AutoDevices | null>(null);
  let devicesLoaded = $state(false);
  onMount(() => {
    void (async () => {
      try {
        devices = (await devicesService.devices?.()) ?? null;
      } catch {
        devices = null;
      }
      devicesLoaded = true;
    })();
  });
  const monitorAllowed = $derived(devices?.selfMonitor?.allowed ?? false);
  const monitorNote = $derived(
    !devicesLoaded
      ? null
      : !devices
        ? t('settings.voice.monitor.devices_failed')
        : !monitorAllowed
          ? t(devices?.selfMonitor?.reason === 'output_speaker' ? 'settings.voice.monitor.speaker' : 'settings.voice.monitor.unavailable')
          : null,
  );
  const selfMonitorOn = $derived(monitorAllowed && getPath(view, 'speak.self_monitor') !== false);

  const holdKey = $derived.by(() => {
    const spec = getString(view, 'hotkeys.hold', 'Ctrl+Alt+Return');
    return spec === '' ? '—' : displayHotkey(spec);
  });

  /** 三态：关闭 / 按住说话 / 一直说（N-1164）。 */
  const modeOptions = $derived([
    { value: 'off' as const, label: t('settings.v3.speak_mode.off') },
    { value: 'hold' as const, label: t('settings.v3.speak_mode.hold') },
    { value: 'auto' as const, label: t('settings.v3.speak_mode.auto') },
  ]);

  function setMode(next: 'off' | 'hold' | 'auto'): void {
    void (onSpeakMode ? onSpeakMode(next, 'set-speak-mode') : patch('speak.mode', next, 'set-speak-mode'));
  }

  /** 打开同传箱麦克风指引（与面板「去安装」同一落点）。 */
  function installVirtualMic(): void {
    void commands.quickRun('cmd.window.vmic', null).catch(() => {});
  }

  // 主窗口 §4.4：五条规则默认全开、可单条关；组标题右侧总开关「任一条开 → 开；关 → 五条全关」。
  // 五条规则都在同一行（`set-speak-guard`）里，保存状态也归到这一行；rule.id 只作开关自身 testid。
  const RULES = [
    { label: 'settings.v3.guard.number', key: 'number', id: 'set-speak-guard-rule-0' },
    { label: 'settings.v3.guard.long', key: 'length_ratio', id: 'set-speak-guard-rule-1' },
    { label: 'settings.v3.guard.low_conf', key: 'low_confidence', id: 'set-speak-guard-rule-2' },
    { label: 'settings.v3.guard.crosstalk', key: 'cross_talk', id: 'set-speak-guard-rule-3' },
    { label: 'settings.v3.guard.lang', key: 'lang_mismatch', id: 'set-speak-guard-rule-4' },
  ] as const;

  const rulesOn = $derived(RULES.map((r) => getPath(view, `speak.guard.${r.key}`) !== false));
  const guardOn = $derived(guardMaster && rulesOn.some(Boolean));
  const allRulesOn = Object.fromEntries(RULES.map((r) => [r.key, true]));

  // 票 08：总开关 + 五条规则合并成一次补丁、一次等待——避免并发写导致「已保存」只反映最后一条。
  function setGuardMaster(v: boolean) {
    if (v) {
      void patch('speak', { auto_send_guard: true, guard: allRulesOn }, 'set-speak-guard');
    } else {
      void patch('speak', { auto_send_guard: false }, 'set-speak-guard');
    }
  }

  function setGuardRule(i: number, v: boolean) {
    const r = RULES[i];
    if (!r) return;
    // 任一条开 → 总开关开（spec §4.4），与规则值在同一次写入里落盘。
    const next = v ? { auto_send_guard: true, guard: { [r.key]: true } } : { guard: { [r.key]: false } };
    void patch('speak', next, 'set-speak-guard');
  }
</script>

<SettingsGroupSection title={t('settings.v3.group.speak')} testid="settings-group-speak">
  <SettingRow title={t('settings.v3.row.baseline')} testid="set-speak-baseline" />

  <!-- 票 23：发言直通（speak.passthrough）三态，各写一句后果；auto 缺省与后端一致。 -->
  <SettingRow
    title={t('passthrough.label')}
    description={t('settings.v3.passthrough.desc')}
    testid="set-speak-passthrough"
    path="speak.passthrough"
  >
    <SelectField
      class="w-44"
      aria-label={t('passthrough.label')}
      data-testid="set-speak-passthrough-select"
      {disabled}
      value={passthrough}
      options={passthroughOptions}
      onchange={(e) => void patch('speak.passthrough', e.currentTarget.value, 'set-speak-passthrough')}
    />
  </SettingRow>

  <SettingRow
    title={t('settings.v3.row.speak_mode')}
    description={mode === 'hold' ? tf('settings.v3.hold.key', { key: holdKey }) : mode === 'auto' ? t('home.speak.auto_reason') : ''}
    testid="set-speak-mode"
    path="speak.mode"
    applies="next"
  >
    <Segmented
      label={t('settings.v3.row.speak_mode')}
      value={mode as 'off' | 'hold' | 'auto'}
      options={[...modeOptions]}
      data-testid="set-speak-mode-seg"
      disabled={disabled}
      onchange={(v) => setMode(v)}
    />
  </SettingRow>
  {#if speakModeBlocked}
    <VmicMissingNotice testid="set-speak-mode-blocked" onInstall={installVirtualMic} />
  {/if}

  <SettingRow title={t('settings.v3.row.confirm')} testid="set-speak-confirm" path="speak.confirm" applies="next">
    <Switch
      label={t('settings.v3.row.confirm')}
      controlled
      checked={confirmOn}
      {disabled}
      data-testid="set-speak-confirm-switch"
      onchange={(v) => void patch('speak.confirm', v, 'set-speak-confirm')}
    />
  </SettingRow>

  <!-- 票 23：自我监听（speak.self_monitor）进「说话方式」；外放/无耳机输出时置灰并写原因。 -->
  <SettingRow title={t('settings.voice.monitor.row')} testid="set-speak-self-monitor" path="speak.self_monitor">
    {#snippet descriptionSnippet()}
      <span class="block">{t('settings.voice.monitor.desc')}</span>
      {#if monitorNote}
        <span class="block" data-testid="set-speak-self-monitor-note">{monitorNote}</span>
      {/if}
    {/snippet}
    <Switch
      label={t('settings.voice.monitor.row')}
      controlled
      checked={selfMonitorOn}
      disabled={disabled || !monitorAllowed}
      data-testid="set-speak-self-monitor-switch"
      onchange={(v) => void patch('speak.self_monitor', v, 'set-speak-self-monitor')}
    />
  </SettingRow>

  <SettingRow title={t('settings.v3.row.guard')} testid="set-speak-guard" path="speak.auto_send_guard" applies="next">
    <div class="flex flex-col items-end gap-2">
      <Switch
        label={t('settings.v3.row.guard')}
        controlled
        checked={guardOn}
        {disabled}
        data-testid="set-speak-guard-switch"
        onchange={setGuardMaster}
      />
      <div class="flex flex-wrap items-center justify-end gap-x-4 gap-y-1">
        {#each RULES as rule, i (rule.key)}
          <span class="flex items-center gap-1.5">
            <span class="text-small" style="color: var(--ink-2)">{t(rule.label)}</span>
            <Switch
              label={t(rule.label)}
              controlled
              checked={guardOn && rulesOn[i]}
              {disabled}
              data-testid={rule.id}
              onchange={(v) => setGuardRule(i, v)}
            />
          </span>
        {/each}
      </div>
    </div>
  </SettingRow>

  <SettingRow
    title={t('settings.v3.row.auto_open_run')}
    description={t('settings.hotkeys.auto_open_run.desc')}
    testid="set-speak-auto-open-run"
    path="hotkeys.auto_open_run"
  >
    <Switch
      label={t('settings.v3.row.auto_open_run')}
      controlled
      checked={autoOpenRun}
      {disabled}
      data-testid="set-speak-auto-open-run-switch"
      onchange={(v) => void patch('hotkeys.auto_open_run', v, 'set-speak-auto-open-run')}
    />
  </SettingRow>
</SettingsGroupSection>
