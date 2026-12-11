<script lang="ts">
  import type { Snippet } from 'svelte';
  import Card from '$lib/components/Card.svelte';

  // 设置分组（N-832）：一张卡 = 标题（可选）+ 一句说明（可选）+ 若干 SettingRow。
  // 行与行之间的分隔线由 SettingRow 自己画（最后一行无线），本组件只负责外壳与标题层级，
  // 让各设置页统一“分组卡 → 行”的节奏。需要卡外的页内小节标题用 PageSection。
  let {
    title,
    description,
    testid,
    actions,
    children,
  }: {
    title?: string;
    description?: string;
    testid?: string;
    actions?: Snippet;
    children?: Snippet;
  } = $props();
</script>

<Card {title} {description} {actions} data-testid={testid}>{@render children?.()}</Card>
