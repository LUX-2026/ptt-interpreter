<script lang="ts">
  // HUD 电平条（N-834：与主窗 LevelMeter 皮肤拆分，只用 --hud-*）：只在有**真实**数据时渲染（D59）——level 为 null/undefined/非有限数时整条不渲染，
  // 不得用动画占位。level 取 0..1；role=meter 供读屏。条宽过渡 ≤100ms，reduced-motion 下取消过渡。形状=横条 + 文字读数，不单靠颜色。
  let {
    level,
    label,
    readout,
    tone = 'ok',
  }: {
    level: number | null | undefined;
    /** 读屏名（调用方传入，如“送出电平”）。 */
    label: string;
    /** 条旁数字读数（可选）。 */
    readout?: string;
    tone?: 'ok' | 'warn' | 'bad';
  } = $props();

  const valid = $derived(typeof level === 'number' && Number.isFinite(level));
  const pct = $derived(valid ? Math.round(Math.min(1, Math.max(0, level as number)) * 100) : 0);
</script>

{#if valid}
  <div class="meter" data-testid="level-meter">
    <div class="track" role="meter" aria-label={label} aria-valuemin={0} aria-valuemax={100} aria-valuenow={pct} aria-valuetext={readout ?? `${pct}%`}>
      <div class="fill {tone}" style:width="{pct}%" data-testid="level-fill"></div>
    </div>
    {#if readout}<span class="readout" data-testid="level-readout">{readout}</span>{/if}
  </div>
{/if}

<style>
  .meter {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .track {
    position: relative;
    flex: 1 1 auto;
    height: 8px;
    border-radius: var(--hud-r-pill);
    background: var(--hud-line);
    border: 1px solid var(--hud-line-strong);
    overflow: hidden;
  }
  .fill {
    height: 100%;
    background: var(--hud-speak);
    transition: width var(--dur-fast) linear;
  }
  .fill.warn {
    background: var(--hud-warn);
  }
  .fill.bad {
    background: var(--hud-bad);
  }
  .readout {
    flex: none;
    font-size: var(--hud-fs);
    color: var(--hud-ink-2);
    font-variant-numeric: tabular-nums;
  }
  @media (prefers-reduced-motion: reduce) {
    .fill {
      transition: none;
    }
  }
  @media (prefers-contrast: more) {
    .track {
      border-width: 2px;
    }
  }
</style>
