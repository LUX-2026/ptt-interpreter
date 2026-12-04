// 会议计时基准：以 `tray_state.elapsed_s`（后端权威）推出开始时刻，重开主窗口不归零；
// 后端暂时没给时沿用本地已记的开始时刻，都没有才从现在算起。
export function meetingStartedAt(now: number, elapsedS: number | null | undefined, localStart: number | null): number {
  if (typeof elapsedS === 'number' && Number.isFinite(elapsedS) && elapsedS >= 0) return now - elapsedS * 1000;
  return localStart ?? now;
}
