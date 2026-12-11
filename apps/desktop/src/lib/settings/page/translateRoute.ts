// 翻译路由的真实 IPC（票 23，自 tabs/translate/services.ts 迁入）：读后端此刻实际在用的后端、
// 订阅 `llm_status` 的自动切换、执行 `translate_route_reset`。只读；写配置一律经 SettingsShell 的 patch。
import { commands, events, type TranslateRouteDto } from '$lib/bindings';
import { unwrap } from '$lib/ipc';

/** 翻译后端被自动切换（`llm_status` state=switched）。 */
export interface TranslateRouteSwitch {
  backend: string;
}

export interface TranslateRouteServices {
  /** 读后端此刻的实际路由（`translate_route_status`，不是配置期望值）。 */
  routeStatus(): Promise<TranslateRouteDto>;
  /** 订阅翻译后端被自动切换的事件；返回取消订阅函数。订阅失败不影响其他控件。 */
  onRouteSwitch(cb: (s: TranslateRouteSwitch) => void): () => void;
  /** [切回主服务] → `translate_route_reset`。 */
  switchBack(): Promise<{ switched_back: number }>;
}

export const realTranslateRouteServices: TranslateRouteServices = {
  routeStatus: async () => unwrap(await commands.translateRouteStatus()),
  onRouteSwitch: (cb) => {
    let off: (() => void) | undefined;
    let cancelled = false;
    try {
      void events.llmStatus
        .listen((e) => {
          const d = e.payload.data;
          if (d.task === 'translate' && d.state === 'switched') cb({ backend: d.backend });
        })
        .then((un) => {
          if (cancelled) un();
          else off = un;
        })
        .catch(() => {
          /* 订阅失败不影响设置页其他部分 */
        });
    } catch {
      /* 非 Tauri 环境（测试/浏览器）没有事件桥：静默降级为不订阅 */
    }
    return () => {
      cancelled = true;
      off?.();
    };
  },
  switchBack: async () => unwrap(await commands.translateRouteReset()),
};
