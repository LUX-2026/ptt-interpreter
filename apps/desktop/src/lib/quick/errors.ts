// 后端 `error` 事件（ErrorEvent，状态机 ShowBanner）→ 一行“原因 + 下一步”提示（UI设计 §14）。
// 文案取后端的 user_message（白话）；含错误码或为空就退成通用句；按钮按错误类别给出路，不出现错误码与技术名词。
import type { AppErrorDto, ChainTag } from '$lib/bindings';
import { t, tf, type MessageKey } from '$lib/i18n';
import { INPUT_DEVICE_ROUTE, LISTEN_SOURCE_ROUTE } from '$lib/listen/source';
import type { HealthAction, HealthButton, HealthNotice } from './health';

/** 错误提示的类别：决定“下一步”按钮。 */
export type ErrorCategory = 'model' | 'device' | 'ai' | 'other';

/** 缺模型/校验失败/下载失败 → 模型页；设备与权限/虚拟麦 → 向导；翻译鉴权/未配置/额度 → AI 页；其余 → 诊断。 */
export function errorCategory(code: string): ErrorCategory {
  if (code === 'E_MODEL_MISSING' || code === 'E_MODEL_HASH' || code === 'E_DL_FAIL') return 'model';
  if (
    code.startsWith('E_PERM_') ||
    code.startsWith('E_DRIVER_') ||
    code === 'E_DEVICE_LOST' ||
    code === 'E_DEVICE_SAME' ||
    code === 'E_DEVICE_FORMAT_UNSUPPORTED' ||
    code === 'E_NO_INPUT_DEVICE' ||
    code === 'E_SELF_EXCLUDE_UNAVAILABLE'
  )
    return 'device';
  if (code === 'E_TR_AUTH' || code === 'E_TR_UNCONFIGURED' || code === 'E_TR_QUOTA') return 'ai';
  return 'other';
}

// 同室收音（ADR-0023 / 票 A4）：三个错误码的出口都落在设备状态页听源/房间麦克风行
// （`home?focus=listen_source`，滚到该行并短暂高亮），按钮逐字取自 spec/errors.md，不落通用诊断。
const ROOM_ROW: HealthButton = { labelKey: 'quick.err.btn.device_status', action: { type: 'open', route: LISTEN_SOURCE_ROUTE } };
const ROOM_RESELECT: HealthButton = { labelKey: 'quick.err.btn.reselect', action: { type: 'open', route: LISTEN_SOURCE_ROUTE } };
const ROOM_RECHECK: HealthButton = { labelKey: 'quick.health.btn.recheck', action: { type: 'run', id: 'cmd.listen.recheck' } };
const ROOM_PERM: HealthButton = { labelKey: 'quick.health.btn.open_settings', action: { type: 'perm', kind: 'microphone' } };
// 自动切换默认输入还原失败（票 16 / spec/errors.md 注）：不打开向导，落到输入设备行让用户重选。
const AUTO_DEFAULT_RESELECT: HealthButton = { labelKey: 'quick.err.btn.reselect', action: { type: 'open', route: INPUT_DEVICE_ROUTE } };
const DISMISS: HealthButton = { labelKey: 'quick.err.btn.dismiss', action: { type: 'dismiss' } };
// 系统翻译三码（票 19，spec/errors.md）：字幕只剩原文时不能死胡同。出口统一落到设置·语言与翻译组：
// 那里能换翻译方式；「纯本地配置」弹框里就是语言包状态与「下载语言包」（`system_mt_prepare`）。
// `E_TR_SYSMT_UNAVAILABLE` 的「重试」当前没有独立命令（失败句由核心队列自动补译），只给换方式，遗留见票 19。
const SYSMT_DOWNLOAD: HealthButton = {
  labelKey: 'settings.ai.sysmt.download',
  action: { type: 'open', route: 'settings?section=lang-pack' },
};
const SYSMT_SWITCH: HealthButton = { labelKey: 'settings.ai.sysmt.switch_provider', action: { type: 'open', route: 'settings' } };

const PRIMARY: Record<ErrorCategory, { labelKey: MessageKey; action: HealthAction }> = {
  model: { labelKey: 'quick.err.btn.models', action: { type: 'open', route: 'settings/models' } },
  device: { labelKey: 'quick.err.btn.device', action: { type: 'wizard' } },
  ai: { labelKey: 'quick.err.btn.ai', action: { type: 'open', route: 'settings/ai' } },
  other: { labelKey: 'quick.err.btn.diag', action: { type: 'open', route: 'settings/diagnostics' } },
};

