// 键盘焦点守卫（N-160）：菜单栏常驻（Accessory）应用的窗口在应用未激活时，WebView 里的输入框点了没有光标。
// 做法：在可输入元素上按下指针/获得焦点时，若文档没有焦点，就请求原生窗口 setFocus（Rust 侧 tao 的 set_focus
// 会同时 activate 应用并 makeKeyAndOrderFront）。需要能力 `core:window:allow-set-focus`（capabilities/default.json）。
// 非 Tauri 环境（vitest/jsdom、浏览器预览）下静默空操作。

export type FocusRequester = () => Promise<void> | void;

const INPUT_SELECTOR = 'input, textarea, select, [contenteditable=""], [contenteditable="true"]';
const NON_TEXT_INPUT = ['button', 'submit', 'reset', 'checkbox', 'radio', 'range', 'file', 'color'];

/** 事件目标是否是需要键盘的元素（排除 disabled/readonly/按钮类 input）。 */
export function isTextEntry(el: EventTarget | null): boolean {
  if (!(el instanceof Element)) return false;
  const t = el.closest(INPUT_SELECTOR);
  if (!t) return false;
  if (t instanceof HTMLInputElement) return !NON_TEXT_INPUT.includes(t.type) && !t.disabled && !t.readOnly;
  if (t instanceof HTMLTextAreaElement) return !t.disabled && !t.readOnly;
  return true;
}

async function tauriSetFocus(): Promise<void> {
  const mod = await import('@tauri-apps/api/window');
  await mod.getCurrentWindow().setFocus();
}

/** 安装守卫，返回卸载函数。`request` 仅测试注入；`target` 默认 document。 */
export function installFocusGuard(request: FocusRequester = tauriSetFocus, target: Document = document): () => void {
  const handler = (e: Event) => {
    if (!isTextEntry(e.target)) return;
    if (target.hasFocus()) return;
    try {
      void Promise.resolve(request()).catch(() => {});
    } catch {
      /* 非 Tauri 环境：忽略 */
    }
  };
  target.addEventListener('pointerdown', handler, true);
  target.addEventListener('focusin', handler, true);
  return () => {
    target.removeEventListener('pointerdown', handler, true);
    target.removeEventListener('focusin', handler, true);
  };
}
