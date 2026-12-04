<script lang="ts">
  // 差异重绘：文本被拆成稳定块，以块 id 为 key；更新时公共前缀内的块 DOM 节点不动，只重绘差异段（T-0041）。
  import { SegmentList } from './diff';

  let { text = '' }: { text?: string } = $props();
  const list = new SegmentList();
  const segs = $derived(list.update(text));
</script>

{#each segs as s (s.id)}<span data-seg={s.id}>{s.text}</span>{/each}
