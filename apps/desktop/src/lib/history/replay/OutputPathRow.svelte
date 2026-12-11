<script lang="ts">
  import Button from '$lib/components/Button.svelte';
  import { t } from '$lib/i18n';
  import { abbreviatePath } from './logic';

  // 完成 / 中断 / 失败三态共用的产物路径行（RUI-22）：标签 + 单行省略路径 + 右端 ghost [复制路径]，
  // 「已复制」同在一行。完整路径由 title 与悬停/聚焦浮层给出；复制与 title 都用原值，不用省略串。
  // 没有产物（output_jsonl 为 null）时整行不渲染，也不给 [复制路径]。
  let {
    path,
    copied,
    oncopy,
  }: { path: string | null; copied: boolean; oncopy: () => void } = $props();

  const display = $derived(path === null ? '' : abbreviatePath(path));
</script>

{#if path !== null}
  <div class="mb-2 flex items-center gap-2" data-testid="replay-output-row">
    <span class="shrink-0 text-small text-[var(--ink-2)]">{t('replay.output.label')}：</span>
    <span class="group relative min-w-0 flex-1">
      <!-- 路径是只读文本，但要能被键盘聚焦才看得到完整路径（门 3）；不承担点击职责。 -->
      <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
      <code
        class="block overflow-hidden rounded-[var(--radius-sm)] text-small whitespace-nowrap text-[var(--ink)]"
        title={path}
        tabindex="0"
        data-testid="replay-output"
      >{display}</code>
      <span
        class="pointer-events-none absolute top-full left-0 z-10 mt-1 hidden w-max max-w-[32rem] break-all rounded-[var(--radius-sm)] border border-[var(--line-strong)] bg-[var(--surface-2)] px-2 py-1 text-small text-[var(--ink)] shadow-[var(--shadow-float)] group-hover:block group-focus-within:block"
        data-testid="replay-output-full">{path}</span>
    </span>
    <Button size="sm" variant="ghost" class="shrink-0" data-testid="replay-copy" onclick={oncopy}>{t('replay.action.copy_path')}</Button>
    {#if copied}<span role="status" class="shrink-0 text-small text-[var(--ink-2)]" data-testid="replay-copied">{t('replay.action.copied')}</span>{/if}
  </div>
{/if}
