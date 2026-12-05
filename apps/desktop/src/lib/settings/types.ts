// 设置首屏/预设/导入导出的数据形状：镜像 crates/core 的 preset.rs / config_io.rs / llm_compare.rs（serde 序列化结果）。
// 已接线并由 tauri-specta 生成 bindings 的类型（PresetId、ImportIssue）改为从 bindings 引用；
// 其余（ConfigView、PresetApplied、ImportOutcome、llm_compare 相关）仍是手写镜像：bindings 里 config 是
// 递归 `Value`，与此处 `Record<string, unknown>` 的视图类型不兼容，换掉需要改动调用方，留待设置页接入时一并处理
// （见 git 历史）。此处不手改 bindings.ts。
import type { PresetId } from '../bindings';

/** 可选预设（不含 custom；custom 是状态，不是可选项）。 */
export type { PresetId };
export type PresetState = PresetId | 'custom';

/** 配置的只读视图（get_config 的结果；形状以 spec/config.schema.json 为准，界面只按路径取值）。 */
export type ConfigView = Record<string, unknown>;

export interface PresetChange {
  /** 点分路径，如 `speak.trigger`。 */
  key: string;
  before: unknown;
  after: unknown;
}

export interface PresetApplied {
  config: ConfigView;
  changes: PresetChange[];
}

/** 导入失败的一条原因（`path` 点分路径，文件级问题为空串；`message` 一句白话）；来自 bindings。 */
import type { ImportIssue } from '../bindings';
export type { ImportIssue };

export type ImportOutcome =
  | {
      kind: 'applied';
      config: ConfigView;
      migrated_from: number | null;
      secrets_ignored: boolean;
      /** 导入后仍缺 Key 的云后端名。 */
      needs_key: string[];
    }
  | { kind: 'rejected'; issues: ImportIssue[]; truncated: boolean };

export interface LangOption {
  code: string;
  name: string;
  /** spec/languages.json 的 `enabled`；缺省（测试替身）按可用处理。 */
  enabled?: boolean;
  /** spec/languages.json 的 `verified`；未验证的语言在下拉里禁选并写明原因（N-603）。 */
  verified?: boolean;
}

/** 旧设置子页 id（14 个）：仍是旧深链 `settings/<子页>` 的解析键，见 lib/quick/navigation.ts 的 legacySubTarget。 */
export const SUBPAGES = ['ai', 'scenes', 'voice', 'overlay', 'hotkeys', 'hotwords', 'phrases', 'history', 'models', 'speakers', 'diagnostics', 'auto', 'usage', 'uninstall'] as const;

/** 设置二级页（票 32）：`#/settings/sub/<id>`；进入后用「返回设置」替掉左栏三项，返回回「更多」组。
 *  N-1179：快捷键不再是二级页，旧 `settings/sub/shortcuts` 路由由 navigation 归一到高级设置·快捷键标签。
 *  票 25：常用方案（内部称场景/预设）也挂二级页，内容为 ScenesPage + 内置常用方案条。
 *  票 08：模型页挂二级页，支持 `?focus=models-listen|models-speak|models-helper` 定位。 */
export const SETTINGS_SUBPAGES = ['scenes', 'terms', 'phrases', 'models', 'mic-guide', 'about'] as const;
export type SettingsSubpageId = (typeof SETTINGS_SUBPAGES)[number];
export function isSettingsSubpage(s: string): s is SettingsSubpageId {
  return (SETTINGS_SUBPAGES as readonly string[]).includes(s);
}

/** 设置高级标签显示的“当前场景”（与场景页、会议页卡片、字幕窗 chip 同一个事实：`tray_state.scene`）。 */
export interface CurrentSceneView {
  name: string | null;
  dirty: boolean;
}

/** 设置标签里写配置的函数：第三个参数是所在设置行的 id（= `SettingRow` 的 testid），行内保存状态按它显式归属（N-413）。 */
/** 写单个配置键；失败回滚后返回 false（外壳已给白话提示），成功返回 true/void（测试替身可返回 void）。 */
export type PatchFn = (path: string, value: unknown, rowId?: string) => Promise<void | boolean>;

/** 发言方式三态（N-1164）：与首页、面板同一份 `speak.mode`，经 `speak_mode_set` 写。 */
export type SpeakModeValue = 'off' | 'hold' | 'auto';
export type SpeakModeFn = (mode: SpeakModeValue, rowId?: string) => Promise<void | boolean>;
