// 向导窗口的落点路由（B364②/B436）：缺项横幅让后端打开向导并带 `wizard/<步骤>`；这里把路由字符串解成目标。
// `replay`=重看（从欢迎页开始，关窗不降级 done）；`reset`=重置（显式清空进度，从欢迎页开始）。
export type WizardTarget = 'vmic' | 'permissions' | 'replay' | 'reset';

/** 未识别的路由返回 null（忽略，不改变向导当前位置）。裸 `wizard` 按重看处理（菜单/旧入口）。 */
export function parseWizardRoute(route: unknown): WizardTarget | null {
  if (typeof route !== 'string') return null;
  const s = route.trim();
  if (s === 'wizard') return 'replay';
  const m = /^wizard\/(vmic|permissions|replay|reset)$/.exec(s);
  return m ? (m[1] as WizardTarget) : null;
}
