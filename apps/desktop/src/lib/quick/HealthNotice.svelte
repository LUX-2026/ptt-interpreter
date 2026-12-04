<script lang="ts">
  import Alert from '$lib/components/Alert.svelte';
  import Button from '$lib/components/Button.svelte';
  import { t } from '$lib/i18n';
  import type { QuickController } from './controller.svelte';
  import { noticeText } from './health';

  // “听不到声音”分类提示（主窗口会议页顶部，Alert 令牌）：一句白话 + 至多 2 个按钮；恢复正常自动消失；非模态、不抢焦点。
  // 字幕窗的 HUD 版是 HudHealthNotice.svelte（N-826 拆分，两侧皮肤互不引用）。
  // `visible=false`：会议页横幅仲裁里让位给更高优先级的横幅（此时只在状态卡下一行小字里提到）。
  // `variant` 仅为兼容既有调用，恒为 main。
  let { controller, visible = true }: { controller: QuickController; variant?: 'main'; visible?: boolean } = $props();
  const notice = $derived(visible ? controller.state.notice : null);
</script>

<!-- 常驻的 live 区：内容出现/变化时读屏才会播报（动态插入的 role=status 往往不被读） -->
<div role="status" aria-live="polite" aria-atomic="true" data-testid="health-live" class="contents">
  {#if notice}
    <Alert tone={notice.tone} role="none" data-testid="health-notice" data-kind={notice.kind} data-sub={notice.sub}>
      {noticeText(notice)}
      {#snippet actions()}
        {#each notice.buttons as b (b.labelKey)}
          <Button size="sm" variant="secondary" data-testid="health-action" onclick={() => void controller.healthAction(b.action)}>{t(b.labelKey)}</Button>
        {/each}
      {/snippet}
    </Alert>
  {/if}
</div>
