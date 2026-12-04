<script lang="ts">
  import Settings from '@lucide/svelte/icons/settings';
  import X from '@lucide/svelte/icons/x';
  import IconButton from '$lib/components/hud/IconButton.svelte';
  import { t } from '$lib/i18n';
  import type { PillTone } from '$lib/pill/pill';
  import { withKey } from './labels';
  import { region } from './regions';

  // 形态 D：顶部字幕条（01 §2.1/§2.9，降级链第 ② 级）。字幕窗被全屏 App 盖住时运行期降级到这里（`overlay_mode_changed{mode:'bar'}`），
  // 不写 `subtitle.mode`。只显示最新一句（`subtitle.bar.font` 字号，默认 18，单行）；点文字 = 复制整句并就地给“已复制”（条高只有 44，放不下 toast）；
  // [设置] = 主窗口 设置→字幕；✕ = 隐藏字幕（同手柄条 ✕）。整条是一个交互区上报矩形。
  // 不做「暂停旁听」（Q72）：条上没有 ⏸/▶；暂停/继续只由全局热键与空态恢复入口承担。
  // 打字入口已删除（票 17 从字幕窗移除，speak-inline 票 08 整体删除）；字幕窗不再展开输入坞。
  let {
    text,
    tone,
    statusText,
    copied = false,
    fontSize = 18,
    hotkeys,
    oncopy,
    onsettings,
    onhide,
  }: {
    /** 最新一句译文（无译文时是原文；没有字幕时为空串）。 */
    text: string;
    tone: PillTone;
    /** 状态点的完整文案（aria-label/title）。 */
    statusText: string;
    copied?: boolean;
    /** 条文字号（px，`subtitle.bar.font`）。 */
    fontSize?: number;
    hotkeys: Record<string, string>;
    oncopy: () => void;
    onsettings: () => void;
    onhide: () => void;
  } = $props();

  const glyph: Record<PillTone, string> = { ok: '●', tr: '◆', mute: '○', warn: '▲', bad: '✕' };
  const toneInk: Record<PillTone, string> = {
    ok: 'var(--hud-orig-ink)',
    tr: 'var(--hud-tr-ink)',
    mute: 'var(--hud-ink-2)',
    warn: 'var(--hud-warn)',
    bad: 'var(--hud-bad-ink)',
  };
</script>

<div use:region class="bar" data-testid="top-bar" role="toolbar" aria-orientation="horizontal" aria-label={t('overlay.toolbar.label')} style="--bar-fs: {fontSize}px">
  <span class="dot" role="img" aria-label={statusText} title={statusText} data-tone={tone} style:color={toneInk[tone]}>{glyph[tone]}</span>
  <button
    type="button"
    class="text"
    data-testid="top-bar-text"
    aria-label={t('overlay.copy_latest')}
    title={t('overlay.copy_latest')}
    disabled={text === ''}
    onclick={oncopy}
  >
    {#if copied}<span data-testid="top-bar-copied" role="status">{t('common.copied')}</span>{:else if text !== ''}{text}{:else}<span class="idle">{t('overlay.empty')}</span>{/if}
  </button>
  <IconButton icon={Settings} label={t('hud.bar.settings')} data-testid="top-bar-settings" onclick={onsettings} />
  <IconButton icon={X} label={withKey('hud.hide', hotkeys.toggle_overlay)} data-testid="overlay-hide" onclick={onhide} />
</div>

<style>
  .bar {
    display: flex;
    align-items: center;
    flex-wrap: nowrap;
    gap: var(--space-1);
    height: 36px;
    min-width: 0;
    color: var(--hud-ink);
  }
  .dot {
    flex: none;
    display: inline-grid;
    place-items: center;
    width: 24px;
    height: 24px;
  }
  .text {
    flex: 1 1 auto;
    min-width: 0;
    min-height: 0;
    height: 32px;
    padding: 0 var(--space-2);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    text-align: left;
    border: 0;
    border-radius: var(--hud-r-sm);
    background: transparent;
    color: var(--hud-ink);
    font-size: var(--bar-fs);
    cursor: pointer;
  }
  .text:hover:not(:disabled) {
    background: var(--hud-hover);
  }
  .text:disabled {
    cursor: default;
  }
  .text:focus-visible {
    outline: 2px solid var(--hud-ink);
    outline-offset: 1px;
  }
  .idle {
    color: var(--hud-ink-2);
    font-size: var(--hud-fs);
  }
</style>
