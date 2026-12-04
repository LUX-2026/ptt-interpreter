// 快捷入口（悬浮窗按钮 / 菜单栏项 / 全局热键）→ 后端命令的分发。
// 只做“动作 → 回调”的映射；真实全局热键由 app 层经平台热键后端注册（见下方桩），前端不做平台判断。
import { HOTKEY_SLOTS, type Phrase, type QuickAction, type QuickSpeakApi } from './types';

export type QuickResult = 'sent' | 'ignored';

/** 执行一个快捷动作。没有对应常用语（槽位为空/已删除）时忽略，不报错、不出声。 */
export async function runQuickAction(
  action: QuickAction,
  phrases: readonly Phrase[],
  api: QuickSpeakApi,
): Promise<QuickResult> {
  switch (action.kind) {
    case 'replay':
      await api.replayLast();
      return 'sent';
    case 'phrase': {
      if (!phrases.some((p) => p.id === action.id)) return 'ignored';
      await api.speakPhrase(action.id);
      return 'sent';
    }
    case 'phrase_slot': {
      if (action.n < 1 || action.n > HOTKEY_SLOTS) return 'ignored';
      const p = phrases[action.n - 1];
      if (!p) return 'ignored';
      await api.speakPhrase(p.id);
      return 'sent';
    }
  }
}

/** 一个待注册的全局热键。 */
export interface QuickHotkey {
  accelerator: string;
  action: QuickAction;
}

/** 热键清单：⌃⌥1…⌃⌥6 对应前 6 条常用语；重播键取配置 `hotkeys.replay`（默认 Ctrl+Alt+Z）。 */
export function quickHotkeys(replayAccelerator = 'Ctrl+Alt+Z'): QuickHotkey[] {
  const slots: QuickHotkey[] = Array.from({ length: HOTKEY_SLOTS }, (_, i) => ({
    accelerator: `Ctrl+Alt+${i + 1}`,
    action: { kind: 'phrase_slot', n: i + 1 },
  }));
  return [...slots, { accelerator: replayAccelerator, action: { kind: 'replay' } }];
}

/**
 * 全局热键注册（桩）：真实注册走平台热键后端（`ptt-platform` 的 HotkeyBackend，需真机验证，见
 * README.md「已知限制」）。桩只返回一个空的注销函数，不监听任何按键。
 */
export function registerQuickHotkeys(hotkeys: readonly QuickHotkey[], onAction: (a: QuickAction) => void): () => void {
  void hotkeys;
  void onAction;
  return () => {};
}

/** 后端未接线时的占位实现：每个调用都以 `not_ready` 形态失败，界面据此提示“还没准备好”。 */
export function notReadyApi(): QuickSpeakApi {
  const fail = (name: string) => () => Promise.reject({ detail: `not_ready:${name}`, user_message: '' });
  return {
    speakPhrase: fail('speak_phrase'),
    replayLast: fail('replay_last'),
  };
}
