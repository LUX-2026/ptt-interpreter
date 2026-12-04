// 云端认证状态（票 08）：只读派生，复用票 05 的 `cloud_status`（配置 + ADC 存在性，不联网、不回传凭据）。
// 不在组件里各写一套判断。
import type { CloudStatusDto } from '$lib/bindings';

export type AuthState = 'logged_in' | 'logged_out' | 'expired' | 'unknown';

export interface StatusLike {
  available: boolean;
  reason: string | null;
}

function gemini(status: CloudStatusDto | null): StatusLike | null {
  return status ? (status.gemini as StatusLike) : null;
}

/**
 * ADC 三态（+未知）。`cloud_status` 不联网，因此「失效」只由后端显式 reason 给出；
 * 没有该 reason 时不冒充失效，显示「已登录」或「未登录」。
 */
export function adcState(status: CloudStatusDto | null): AuthState {
  const g = gemini(status);
  if (!g) return 'unknown';
  if (g.reason === 'adc_expired' || g.reason === 'adc_invalid') return 'expired';
  if (g.reason === 'adc_missing') return 'logged_out';
  if (g.reason === 'not_wired') return 'unknown';
  // available 或其它配置缺口（project/model）都说明 ADC 凭据存在。
  return 'logged_in';
}

/** API Key 状态：配置里有值 + 后端是否明确报失效。 */
export function apiKeyState(value: string, status: CloudStatusDto | null, provider: 'gemini' | 'doubao'): AuthState {
  const s = status ? (status[provider] as StatusLike) : null;
  if (s && (s.reason === 'api_key_invalid' || s.reason === 'key_invalid')) return 'expired';
  return value.trim() !== '' ? 'logged_in' : 'logged_out';
}

export const AUTH_LABEL_KEY: Record<AuthState, string> = {
  logged_in: 'settings.cloud.auth.logged_in',
  logged_out: 'settings.cloud.auth.logged_out',
  expired: 'settings.cloud.auth.expired',
  unknown: 'settings.cloud.auth.unknown',
};

/** ADC 未登录/失效时给出的重新登录命令（不要求用户懂 ADC 概念，只让他复制一行）。 */
export const ADC_LOGIN_COMMAND = 'gcloud auth application-default login';
