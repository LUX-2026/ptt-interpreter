<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { HTMLAttributes } from 'svelte/elements';
  import { HUD_BG_RGB } from '$lib/hud-bg';

  // HUD 面板壳（字幕窗、悬浮球的唯一根）：固定深色 --hud-bg + 模糊 + 圆角 + --shadow-hud。
  // opacity（0.7–1，来自 subtitle.opacity）只覆盖背景 alpha，文字永远不透明。
  // 系统“降低透明度/增强对比度”时背景抬到近不透明（prefers-reduced-transparency / prefers-contrast）。
  let {
    opacity,
    pill = false,
    class: cls = '',
    style = '',
    children,
    ...rest
  }: HTMLAttributes<HTMLDivElement> & {
    opacity?: number;
    /** 胶囊形态（999px 圆角）。 */
    pill?: boolean;
    children?: Snippet;
  } = $props();

  // 票 10：RGB 与 hud.css --hud-bg 同源（$lib/hud-bg），这里只覆盖 alpha。
  let bg = $derived(
    opacity === undefined
      ? ''
      : `--hud-bg: rgba(${HUD_BG_RGB[0]}, ${HUD_BG_RGB[1]}, ${HUD_BG_RGB[2]}, ${Math.min(1, Math.max(0, opacity))});`,
  );
</script>

<div data-testid="hud-surface" {...rest} class="hud-surface {pill ? 'hud-pill' : ''} {cls}" style="{bg}{style}">
  {@render children?.()}
</div>

<style>
  .hud-surface {
    background: var(--hud-bg);
    color: var(--hud-ink);
    border-radius: var(--hud-radius);
    -webkit-backdrop-filter: var(--hud-blur);
    backdrop-filter: var(--hud-blur);
    box-shadow: var(--shadow-hud);
    font-size: var(--hud-fs);
  }
  .hud-pill {
    border-radius: var(--hud-r-pill);
  }
  @media (prefers-reduced-transparency: reduce) {
    .hud-surface {
      background: var(--hud-bg-solid) !important;
      -webkit-backdrop-filter: none;
      backdrop-filter: none;
    }
  }
  @media (prefers-contrast: more) {
    .hud-surface {
      background: var(--hud-bg-opaque);
      box-shadow:
        var(--shadow-hud),
        inset 0 0 0 1px var(--hud-ink-3);
    }
  }
</style>
