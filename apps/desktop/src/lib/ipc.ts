// IPC 辅助：bindings.ts 的命令返回 {status,data|error}，此处统一解包与 not-ready 识别。
import type { AppErrorDto } from './bindings';

/** 前端内置的契约版本期望值（spec/ipc.md get_snapshot.api_version）。 */
export const EXPECTED_API_VERSION = 1;

export type IpcResult<T> = { status: 'ok'; data: T } | { status: 'error'; error: AppErrorDto };

export class IpcError extends Error {
  readonly dto: AppErrorDto;
  constructor(dto: AppErrorDto) {
    super(dto.user_message);
    this.name = 'IpcError';
    this.dto = dto;
  }
}

export function unwrap<T>(r: IpcResult<T>): T {
  if (r.status === 'ok') return r.data;
  throw new IpcError(r.error);
}

/** 后端未实现的命令：detail 以 `not_ready:` 开头（见 src-tauri/src/ipc.rs）。 */
export function isNotReady(e: unknown): boolean {
  const dto = e instanceof IpcError ? e.dto : (e as Partial<AppErrorDto> | null);
  return typeof dto?.detail === 'string' && dto.detail.startsWith('not_ready:');
}
