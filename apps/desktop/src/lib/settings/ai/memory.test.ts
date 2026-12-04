import { describe, expect, it } from 'vitest';
import { MEMORY_BAND, memoryBand } from './memory';

describe('16GB 三色能力条（N-361 A2.3）', () => {
  it('16GB、没有实测余量：4B 本机模型绿（余量 > 2GB）', () => {
    expect(memoryBand({ memGb: 16, headroomGb: null, modelSizeB: 4 })).toBe('green');
  });

  it('同一个 16GB 机器：10B 模型黄（0–2GB）', () => {
    expect(memoryBand({ memGb: 16, headroomGb: null, modelSizeB: 10 })).toBe('yellow');
  });

  it('同一个 16GB 机器：14B 模型红（余量 < 0）', () => {
    expect(memoryBand({ memGb: 16, headroomGb: null, modelSizeB: 14 })).toBe('red');
  });

  it('有实测余量时优先用 headroom_gb，而不是再扣一次系统基线', () => {
    // headroom 4GB；2B 模型：4 - 2 - 1.4 = 0.6 → 黄
    expect(memoryBand({ memGb: 16, headroomGb: 4, modelSizeB: 2 })).toBe('yellow');
    // headroom 4GB；7B 模型：4 - 2 - 4.9 < 0 → 红
    expect(memoryBand({ memGb: 16, headroomGb: 4, modelSizeB: 7 })).toBe('red');
  });

  it('边界：余量正好 2GB 是黄，小于 0 才是红', () => {
    // headroom 4 − 语音 2 − 模型 0 = 恰好 2GB：不算绿
    expect(memoryBand({ memGb: 16, headroomGb: 4, modelSizeB: 0 })).toBe('yellow');
    expect(memoryBand({ memGb: 16, headroomGb: 4, modelSizeB: 3 })).toBe('red');
    expect(memoryBand({ memGb: 16, headroomGb: null, modelSizeB: 5 })).toBe('green');
    expect(memoryBand({ memGb: 16, headroomGb: null, modelSizeB: 12 })).toBe('red');
  });

  it('读不到内存或模型大小时不显示档位，不报假值', () => {
    expect(memoryBand({ memGb: null, headroomGb: null, modelSizeB: 4 })).toBeNull();
    expect(memoryBand({ memGb: 16, headroomGb: null, modelSizeB: null })).toBeNull();
  });

  it('阈值集中在一处常量，界面不另写数字', () => {
    expect(MEMORY_BAND).toEqual({ greenMinGb: 2, baselineGb: 6, voiceGb: 2, modelGbPerB: 0.7 });
  });
});
