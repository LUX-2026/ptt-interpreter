// 设置二级页的真实 IPC（票 32）：快捷键走既有 hotkeys 服务；这里只包虚拟麦状态 / 打开安装包 /
// 打开系统声音设置 / 版本号。页面测试可注入替身，不依赖 Tauri。
import { commands } from '$lib/bindings';
import type { PackPlanDto } from '$lib/bindings';
import { unwrap } from '$lib/ipc';

export interface VmicStatusView {
  installed: boolean;
  display_name: string;
  /** 平台给的安装 / 恢复步骤（已就绪时为空）。 */
  steps: string[];
  /** 安装是否需要管理员密码。 */
  needs_admin: boolean;
}

export interface BuildInfoView {
  version: string;
  git_sha: string;
  built_at: string;
}

export interface SubpageServices {
  virtualMicStatus(): Promise<VmicStatusView>;
  openInstaller(): Promise<void>;
  openSoundSettings(): Promise<void>;
  openLicenses(): Promise<void>;
  buildInfo(): Promise<BuildInfoView>;
  /** 包型 / 计划 / 每槽来源（验收 41）；读不到时为 `null`，关于页显示“未知”。 */
  packPlan(): Promise<PackPlanDto | null>;
}

export const realSubpageServices: SubpageServices = {
  async virtualMicStatus() {
    return unwrap(await commands.virtualMicStatus());
  },
  async openInstaller() {
    unwrap(await commands.virtualMicOpenInstaller());
  },
  async openSoundSettings() {
    unwrap(await commands.permsOpenSettings('sound_output'));
  },
  async openLicenses() {
    unwrap(await commands.licensesOpen());
  },
  async buildInfo() {
    return commands.buildInfo();
  },
  async packPlan() {
    return unwrap(await commands.packPlanGet());
  },
};
