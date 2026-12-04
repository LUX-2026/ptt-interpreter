<script lang="ts">
  import { tick, type Snippet } from 'svelte';
  import Maximize2 from '@lucide/svelte/icons/maximize-2';
  import X from '@lucide/svelte/icons/x';
  import { rovingIndex } from '$lib/a11y/roving';
  import IconButton from '$lib/components/hud/IconButton.svelte';
  import PillGlyph from '$lib/components/PillGlyph.svelte';
  import { t } from '$lib/i18n';
  import type { PillState, PillTone } from '$lib/pill/pill';
  import { keyHeld, releaseKey, requestKey, scheduleIdleRelease } from '$lib/window/hud';
  import { withKey } from './labels';
  import { region } from './regions';

  // 字幕窗外壳（D2，2026-12-01）：展开态只有一条顶栏（SubtitleTopBar，作为 children 传入），
  // 本组件不再渲染带标题/状态的旧把手条；折叠态仍保留小条（形态 B）。
  // 键盘：`focusHandle()`（⌃⌥F 的 overlay_focus_handle）取键并聚焦展开顶栏/小条的第一个控件；
  // Esc 或失焦 >400ms 归还键盘并还给取键前的应用。
  const LABEL = 'overlay';
  const BLUR_MS = 400;

  let {
    state: ps,
    announce,
    collapsed,
    latestText,
    hotkeys,
    onhide,
    onexpand,
    onpopoverchange,
    children,
  }: {
    state: PillState;
    announce: string;
    collapsed: boolean;
    /** 小条里显示的最新一句译文（只读，单行省略）。 */
    latestText: string;
    hotkeys: Record<string, string>;
    onhide: () => void;
    onexpand: () => void;
    /** 任一弹层（显示内容 / 行菜单）开/关：窗口据此临时撑高、顶边手柄条据此暂不收起。 */
    onpopoverchange?: (open: boolean) => void;
    /** 展开态主体：唯一顶栏。 */
    children: Snippet;
  } = $props();

  let miniEl: HTMLElement | undefined = $state();
  let root: HTMLElement | undefined = $state();
  /** ⌃⌥F 取到键后为 true：此时弹层关闭不自动归还键盘。 */
  let handleMode = false;
  let blurTimer: ReturnType<typeof setTimeout> | null = null;

  const clearBlur = () => {
    if (blurTimer) clearTimeout(blurTimer);
    blurTimer = null;
  };

  function items(): HTMLElement[] {
    if (!root) return [];
    return [...root.querySelectorAll<HTMLElement>('[data-handle-item]')].filter(
      (e) => !(e as HTMLButtonElement).disabled,
    );
  }

  /** 把键盘给顶栏/小条（⌃⌥F）。取键失败（无激活策略等）= 只能鼠标操作，返回 false，不抛。 */
  export async function focusHandle(): Promise<boolean> {
    clearBlur();
    const r = await requestKey(LABEL);
    if (!r.key) return false;
    handleMode = true;
    await tick();
    const first = items()[0];
    first?.focus();
    return !!first;
  }

  /** 归还键盘（Esc / 失焦 / 弹层关闭后）。 */
  export function release(): void {
    clearBlur();
    handleMode = false;
    (document.activeElement as HTMLElement | null)?.blur?.();
    void releaseKey(LABEL);
  }

  function onfocusout(e: FocusEvent) {
    if (!handleMode) return;
    if (e.relatedTarget instanceof Node && root?.contains(e.relatedTarget)) return;
    clearBlur();
    blurTimer = setTimeout(() => {
      blurTimer = null;
      // 焦点去了本窗口的弹层（portal 在 body 下）不算离开
      if (document.activeElement?.closest('.hud-pop')) return;
      release();
    }, BLUR_MS);
  }

  // 弹层打开 = 取键（以便键盘操作与 Esc 关闭）；关闭后 400ms 归还（⌃⌥F 漫游中不归还）
  function onpopover(open: boolean) {
    onpopoverchange?.(open);
    if (open) void requestKey(LABEL);
    else if (!handleMode && keyHeld(LABEL)) scheduleIdleRelease(LABEL, BLUR_MS);
  }

  /** 手柄区之外的 HUD 弹层（行 ⋯ 菜单/说话人弹层）开关：与 Aa/胶囊弹层同一套取键/还键与撑高逻辑（V2-3）。 */
  export function popoverChanged(open: boolean): void {
    onpopover(open);
  }

  function onkeydown(e: KeyboardEvent) {
    if (e.key === 'Escape') {
      // 没取键时 Esc 归全局（关底栏展开层等），这里不抢。
      if (!handleMode) return;
      e.preventDefault();
      release();
      return;
    }
    if (!root) return;
    const list = [...root.querySelectorAll<HTMLElement>('[data-handle-item]')];
    if (list.length === 0) return;
    const disabled = list.map(
      (el) => (el as HTMLButtonElement).disabled === true || el.getAttribute('aria-disabled') === 'true',
    );
    const next = rovingIndex(e.key, list.indexOf(document.activeElement as HTMLElement), disabled, 'horizontal');
    if (next === null) return;
    e.preventDefault();
    list[next]?.focus();
  }

  // 解锁条/状态点：Lucide 形状图标（mic/audio-lines/mic-off/转圈，06 §4）+ 文字 + 颜色（不单靠颜色）
  const toneInk: Record<PillTone, string> = {
    ok: 'var(--hud-orig-ink)',
    tr: 'var(--hud-tr-ink)',
    mute: 'var(--hud-ink-2)',
    warn: 'var(--hud-warn)',
    bad: 'var(--hud-bad-ink)',
  };
