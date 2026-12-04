<script lang="ts">
  import { Slider } from 'bits-ui';

  // 滑块（单值，主窗皮肤；HUD 版在 hud/Slider.svelte，N-834）：基于 bits-ui Slider，方向键 ±step，PageUp/PageDown ±10% 量程，Home/End 到端点；带数值标签。
  // onchange 每次变化触发（拖动中即时作用，如字幕透明度）；oncommit 仅在松手/键盘确认时触发（适合落盘）。
  let {
    value = $bindable(0),
    min = 0,
    max = 100,
    step = 1,
    label,
    hideLabel = false,
    format = (v: number) => String(v),
    onchange,
    oncommit,
    disabled = false,
    ...rest
  }: {
    value: number;
    min?: number;
    max?: number;
    step?: number;
    /** 可见标签，同时是滑块的可访问名称。 */
    label: string;
    /** 设置行里行标题已经是标签时，只保留给读屏（不重复显示）。 */
    hideLabel?: boolean;
    /** 数值标签的格式（如 `v => Math.round(v*100)+'%'`）。 */
    format?: (v: number) => string;
    onchange?: (v: number) => void;
    oncommit?: (v: number) => void;
    disabled?: boolean;
    [key: string]: unknown;
  } = $props();

  // bits-ui 不处理 PageUp/PageDown：补上 ±10% 量程（按 step 取整并夹在区间内）
  function onPage(e: KeyboardEvent) {
    if (disabled || (e.key !== 'PageUp' && e.key !== 'PageDown')) return;
    e.preventDefault();
    const delta = (max - min) * 0.1 * (e.key === 'PageUp' ? 1 : -1);
    const snapped = Math.round((value + delta - min) / step) * step + min;
    const next = Math.min(max, Math.max(min, snapped));
    if (next === value) return;
    value = next;
    onchange?.(next);
    oncommit?.(next);
  }
</script>

<div class="ptt-slider ptt-slider-light" data-testid="slider" {...rest}>
  <div class="ptt-slider-head">
    <span class="ptt-slider-label" class:sr-only={hideLabel}>{label}</span>
    <output class="ptt-slider-val" data-testid="slider-value">{format(value)}</output>
  </div>
  <Slider.Root
    type="single"
    bind:value
    {min}
    {max}
    {step}
    {disabled}
    onValueChange={(v) => onchange?.(v)}
    onValueCommit={(v) => oncommit?.(v)}
    class="ptt-slider-root"
  >
    <span class="ptt-slider-track">
      <Slider.Range class="ptt-slider-range" />
    </span>
    <Slider.Thumb index={0} aria-label={label} aria-valuetext={format(value)} class="ptt-slider-thumb" onkeydown={onPage} />
  </Slider.Root>
</div>

<style>
  .ptt-slider {
    display: flex;
    flex-direction: column;
    gap: 6px;
    min-width: 140px;
  }
  .ptt-slider-head {
    display: flex;
    justify-content: space-between;
    font-size: var(--fs-small);
  }
  /* 设置行里（亮色皮肤）占满右列并把数值靠右，和同行其它控件右对齐（N-982）；标签被隐藏时数值也不再停在左边 */
  .ptt-slider-light {
    flex: 1 1 auto;
  }
  .ptt-slider-val {
    margin-left: auto;
  }
  .ptt-slider-light .ptt-slider-label {
    color: var(--ink-2);
  }
  .ptt-slider-light .ptt-slider-val {
    color: var(--ink);
    font-variant-numeric: tabular-nums;
  }
  /* 票 10：轨道视觉仍 4px、拇指 16px；根高 28 给整条轨道 ≥ hit-min 的命中带。 */
  :global(.ptt-slider-root) {
    position: relative;
    display: flex;
    align-items: center;
    height: 28px;
    touch-action: none;
    user-select: none;
  }
  .ptt-slider-track {
    position: relative;
    flex: 1;
    height: 4px;
    border-radius: var(--radius-pill);
    overflow: hidden;
  }
  .ptt-slider-light .ptt-slider-track {
    background: var(--line-strong);
  }
  :global(.ptt-slider-range) {
    position: absolute;
    height: 100%;
  }
  .ptt-slider-light :global(.ptt-slider-range) {
    background: var(--accent);
  }
  :global(.ptt-slider-thumb) {
    display: block;
    width: 16px;
    height: 16px;
    border-radius: 50%;
    border: 0;
    cursor: grab;
    box-shadow: var(--shadow-thumb);
  }
  :global(.ptt-slider-thumb:focus-visible) {
    outline: 2px solid var(--focus-ring);
    outline-offset: 2px;
  }
  .ptt-slider-light :global(.ptt-slider-thumb) {
    background: var(--surface);
    outline: 1px solid var(--line-strong);
  }
  :global(.ptt-slider-thumb[data-disabled]) {
    opacity: 0.4;
    cursor: not-allowed;
  }
</style>
