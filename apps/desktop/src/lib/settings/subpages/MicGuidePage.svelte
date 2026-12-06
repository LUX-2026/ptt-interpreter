<script lang="ts">
  // 设置二级页·同传箱麦克风（工单 21）：与向导第 2 步、状态行、横幅共用后端的四态快照。
  // 读不到设备 ≠ 没装；只有 `read_failed` 走重试，不伪装成安装引导。
  import { onMount } from 'svelte';
  import { t } from '$lib/i18n';
  import { friendlyMessage } from '$lib/privacy/logic';
  import VmicStatusBlock from '$lib/vmic/VmicStatusBlock.svelte';
  import VmicConfirmCard from '$lib/vmic/VmicConfirmCard.svelte';
  import type { VmicStatus } from '$lib/vmic/logic';
  import { realSubpageServices, type SubpageServices } from './services';

  let {
    services = realSubpageServices,
    focus = null,
  }: { services?: SubpageServices; focus?: string | null } = $props();

  let status = $state<VmicStatus | null>(null);
  let phase = $state<'loading' | 'ready' | 'failed'>('loading');
  let message = $state<string | null>(null);
  let acting = $state(false);
  /** 「以后再说」只收起本次，不写 ack；下次进入或装好后仍会提醒。 */
  let confirmDismissed = $state(false);

  async function check() {
    phase = 'loading';
    message = null;
    try {
      status = await services.virtualMicStatus();
      phase = 'ready';
    } catch (e) {
      message = friendlyMessage(e);
      phase = 'failed';
    }
  }
  onMount(check);

  async function run(action: () => Promise<VmicStatus | void>) {
    message = null;
    acting = true;
    try {
      const next = await action();
      if (next) status = next;
      else await check();
    } catch (e) {
      message = friendlyMessage(e);
    } finally {
      acting = false;
    }
  }

  const setTarget = (uid: string, name: string) =>
    void run(() => services.virtualMicSetTarget(uid, name));

  const acknowledge = () =>
    void run(() => services.virtualMicAcknowledge());
</script>

<section class="flex flex-col gap-4" aria-labelledby="mic-guide-title" data-testid="mic-guide-page">
  <h2 id="mic-guide-title" class="sr-only">{t('settings.v3.more.mic_guide')}</h2>

  <!-- 静态示意图：只意会“在会议软件里选麦克风”，不出现任何会议软件名称或界面截图 -->
  <figure class="m-0 flex flex-col items-center gap-2" data-testid="mic-guide-figure">
    <svg
      viewBox="0 0 320 140"
      role="img"
      aria-label={t('settings.sub.mic.figure_alt')}
      class="h-auto w-full max-w-[420px] rounded-[var(--radius)] border border-[var(--line)] bg-[var(--surface)]"
      data-testid="mic-guide-illustration"
    >
      <rect x="18" y="16" width="284" height="108" rx="10" fill="var(--surface-2)" stroke="var(--line)" />
      <rect x="18" y="16" width="284" height="22" rx="10" fill="var(--line)" opacity="0.35" />
      <circle cx="32" cy="27" r="3" fill="var(--ink-2)" />
      <circle cx="42" cy="27" r="3" fill="var(--ink-2)" />
      <rect x="34" y="54" width="104" height="10" rx="5" fill="var(--ink-2)" opacity="0.5" />
      <rect x="34" y="74" width="132" height="10" rx="5" fill="var(--ink-2)" opacity="0.3" />
      <rect x="34" y="94" width="86" height="10" rx="5" fill="var(--ink-2)" opacity="0.3" />
      <rect x="180" y="52" width="106" height="52" rx="8" fill="var(--accent-soft)" stroke="var(--accent)" />
      <text x="192" y="72" font-size="10" fill="var(--ink-2)">{t('settings.sub.mic.figure_label')}</text>
      <text x="192" y="90" font-size="11" font-weight="600" fill="var(--accent)">{t('settings.sub.mic.figure_device')}</text>
    </svg>
    <figcaption class="m-0 text-body" data-testid="mic-guide-why">{t('settings.sub.mic.why')}</figcaption>
  </figure>

  <VmicStatusBlock
    {status}
    {phase}
    message={phase === 'failed' ? message : null}
    busy={acting}
    {focus}
    showPickHint={!(status?.confirmation_pending && !confirmDismissed)}
    onRecheck={() => void check()}
    onInstall={() => void run(services.openInstaller)}
    onSetTarget={setTarget}
    onOpenSound={() => void run(services.openSoundSettings)}
    onRestartApp={() => void run(services.restartApp)}
  />

  {#if status?.confirmation_pending && !confirmDismissed}
    <VmicConfirmCard
      name={status.display_name}
      busy={acting}
      onAcknowledge={acknowledge}
      onDismiss={() => (confirmDismissed = true)}
    />
  {/if}

  {#if message && phase !== 'failed'}
    <p role="alert" class="m-0 text-small" style="color: var(--bad)" data-testid="mic-guide-message">{message}</p>
  {/if}
</section>