/** 后端文案不可用时的按链路兜底（终态文案与 spec/errors.md 注逐字一致；票 18）。 */
const CHAIN_FALLBACK: Partial<Record<`${string}:${ChainTag}`, MessageKey>> = {
  'E_TR_RATE:speak': 'quick.err.tr_rate.speak',
  'E_TR_RATE:listen': 'quick.err.tr_rate.listen',
};

/** 一句白话：后端文案可用才用；否则先按链路取专句（`E_TR_RATE` 发言/旁听终态），再退通用句（永不含 `E_` 码）。 */
export function errorText(e: AppErrorDto, chain?: ChainTag): string {
  const m = (e.user_message ?? '').trim();
  if (m !== '' && !/E_[A-Z0-9_]+/.test(m) && m.length <= 80) return m;
  const key = chain ? CHAIN_FALLBACK[`${e.code}:${chain}`] : undefined;
  return key ? t(key) : t('quick.err.generic');
}

/** 确认期临时键名 → 面板上的动作文案（失败提示里告诉用户「点哪个按钮」）。 */
const CONFIRM_ACTION: Partial<Record<string, MessageKey>> = {
  confirm_send: 'overlay.mine.send',
  confirm_discard: 'overlay.mine.abandon',
};

/** 从异步 `E_HOTKEY_CONFLICT` 的 `detail=hotkey:<键名>[:<原因>]` 取确认键名；其他热键返回 null。 */
function confirmKeyInDetail(detail: string | null | undefined): string | null {
  if (!detail?.startsWith('hotkey:')) return null;
  const key = detail.slice('hotkey:'.length).split(':')[0] ?? '';
  return key === 'confirm_send' || key === 'confirm_discard' || key === 'confirm_retranslate' ? key : null;
}

export function errorNotice(e: AppErrorDto, chain?: ChainTag, hotkeys: Record<string, string> = {}): HealthNotice {
  // 确认期快捷键被占用（票 01）：说清是哪个真实键位、点哪个按钮、去哪里改键；按钮路径始终可用。
  if (e.code === 'E_HOTKEY_CONFLICT') {
    const key = confirmKeyInDetail(e.detail);
    if (key) {
      const shown = hotkeys[key];
      const action = CONFIRM_ACTION[key];
      const text = shown
        ? action
          ? tf('quick.err.confirm_key_busy', { key: shown, action: t(action) })
          : tf('quick.err.confirm_key_busy_generic', { key: shown })
        : t('quick.err.confirm_key_busy_nokey');
      return {
        kind: 'error',
        text,
        tone: 'warn',
        buttons: [{ labelKey: 'quick.err.btn.keys', action: { type: 'open', route: 'settings/keys' } }, DISMISS],
      };
    }
  }
  const text = errorText(e, chain);
  // 同室收音（spec/errors.md 注，票 A1 契约 / 票 A4 出口）。
  if (e.code === 'E_LISTEN_ROOM_UNSET') return { kind: 'error', text, tone: 'warn', buttons: [ROOM_ROW, DISMISS] };
  if (e.code === 'E_LISTEN_ROOM_LOST') return { kind: 'error', text, tone: 'warn', buttons: [ROOM_RECHECK, ROOM_RESELECT] };
  if (e.code === 'E_LISTEN_ROOM_PERM') return { kind: 'error', text, tone: 'warn', buttons: [ROOM_PERM, DISMISS] };
  // 自动切换默认输入还原失败：出口是输入设备行（`home?focus=input_device`），不是向导。
  if (e.code === 'E_AUTO_DEFAULT_RESTORE') return { kind: 'error', text, tone: 'warn', buttons: [AUTO_DEFAULT_RESELECT, DISMISS] };
  // 系统翻译三码（票 19）：PACK 给「下载语言包」，其余给「换翻译方式」；都落在设置·语言与翻译组。
  if (e.code === 'E_TR_SYSMT_PACK') return { kind: 'error', text, tone: 'warn', buttons: [SYSMT_DOWNLOAD, DISMISS] };
  if (e.code === 'E_TR_SYSMT_UNSUPPORTED' || e.code === 'E_TR_SYSMT_UNAVAILABLE') {
    return { kind: 'error', text, tone: 'warn', buttons: [SYSMT_SWITCH, DISMISS] };
  }
  const primary: HealthButton = PRIMARY[errorCategory(e.code)];
  return { kind: 'error', text, tone: 'warn', buttons: [primary, DISMISS] };
}
