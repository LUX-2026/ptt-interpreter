// 「卸载与清理」的真实服务：uninstall_plan / uninstall_run（后端 `ipc_models.rs`）、run_erase（清除数据）、
// get_data_flow（数据流向展示）。破坏性操作的二次确认在页面里做，确认词后端会再校验一次。
import { commands } from '$lib/bindings';
import { unwrap } from '$lib/ipc';
import type { DataFlowReport, EraseItem, EraseReport } from '$lib/privacy/types';
import type { UninstallItemId, UninstallPlanItem, UninstallResult } from './types';

export interface UninstallServices {
  plan(): Promise<UninstallPlanItem[]>;
  run(items: UninstallItemId[], confirmText: string): Promise<UninstallResult>;
  erase(items: EraseItem[], confirmText: string): Promise<EraseReport>;
  dataFlow(): Promise<DataFlowReport>;
}

export const realUninstallServices: UninstallServices = {
  plan: async () => unwrap(await commands.uninstallPlan()),
  run: async (items, confirmText) => unwrap(await commands.uninstallRun(items, confirmText)),
  erase: async (items, confirmText) => unwrap(await commands.runErase(items, confirmText)),
  dataFlow: async () => unwrap(await commands.getDataFlow()),
};
