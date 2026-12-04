import { describe, expect, it } from 'vitest';
import { resolveName } from './naming';

describe('说话人取名（票 26）：用户命名 > 声纹匹配 > 本场自动称呼', () => {
  it('三层优先级与后端 resolve_name 同序，空白名跳过', () => {
    expect(resolveName('王经理', '声纹名', '发言人 1')).toEqual({ name: '王经理', source: 'user' });
    expect(resolveName('  ', '声纹名', '发言人 1')).toEqual({ name: '声纹名', source: 'profile' });
    expect(resolveName(null, null, '发言人 1')).toEqual({ name: '发言人 1', source: 'guess' });
    expect(resolveName(undefined, '', '  ')).toBeNull();
  });

  it('返回的名字去掉首尾空白', () => {
    expect(resolveName('  小王  ', null, null)?.name).toBe('小王');
  });
});
