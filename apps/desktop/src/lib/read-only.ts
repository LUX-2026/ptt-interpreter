// 启动期只读（migration-truth/03）：数据来自更新版本 / 迁移失败时，主窗口顶部出只读横幅；
// 只读下写入入口（改译文 / 说话人改名·合并 / 设置保存）被后端拒绝，就地给**同一条原因文案**，不静默失败。
// 原因由 `tray_state.read_only` 给出；写入被拒的错误 detail 见 `spec/errors.md`（`config_read_only` / `store_read_only`）。
import { t } from '$lib/i18n';

export type ReadOnlyReason = 'newer_version' | 'migration_failed';

export interface ReadOnlyInfo {
  reason: ReadOnlyReason;
  /** 数据里记录的版本号（仅用于展示口径，不直接进界面文案）。 */
  found?: number;
}

/** 当前只读快照——由主窗口从 `tray_state.read_only` 同步过来，供深层的写入失败解释复用。 */
let current: ReadOnlyInfo | null = null;

export function setReadOnlyInfo(info: ReadOnlyInfo | null | undefined): void {
  current = info ?? null;
}

/** 当前是否只读（以及原因）；深层组件据此隐藏写入入口（设置保存 / 纪要整理 / 话题维护）。 */
export function getReadOnlyInfo(): ReadOnlyInfo | null {
  return current;
}

/** 后端写入被只读拒绝（config 保存 `config_read_only`；会话库写入 `store_read_only`）。 */
export function isReadOnlyWriteError(e: unknown): boolean {
  const dto = (e as { dto?: { detail?: unknown } } | null)?.dto;
  const detail = typeof dto?.detail === 'string' ? dto.detail : null;
  return detail === 'config_read_only' || detail === 'store_read_only';
}

/** 只读横幅逐字（两种原因各一条，不合并成「出错了」；逐字以组件与测试为准）。 */
export function readOnlyBannerText(reason: ReadOnlyReason): string {
  return t(reason === 'newer_version' ? 'read_only.newer_version' : 'read_only.migration_failed');
}

/** 写入被拒的说明：与顶部横幅同一条原因；拿不到原因时（竞态）给一句中性只读事实，仍不静默。 */
export function readOnlyWriteMessage(): string {
  if (!current) return t('read_only.write_fallback');
  return readOnlyBannerText(current.reason);
}
