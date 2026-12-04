// 常用语的数据形状与上限：镜像 crates/core/src/quick_phrase.rs 与 spec/config.schema.json 的 `speak.phrases[]`。
// 接线（IPC 命令 speak_phrase / replay_last、事件 phrase_cache，见 spec/ipc.md）并经 tauri-specta
// 生成 bindings 后，应改为引用 bindings（不手改 bindings.ts）；此处为待 bindings 替换的手写镜像。

/** 常用语条数上限（功能设计 §15）。 */
export const MAX_PHRASES = 12;
/** 热键 ⌃⌥1…⌃⌥6 对应的槽位数。 */
export const HOTKEY_SLOTS = 6;
/** 单条常用语字数上限（与 core `MAX_PHRASE_CHARS` 一致）。 */
export const MAX_PHRASE_CHARS = 200;
/** 常用语名称字数上限（与 core `MAX_LABEL_CHARS` 一致）。 */
export const MAX_LABEL_CHARS = 20;

/** `speak.phrases[]` 的一项。`lang: 'auto'` 表示跟随“我说的语言”。 */
export interface Phrase {
  id: string;
  label: string;
  text: string;
  lang: string;
}

/** 预翻译缓存状态（事件 `phrase_cache` 的 `state`）。 */
export type CacheStatus = 'missing' | 'pending' | 'ready' | 'failed';

/** 快捷入口动作（悬浮窗按钮、菜单栏项、全局热键共用）。 */
export type QuickAction =
  | { kind: 'phrase_slot'; n: number }
  | { kind: 'phrase'; id: string }
  | { kind: 'replay' };

/** 后端接口（待接线）：与 spec/ipc.md 的命令一一对应。 */
export interface QuickSpeakApi {
  /** `speak_phrase{id}` */
  speakPhrase(id: string): Promise<void>;
  /** `replay_last()` */
  replayLast(): Promise<void>;
}
