<script lang="ts">
  // 每一阶段的人话解释（测了什么/依据/原因/要不要你配合/一个修复按钮）：体检卡的“细节”与状态页“各通道与服务检查”共用。
  import Button from '$lib/components/Button.svelte';
  import type { SelftestExplain } from '$lib/bindings';
  import { t } from '$lib/i18n';

  let {
    explain,
    busy = false,
    onaction,
  }: { explain: SelftestExplain; busy?: boolean; onaction: (a: { action: string }, stage: string) => void } = $props();
</script>

<ul class="m-0 list-none space-y-3 p-0" data-testid="selftest-explain">
  {#each explain.stages as s (s.stage)}
    <li class="rounded-[var(--radius)] border border-[var(--line)] p-3" data-testid="selftest-detail-{s.stage}" data-state={s.state}>
      <p class="m-0 text-body font-medium">{s.name}<span class="ml-2 text-[var(--ink-2)]" data-testid="selftest-verdict-{s.stage}">{s.verdict}</span></p>
      <p class="mt-1 mb-0"><span class="font-medium">{t('selftest.explain.tested')}：</span>{s.tested}</p>
      <div class="mt-1"><span class="font-medium">{t('selftest.explain.evidence')}：</span>
        <ul class="mt-0.5 mb-0 list-disc pl-5 text-[var(--ink-2)]" data-testid="selftest-evidence-{s.stage}">
          {#each s.evidence as e (e)}<li>{e}</li>{/each}
        </ul>
      </div>
      <p class="mt-1 mb-0" data-testid="selftest-reason-{s.stage}"><span class="font-medium">{t('selftest.explain.reason')}：</span>{s.reason}</p>
      <p class="mt-1 mb-0" data-testid="selftest-need-{s.stage}"><span class="font-medium">{t('selftest.explain.need')}：</span>{s.need_user}</p>
      {#if s.action}
        <div class="mt-2"><Button size="sm" disabled={busy} onclick={() => s.action && onaction(s.action, s.stage)} data-testid="selftest-action-{s.stage}">{s.action.label}</Button></div>
      {/if}
    </li>
  {/each}
</ul>