</script>

<div bind:this={root} class="chrome" data-testid="overlay-chrome" role="presentation" {onfocusout} {onkeydown}>
  {#if collapsed}
    <div
      bind:this={miniEl}
      use:region
      class="mini"
      data-testid="collapsed-bar"
      data-tauri-drag-region=""
      role="toolbar"
      aria-orientation="horizontal"
      aria-label={t('overlay.toolbar.label')}
      tabindex="-1"
      ondblclick={(e) => {
        if (e.target === e.currentTarget || (e.target as HTMLElement).dataset.miniText !== undefined) onexpand();
      }}
    >
      <span
        class="mini-dot"
        data-testid="collapsed-state"
        data-tone={ps.tone}
        role="img"
        aria-label={ps.text}
        title={ps.text}
        style:color={toneInk[ps.tone]}
        ><span aria-hidden="true"><PillGlyph state={ps} size={16} /></span></span
      >
      <span class="mini-text" data-mini-text data-testid="collapsed-text" data-tauri-drag-region="">{latestText}</span>
      <IconButton icon={Maximize2} label={t('hud.expand')} data-handle-item data-testid="collapsed-expand" onclick={onexpand} />
      <IconButton icon={X} label={withKey('hud.hide', hotkeys.toggle_overlay)} data-handle-item data-testid="overlay-hide" onclick={onhide} />
    </div>
    <span class="sr-only" role="status" aria-live="polite" data-testid="pill-live">{announce}</span>
  {:else}
    {@render children()}
  {/if}
</div>

<style>
  .chrome {
    position: relative;
    display: flex;
    flex-direction: column;
    gap: var(--space-1);
    min-width: 0;
  }
  .mini {
    display: flex;
    align-items: center;
    gap: var(--space-1);
    height: 28px;
    min-width: 0;
    color: var(--hud-ink);
    /* 收起后的小条与展开顶栏共用同一条出现过渡（D8；减少动效时全局规则清零）。 */
    animation: mini-in var(--dur) var(--ease);
  }
  @keyframes mini-in {
    from {
      opacity: 0;
    }
  }
  .mini-dot {
    display: inline-grid;
    place-items: center;
    width: 24px;
    height: 24px;
  }
  .mini-text {
    flex: 1 1 auto;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: var(--hud-fs);
  }
  .sr-only {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip: rect(0 0 0 0);
    white-space: nowrap;
  }
</style>
