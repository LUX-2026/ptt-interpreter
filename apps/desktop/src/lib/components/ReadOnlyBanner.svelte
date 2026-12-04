<script lang="ts">
  import Alert from '$lib/components/Alert.svelte';
  import { readOnlyBannerText, type ReadOnlyInfo } from '$lib/read-only';

  // 启动期只读横幅（主窗口 §1.6，migration-truth/03）：内容区顶部一条、不弹模态、不遮导航、不锁页面；
  // 两种原因各一条逐字文案（`docs/design/DESIGN.md`），不合并成「出错了」。
  let { info }: { info: ReadOnlyInfo | null } = $props();
  const text = $derived(info ? readOnlyBannerText(info.reason) : '');
</script>

{#if info}
  <Alert tone="warn" role="status" data-testid="read-only-banner" data-reason={info.reason}>
    <p class="m-0 font-medium">{text}</p>
  </Alert>
{/if}
