<script lang="ts">
  import { onMount } from 'svelte';
  import { t } from '$lib/i18n';
  import Button from '$lib/components/Button.svelte';
  import { friendlyMessage } from '$lib/privacy/logic';
  import { realSubpageServices, type SubpageServices, type VmicStatusView } from './services';

  // 设置二级页·同传箱麦克风指引（票 32，主窗口 §4.6.4 / IA-4）：只有「还没装好 / 已安装」两态。
  // 不说「已接通」——产品读不到会议软件实际选了哪个麦克风；也不显示驱动名/设备 ID 等技术词。
  let { services = realSubpageServices }: { services?: SubpageServices } = $props();

  let status = $state<VmicStatusView | null>(null);
  let phase = $state<'loading' | 'ready' | 'failed'>('loading');
  let message = $state<string | null>(null);
  let acting = $state(false);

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

  async function run(action: () => Promise<void>) {
    message = null;
    acting = true;
    try {
      await action();
    } catch (e) {
      message = friendlyMessage(e);
    } finally {
      acting = false;
    }
  }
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

  {#if phase === 'failed'}
    <div class="flex flex-wrap items-center gap-2" data-testid="mic-guide-failed">
      <p role="alert" class="m-0 text-small" style="color: var(--bad)">{message ?? t('common.load_failed')}</p>
      <Button size="sm" onclick={() => void check()}>{t('common.retry')}</Button>
    </div>
  {:else if phase === 'loading'}
    <p class="m-0" style="color: var(--ink-2)" data-testid="mic-guide-loading">{t('common.loading')}</p>
  {:else if status?.installed}
    <div class="flex flex-col gap-2" data-testid="mic-guide-installed">
      <p class="m-0 text-title-sm font-semibold" data-testid="mic-guide-state">{t('settings.sub.mic.installed')}</p>
      <p class="m-0" data-testid="mic-guide-uncertain">{t('settings.sub.mic.uncertain')}</p>
      <p class="m-0" data-testid="mic-guide-guidance">{t('device.vmic.guidance')}</p>
      <div class="flex flex-wrap gap-2 pt-1">
        <Button size="sm" data-testid="mic-guide-open-settings" disabled={acting} onclick={() => void run(services.openSoundSettings)}>
          {t('selftest.btn.out_is_bh')}
        </Button>
        <Button size="sm" variant="secondary" data-testid="mic-guide-recheck" disabled={acting} onclick={() => void check()}>
          {t('preflight.rerun')}
        </Button>
      </div>
    </div>
  {:else}
    <div class="flex flex-col gap-2" data-testid="mic-guide-missing">
      <p class="m-0 text-title-sm font-semibold" data-testid="mic-guide-state">{t('settings.v3.virtual_mic.missing')}</p>
      <p class="m-0" data-testid="mic-guide-restart">{t('mic_guide.restart_cost')}</p>
      {#if status?.steps && status.steps.length > 0}
        <!-- 安装步骤按平台事实呈现（N-1172）：逐条列出，用户照着做；管理员密码在装之前就说明。 -->
        <div class="flex flex-col gap-1" data-testid="mic-guide-steps">
          <p class="m-0 text-body font-medium">{t('settings.sub.mic.steps_title')}</p>
          {#if status.needs_admin}
            <p class="m-0 text-small" style="color: var(--ink-2)" data-testid="mic-guide-steps-admin">{t('settings.sub.mic.steps_admin')}</p>
          {/if}
          <ol class="m-0 flex list-decimal flex-col gap-1 pl-5">
            {#each status.steps as step, i (i)}
              <li class="text-body" data-testid="mic-guide-step-{i}">{step}</li>
            {/each}
          </ol>
        </div>
      {/if}
      <div class="flex flex-wrap gap-2 pt-1">
        <Button size="sm" data-testid="mic-guide-install" disabled={acting} onclick={() => void run(services.openInstaller)}>
          {t('settings.v3.virtual_mic.install')}
        </Button>
      </div>
      <p class="m-0" data-testid="mic-guide-select-after">{t('settings.sub.mic.select_after_install')}</p>
    </div>
  {/if}

  {#if message && phase !== 'failed'}
    <p role="alert" class="m-0 text-small" style="color: var(--bad)" data-testid="mic-guide-message">{message}</p>
    <p class="m-0 text-small" style="color: var(--ink-2)" data-testid="mic-guide-next">{t('settings.sub.mic.install_failed_next')}</p>
  {/if}
</section>
