<script lang="ts">
  import Settings from '@lucide/svelte/icons/settings-2';
  import IconButton from './hud/IconButton.svelte';
  import Popover from './hud/Popover.svelte';

  // 测试用：Popover + IconButton 触发（字幕窗“显示设置”弹层的组合方式）
  let open = $state(false);
</script>

<Popover bind:open label="显示设置">
  {#snippet trigger(props)}
    <IconButton icon={Settings} label="显示设置" {...props} />
  {/snippet}
  <p>内容</p>
</Popover>
