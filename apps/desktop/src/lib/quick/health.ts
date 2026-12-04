// “听不到声音”分类提示（UI设计 §22.4，事件 listen_health / tray_state.health）：每类一句白话 + 至多 2 个按钮，无死胡同。
// 优先级由后端在发出时定好（capture_failed > asr_down > perm_lost > silent_frames > idle > too_quiet > sharing_hidden），前端只显示当前这一类。
import { t, type MessageKey } from '$lib/i18n';
import type { ListenHealth } from './types';

export type HealthAction =
  | { type: 'run'; id: string }
  | { type: 'open'; route: string }
  /** 打开向导（授权/虚拟麦/设备检查都在那里）。 */
  | { type: 'wizard' }
  /** 直达系统设置的权限页（B415：不再绕 设置→诊断）。 */
  | { type: 'perm'; kind: 'system_audio' | 'microphone' }
  | { type: 'dismiss' };

export interface HealthButton {
  labelKey: MessageKey;
  action: HealthAction;
}

/** 状态栏/会议页的一行提示：听不到声音分类（有 textKey）或后端 `error` 事件（有现成白话 text，kind='error'）。 */
export interface HealthNotice {
  kind: Exclude<ListenHealth, 'ok'> | 'error';
  /** `perm_lost` 的细分（N-789，按“屏幕与系统音频录制”权限的真实状态）：`no_perm`=没授权；`stale_perm`=已授权但仍没收到声音。 */
  sub?: 'no_perm' | 'stale_perm';
  textKey?: MessageKey;
  text?: string;
  tone: 'warn' | 'info';
  buttons: HealthButton[];
}

/** 提示的一句话：错误事件自带白话 text，分类提示走词条。 */
export function noticeText(n: HealthNotice): string {
  return n.text ?? (n.textKey ? t(n.textKey) : '');
}

const RECHECK: HealthAction = { type: 'run', id: 'cmd.listen.recheck' };
/** 检查音量直达设置「声音」标签页（那里有输入/输出设备与「播放测试音」；N-1182）。 */
const CHECK_VOLUME: HealthAction = { type: 'open', route: 'settings/voice' };

/** 系统声音权限（`perms_check('system_audio')` 的返回名）；null = 还没查到/查不了。 */
export type SysPerm = 'granted' | 'denied' | 'not_determined' | 'needs_system_settings' | 'not_applicable';

/** 把 `perms_check` 的返回串收成 SysPerm；认不得的（含 not_ready:*）= null，按旧口径提示。 */
export function asSysPerm(s: unknown): SysPerm | null {
  return s === 'granted' || s === 'denied' || s === 'not_determined' || s === 'needs_system_settings' || s === 'not_applicable' ? s : null;
}

const OPEN_AUTH: HealthButton = { labelKey: 'quick.health.btn.open_settings', action: { type: 'perm', kind: 'system_audio' } };

/**
 * 听不到声音提示。`sysPerm` 只对 `perm_lost` 有意义（N-789）：没授权 → 直说缺哪项权限 + 打开系统设置；
 * 已授权却仍没声音 → 说“授权可能没生效”：重开应用 / 在系统设置里移除再添加；查不到 → 泛化文案。
 * `idle`（当前没有系统输出，等待对方说话）不是故障：只给一行说明、不给按钮，也不降级任何状态。
 */
export function healthNotice(kind: ListenHealth, sysPerm: SysPerm | null = null): HealthNotice | null {
  switch (kind) {
    case 'idle':
      return { kind, textKey: 'quick.health.idle', tone: 'info', buttons: [] };
    case 'playback_paused':
      // GA-3 外放退化：播报期间旁听暂停，正常保护，不是故障、没有下一步按钮。
      return { kind, textKey: 'quick.health.playback_paused', tone: 'info', buttons: [] };
    case 'perm_lost':
      if (sysPerm === 'denied' || sysPerm === 'not_determined' || sysPerm === 'needs_system_settings') {
        return { kind, sub: 'no_perm', textKey: 'quick.health.no_perm', tone: 'warn', buttons: [OPEN_AUTH, { labelKey: 'quick.health.btn.recheck', action: RECHECK }] };
      }
      if (sysPerm === 'granted') {
        return { kind, sub: 'stale_perm', textKey: 'quick.health.perm_stale', tone: 'warn', buttons: [OPEN_AUTH, { labelKey: 'quick.health.btn.recheck', action: RECHECK }] };
      }
      return {
        kind,
        textKey: 'quick.health.perm_lost',
        tone: 'warn',
        buttons: [
          { labelKey: 'quick.health.btn.recheck', action: RECHECK },
          { labelKey: 'quick.health.btn.check_auth', action: { type: 'perm', kind: 'system_audio' } },
        ],
      };
    case 'silent_frames':
      return {
        kind,
        textKey: 'quick.health.silent_frames',
        tone: 'warn',
        buttons: [
          { labelKey: 'quick.health.btn.check_volume', action: CHECK_VOLUME },
          { labelKey: 'quick.health.btn.recheck', action: RECHECK },
        ],
      };
    case 'capture_failed':
      return {
        kind,
        textKey: 'quick.health.capture_failed',
        tone: 'warn',
        buttons: [
          { labelKey: 'quick.health.btn.recheck', action: RECHECK },
          { labelKey: 'quick.health.btn.check_volume', action: CHECK_VOLUME },
        ],
      };
    case 'too_quiet':
      return {
        kind,
        textKey: 'quick.health.too_quiet',
        tone: 'info',
        buttons: [
          { labelKey: 'quick.health.btn.check_volume', action: CHECK_VOLUME },
          { labelKey: 'quick.health.btn.ignore', action: { type: 'dismiss' } },
        ],
      };
    case 'asr_down':
      return {
        kind,
        textKey: 'quick.health.asr_down',
        tone: 'warn',
        buttons: [
          { labelKey: 'quick.health.btn.retry', action: RECHECK },
          { labelKey: 'quick.health.btn.repair', action: { type: 'open', route: 'settings/models' } },
        ],
      };
    case 'sharing_hidden':
      return {
        kind,
        textKey: 'quick.health.sharing_hidden',
        tone: 'info',
        buttons: [{ labelKey: 'quick.health.btn.show_subtitle', action: { type: 'run', id: 'toggle.subtitle_visible' } }],
      };
    default:
      return null;
  }
}
