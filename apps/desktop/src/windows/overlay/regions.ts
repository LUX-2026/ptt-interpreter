// 字幕窗“交互区上报”（01 §2.8-7，spec/ipc/13）：把所有需要点击/悬停的元素的外接矩形整体替换上报给后端
// （`overlay_set_interactive_regions`，相对窗口左上角的逻辑像素），后端与档位基础区（手柄条 36px）取并集。
// 元素用 `data-hud-region` 标记；Popover 经 portal 挂在 body 下，按类名 `.hud-pop` 一并收集。
// 上报时机：ResizeObserver + MutationObserver + 窗口 resize，rAF 合并、≤60ms 去抖；矩形没变化不重发；>64 条合并相邻。
import type { HudDriver, Rect } from '$lib/window/hud';

export const REGION_ATTR = 'data-hud-region';
const SELECTOR = `[${REGION_ATTR}], .hud-pop`;
export const MAX_RECTS = 64;
export const DEBOUNCE_MS = 60;

/** Svelte action：`<div use:region>` 把元素登记为交互区。 */
export function region(node: HTMLElement): { destroy(): void } {
  node.setAttribute(REGION_ATTR, '');
  return { destroy: () => node.removeAttribute(REGION_ATTR) };
}

const touches = (a: Rect, b: Rect, gap: number) =>
  a.x <= b.x + b.w + gap && b.x <= a.x + a.w + gap && a.y <= b.y + b.h + gap && b.y <= a.y + a.h + gap;
const union = (a: Rect, b: Rect): Rect => {
  const x = Math.min(a.x, b.x);
  const y = Math.min(a.y, b.y);
  return { x, y, w: Math.max(a.x + a.w, b.x + b.w) - x, h: Math.max(a.y + a.h, b.y + b.h) - y };
};

/** 超过 `max` 条时合并相邻/重叠的矩形（先合并相互接触的，仍超则合并最近的两条）。 */
export function mergeRects(rects: Rect[], max = MAX_RECTS): Rect[] {
  const out = [...rects];
  for (let pass = 0; out.length > max && pass < 2; pass++) {
    const gap = pass === 0 ? 4 : 1e9;
    for (let i = 0; i < out.length && out.length > max; i++) {
      for (let j = i + 1; j < out.length && out.length > max; ) {
        const a = out[i];
        const b = out[j];
        if (a && b && touches(a, b, gap)) {
          out[i] = union(a, b);
          out.splice(j, 1);
          j = i + 1;
        } else j++;
      }
    }
  }
  return out;
}

/** 收集当前文档里全部交互区矩形（跳过 0 尺寸/隐藏的）。 */
export function collectRects(doc: Document = document): Rect[] {
  const rects: Rect[] = [];
  for (const el of doc.querySelectorAll<HTMLElement>(SELECTOR)) {
    const r = el.getBoundingClientRect();
    if (!(r.width > 0 && r.height > 0)) continue;
    rects.push({ x: Math.round(r.left), y: Math.round(r.top), w: Math.round(r.width), h: Math.round(r.height) });
  }
  return mergeRects(rects);
}

export interface RegionReporter {
  /** 立即量一次并上报（变化才发）；返回上报完成。 */
  flush(): Promise<void>;
  stop(): void;
}

export function startRegionReporter(driver: HudDriver, doc: Document = document): RegionReporter {
  let last = '';
  let timer: ReturnType<typeof setTimeout> | null = null;
  let stopped = false;

  const flush = async () => {
    if (stopped) return;
    const rects = collectRects(doc);
    const key = JSON.stringify(rects);
    if (key === last) return;
    last = key;
    try {
      await driver.setInteractiveRegions(rects);
    } catch {
      last = ''; // 上报失败：下次变化（或下次 flush）重试
    }
  };
  const schedule = () => {
    if (stopped || timer !== null) return;
    timer = setTimeout(() => {
      timer = null;
      if (typeof requestAnimationFrame === 'function') requestAnimationFrame(() => void flush());
      else void flush();
    }, DEBOUNCE_MS);
  };

  const mo = typeof MutationObserver !== 'undefined' ? new MutationObserver(schedule) : null;
  mo?.observe(doc.body, { childList: true, subtree: true, characterData: true, attributes: true, attributeFilter: ['class', 'style', 'hidden', REGION_ATTR] });
  const ro = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(schedule) : null;
  ro?.observe(doc.body);
  doc.defaultView?.addEventListener('resize', schedule);
  schedule();

  return {
    flush,
    stop() {
      stopped = true;
      if (timer !== null) clearTimeout(timer);
      mo?.disconnect();
      ro?.disconnect();
      doc.defaultView?.removeEventListener('resize', schedule);
    },
  };
}
