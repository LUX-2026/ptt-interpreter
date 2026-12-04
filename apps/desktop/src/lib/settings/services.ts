// 设置首屏的真实服务（T-0052a）：读写配置、应用预设、导入导出、恢复推荐。命令来自生成的 bindings；
// 密钥永远以占位回传（后端脱敏），前端不持有明文。
import { commands, type ConfigImportArgs, type PresetId } from '$lib/bindings';
import { unwrap, type IpcResult } from '$lib/ipc';
import type { ConfigView, ImportOutcome, PresetApplied } from './types';

export interface SettingsApi {
  getConfig(): Promise<IpcResult<unknown>>;
  setConfig(patch: never): Promise<IpcResult<unknown>>;
  /** 发言方式三态（N-1164）：`speak_mode_set` 的原始回执。 */
  speakMode(mode: 'off' | 'hold' | 'auto'): Promise<IpcResult<unknown>>;
  applyPreset(id: PresetId): Promise<IpcResult<unknown>>;
  configExport(): Promise<IpcResult<{ text: string }>>;
  configImport(args: ConfigImportArgs): Promise<IpcResult<unknown>>;
  restoreRecommended(): Promise<IpcResult<unknown>>;
}

const realApi: SettingsApi = {
  getConfig: () => commands.getConfig(),
  setConfig: (p) => commands.setConfig(p),
  speakMode: (mode) => commands.speakModeSet(mode),
  applyPreset: (id) => commands.applyPreset(id),
  configExport: () => commands.configExport(),
  configImport: (a) => commands.configImport(a),
  restoreRecommended: () => commands.restoreRecommended(),
};

/** `a.b.c` + 值 → `{a:{b:{c:值}}}`（set_config 是 JSON merge patch）。 */
function nest(path: string, value: unknown): Record<string, unknown> {
  return path
    .split('.')
    .reverse()
    .reduce<unknown>((acc, key) => ({ [key]: acc }), value) as Record<string, unknown>;
}

export function createSettingsServices(api: SettingsApi = realApi) {
  return {
    loadConfig: async () => unwrap(await api.getConfig()) as ConfigView,
    patch: async (path: string, value: unknown) => unwrap(await api.setConfig(nest(path, value) as never)) as ConfigView,
    /** 三态发言方式：先 `speak_mode_set`，再读一次完整配置（三态控件与保存状态都以配置真源为准）。 */
    speakMode: async (mode: 'off' | 'hold' | 'auto') => {
      unwrap(await api.speakMode(mode));
      return unwrap(await api.getConfig()) as ConfigView;
    },
    applyPreset: async (id: PresetId) => unwrap(await api.applyPreset(id)) as PresetApplied,
    exportConfig: async () => unwrap(await api.configExport()).text,
    importConfig: async (text: string) => unwrap(await api.configImport({ text, path: null })) as ImportOutcome,
    restore: async () => unwrap(await api.restoreRecommended()) as ConfigView,
  };
}

export const realSettingsServices = createSettingsServices();
