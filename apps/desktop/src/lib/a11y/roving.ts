// 自研 tabs / radiogroup 的键盘走位（ARIA APG）：方向键前后循环、Home/End 到首/尾、跳过 disabled，
// 焦点随选中移动，组内只有当前项进入 Tab 序列（roving tabindex）。
// 只用原生 DOM，不引第三方，HUD 与主窗组件都可复用。

export type RovingOrientation = 'horizontal' | 'vertical';

/**
 * 计算方向键/Home/End 落到的下标；不该处理（其它键、全禁用）返回 null。
 * `disabled` 与选项一一对应；当前下标可为 -1（尚无选中项）。
 */
export function rovingIndex(
  key: string,
  current: number,
  disabled: readonly boolean[],
  orientation: RovingOrientation,
): number | null {
  const count = disabled.length;
  if (count === 0) return null;
  const enabled = (i: number) => disabled[i] !== true;

  if (key === 'Home') {
    for (let i = 0; i < count; i += 1) if (enabled(i)) return i;
    return null;
  }
  if (key === 'End') {
    for (let i = count - 1; i >= 0; i -= 1) if (enabled(i)) return i;
    return null;
  }

  const horizontal = orientation === 'horizontal';
  const step = horizontal
    ? key === 'ArrowRight'
      ? 1
      : key === 'ArrowLeft'
        ? -1
        : 0
    : key === 'ArrowDown'
      ? 1
      : key === 'ArrowUp'
        ? -1
        : 0;
  if (step === 0) return null;

  const start = current >= 0 && current < count ? current : step === 1 ? -1 : 0;
  for (let n = 1; n <= count; n += 1) {
    const i = (((start + step * n) % count) + count) % count;
    if (enabled(i)) return i;
  }
  return null;
}

/**
 * 组容器上的 keydown 处理器：找到组内 `[role=radio] / [role=tab]`，把键盘落点交给 `activate(index)`，
 * 立即把 roving tabindex 与焦点移到新项（跳过 disabled），阻止滚动页面。
 * 组内全部禁用时不处理，Tab 会自然跳过整个组。
 */
export function rovingKeydown(
  e: KeyboardEvent,
  orientation: RovingOrientation,
  activate: (index: number) => void,
): void {
  const group = e.currentTarget as HTMLElement | null;
  if (!group) return;
  const items = Array.from(group.querySelectorAll<HTMLElement>('[role="radio"], [role="tab"]'));
  if (items.length === 0) return;
  const disabled = items.map(
    (el) => (el as HTMLButtonElement).disabled === true || el.getAttribute('aria-disabled') === 'true',
  );
  const focused = items.indexOf(document.activeElement as HTMLElement);
  const current = focused >= 0 ? focused : disabled.findIndex((d) => !d);
  const next = rovingIndex(e.key, current, disabled, orientation);
  if (next === null) return;
  e.preventDefault();
  activate(next);
  for (const [i, el] of items.entries()) el.tabIndex = i === next ? 0 : -1;
  items[next]?.focus();
}
