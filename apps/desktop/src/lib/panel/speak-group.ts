// 快捷面板「说」组的一行决策（票 16，WC-2）。
// 口径：快捷面板 §「一直说」受限行——同传箱麦克风不可用时**不置灰、不无响应**；
// 点「打开一直说」就地出安装 / 选麦引导行（未装 →「去安装」；已安装 →「去会议软件里选它」），
// 此时不切换发言方式、不开始采集。完整 8 段结构归票 47，这里只落 WC-2 的一行。

export type SpeakRowState = 'off' | 'on' | 'install-guide' | 'select-guide';

/**
 * 点「打开一直说」之后这一行怎么表现。
 * - 一直说开着 → 只读事实（点它 = 关闭）。
 * - 引导已展开：未装 → 安装引导；已装 → 去会议软件里选它。
 * - 其余 → 普通关态（下一次点击展开引导，不直接切换）。
 */
export function speakRowState(onAir: boolean, vmicMissing: boolean, guideOpen: boolean): SpeakRowState {
  if (onAir) return 'on';
  if (!guideOpen) return 'off';
  return vmicMissing ? 'install-guide' : 'select-guide';
}
