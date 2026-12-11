<script lang="ts">
  import { t } from '$lib/i18n';
  import type { QuickController } from './controller.svelte';
  import { noticeText } from './health';

  // 字幕窗（HUD 皮肤）的“听不到声音/错误”一行提示：只用 --hud-* 令牌；主窗口版是 HealthNotice.svelte（N-826 拆分）。
  // 一句白话 + 至多 2 个按钮；恢复正常自动消失；非模态、不抢焦点。
  // 票 62：字幕窗空态只允许「从这里开始」一句——无消息时不叠 idle / too_quiet 这类说明；
  // 系统声音权限受限改由窗内受限表面（事实 + 去授权）承载，这里不再重复一行权限文案。
  let { controller, empty = false }: { controller: QuickController; empty?: boolean } = $props();
  const notice = $derived(controller.state.notice);
  const hidden = $derived(
    notice !== null &&
      (notice.kind === 'perm_lost' ||
        (empty && (notice.kind === 'idle' || notice.kind === 'too_quiet'))),
  );
</script>

<!-- 常驻的 live 区：内容出现/变化时读屏才会播报（动态插入的 role=status 往往不被读） -->
<div role="status" aria-live="polite" aria-atomic="true" data-testid="health-live" class="contents">
  {#if notice && !hidden}
    <div class="row" class:warn={notice.tone === 'warn'} data-testid="health-notice" data-kind={notice.kind} data-sub={notice.sub}>
      <span class="text">{noticeText(notice)}</span>
      {#each notice.buttons as b (b.labelKey)}
        <button type="button" class="hud-btn" data-testid="health-action" onclick={() => void controller.healthAction(b.action)}>{t(b.labelKey)}</button>
      {/each}
    </div>
  {/if}
</div>

<style>
  .row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 10px;
    padding: 4px 10px;
    border-radius: var(--hud-r);
    background: var(--hud-hover);
    color: var(--hud-ink);
    font-size: var(--hud-fs);
  }
  .row.warn {
    background: var(--hud-warn-soft);
  }
  .text {
    min-width: 0;
    flex: 1 1 auto;
  }
</style>
