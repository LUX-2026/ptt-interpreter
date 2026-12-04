// 菜单栏图标状态图例（T-0026；组件 TrayLegend 已于 V2-14 退役，本表仍是 Rust tray.rs 形状字符的守护对照）：形状 + 文字 + 色调三重编码，色盲下靠形状与文字区分。
// 菜单栏本身是原生托盘（Rust 渲染）；本表供帮助页“菜单栏图标说明”与测试使用。
// 形状字符与 `src-tauri/src/tray.rs::TrayStatus::glyph` 必须一致（Rust 测试 tray_glyphs_match_frontend_legend 守护）。
// 前端不判断平台；“菜单栏”一词由平台映射表取词（UI设计 §19），此处只给状态本身。
import type { MessageKey } from '../i18n';

export type TrayTone = 'neutral' | 'listen' | 'speak' | 'warn' | 'bad';

export interface TrayLegendItem {
  id: string;
  glyph: string;
  tone: TrayTone;
  labelKey: MessageKey;
}

/** 按显示优先级从高到低排列（同时只显示最高优先级的一个主状态）。 */
export const TRAY_LEGEND: readonly TrayLegendItem[] = [
  { id: 'run_off', glyph: '□', tone: 'neutral', labelKey: 'tray.status.run_off' },
  { id: 'error', glyph: '!', tone: 'bad', labelKey: 'tray.status.error' },
  { id: 'emergency_stop', glyph: '■✕', tone: 'bad', labelKey: 'tray.status.emergency_stop' },
  { id: 'on_air', glyph: '■)))', tone: 'speak', labelKey: 'tray.status.on_air' },
  { id: 'recording', glyph: '■●', tone: 'speak', labelKey: 'tray.status.recording' },
  { id: 'await_confirm', glyph: '■?', tone: 'speak', labelKey: 'tray.status.await_confirm' },
  { id: 'degraded', glyph: '▲', tone: 'warn', labelKey: 'tray.status.degraded' },
  { id: 'offline', glyph: '⊘', tone: 'warn', labelKey: 'tray.status.offline' },
  { id: 'preparing', glyph: '◌', tone: 'neutral', labelKey: 'tray.status.preparing' },
  { id: 'listen_paused', glyph: '‖', tone: 'neutral', labelKey: 'tray.status.listen_paused' },
  { id: 'listening', glyph: '●', tone: 'listen', labelKey: 'tray.status.listening' },
  { id: 'idle', glyph: '○', tone: 'neutral', labelKey: 'tray.status.idle' },
];

/** 找不到窗口时的提示文案键（主窗口空态/帮助页使用）。 */
export const TRAY_FIND_WINDOW_HINT: MessageKey = 'tray.hint.find_window';
