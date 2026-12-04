<script lang="ts">
  import { onMount } from 'svelte';
  import { tf } from '$lib/i18n';
  import { formatCost, showUsage, totals, type UsageServices } from './logic';
  import { realUsageServices } from './services';

  // 会议页状态行里的“本场用量 ¥x”（`cost.show_usage` 读者，W-08）：会议进行中且开关开着才显示；
  // 用量只在有估算金额时显示（没有价格表的后端不假装是 0）。读取失败静默不显示，不影响会议页。
  let { active, services = realUsageServices }: { active: boolean; services?: UsageServices } = $props();

  let shown = $state(false);
  let cost = $state<number | null>(null);

  async function refresh() {
    try {
      const [cfg, lines] = await Promise.all([services.loadConfig(), services.usage('session')]);
      shown = showUsage(cfg);
      cost = totals(lines).cost;
    } catch {
      shown = false;
    }
  }

  onMount(() => {
    void refresh();
    return services.onUpdate((u) => {
      cost = u.session_cost_est;
      void refresh();
    });
  });

  // 会议开始/结束时重读（开关可能在设置里改过）。
  $effect(() => {
    if (active) void refresh();
  });
</script>

{#if active && shown && cost !== null}
  <p class="m-0 mt-1 text-small text-[var(--ink-2)]" data-testid="meeting-usage">{tf('usage.meeting.line', { cost: formatCost(cost) })}</p>
{/if}
