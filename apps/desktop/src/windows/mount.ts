import { mount, type Component } from 'svelte';
import '../app.css';
import { installFocusGuard } from '../lib/window-focus';

// ?mock=1 演示数据模式（仅 dev、非 Tauri 壳内；生产构建里这行被 DEV 判断剪掉）。
if (import.meta.env.DEV) {
  const m = await import('../lib/mock');
  if (m.isMockRequested()) m.installMock();
}

/** 各窗口入口共用：把窗口根组件挂到 #app（可选传入根组件 props，如字幕窗的事件 feed）。 */
// eslint-disable-next-line @typescript-eslint/no-explicit-any -- 各窗口根组件的 props 形状不同，这里只负责转交
export function mountApp(root: Component<any>, props: Record<string, unknown> = {}) {
  const target = document.getElementById('app');
  if (!target) throw new Error('missing #app');
  installFocusGuard(); // N-160：菜单栏（Accessory）应用的输入框要能拿到键盘焦点
  return mount(root, { target, props });
}
