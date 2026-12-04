// 引导对话框的焦点陷阱（D61④，02 §5.1）：打开时焦点进第一个可操作控件；Tab/Shift+Tab 只在对话框内循环；
// Esc 不关闭向导（向导不能被 Esc 跳过，关闭只用 [稍后再填]/⌘W/红灯，保存进度）；关闭后焦点还给触发者（由调用方记录）。
const FOCUSABLE = [
  'button:not([disabled])',
  'input:not([disabled])',
  'select:not([disabled])',
  'textarea:not([disabled])',
  'a[href]',
  '[tabindex]:not([tabindex="-1"])',
].join(',');

/** 对话框内可操作控件（按 DOM 顺序；`hidden` 祖先下的不算）。 */
export function focusables(root: HTMLElement): HTMLElement[] {
  return Array.from(root.querySelectorAll<HTMLElement>(FOCUSABLE)).filter((el) => !el.closest('[hidden]'));
}

/** Tab 循环的下一个焦点：纯函数，便于测试。`current` 不在列表里时从头/尾进入。 */
export function nextFocusIndex(count: number, current: number, shift: boolean): number {
  if (count <= 0) return -1;
  if (current < 0 || current >= count) return shift ? count - 1 : 0;
  if (shift) return current === 0 ? count - 1 : current - 1;
  return current === count - 1 ? 0 : current + 1;
}

export function trapFocus(node: HTMLElement, opts: { initial?: boolean } = {}) {
  const onKey = (e: KeyboardEvent) => {
    if (e.key === 'Escape') {
      // 向导不因 Esc 关闭；子区展开态的收起由组件自己处理（先于本处理器调用 stopPropagation 不需要）。
      e.preventDefault();
      return;
    }
    if (e.key !== 'Tab') return;
    const list = focusables(node);
    if (list.length === 0) {
      e.preventDefault();
      return;
    }
    const cur = list.indexOf(document.activeElement as HTMLElement);
    const to = nextFocusIndex(list.length, cur, e.shiftKey);
    // 只在边界处接管；中间的 Tab 交给浏览器（保持 DOM 顺序）。
    if (cur === -1 || (!e.shiftKey && cur === list.length - 1) || (e.shiftKey && cur === 0)) {
      e.preventDefault();
      list[to]?.focus();
    }
  };
  node.addEventListener('keydown', onKey);
  if (opts.initial !== false) {
    const first = focusables(node)[0];
    (first ?? node).focus();
  }
  return {
    destroy() {
      node.removeEventListener('keydown', onKey);
    },
  };
}
