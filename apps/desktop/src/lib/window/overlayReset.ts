// `ui_overlay_reset_pos`：后端 `cmd.overlay.reset_pos`（首页 [重置字幕位置]、设置页 [找回字幕]、托盘「重置字幕窗位置」共用）
// 先显示字幕窗再发出该事件；字幕窗自己复位位置（spec/ipc/13、N-412）。前端不再自发该事件。
export const RESET_POS_EVENT = 'ui_overlay_reset_pos';
