// 云端实时组 Gemini 模型的内置推荐（票 03，2026-12-01）：候选来自前端常量，不联网、不调 IPC。
// 模型名会过期：合并前按 Google 官方文档核对；过期只改常量与文案，不改交互。
import type { MessageKey } from '$lib/i18n';

/**
 * 翻译专用模型：与 `crates/link/src/protocol.rs` 的 `DEFAULT_TRANSLATE_MODEL` 同值。
 * 漂移由 `cloud.models.test.ts` 直接读 Rust 文件守住，两处必须一起改。
 */
export const GEMINI_TRANSLATE_MODEL = 'gemini-3.5-live-translate-preview';

/**
 * 通用 Live 模型。出处见 git 历史
 * （本机 ADC 实测可用；`-preview` 后缀与 `gemini-2.0-flash-live-001` 会报 model not found）。
 */
export const GEMINI_LIVE_MODEL = 'gemini-live-2.5-flash';

export interface GeminiModelChoice {
  value: string;
  /** 内置项给文案键；当前已保存的非内置值直接显示模型名（`null`）。 */
  labelKey: MessageKey | null;
  /** 是否为内置推荐（界面据此标注「内置」）。 */
  builtin: boolean;
  disabled: boolean;
  /** 禁用原因（仅 `live` 模式下「留空」项）。 */
  reasonKey: MessageKey | null;
}

/**
 * `translate` / `live` 两模式的候选：首项「留空」，两项内置推荐，末尾补当前已保存的非内置值。
 * 「留空」在 `live` 下不可选（通用模式必须显式给模型）；空值与内置值不重复追加。
 */
export function geminiModelChoices(mode: string, saved: string): GeminiModelChoice[] {
  const live = mode === 'live';
  const choices: GeminiModelChoice[] = [
    {
      value: '',
      labelKey: 'settings.cloud.model.default',
      builtin: false,
      disabled: live,
      reasonKey: live ? 'scheme.reason.model' : null,
    },
    {
      value: GEMINI_TRANSLATE_MODEL,
      labelKey: 'settings.cloud.model.builtin_translate',
      builtin: true,
      disabled: false,
      reasonKey: null,
    },
    {
      value: GEMINI_LIVE_MODEL,
      labelKey: 'settings.cloud.model.builtin_live',
      builtin: true,
      disabled: false,
      reasonKey: null,
    },
  ];
  const trimmed = saved.trim();
  if (trimmed !== '' && !choices.some((c) => c.value === trimmed)) {
    choices.push({ value: trimmed, labelKey: null, builtin: false, disabled: false, reasonKey: null });
  }
  return choices;
}
