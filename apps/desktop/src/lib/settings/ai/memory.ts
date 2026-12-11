// 16GB 三色能力条（N-361 A2.3）：同一份阈值只在这里定义，组件不得另写数字或颜色。
// 余量 = 可用内存 − 语音模型常驻 − 所选本机模型估算；绿（>2GB）/ 黄（0–2GB）/ 红（<0）。
// 阈值是初值（spec/ipc 05a「三色阈值待真机校准」），校准时只改这一处并同步测试。
import type { MemoryBand, MemoryContext } from './types';

export const MEMORY_BAND = {
  /** 余量大于它才算绿。 */
  greenMinGb: 2,
  /** 没有实测余量时，从总内存里先扣掉的系统 + 应用常驻。 */
  baselineGb: 6,
  /** 识别 + 合成模型常驻估算。 */
  voiceGb: 2,
  /** 4-bit 量化模型：每 10 亿参数约 0.7GB。 */
  modelGbPerB: 0.7,
} as const;

/** `capability_report.headroom_gb` 优先；没有实测时用 `mem_gb − 系统基线`。 */
export function memoryBand(ctx: MemoryContext): MemoryBand | null {
  const available = ctx.headroomGb ?? (ctx.memGb === null ? null : ctx.memGb - MEMORY_BAND.baselineGb);
  if (available === null || ctx.modelSizeB === null) return null;
  const remaining = available - MEMORY_BAND.voiceGb - ctx.modelSizeB * MEMORY_BAND.modelGbPerB;
  if (remaining > MEMORY_BAND.greenMinGb) return 'green';
  if (remaining >= 0) return 'yellow';
  return 'red';
}
