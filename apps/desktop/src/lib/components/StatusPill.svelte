<script lang="ts">
  import { t } from '$lib/i18n';
  import { chains } from '$lib/stores/chains.svelte';
  import type { PillState, PillTone } from '$lib/pill/pill';
  import Mic from '@lucide/svelte/icons/mic';
  import MicOff from '@lucide/svelte/icons/mic-off';
  import AudioLines from '@lucide/svelte/icons/audio-lines';

  // 两种用法：
  //  · 传 `state`（07 §A0 的 PillState，新模型）：形状 + 文字 + 颜色三重编码，待命灰虚线，后缀「· 翻译开」；窄宽 narrow 用 state.short。
  //  · 不传 `state`（旧调用方，V2-14 前共存）：仍读旧 `chains.primary`，行为不变。
  // 主窗皮肤；字幕浮层（固定深色）用 hud/StatusPill.svelte（N-834 皮肤拆分，两侧互不引用）。
  // size='lg'：首页 hero 用的大号（18px）。
  // bare：首页 hero 用——不画胶囊底，图标放在 44px 圆里（02 §3.3：hero 卡底保持中性，这里只出形状+字）。
  let {
    state,
    narrow = false,
    size = 'md',
    bare = false,
  }: { state?: PillState; narrow?: boolean; size?: 'md' | 'lg'; bare?: boolean } = $props();

  const legacyColors = {
    neutral: 'var(--ink-2)',
    listen: 'var(--accent-listen)',
    speak: 'var(--accent-speak)',
    bad: 'var(--danger-ink)',
  } as const;
  const legacySofts = {
    neutral: 'var(--surface-2)',
    listen: 'var(--tr-soft)',
    speak: 'var(--accent-speak-soft)',
    bad: 'var(--bad-soft)',
  } as const;
  let p = $derived(chains.primary);

  // 形状图标/状态点/虚线描边随语气（不单靠颜色）；文字一律 ink/ink-2（令牌.md §2.3：状态色不用于文字）
  const ink: Record<PillTone, string> = {
    ok: 'var(--ok)',
    tr: 'var(--tr)',
    mute: 'var(--mute)',
    warn: 'var(--warn)',
    bad: 'var(--bad)',
  };
  const textInk: Record<PillTone, string> = {
    ok: 'var(--ink)',
    tr: 'var(--ink)',
    mute: 'var(--ink-2)',
    warn: 'var(--ink)',
    bad: 'var(--danger-ink)',
  };
  const legacyTextInk = {
    neutral: 'var(--ink-2)',
    listen: 'var(--ink)',
    speak: 'var(--ink)',
    bad: 'var(--danger-ink)',
  } as const;
  const soft: Record<PillTone, string> = {
    ok: 'var(--ok-soft)',
    tr: 'var(--tr-soft)',
    mute: 'var(--mute-soft)',
    warn: 'var(--warn-soft)',
    bad: 'var(--bad-soft)',
  };
  // 06 §4：形状图标（mic=原声/待命、audio-lines=译音、mic-off=未送出、loader-circle=准备中）；不靠颜色单独表意
  const iconPx = $derived(size === 'lg' ? 22 : 14);
</script>

{#snippet glyphIcon(st: PillState)}
  {#if st.spinner}
    <span aria-hidden="true" class="spin" data-testid="status-pill-spinner"></span>
  {:else if st.k === 'orig' || st.k === 'standby'}
    <Mic aria-hidden="true" size={iconPx} data-testid="status-pill-icon" data-icon="mic" />
  {:else if st.k === 'tr'}
    <AudioLines aria-hidden="true" size={iconPx} data-testid="status-pill-icon" data-icon="audio-lines" />
  {:else}
    <MicOff aria-hidden="true" size={iconPx} data-testid="status-pill-icon" data-icon="mic-off" />
  {/if}
{/snippet}

{#if state}
  <span
    role="status"
    data-testid="status-pill"
    data-k={state.k}
    data-tone={state.tone}
    data-style={state.dashed ? 'dashed' : undefined}
    class="pill inline-flex w-fit items-center gap-1.5 rounded-[var(--radius-pill)] font-medium {size === 'lg' ? 'text-title' : 'text-small'} {bare ? 'pr-4' : size === 'lg' ? 'px-3.5 py-1' : 'px-2.5 py-0.5'}"
    class:dashed={state.dashed}
    style:color={ink[state.tone]}
    style:background={bare ? 'transparent' : soft[state.tone]}
  >
    {#if bare}<span class="circle" aria-hidden="true">{@render glyphIcon(state)}</span>{:else}{@render glyphIcon(state)}{/if}
    <span style:color={textInk[state.tone]}>{narrow ? state.short : state.text}{#if state.showTranslateOn && !narrow}&nbsp;{t('status.pill.tr_on_suffix')}{/if}</span>
  </span>
{:else}
  <!-- 旧模型：形状 + 文字 + 颜色三重编码；role=status 供读屏播报 -->
  <span
    role="status"
    data-testid="status-pill"
    data-status={p.id}
    class="inline-flex w-fit items-center gap-1.5 rounded-[var(--radius-pill)] text-small font-medium px-2.5 py-0.5"
    style:color={legacyColors[p.tone]}
    style:background={legacySofts[p.tone]}
  >
    <span aria-hidden="true" class="font-mono">{p.glyph}</span>
    <span style:color={legacyTextInk[p.tone]}>{t(p.labelKey)}</span>
  </span>
{/if}

<style>
  .circle {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 44px;
    height: 44px;
    border-radius: 50%;
    background: var(--surface);
    margin-right: 6px;
  }
  .dashed {
    outline: 1px dashed currentColor;
    outline-offset: -1px;
  }
  .spin {
    width: 10px;
    height: 10px;
    border: 2px solid currentColor;
    border-right-color: transparent;
    border-radius: 50%;
    animation: pill-spin 0.9s linear infinite;
  }
  @keyframes pill-spin {
    to {
      transform: rotate(360deg);
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .spin {
      animation: none;
      border-right-color: currentColor;
    }
  }
</style>
