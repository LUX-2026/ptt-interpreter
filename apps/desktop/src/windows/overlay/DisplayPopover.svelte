<script lang="ts">
  import { onDestroy } from 'svelte';
  import Segmented, { type SegmentOption } from '$lib/components/hud/Segmented.svelte';
  import Slider from '$lib/components/hud/Slider.svelte';
  import Switch from '$lib/components/hud/Switch.svelte';
  import { t, type MessageKey } from '$lib/i18n';
  import type { SubtitleShow } from './config';

  // Aa 显示设置弹层内容（01 §2.6，宽 280，HUD 弹层（hud/Popover） 由手柄条包）：
  // 显示内容 Segmented（原文+译文｜仅译文｜仅原文）｜字号 Segmented 小/中/大（16/20/26）｜不透明度 Slider 70–100｜记录 Switch｜
  // [收成小条][回到默认位置][重置大小]｜窗宽 <480 追加 [锁定位置]｜[更多字幕设置…]。改动即时生效（不透明度 300ms 节流），
  // 写盘失败：行内“没保存上 [重试]”（设置层已回滚）。纯展示 + 回调，真实动作由 OverlayWindow 接到 set_config / quick_run / 窗口驱动。
  // `writable=false`（没有注入 quick，如测试/预览）：只剩“显示内容”，其余写盘控件不渲染。复制最新一句已迁到每行的 ⋯ 行菜单（V2-3）。
  let {
    show,
    fontSize,
    opacity,
    rec,
    writable,
    saveFailed = false,
    onshow,
    onfont,
    onopacity,
    onrec,
    oncollapse,
    onresetpos,
    onresetsize,
    onmore,
    onretry,
  }: {
    show: SubtitleShow;
    fontSize: number;
    /** 0.7–1。 */
    opacity: number;
    /** 记录开关当前状态（G07，`record_state_get`/`record_changed`）。 */
    rec: boolean;
    writable: boolean;
    saveFailed?: boolean;
    onshow: (m: SubtitleShow) => void;
    onfont: (px: number) => void;
    /** 不透明度百分比（70–100）。 */
    onopacity: (pct: number) => void;
    onrec: () => void;
    oncollapse: () => void;
    onresetpos: () => void;
    onresetsize: () => void;
    /** [更多字幕设置…]：主窗口 设置→字幕。 */
    onmore: () => void;
    onretry?: () => void;
  } = $props();

  const SIZES = [16, 20, 26];
  const THROTTLE_MS = 300;

  // 帧卡 / 文案：原文+译文 → 仅原文 → 仅译文（§4 display-menu；顺序固定）。
  const showOptions: SegmentOption<SubtitleShow>[] = (['both', 'orig', 'trans'] as const).map((m) => ({
    value: m,
    label: t(`overlay.mode.${m}` as MessageKey),
  }));
  const sizeOptions: SegmentOption<string>[] = [
    { value: '16', label: t('hud.display.size.s') },
    { value: '20', label: t('hud.display.size.m') },
    { value: '26', label: t('hud.display.size.l') },
  ];

  // 当前字号落在小/中/大中最近的一档（设置页可以设 14–36 的任意值）
  const sizeSel = $derived(String(SIZES.reduce((best, s) => (Math.abs(s - fontSize) < Math.abs(best - fontSize) ? s : best), SIZES[0] ?? 20)));
  let sizeVal = $derived(sizeSel);
  let showVal = $derived(show);

  // 不透明度：拖动中本地即时显示，写盘按 300ms 节流（最后一次值一定会写）；松手/键盘确认立即写
  let pct = $derived(Math.round(Math.min(1, Math.max(0.7, opacity)) * 100));
  let timer: ReturnType<typeof setTimeout> | null = null;
  let latest = 0;
  function queue(v: number) {
    latest = v;
    if (timer) return;
    timer = setTimeout(() => {
      timer = null;
      onopacity(latest);
    }, THROTTLE_MS);
  }
  function commit(v: number) {
    if (timer) clearTimeout(timer);
    timer = null;
    onopacity(v);
  }
  onDestroy(() => {
    // 弹层关闭时还有没写的最后一次值：补写，免得丢
    if (timer) {
      clearTimeout(timer);
      timer = null;
      onopacity(latest);
    }
  });
