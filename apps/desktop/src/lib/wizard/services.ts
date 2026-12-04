// 向导服务的“全部未就绪”占位实现（组件默认值 / 测试基线），**不是生产实现**：
// 生产窗口入口（windows/wizard/main.ts）注入 `realServices.ts` 的真实实现；单元测试注入假实现或用本占位。
import { NotReadyError } from './logic';
import type { WizardServices } from './types';

const nr = (command: string) => (): Promise<never> => Promise.reject(new NotReadyError(command));

export const notReadyServices: WizardServices = {
  runCheck: nr('bench_run'),
  getPerms: nr('perms_check'),
  setSpeakMode: nr('speak_mode_set'),
  getSpeakMode: nr('speak_mode_get'),
  authorize: nr('perms_request'),
  openSystemSettings: nr('perms_open_settings'),
  virtualMicStatus: nr('virtual_mic_status'),
  openVmicInstaller: nr('virtual_mic_open_installer'),
  openSoundSettings: nr('perms_open_settings'),
  restartApp: nr('app_restart'),
  testAi: nr('translate_test'),
  probeLocal: nr('local_llm_probe'),
  translateSample: nr('translate_test'),
  vmicStart: nr('driver_status'),
  vmicInstall: nr('driver_install'),
  vmicPoll: nr('driver_status'),
  vmicRepair: nr('driver_repair'),
  vmicLoopback: nr('driver_loopback_test'),
  diskCheck: nr('models_disk_check'),
  saveProgress: nr('onboarding_set'),
  closeWindow: nr('close_window'),
};
