// 「一直说」被同传箱麦克风拦下时的共用判定与文案键（首页 / 设置 / 面板同一口径）。
//
// 后端 `speak_mode_set` 在切到 `auto` 前有虚拟麦前置门（票 16 / WC-2）：没装同传箱麦克风时不切换模式、
// 只回当前有效模式并广播 `speak_mic_state{state:"vmic_setup"}`。前端三处入口都要把「请求 auto 但返回的不是
// auto」判成被拦，且用同一句话说明原因，避免一处说旧模式、一处说装麦、一处给了安装入口却不说原因。

export type SpeakModeId = 'off' | 'hold' | 'auto';

/** 请求切到「一直说」但后端仍返回别的模式 = 被同传箱麦克风前置门拦下。 */
export function speakModeBlockedByVmic(requested: SpeakModeId, applied: SpeakModeId): boolean {
  return requested === 'auto' && applied !== 'auto';
}

/** 原因文案（「同传箱麦克风没装好、切一直说被拦」，逐字以组件与测试为准）。 */
export const VMIC_BLOCKED_KEY = 'settings.speak.vmic_missing' as const;

/** 安装入口文案（与面板「去安装」同名，指向同传箱麦克风指引）。 */
export const VMIC_INSTALL_KEY = 'speak.vmic.install' as const;
