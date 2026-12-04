// 用量与预算页的真实 IPC：usage_get / clear_usage / get_config / set_config 与 `usage_update` 事件。
import { commands, events } from '$lib/bindings';
import { unwrap } from '$lib/ipc';
import { realSettingsServices } from '../services';
import type { UsageServices } from './logic';

export const realUsageServices: UsageServices = {
  loadConfig: realSettingsServices.loadConfig,
  patch: realSettingsServices.patch,
  usage: async (range) => unwrap(await commands.usageGet(range)),
  clear: async () => {
    unwrap(await commands.clearUsage());
  },
  onUpdate: (cb) => {
    let off: (() => void) | undefined;
    let cancelled = false;
    try {
      void events.usageUpdate
        .listen((e) => cb(e.payload.data))
        .then((un) => {
          if (cancelled) un();
          else off = un;
        })
        .catch(() => {
          /* 订阅失败不影响用量表本身 */
        });
    } catch {
      /* 事件通道不可用（非 Tauri 环境/测试）：不订阅 */
    }
    return () => {
      cancelled = true;
      off?.();
    };
  },
};
