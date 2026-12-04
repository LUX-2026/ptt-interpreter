// 设置→自动选择与覆盖：数据形状与服务接口（读写已有配置键 + capability_report / audio_devices_list / translate_route_reset）。
import type { ConfigView } from '../types';

export type TierLetter = 'A' | 'B' | 'C';

/** 程序判到的档位与原因（来自 capability_report；`source=override` 表示是用户手动指定的）。 */
export interface AutoTier {
  tier: TierLetter;
  /** 白话原因（多条已合并成一段） */
  reason: string;
  source: 'auto' | 'override';
  /** 是否来自真实自检；目前后端恒 false（只按硬件预计） */
  measured: boolean;
}

/** 翻译后端被自动切换的提示（来自 llm_status 事件 state=switched）。 */
export interface RouteSwitch {
  backend: string;
  state: string;
}

export interface AutoDevice {
  id: string;
  uid: string;
  name: string;
}

export interface AutoDevices {
  /** 可当“自己耳机”的输出设备 */
  outputs: AutoDevice[];
  /** 麦克风（输入）设备；老替身可不给。 */
  inputs?: AutoDevice[];
  /** 自动会用的设备；没有（默认输出是虚拟设备等）为 null */
  autoSelected: AutoDevice | null;
  rejected: { id: string; name: string; reason: string }[];
  /** 自听设备守卫（N-1166）：实际播放目标不是耳机类时 allowed=false，reason 是原因码。 */
  selfMonitor?: { allowed: boolean; reason: 'output_speaker' | 'output_unavailable' | null };
}

export interface AutoServices {
  getConfig(): Promise<ConfigView>;
  patchConfig(patch: Record<string, unknown>): Promise<ConfigView>;
  /** 档位与原因；读不到（系统太旧/命令失败）时返回 null。 */
  autoTier(): Promise<AutoTier | null>;
  /** 输出设备与被拒原因；读不到时返回 null（界面退回“只能恢复自动”）。 */
  devices?: () => Promise<AutoDevices | null>;
  /** 订阅后端自动切换事件，返回取消订阅函数。 */
  onRouteSwitch(cb: (s: RouteSwitch) => void): () => void;
  /** 切回主后端；缺省时界面不显示该按钮。 */
  switchBack?: () => Promise<void>;
}
