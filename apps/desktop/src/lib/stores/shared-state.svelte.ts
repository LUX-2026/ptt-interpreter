// 跨窗口派生状态的 store 装配：每个 Tauri 窗口各自实例化一份，但都订阅同一份 Rust 真源
// （`tray_state` 事件 + `get_config` 快照），调用同一个 `deriveSharedState`，所以结论逐字一致。
// 禁止在窗口内存真值或另写判断逻辑（docs/design/DESIGN.md §5.1）。
//
// 票 02：`config://changed` 统一在本层订阅（各窗口不再各自 listen）；窗口获焦 / 从隐藏恢复时
// 主动重拉配置与 tray 快照，兜住失焦期间漏掉的广播（不是轮询）。
import { configKnown, readConfigOnce } from '$lib/link/readiness';
import { tauriQuickApi, tauriQuickEvents } from '$lib/quick/api';
import {
  affectsDerived,
  deriveSharedState,
  fromBackend,
  EMPTY_SHARED_INPUT,
  type BackendTray,
  type SharedDerivedState,
} from './shared-derived';

export interface SharedStateApi {
  /** `get_config` 快照（嵌套 JSON）；读不到返回 null。 */
  getConfig(): Promise<Record<string, unknown> | null>;
  /** `tray_state` 聚合状态事件；返回取消订阅函数。 */
  onTrayState(cb: (tray: BackendTray) => void): Promise<() => void>;
  /** `config://changed` 广播（`paths` = 本次变化的配置路径）。可选：旧装配 / 测试可省。 */
  onConfigChanged?(cb: (paths: string[]) => void): Promise<() => void>;
  /** 窗口获焦 / 从隐藏恢复；用于漏广播后的兜底重读。可选。 */
  onFocus?(cb: () => void): Promise<() => void>;
  /** 主动拉一次 tray 快照（获焦兜底用）。可选。 */
  getTrayState?(): Promise<BackendTray | null>;
}

/** Tauri 窗口获焦 / 重新可见的回调来源；非 Tauri 环境（测试注入）不会走到这里。 */
async function tauriOnFocus(cb: () => void): Promise<() => void> {
  const mod = await import('@tauri-apps/api/window');
  const win = mod.getCurrentWindow();
  const offFocus = await win.onFocusChanged((e) => {
    if (e.payload) cb();
  });
  // Tauri 的 hide/show 不一定改焦点：再用 visibilitychange 兜一层，重复触发由调用方幂等处理。
  const onVisibility = () => {
    if (document.visibilityState === 'visible') cb();
  };
  document.addEventListener('visibilitychange', onVisibility);
  return () => {
    offFocus();
    document.removeEventListener('visibilitychange', onVisibility);
  };
}

/** 生产装配：复用快捷操作体系既有的 IPC / 事件接线，不新增后端契约。 */
export const tauriSharedStateApi: SharedStateApi = {
  getConfig: () => tauriQuickApi.getConfig(),
  getTrayState: () => tauriQuickApi.trayState(),
  onTrayState: (cb) => tauriQuickEvents.trayState(cb),
  onConfigChanged: (cb) =>
    tauriQuickEvents.configChanged
      ? tauriQuickEvents.configChanged((p) => cb(p.paths))
      : Promise.resolve(() => {}),
  onFocus: tauriOnFocus,
};

export class SharedStateStore {
  /** 唯一派生结论；窗口只读它渲染。 */
  derived = $state<SharedDerivedState>(deriveSharedState(EMPTY_SHARED_INPUT));

  /** 最近一次配置快照（只读）；面板设备 / 语言 / 音色组与首页同源读它（票 47）。 */
  config = $state<Record<string, unknown> | null>(null);

  /** 票 13：`get_config` 读取态；不是 ready 时面板不得按默认值 / 旧值渲染。 */
  configState = $state<'loading' | 'ready' | 'failed'>('loading');

