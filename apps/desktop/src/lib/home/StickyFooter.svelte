<script lang="ts">
  import CirclePlay from '@lucide/svelte/icons/circle-play';
  import OctagonX from '@lucide/svelte/icons/octagon-x';
  import Button from '$lib/components/Button.svelte';
  import Switch from '$lib/components/Switch.svelte';
  import Tooltip from '$lib/components/Tooltip.svelte';
  import { t } from '$lib/i18n';

  // 吸底页脚（02 §2.2，D48；N-801）：所有主窗口页常驻，高 64px，不随内容滚动。
  // 左：[一键全停]（红）；全停后变 [恢复]（蓝）；右（分隔线）：「静音我的麦克风」开关。两者的区别不再常驻成文，改悬停/聚焦时的 tooltip。
  // 静音 = 只是不送出你的声音；全停 = 停一切并释放麦克风。全停时静音开关禁用。
  let {
    stopped,
    muted,
    busy = false,
    onPanic,
    onResume,
    onMuteToggle,
  }: {
    stopped: boolean;
    muted: boolean;
    busy?: boolean;
    onPanic: () => void;
    onResume: () => void;
    onMuteToggle: (next: boolean) => void;
  } = $props();
</script>

<footer class="sticky-footer" data-testid="sticky-footer" aria-label={t('home.footer.aria')}>
  <div class="left">
    {#if stopped}
      <Tooltip content={t('home.panic.stopped_note')} side="top">
        {#snippet trigger(props)}
          <Button {...props} type="button" variant="primary" size="lg" class="h-10 gap-1.5 px-[18px]" data-testid="footer-resume" disabled={busy} onclick={onResume}>
            <CirclePlay size={16} aria-hidden="true" />{t('status.action.resume')}
          </Button>
        {/snippet}
      </Tooltip>
    {:else}
      <Tooltip content={t('home.panic.tip')} side="top">
        {#snippet trigger(props)}
          <Button {...props} type="button" variant="danger-solid" size="lg" class="h-10 gap-1.5 px-[18px]" data-testid="footer-panic" disabled={busy} onclick={onPanic}>
            <OctagonX size={16} aria-hidden="true" />{t('home.panic.title')}
          </Button>
        {/snippet}
      </Tooltip>
    {/if}
  </div>
  <div class="right">
    <label for="footer-mute" class="mute-label">{t('home.mute')}</label>
    <Tooltip content={t('home.mute.tip')} side="top">
      {#snippet trigger(props)}
        <span {...props} class="inline-flex">
          <Switch
            id="footer-mute"
            data-testid="footer-mute"
            label={t('home.mute')}
            checked={muted}
            controlled
            disabled={stopped}
            onchange={(v: boolean) => onMuteToggle(v)}
          />
        </span>
      {/snippet}
    </Tooltip>
  </div>
</footer>

<style>
  .sticky-footer {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 48px;
    height: 64px;
    flex-shrink: 0;
    padding: 0 32px;
    border-top: 1px solid var(--line);
    background: var(--surface);
  }
  .left {
    display: flex;
    align-items: center;
    gap: 12px;
    min-width: 0;
    flex: 1;
  }
  .right {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-shrink: 0;
    padding-left: 24px;
    border-left: 1px solid var(--line);
    height: 32px;
  }
  .mute-label {
    font-size: var(--fs-body);
    font-weight: 500;
  }
  /* 窄宽：收紧间距 */
  @media (max-width: 820px) {
    .sticky-footer {
      gap: 16px;
      padding: 0 16px;
    }
  }
</style>
