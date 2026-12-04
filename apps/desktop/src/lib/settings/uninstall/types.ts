// 卸载与清理的数据形状：镜像命令 `uninstall_plan` / `uninstall_run`（spec/ipc.md 增补 + 「设置子页」）。
// 清除数据（音频缓存/用量/历史/设置）复用 T-0038 的 `lib/privacy`（EraseItem、canErase、PrivacyPanel），不在此重写。
// bindings 生成后改为引用 bindings（不手改 bindings.ts）。

export type UninstallItemId = 'app_settings' | 'models' | 'history' | 'driver';

/** 界面顺序：先常规后用户数据，驱动最后。 */
export const UNINSTALL_ITEMS: readonly UninstallItemId[] = ['app_settings', 'models', 'history', 'driver'];

/** `uninstall_plan` 返回的一项。 */
export interface UninstallPlanItem {
  item: UninstallItemId;
  path: string;
  /** 占用字节；未知为 null。 */
  size: number | null;
  /** 默认勾选（UI设计 §20.9：应用设置、模型文件；历史、驱动默认不勾）。 */
  default_checked: boolean;
}

/** `uninstall_run` 的结果：哪些清掉了，哪些没做成（附白话的手动步骤，如驱动需管理员权限）。 */
export interface UninstallResult {
  cleared: UninstallItemId[];
  failed: { item: UninstallItemId; hint: string }[];
}

/** 删除后无法找回、须输入确认词的项（用户数据与设置；模型可重新下载，驱动可重装）。 */
// v1 模型随包、应用内不能重新下载，删除后也要重装应用才能找回，所以同样须确认词（后端也会校验）。
export const UNINSTALL_IRREVERSIBLE: readonly UninstallItemId[] = ['app_settings', 'models', 'history'];
