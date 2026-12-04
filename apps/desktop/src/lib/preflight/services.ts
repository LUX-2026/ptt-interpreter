// 会前自检的 IPC 与“修复动作”接线：组件只依赖 PreflightServices，测试注入替身。
import { commands, type PreflightFix, type PreflightLoopback, type PreflightReport } from '$lib/bindings';
import { tauriQuickApi } from '$lib/quick/api';

export interface PreflightServices {
  run(): Promise<PreflightReport | null>;
  loopback(audible: boolean): Promise<PreflightLoopback | null>;
  /** 执行修复按钮；返回 true 表示做完后应重新自检。 */
  fix(fix: PreflightFix): Promise<boolean>;
}

export const realPreflightServices: PreflightServices = {
  async run() {
    const r = await commands.preflightRun();
    return r.status === 'ok' ? r.data : null;
  },
  async loopback(audible) {
    const r = await commands.preflightLoopback(audible, false);
    return r.status === 'ok' ? r.data : null;
  },
  async fix(fix) {
    switch (fix.kind) {
      case 'request_perm':
        // 麦克风授权经自检修复入口触发系统授权框；其它权限只能去系统设置
        if (fix.arg === 'microphone') await commands.fixCheck('mic');
        else if (fix.arg) await commands.permsOpenSettings(fix.arg);
        return true;
      case 'open_settings':
        if (fix.arg) await commands.permsOpenSettings(fix.arg);
        return false;
      case 'open_route':
        if (fix.arg) await tauriQuickApi.openMain(fix.arg);
        return false;
      case 'open_wizard':
        await tauriQuickApi.openWizard();
        return false;
      case 'copy':
        if (fix.arg) await navigator.clipboard.writeText(fix.arg);
        return false;
      default:
        return false;
    }
  },
};
