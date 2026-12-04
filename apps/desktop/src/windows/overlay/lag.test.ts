import { describe, expect, it } from 'vitest';
import { lagHint, parseBacklogLevel } from './lag';

describe('overlay 字幕滞后判定（Q65：不提示，只自动跳）', () => {
  it('超过 auto_jump_s 才自动跳；恰好等于阈值不跳', () => {
    expect(lagHint({ localLagS: 15 }, 15).autoJump).toBe(false);
    expect(lagHint({ localLagS: 15.5 }, 15).autoJump).toBe(true);
  });
  it('取本地与后端滞后的较大者', () => {
    expect(lagHint({ localLagS: 1, backlogLagS: 16 }, 15).autoJump).toBe(true);
    expect(lagHint({ localLagS: 16, backlogLagS: 0 }, 15).autoJump).toBe(true);
    expect(lagHint({ localLagS: 1, backlogLagS: 2 }, 15).autoJump).toBe(false);
  });
  it('NaN/负值安全；未知档位按 L0', () => {
    expect(lagHint({ localLagS: Number.NaN }, 15).autoJump).toBe(false);
    expect(lagHint({ localLagS: -3 }, 15).autoJump).toBe(false);
    expect(parseBacklogLevel('L9')).toBe('L0');
    expect(parseBacklogLevel('L4')).toBe('L4');
  });
});
