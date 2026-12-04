<script lang="ts">
  import Badge from '$lib/components/Badge.svelte';
  import Button from '$lib/components/Button.svelte';
  import Card from '$lib/components/Card.svelte';
  import { t } from '$lib/i18n';

  // 记录状态卡（02 §6.3）：记录中=红「● 记录中」+[停止记录]；未记录=灰「未记录」+[开始记录]。
  // 记录开关就是首页那一个（`record_set`），这里只是同一开关的第二个入口。
  let { on, busy = false, onToggle }: { on: boolean; busy?: boolean; onToggle: (next: boolean) => void } = $props();
</script>

<Card class="mb-3" data-testid="record-status-card" data-on={on ? 'true' : 'false'}>
  <div class="flex flex-wrap items-center gap-3">
    {#if on}
      <Badge tone="bad" data-testid="rec-badge">{t('history.rec.on')}</Badge>
      <span class="min-w-0 flex-1 text-body">{t('history.rec.on_desc')}</span>
      <Button loading={busy} data-testid="rec-toggle" onclick={() => onToggle(false)}>{t('history.rec.stop')}</Button>
    {:else}
      <Badge tone="neutral" data-testid="rec-badge">{t('history.rec.off')}</Badge>
      <span class="min-w-0 flex-1 text-body">{t('history.rec.off_desc')}</span>
      <Button variant="primary" loading={busy} data-testid="rec-toggle" onclick={() => onToggle(true)}>{t('history.rec.start')}</Button>
    {/if}
  </div>
</Card>
