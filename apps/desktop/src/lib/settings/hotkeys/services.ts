// 热键设置页的真实 IPC 实现（commands 来自生成的 bindings）。
// 保存顺序（T-0051A）：`hotkeys_check` 先判 → `set_config` / `scene_update` 在后端“先试注册、成功再落盘”，
// 失败抛 `E_HOTKEY_CONFLICT`（detail=`hotkey:<键名>:<原因>`），旧键保持不动。
import { commands, events } from '$lib/bindings';
import { unwrap } from '$lib/ipc';
import { isSceneRowKey, sceneIdOf, type HotkeyChanges, type HotkeyIssue, type SceneKeyRow, type SpecError } from './types';

export interface HotkeyData {
  /** `hotkeys.*` 当前取值（缺的键用默认值）。 */
  values: Record<string, string>;
  /** `hotkeys.auto_open_run`（票 10 / U-36，默认关）：运行关着时按说话热键是否先开运行。 */
  autoOpenRun: boolean;
  /** 用户场景（内置场景只读，不能绑热键）。 */
  scenes: SceneKeyRow[];
}

/** 一批热键改动中途失败：前面 `saved` 项已经落盘，第 `failedIndex` 项（1 起）失败，`cause` 是原错误。 */
export class PartialApplyError extends Error {
  constructor(
    readonly saved: number,
    readonly failedIndex: number,
    readonly total: number,
    readonly cause: unknown,
  ) {
    super('partial_apply');
    this.name = 'PartialApplyError';
  }
}

export interface HotkeyServices {
  load(): Promise<HotkeyData>;
  check(map: Record<string, string>): Promise<HotkeyIssue[]>;
  apply(changes: HotkeyChanges): Promise<void>;
  /** [测试]：后端临时监听约 5 秒，返回是否按到（经事件 `hotkey_test_result`；超时兜底为 false）。 */
  test(key: string): Promise<boolean>;
  /** 录入热键时暂停（true）/恢复（false）全局热键派发；运行态，不改配置。 */
  suspend(on: boolean): Promise<void>;
  /** 「热键自动开运行」开关（`hotkeys.auto_open_run`，票 10；默认关）。 */
  setAutoOpenRun(on: boolean): Promise<void>;
}

/** [测试] 的等待上限：后端窗口 5 秒 + 余量；超过仍无结果按“没收到”处理。 */
export const TEST_TIMEOUT_MS = 8000;

const SPEC_ERRORS: readonly string[] = [
  'empty',
  'no_key',
  'multiple_keys',
  'unknown_key',
  'no_modifier',
  'shift_only',
  'option_only',
];

/** bindings 的宽类型 → 界面用的收窄类型（未知的 invalid 标签按“不能用作快捷键”处理）。 */
export function narrowIssue(i: { key: string; kind: string; detail: string }): HotkeyIssue {
  if (i.kind === 'app') return { key: i.key, kind: 'app', detail: i.detail };
  if (i.kind === 'reserved') return { key: i.key, kind: 'reserved', detail: i.detail };
  const detail = (SPEC_ERRORS.includes(i.detail) ? i.detail : 'unknown_key') as SpecError;
  return { key: i.key, kind: 'invalid', detail };
}

export const realHotkeyServices: HotkeyServices = {
  async load() {
    const cfg = unwrap(await commands.getConfig()) as { hotkeys?: Record<string, unknown> };
    const values: Record<string, string> = {};
    for (const [k, v] of Object.entries(cfg.hotkeys ?? {})) if (typeof v === 'string') values[k] = v;
    const list = unwrap(await commands.sceneList());
    const scenes = list.user.map((s) => ({ id: s.id, name: s.name, hotkey: s.hotkey ?? '' }));
    const autoOpenRun =
      (cfg.hotkeys as Record<string, unknown> | undefined)?.auto_open_run === true;
    return { values, autoOpenRun, scenes };
  },

  async setAutoOpenRun(on) {
    unwrap(await commands.setConfig({ hotkeys: { auto_open_run: on } } as never));
  },

  async check(map) {
    return unwrap(await commands.hotkeysCheck(map)).map(narrowIssue);
  },

  async test(key) {
    // 先挂监听再发命令：结果事件可能在命令返回前后到达。
    // P3-v2-14-4：超时/结果到达/命令失败/listen 失败，任一路径都要释放监听——包括 listen 还没 resolve 就已结束的情形。
    let unlisten: (() => void) | undefined;
    let done = false;
    let finish: (v: boolean) => void = () => {};
    const received = new Promise<boolean>((resolve) => {
      const timer = setTimeout(() => finish(false), TEST_TIMEOUT_MS);
      finish = (v) => {
        if (done) return;
        done = true;
        clearTimeout(timer);
        unlisten?.();
        resolve(v);
      };
      events.hotkeyTestResult
        .listen((e) => {
          if (e.payload.key === key) finish(e.payload.received);
        })
        .then((u) => {
          if (done) u(); // 已经结束（超时/失败）才拿到取消函数：立刻取消，不泄漏
          else unlisten = u;
        })
        .catch(() => finish(false)); // 监听不上：当作没收到，不悬挂到超时
    });
    try {
      unwrap(await commands.hotkeyTest(key));
    } catch (e) {
      finish(false);
      throw e;
    }
    return received;
  },

  async suspend(on) {
    unwrap(await commands.hotkeysSuspend(on));
  },

  async apply(changes) {
    const hot: Record<string, string> = {};
    const scenes: [string, string][] = [];
    for (const [k, spec] of Object.entries(changes)) {
      if (isSceneRowKey(k)) scenes.push([sceneIdOf(k), spec]);
      else hot[k] = spec;
    }
    // 多次落盘不是原子的：按顺序执行，中途失败时带上“已保存几项、第几项失败”，由界面重读并说清。
    const hotN = Object.keys(hot).length;
    const total = hotN + scenes.length;
    let saved = 0;
    try {
      if (hotN > 0) {
        unwrap(await commands.setConfig({ hotkeys: hot } as never));
        saved += hotN;
      }
      for (const [id, spec] of scenes) {
        unwrap(await commands.sceneUpdate(id, null, null, spec));
        saved += 1;
      }
    } catch (cause) {
      if (saved === 0) throw cause; // 一项都没落盘：就是普通失败，旧键都还在
      throw new PartialApplyError(saved, saved + 1, total, cause);
    }
  },
};
