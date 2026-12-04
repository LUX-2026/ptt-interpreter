// N-1173：mock 截图的全局状态条不再停在「正在检查」。
// 根因在 mock 数据源：`selftest_last_get` 缺省返回 null，主窗口的 checking 条件
// （running || !loaded || !result）永久为真；这里直接喂 mock 的默认结果给派生函数。
import { describe, expect, it } from 'vitest';
import { mockSelftestResult } from '$lib/mock/commands';
import { deriveStatusBar } from '$lib/status-bar/conclusion';
import { deriveDeviceChecks } from './deviceChecks';

describe('mock 设备检查默认完成（N-1173）', () => {
  it('缺省给出完成结果，六行不落「检查中 / 等待检查」', () => {
    const result = mockSelftestResult('');
    expect(result).not.toBeNull();
    const items = result?.items ?? [];
    expect(items.length).toBeGreaterThan(0);

    const rows = deriveDeviceChecks({ items, running: false });
    const progress = rows.filter((r) => r.state === 'checking' || r.state === 'waiting');
    expect(progress.map((r) => r.key)).toEqual([]);
    expect(rows.some((r) => r.status === '正在检查')).toBe(false);

    // 主窗口顶部状态条（MainWindow）：running=false、loaded=true 时只看 result。
    const status = deriveStatusBar({ checking: result === null, items });
    expect(status.text).not.toBe('正在检查');
  });

  it('保留 ?checks=sysbad / permunknown 异常态与 ?checks=none 未跑态', () => {
    const sysbad = mockSelftestResult('?checks=sysbad');
    expect(
      sysbad?.items?.some((i) => i.id === 'env.capture_path' && i.state === 'fail'),
    ).toBe(true);
    const perm = mockSelftestResult('?checks=permunknown');
    expect(
      perm?.items?.some((i) => i.id === 'auth.microphone' && i.reason === 'not_determined'),
    ).toBe(true);
    expect(mockSelftestResult('?checks=none')).toBeNull();
  });

  it('aiMissing / aiFailed 时同步把翻译自测项标为需处理/失败', () => {
    const missing = mockSelftestResult('', { aiMissing: true });
    expect(missing?.items?.find((i) => i.id === 'env.translate')?.reason).toBe('no_key');
    expect(missing?.items?.find((i) => i.id === 'setup.translate')?.reason).toBe('unset');

    const failed = mockSelftestResult('', { aiFailed: true });
    expect(failed?.items?.find((i) => i.id === 'env.translate')?.state).toBe('fail');
  });
});
