// 设置二级页的真实 IPC（票 32）：快捷键走既有 hotkeys 服务；这里只包虚拟麦状态 / 打开安装包 /
// 打开系统声音设置 / 版本号。页面测试可注入替身，不依赖 Tauri。
import { commands } from '$lib/bindings';
import type { PackPlanDto, VirtualMicStatusDto } from '$lib/bindings';
import { unwrap } from '$lib/ipc';

/** 后端 `virtual_mic_status` 的快照（四态 + 设备清单 + 重启动作）；不再有单一 `installed`。 */
export type VmicStatusView = VirtualMicStatusDto;

export interface BuildInfoView {
  version: string;
  git_sha: string;
  built_at: string;
}

export interface SubpageServices {
  virtualMicStatus(): Promise<VmicStatusView>;
  virtualMicSetTarget(uid: string, name: string): Promise<VmicStatusView>;
  virtualMicAcknowledge(): Promise<VmicStatusView>;
  openInstaller(): Promise<void>;
  openSoundSettings(): Promise<void>;
  restartApp(): Promise<void>;
  openLicenses(): Promise<void>;
  buildInfo(): Promise<BuildInfoView>;
  /** 包型 / 计划 / 每槽来源（验收 41）；读不到时为 `null`，关于页显示“未知”。 */
  packPlan(): Promise<PackPlanDto | null>;
}

export const realSubpageServices: SubpageServices = {
  async virtualMicStatus() {
    return unwrap(await commands.virtualMicStatus());
  },
  async virtualMicSetTarget(uid, name) {
    return unwrap(await commands.virtualMicSetTarget(uid, name));
  },
  async virtualMicAcknowledge() {
    return unwrap(await commands.virtualMicAcknowledge());
  },
  async openInstaller() {
    unwrap(await commands.virtualMicOpenInstaller());
  },
  async openSoundSettings() {
    unwrap(await commands.permsOpenSettings('sound_output'));
  },
  async restartApp() {
    await commands.appRestart();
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