</script>

<div class="body" data-testid="display-popover" role="group" aria-label={t('overlay.mode.label')}>
  <div class="row">
    <!-- 可见标签「显示内容」；分段控件本身仍只做选择 -->
    <span class="lab">{t('overlay.mode.label')}</span>
    <Segmented
      label={t('overlay.mode.label')}
      options={showOptions}
      bind:value={showVal}
      onchange={(v) => onshow(v)}
    />
  </div>
  {#if writable}
    <div class="row">
      <span class="lab">{t('hud.display.size')}</span>
      <Segmented label={t('hud.display.size')} options={sizeOptions} bind:value={sizeVal} onchange={(v) => onfont(Number(v))} />
    </div>
    <Slider
      label={t('hud.display.opacity')}
      min={70}
      max={100}
      step={1}
      bind:value={pct}
      format={(v: number) => `${v}%`}
      onchange={queue}
      oncommit={commit}
    />
    <p class="note" class:low={pct < 75} data-testid="display-opacity-note">{pct < 75 ? t('hud.display.opacity_low') : t('hud.display.opacity_note')}</p>
    <div class="row">
      <span class="lab">{t('hud.display.rec')}</span>
      <Switch checked={rec} controlled label={t('hud.display.rec')} onchange={() => onrec()} data-testid="display-rec" />
    </div>
  {/if}
  {#if saveFailed}
    <div class="fail" role="status" data-testid="display-save-failed">
      <span>{t('hud.display.save_failed')}</span>
      <button type="button" class="act" data-testid="display-retry" onclick={() => onretry?.()}>{t('common.retry')}</button>
    </div>
  {/if}
  <div class="actions">
    {#if writable}
      <button type="button" class="act" data-testid="collapse-btn" onclick={oncollapse}>{t('hud.display.collapse')}</button>
      <button type="button" class="act" data-testid="display-reset-pos" title={t('hud.display.reset_pos.tip')} onclick={onresetpos}
        >{t('hud.display.reset_pos')}</button
      >
      <button type="button" class="act" data-testid="display-reset-size" title={t('hud.display.reset_size.tip')} onclick={onresetsize}
        >{t('hud.display.reset_size')}</button
      >
    {/if}
  </div>
  {#if writable}
    <button type="button" class="more" data-testid="display-more" onclick={onmore}>{t('hud.display.more')}</button>
  {/if}
</div>

<style>
  .body {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
    width: 256px; /* 弹层宽 280 − 内边距 12×2 */
    max-width: 100%;
  }
  .row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-2);
  }
  .lab {
    color: var(--hud-ink-2);
  }
  .note {
    margin: 0;
    font-size: var(--hud-fs);
    color: var(--hud-ink-2);
  }
  .note.low {
    color: var(--hud-warn);
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-1);
  }
  .act,
  .more {
    min-height: 0;
    height: 28px;
    padding: 0 var(--space-2);
    border: 0;
    border-radius: var(--hud-r-sm);
    background: var(--hud-hover);
    color: var(--hud-ink);
    font-size: var(--hud-fs);
    white-space: nowrap;
    cursor: pointer;
  }
  .act:hover,
  .more:hover {
    background: var(--hud-active);
  }
  .act:disabled {
    opacity: 0.4;
    cursor: default;
  }
  .act:focus-visible,
  .more:focus-visible {
    outline: 2px solid var(--hud-ink);
    outline-offset: 1px;
  }
  .more {
    align-self: flex-start;
    background: transparent;
    color: var(--hud-ink-2);
    text-decoration: underline;
  }
  .fail {
    display: flex;
    align-items: center;
    gap: var(--space-2);
    color: var(--hud-warn);
    font-size: var(--hud-fs);
  }
</style>
