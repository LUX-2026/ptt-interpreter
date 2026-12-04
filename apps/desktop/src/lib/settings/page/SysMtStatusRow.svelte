<script lang="ts">
  import { onDestroy } from 'svelte';
  import { t, tf, type MessageKey } from '$lib/i18n';
  import Alert from '$lib/components/Alert.svelte';
  import Button from '$lib/components/Button.svelte';
  import SettingRow from '../SettingRow.svelte';
  import type { AiServices, SystemMtStatusDto } from '../ai/types';
  import { realAiServices } from '../ai/services';

  // 系统翻译 · 语言包状态（主窗口 §4.3 / 文案 319–334）：选「系统翻译」后出现在服务商行下方。
  // 三态（已装好 / 还没下载 · 约 1.2 GB / 这台电脑不支持）；两个方向状态不同时补一行方向说明。
  // 「下载语言包」会弹出 macOS 系统确认窗，程序不能代点；四结果都要有可见反馈。
  let {
    services = realAiServices,
    langPair = undefined,
  }: {
    services?: AiServices;
    /** 当前语言对（`mine>peer`）：变化时重新读语言包状态。 */
    langPair?: string;
  } = $props();

  let sysmt = $state<SystemMtStatusDto | null>(null);
  let checking = $state(false);
  let error = $state<string | null>(null);
  let busy = $state(false);
  let outcome = $state<'installed' | 'cancelled' | 'unsupported' | 'failed' | null>(null);
  let postError = $state<string | null>(null);
  let seq = 0;
  let alive = true;
  // 回到本窗口（终端 / 系统设置装完语言包）时静默重读，不沿用旧状态。
  const onReturn = () => {
    if (!busy) void load();
  };
  const onVisible = () => {
    if (document.visibilityState === 'visible') onReturn();
  };
  onDestroy(() => {
    alive = false;
    seq += 1;
    window.removeEventListener('focus', onReturn);
    document.removeEventListener('visibilitychange', onVisible);
  });

  const shortLabel = (state: string): string => t(`settings.ai.sysmt.short.${state}` as MessageKey);
  // 语言包按方向判定：两个方向状态不同时，分别写清发言/旁听，避免「设置说已装好、旁听却报缺包」。
  const detail = $derived(
    sysmt && sysmt.forward_state !== sysmt.reverse_state
      ? tf('settings.ai.sysmt.direction_detail', {
          speak: shortLabel(sysmt.forward_state),
          listen: shortLabel(sysmt.reverse_state),
        })
      : null,
  );
  // 下载失败时状态行改为「语言包没装好」，避免和下方失败句各说一遍「还没下载」。
  const title = $derived(
    sysmt
      ? outcome === 'failed' && sysmt.state === 'supported'
        ? t('settings.ai.sysmt.status.failed')
        : t(`settings.ai.sysmt.status.${sysmt.state}` as MessageKey)
      : '',
  );

  async function load() {
    const my = ++seq;
    checking = true;
    error = null;
    try {
      const st = await services.systemMtStatus();
      if (alive && my === seq) sysmt = st;
    } catch {
      if (alive && my === seq) {
        sysmt = null;
        error = t('settings.ai.sysmt.status_failed');
      }
    } finally {
      if (alive && my === seq) checking = false;
    }
  }

  $effect(() => {
    // 读 langPair 建立依赖：语言对变化 → 重读状态；查询本身由后端按当前配置决定方向。
    void langPair;
    void load();
    window.addEventListener('focus', onReturn);
    document.addEventListener('visibilitychange', onVisible);
    return () => {
      window.removeEventListener('focus', onReturn);
      document.removeEventListener('visibilitychange', onVisible);
    };
  });

  /** 「换翻译方式」：把用户带回本组上面的服务商下拉。 */
  function switchProvider() {
    const el = document.getElementById('set-lang-provider-select') as HTMLSelectElement | null;
    if (!el) return;
    el.scrollIntoView?.({ block: 'nearest' });
    el.focus();
    try {
      (el as HTMLSelectElement & { showPicker?: () => void }).showPicker?.();
    } catch {
      /* 浏览器不允许程序展开时，聚焦已把用户带回下拉。 */
    }
  }

  /** 下载语言包：由 macOS 系统窗口确认；四结果（已装/取消/不支持/失败）都要有可见反馈。 */
  async function download() {
    if (busy || sysmt?.state !== 'supported') return;
    postError = null;
    outcome = null;
    error = null;
    busy = true;
    const my = ++seq;
    try {
      // 点下载前重查真实状态：语言包可能已在系统后台装好 / 激活，不能再走一遍「下载」。
      const fresh = await services.systemMtStatus();
      if (!alive || my !== seq) return;
      if (fresh.state !== 'supported') {
        sysmt = fresh;
        outcome = fresh.state === 'installed' ? 'installed' : null;
        return;
      }
      const r = await services.systemMtPrepare();
      if (!alive || my !== seq) return;
      sysmt = r.state;
      outcome = r.outcome === 'installed' || r.outcome === 'cancelled' || r.outcome === 'unsupported' || r.outcome === 'failed'
        ? r.outcome
        : 'failed';
    } catch (e) {
      if (!alive || my !== seq) return;
      const detailCode = e && typeof e === 'object' && 'dto' in e ? (e as { dto?: { detail?: string } }).dto?.detail : null;
      if (detailCode === 'rejected:system_mt_busy') {
        postError = t('settings.ai.sysmt.busy');
      } else {
        error = t('settings.ai.sysmt.outcome.failed');
        outcome = 'failed';
      }
    } finally {
      if (alive && my === seq) busy = false;
    }
  }
