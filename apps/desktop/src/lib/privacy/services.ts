// 「体检与诊断」的真实服务：health_check / export_diagnostics / diagnostics_reveal / fix_check（后端 `ipc_diag.rs`、`ipc_settings.rs`）。
import { commands } from '$lib/bindings';
import type { HealthReport } from '$lib/bindings';
import { unwrap } from '$lib/ipc';
import type { ExportInfo } from './DiagExportBox.svelte';
import type { SelfCheckId } from './types';

/** `fix_check` 的结果：`done=true` 已解决；否则 `message` 是白话的“下一步请你做什么”。 */
export interface FixResult {
  done: boolean;
  message: string;
}

export interface DiagServices {
  /** 一键体检：实时跑一遍全部检查（只读、不弹授权框、不出声）。 */
  healthCheck(): Promise<HealthReport>;
  /** 导出诊断包（后端已在访达里选中文件）。 */
  exportBundle(): Promise<ExportInfo>;
  /** 再次在访达里显示已导出的包。 */
  reveal(path: string): Promise<boolean>;
  /** 麦克风=触发系统授权并复查；其余返回白话下一步。 */
  fix(id: SelfCheckId): Promise<FixResult>;
  /** 直达系统设置里的权限页。 */
  openPerm(kind: 'microphone' | 'system_audio'): Promise<void>;
  /** 打开向导的虚拟麦步骤。 */
  openVmicWizard(): Promise<void>;
}

export const realDiagServices: DiagServices = {
  healthCheck: async () => unwrap(await commands.healthCheck()),
  exportBundle: async () => unwrap(await commands.exportDiagnostics()),
  reveal: async (path) => unwrap(await commands.diagnosticsReveal(path)),
  fix: async (id) => unwrap(await commands.fixCheck(id)),
  openPerm: async (kind) => {
    unwrap(await commands.permsOpenSettings(kind));
  },
  openVmicWizard: async () => {
    unwrap(await commands.quickRun('cmd.window.vmic', null));
  },
};
