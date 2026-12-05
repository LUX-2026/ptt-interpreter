<script lang="ts">
  // 快捷面板 · 设备组（票 47 / 票 07 / 快捷面板 §4.1.1）：输入 / 输出 / 中文声音 / 英文声音，与首页同源。
  // 运行关着仍可操作，组尾写「开运行后生效」；声音「更换」在原地展开该语言专属列表，不新开窗口。
  // 系统设备设反提醒（票 07）：与设备状态页同一判据、同一文案，会中打开面板也能看见并一键去改。
  import '../../styles/panel.css';
  import { t } from '$lib/i18n';
  import SelectField from '$lib/components/SelectField.svelte';
  import type { DeviceWarningDto } from '$lib/bindings';
  import { deriveDeviceWarnings } from '$lib/status/deviceChecks';
  import Group from './Group.svelte';
  import { deviceHintVisible } from './panel-model';
  import VoiceSlots from './VoiceSlots.svelte';

  let {
    runEnabled,
    deviceTouched = false,
    inputName,
    outputName,
    inputs = [],
    outputs = [],
    mic = null,
    ttsOut = null,
    config = null,
    warnings = [],
    onSetInput,
    onSetOutput,
    onSetConfig,
    onPreviewVoice,
    onFixWarnings,
    onOpenModels,
    onTouched,
  }: {
    runEnabled: boolean;
    /** 运行关着时改过设备（组尾提示）。 */
    deviceTouched?: boolean;
    inputName: string;
    outputName: string;
    inputs?: { name: string; uid?: string }[];
    outputs?: { name: string; uid?: string }[];
    mic?: string | null;
    ttsOut?: string | null;
    /** 同一份配置（两槽从它解析实际在用的声音）。 */
    config?: Record<string, unknown> | null;
    /** 后端 `audio_devices_list.warnings`：只渲染明确判出的反常识组合，未知 code 丢弃。 */
    warnings?: readonly DeviceWarningDto[] | null;
    onSetInput: (name: string | null) => void;
    onSetOutput: (name: string | null) => void;
    /** 「打开声音设置」：只跳转，不替用户改设备；按提醒的动作串分别打开输出页/输入页。 */
    onFixWarnings?: (action: string) => void;
    /** 「用这个声音」写配置（中文槽 zh_*，英文槽 en_*，互不覆盖）。 */
    onSetConfig: (patch: Record<string, unknown>) => void;
    /** 试听（`voice_preview`，只进本机耳机）。 */
    onPreviewVoice: (args: { lang: 'zh' | 'en'; engine: string; voice: string | null }) => void;
    /** 深链到主窗口模型页「说出来」组（`models-speak`）。 */
    onOpenModels?: (anchor: string) => void;
    /** 运行关着时改了设备（组尾提示）；只在真正写入时调用。 */
    onTouched?: () => void;
  } = $props();

  const shownWarnings = $derived(deriveDeviceWarnings(warnings));
</script>

<Group id="device" title={t('panel.device.title')}>
  {#if shownWarnings.length > 0}
    <ul class="warnings" data-testid="panel-device-warnings">
      {#each shownWarnings as w (w.code)}
        <li class="warning" data-testid="panel-device-warning-{w.code}" data-warning={w.code}>
          <span>{w.text}</span>
          <button type="button" class="link panel-link" data-testid="panel-device-warning-fix-{w.code}" onclick={() => onFixWarnings?.(w.action.action)}>
            {w.action.label}
          </button>
        </li>
      {/each}
    </ul>
  {/if}
  <div class="row">
    <span class="label">{t('panel.device.input')}</span>
    <SelectField
      class="min-w-0 flex-1"
      size="sm"
      aria-label={t('panel.device.input')}
      data-testid="panel-device-input"
      value={mic ?? ''}
      onchange={(e) => onSetInput((e.currentTarget as HTMLSelectElement).value || null)}
    >
      <option value="">{t('panel.device.follow_input')}</option>
      {#each inputs as d (d.uid || d.name)}
        <option value={d.name}>{d.name}</option>
      {/each}
    </SelectField>
    <span class="sr-only" data-testid="panel-device-input-name">{inputName}</span>
  </div>

  <div class="row">
    <span class="label">{t('panel.device.output')}</span>
    <SelectField
      class="min-w-0 flex-1"
      size="sm"
      aria-label={t('panel.device.output')}
      data-testid="panel-device-output"
      value={ttsOut ?? ''}
      onchange={(e) => onSetOutput((e.currentTarget as HTMLSelectElement).value || null)}
    >
      <option value="">{t('panel.device.follow_output')}</option>
      {#each outputs as d (d.uid || d.name)}
        <option value={d.name}>{d.name}</option>
      {/each}
    </SelectField>
    <span class="sr-only" data-testid="panel-device-output-name">{outputName}</span>
  </div>

  <div class="voice">
    <VoiceSlots {config} onConfig={onSetConfig} onPreview={onPreviewVoice} {onTouched} {onOpenModels} />
  </div>

  {#if deviceHintVisible(runEnabled, deviceTouched)}
    <p class="hint" data-testid="panel-device-after-run">{t('panel.device.effective_after_run')}</p>
  {/if}
</Group>

<style>
  .row {
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: 28px;
  }

  .label {
    flex: none;
    color: var(--ink-2);
    font-size: var(--fs-small);
    min-width: 48px;
  }

  .voice {
    display: flex;
    flex-direction: column;
  }

  .warnings {
    display: flex;
    flex-direction: column;
    gap: 4px;
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .warning {
    display: flex;
    flex-direction: column;
    gap: 2px;
    color: var(--danger-ink);
    font-size: var(--fs-small);
    line-height: 1.45;
  }

  /* 命中区与皮肤在 styles/panel.css 的 .panel-link（票 18）；这里只留本组布局差异。 */
  .link {
    align-self: flex-start;
  }

  .hint {
    margin: 0;
    color: var(--ink-3);
    font-size: var(--fs-small);
  }

  .sr-only {
    position: absolute;
    width: 1px;
    height: 1px;
    margin: -1px;
    padding: 0;
    overflow: hidden;
    clip: rect(0 0 0 0);
    white-space: nowrap;
    border: 0;
  }
</style>