</script>

<div class="flex flex-col gap-2" data-testid="set-lang-sysmt">
  <SettingRow title={t('settings.v3.row.sysmt_status')} testid="set-lang-sysmt-status">
    {#snippet descriptionSnippet()}
      {#if checking && !sysmt}
        <span data-testid="set-lang-sysmt-checking">{t('settings.ai.sysmt.status.checking')}</span>
      {:else if sysmt}
        <span class="font-medium" data-testid="set-lang-sysmt-state" data-state={sysmt.state}>{title}</span>
        {#if detail}
          <span class="block" data-testid="set-lang-sysmt-directions">{detail}</span>
        {/if}
      {:else}
        <span style="color: var(--danger-ink)" data-testid="set-lang-sysmt-status-failed">{error ?? t('settings.ai.sysmt.status_failed')}</span>
      {/if}
    {/snippet}
    {#if sysmt?.state === 'supported'}
      <Button size="sm" variant="secondary" data-testid="set-lang-sysmt-download" disabled={busy} loading={busy} onclick={download}>
        {t('settings.ai.sysmt.download')}
      </Button>
    {:else if sysmt?.state === 'unsupported'}
      <Button size="sm" variant="secondary" data-testid="set-lang-sysmt-switch-provider" onclick={switchProvider}>
        {t('settings.ai.sysmt.switch_provider')}
      </Button>
    {:else if !checking && !sysmt}
      <Button size="sm" variant="secondary" data-testid="set-lang-sysmt-retry" onclick={load}>{t('common.retry')}</Button>
    {/if}
  </SettingRow>
  {#if sysmt?.state === 'supported'}
    <p class="m-0 px-1 text-small" style="color: var(--ink-2)" data-testid="set-lang-sysmt-note" data-waiting={busy}>
      {busy ? t('settings.ai.sysmt.waiting_note') : t('settings.ai.sysmt.download_note')}
    </p>
  {/if}
  {#if postError}
    <Alert tone="warn" data-testid="set-lang-sysmt-busy">{postError}</Alert>
  {/if}
  {#if outcome}
    <Alert
      tone={outcome === 'installed' ? 'ok' : outcome === 'cancelled' ? 'info' : 'bad'}
      role="status"
      data-testid="set-lang-sysmt-outcome"
      data-outcome={outcome}
    >{t(`settings.ai.sysmt.outcome.${outcome}` as MessageKey)}</Alert>
  {/if}
</div>
