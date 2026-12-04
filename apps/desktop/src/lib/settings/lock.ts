// 会话中设置分级锁定（票 08）：共享派生层唯一判断，不在每个控件里各写一遍。
// - 链路类（翻译路由 / 输出设备）：会话中不可改，写「下次开始生效」。
// - 云端方案/供应商/凭据（`link.*`）：票 10 起热切换，会话中照常可改、按句边界生效。
// - 显示类（字号 / 颜色 / 行数）：随时可改、即时生效，永不锁定。
// 判据只读路径字符串；组件传入 `sessionRunning` 得到一次 lock 视图，所有行复用。

export type LockClass = 'link' | 'display';

/** 会话期间仍按「本场不重建」锁定的键（票 10 起 `link.*` 已热切，不再锁定/不再要求重开）。 */
const LINK_PATHS: readonly string[] = [
  // 翻译服务（票 74）：本场会话按旧后端/旧 Key 建连，改动下一次开始生效。
  'llm.backends',
  'llm.local.primary',
  'llm.local.system_mt_fallback',
  'llm.tasks.translate.mode',
  'llm.tasks.translate.primary',
  'llm.tasks.translate.fallback',
  'llm.tasks.minutes.mode',
  'llm.tasks.background.mode',
  'llm.never_cloud_fallback',
  'llm.fallback.system_mt',
  // 音频输出设备不在此列：后端 `PipelineHandle::configure` 即时应用，正在说的那句按原设备收尾、
  // 下一句用新设备（主窗口 §2.5 设备切换边界）；会话中照常可改。
];

/** 显示类键：会话中照常可改、即时生效。 */
const DISPLAY_PATHS: readonly string[] = [
  'subtitle.font_size',
  'subtitle.font_size_raw',
  'subtitle.max_lines',
  'subtitle.opacity',
  'subtitle.show',
  'subtitle.speaker_colors',
  'subtitle.bg_mode',
];

/**
 * 只能靠重开应用生效的键（M9）：**票 10 起只剩启动期读一次的 `perf.*`**——`link.*` 已热切
 * （云端腿按配置指纹重建），不再要求重开应用。
 * **与 `apps/desktop/src-tauri/src/ipc_settings.rs` 的 `NEXT_START_KEYS` 逐项一致**，
 * `lock.test.ts` 直接读 Rust 源做一致性守卫，改一边必须改另一边。
 */
export const RESTART_PATHS: readonly string[] = ['perf.diarization', 'perf.tier_override'];

/** 该键是否必须重开应用才生效（`path` 可为逗号分隔的多键）。 */
export function restartRequired(path: string): boolean {
  return path
    .split(',')
    .map((p) => p.trim())
    .some((p) => RESTART_PATHS.includes(p));
}

export function lockClass(path: string): LockClass {
  for (const p of LINK_PATHS) if (path === p || path.startsWith(`${p},`) || path.includes(p)) return 'link';
  for (const p of DISPLAY_PATHS) if (path === p || path.startsWith(`${p},`) || path.includes(p)) return 'display';
  // 未知键按显示类处理：不误锁用户正常设置（宁可放行，不制造「改不了」）。
  return 'display';
}

export interface SessionLock {
  /** 会话进行中且该键属于链路类 → 锁定。 */
  locked(path: string): boolean;
  /** 锁定原因文案 key；未锁返回 null。 */
  note(path: string): string | null;
  readonly running: boolean;
}

/** 一次派生该会话的锁定视图。组件只建一次，逐行复用。 */
export function sessionLock(running: boolean): SessionLock {
  return {
    running,
    locked(path: string): boolean {
      return running && lockClass(path) === 'link';
    },
    note(path: string): string | null {
      if (!running || lockClass(path) !== 'link') return null;
      // 云端腿/启动期组件的键：结束会话也不会重建，必须重开应用（M9）。
      return restartRequired(path) ? 'settings.lock.next_restart' : 'settings.lock.next_time';
    },
  };
}

/**
 * 会话是否进行中（票 08 P1-8）：记录开着也算，不依赖链路阶段。
 * 安静会议里两条链可能都是 idle，但会话/记录仍在跑，链路参数（方案 / provider / Key）必须照样锁。
 */
export function sessionActive(input: {
  recording: boolean;
  listen: string;
  speak: string;
}): boolean {
  return input.recording || input.listen !== 'idle' || input.speak !== 'idle';
}
