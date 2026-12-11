// 自测卡“主按钮”的真实命令接线（07 §D5 `primary.action`）。组件/store 只依赖 SelfTestActions，测试注入替身。
// 每个动作做的就是“位置”一行写的事（D44）；不自动改系统设置/不替用户取消静音（D43）。
import { commands, type SelftestExplain, type TranslateTestResult } from '$lib/bindings';
import type { ExportInfo } from '$lib/privacy/DiagExportBox.svelte';
import { unwrap } from '$lib/ipc';
import { tauriQuickApi } from '$lib/quick/api';
import type { ParsedAction } from './logic';

export interface SelfTestActions {
  /** 执行一个非 `resume_and_test` 的动作（`open_route` 由 `openRoute` 处理）。 */
  run(a: ParsedAction): Promise<void>;
  /** `resume_and_test` 的前半：`panic_resume`（后半 `selftest_start{trigger:'resume'}` 在 store）。 */
  panicResume(): Promise<void>;
  /** 导出诊断包（后端已自动在访达中选中）；返回路径、位置白话、摘要全文。 */
  exportDiagnostics(): Promise<ExportInfo>;
  /** 再次在访达中显示已导出的包。 */
  revealDiagnostics(path: string): Promise<boolean>;
  /** 每阶段的人话解释（测了什么/依据/原因/要不要你配合）；读不到 = null。 */
  explain(): Promise<SelftestExplain | null>;
  /** 现在真发一句翻译探测（N-813；复用 `translate_test`，会耗一次额度）。 */
  probeTranslate(): Promise<TranslateTestResult>;
}

/** `openRoute`：主窗口内传入窗内导航；向导/其他窗口走后端 `quick_open_main`。 */
export function tauriSelfTestActions(openRoute?: (route: string) => void): SelfTestActions {
  return {
    async run(a) {
      switch (a.kind) {
        case 'open_settings':
          // N-1147：输入监控的修复动作必须先 `perms_request`（IOHIDRequestAccess 把 app 注册进列表），
          // 否则用户打开系统设置后在「输入监控」列表里找不到同传箱。
          // 目标形态下自测项已不再产出该动作（输入监控不需要），这里保留应急/旧数据兜底。
          if (a.target === 'input_monitoring') {
            unwrap(await commands.permsRequest('input_monitoring'));
          }
          unwrap(await commands.permsOpenSettings(a.target));
          return;
        case 'open_route':
          if (openRoute) openRoute(a.route);
          else await tauriQuickApi.openMain(a.route);
          return;
        case 'driver_install':
          unwrap(await commands.driverInstall());
          return;
        case 'driver_recheck':
          unwrap(await commands.driverStatus(true));
          return;
        case 'driver_repair':
          unwrap(await commands.driverRepair());
          return;
        case 'models_repair': {
          // 后端不告诉是哪个模型：逐个修复状态不是“就绪”的行
          const rows = unwrap(await commands.modelsStatus());
          for (const row of rows) if (row.status !== 'ready') unwrap(await commands.modelsRepair(row.id));
          return;
        }
        case 'unmute':
          unwrap(await commands.speakMute(false));
          return;
        case 'listen_resume':
          unwrap(await commands.listenResume());
          return;
        case 'speak_off':
          unwrap(await commands.speakModeSet('off'));
          return;
        case 'open_sound':
          // N-290：后端 `perms_open_settings` 认 `sound_output`（打开“声音 → 输出”页）
          unwrap(await commands.permsOpenSettings('sound_output'));
          return;
        case 'open_sound_input':
          // 票 03：输入被设成虚拟设备时打开“声音 → 输入”页
          unwrap(await commands.permsOpenSettings('sound_input'));
          return;
        case 'selftest_retry':
        case 'resume_and_test':
        case 'none':
          return; // 重测由 store 做
      }
    },
    async panicResume() {
      unwrap(await commands.panicResume());
    },
    async exportDiagnostics() {
      return unwrap(await commands.exportDiagnostics());
    },
    async revealDiagnostics(path) {
      return unwrap(await commands.diagnosticsReveal(path));
    },
    async explain() {
      try {
        return unwrap(await commands.selftestExplain());
      } catch {
        return null;
      }
    },
    async probeTranslate() {
      return unwrap(await commands.translateTest(null));
    },
  };
}