  /** 麦克风或系统声音权限明确被拒（票 76）：面板据此在受限结论下给「重启同传箱」。 */
  permissionDenied = $state(false);

  /** 只有麦克风被拒（`tray_state.pill.micPerm === "denied"`）：说组据此降级并写明原因（票 #132 PERM-3）。 */
  micDenied = $state(false);

  /** 窗口获焦 / 从隐藏恢复的次数（票 29）；面板据此在每次重新显示时重新定位记录组。 */
  displaySeq = $state(0);

  #api: SharedStateApi;
  #config: Record<string, unknown> | null = null;
  #tray: BackendTray | null = null;
  #offs: Array<() => void> = [];

  constructor(api: SharedStateApi = tauriSharedStateApi) {
    this.#api = api;
  }

  /** 应用一份配置快照，按当前 tray 重算。null = 没读到真值（unknown），不算 ready。 */
  setConfig(config: Record<string, unknown> | null): void {
    this.#config = config;
    this.config = config;
    this.configState = configKnown(config) ? 'ready' : 'failed';
    this.#recompute();
  }

  /** 应用一条 `tray_state`，按当前配置重算。 */
  applyTray(tray: BackendTray): void {
    this.#tray = tray;
    this.#recompute();
  }

  /** 先订阅再取快照：两者都到齐前按最保守输入显示。返回是否读到配置。 */
  async init(): Promise<boolean> {
    this.#offs.push(await this.#api.onTrayState((tray) => this.applyTray(tray)));
    if (this.#api.onConfigChanged) {
      this.#offs.push(
        await this.#api.onConfigChanged((paths) => {
          void this.#onConfigPaths(paths);
        }),
      );
    }
    if (this.#api.onFocus) {
      this.#offs.push(
        await this.#api.onFocus(() => {
          this.displaySeq += 1;
          void this.refresh();
        }),
      );
    }
    const tray = await this.#pullTray();
    if (tray) this.applyTray(tray);
    const config = await this.#pullConfig();
    return config !== null;
  }

  /** 获焦 / 从隐藏恢复的兜底：重拉配置与 tray 快照，覆盖失焦期间漏掉的广播。 */
  async refresh(): Promise<void> {
    const tray = await this.#pullTray();
    if (tray) this.applyTray(tray);
    await this.#pullConfig();
  }

  /** 取消订阅（窗口卸载时）。 */
  dispose(): void {
    this.#offs.forEach((off) => off());
    this.#offs = [];
  }

  reset(): void {
    this.dispose();
    this.#config = null;
    this.#tray = null;
    this.config = null;
    this.configState = 'loading';
    this.derived = deriveSharedState(EMPTY_SHARED_INPUT);
  }

  async #onConfigPaths(paths: string[]): Promise<void> {
    // 只重算相关派生：无关键的变化不触发重读 / 重算。
    if (!affectsDerived(paths)) return;
    await this.#pullConfig();
  }

  async #pullConfig(): Promise<Record<string, unknown> | null> {
    // 票 13：与首页 / 设置壳共用读取入口；读不到 = unknown，清掉旧快照，不用旧值冒充。
    const r = await readConfigOnce(() => this.#api.getConfig());
    this.setConfig(r.config);
    return r.config;
  }

  async #pullTray(): Promise<BackendTray | null> {
    if (!this.#api.getTrayState) return null;
    try {
      return await this.#api.getTrayState();
    } catch {
      return null;
    }
  }

  #recompute(): void {
    if (this.#tray === null) return;
    this.derived = deriveSharedState(fromBackend({ tray: this.#tray, config: this.#config }));
    this.micDenied = this.#tray.pill?.micPerm === 'denied';
    this.permissionDenied = this.micDenied || this.#tray.health === 'perm_lost';
  }
}

/** 每个窗口调用一次，得到自己的实例（各自 JS 上下文，但读同一后端来源）。 */
export function createSharedState(api: SharedStateApi = tauriSharedStateApi): SharedStateStore {
  return new SharedStateStore(api);
}
