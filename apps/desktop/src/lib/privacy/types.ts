// 隐私/诊断面板的数据形状：来自 tauri-specta 生成的 bindings（Rust 端 `dto.rs` 镜像 crates/core 的 privacy.rs / diagnostics.rs）。
// 命令 get_data_flow / run_erase / run_self_check / fix_check / export_diagnostics 见 spec/ipc.md。
// 此处只重导出类型并保留前端用的常量；不手改 bindings.ts。

import type { EraseItem } from '../bindings';

export type {
  LlmTask,
  ContentKind,
  Locality,
  Destination,
  TaskFlow,
  RealtimeLeg,
  RealtimeFlow,
  DataFlowReport,
  EraseItem,
  EraseFailure,
  EraseReport,
  SelfCheckId,
  SelfCheckItem,
} from '../bindings';

/** 与 Rust 端 EraseItem 的声明顺序一致（先小后大，设置最后）。 */
export const ERASE_ITEMS: readonly EraseItem[] = [
  'audio_cache',
  'usage_stats',
  'history_and_minutes',
  'settings',
];

/** 清除后无法找回、需输入确认词的项（同 Rust `EraseItem::irreversible`）。 */
export const IRREVERSIBLE: readonly EraseItem[] = ['history_and_minutes', 'settings'];

/** 确认词（同 Rust `CONFIRM_WORD`；UI设计 §8.6）。 */
export const CONFIRM_WORD = '清除';
