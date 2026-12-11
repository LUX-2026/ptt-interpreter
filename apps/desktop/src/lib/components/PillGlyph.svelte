<script lang="ts">
  import Mic from '@lucide/svelte/icons/mic';
  import MicOff from '@lucide/svelte/icons/mic-off';
  import AudioLines from '@lucide/svelte/icons/audio-lines';
  import type { PillState } from '$lib/pill/pill';

  // 状态胶囊的形状图标（06 §4）：mic=原声/待命、audio-lines=译音、mic-off=未送出/静音/出错、转圈=准备中。
  // 给解锁条、小条状态点用（不能再用文字符号 ●◆○▲✕：形状要互不相同，不单靠颜色）。与 StatusPill 的映射同口径。
  let { state, size = 14 }: { state: Pick<PillState, 'k' | 'spinner'>; size?: number } = $props();
</script>

{#if state.spinner}
  <span aria-hidden="true" class="spin" data-testid="pill-glyph" data-icon="spinner" style:width="{size - 2}px" style:height="{size - 2}px"></span>
{:else if state.k === 'orig' || state.k === 'standby'}
  <Mic aria-hidden="true" {size} data-testid="pill-glyph" data-icon="mic" />
{:else if state.k === 'tr'}
  <AudioLines aria-hidden="true" {size} data-testid="pill-glyph" data-icon="audio-lines" />
{:else}
  <MicOff aria-hidden="true" {size} data-testid="pill-glyph" data-icon="mic-off" />
{/if}

<style>
  .spin {
    display: inline-block;
    border: 2px solid currentColor;
    border-right-color: transparent;
    border-radius: 50%;
    animation: pg-spin 0.9s linear infinite;
  }
  @keyframes pg-spin {
    to {
      transform: rotate(360deg);
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .spin {
      animation: none;
    }
  }
</style>
