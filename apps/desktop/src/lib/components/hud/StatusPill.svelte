<script lang="ts">
  import { t } from '$lib/i18n';
  import type { PillState, PillTone } from '$lib/pill/pill';
  import PillGlyph from '../PillGlyph.svelte';

  // HUD 状态胶囊（N-834：与主窗 StatusPill 皮肤拆分，只用 --hud-*）：字幕浮层固定深色、不画底色胶囊（flat），
  // 形状 + 文字 + 颜色三重编码（待命灰虚线，后缀「· 翻译开」；窄宽 narrow 用 state.short）。文字色用 -ink 档（深色 HUD 上过对比度）。
  // 形状图标用 PillGlyph（与解锁条/小条状态点同口径，无皮肤色，只跟随 currentColor）。
  let { state, narrow = false }: { state: PillState; narrow?: boolean } = $props();

  const hudInk: Record<PillTone, string> = {
    ok: 'var(--hud-orig-ink)',
    tr: 'var(--hud-tr-ink)',
    mute: 'var(--hud-ink-2)',
    warn: 'var(--hud-warn)',
    bad: 'var(--hud-bad-ink)',
  };
</script>

<span
  role="status"
  data-testid="status-pill"
  data-k={state.k}
  data-tone={state.tone}
  data-style={state.dashed ? 'dashed' : undefined}
  class="pill"
  class:dashed={state.dashed}
  style:color={hudInk[state.tone]}
>
  <PillGlyph {state} size={14} />
  <span>{narrow ? state.short : state.text}{#if state.showTranslateOn && !narrow}&nbsp;{t('status.pill.tr_on_suffix')}{/if}</span>
</span>

<style>
  .pill {
    display: inline-flex;
    width: fit-content;
    align-items: center;
    gap: 6px;
    border-radius: var(--hud-r-pill);
    font-size: var(--hud-fs);
    font-weight: 500;
    background: transparent;
  }
  .dashed {
    outline: 1px dashed currentColor;
    outline-offset: -1px;
  }
</style>
