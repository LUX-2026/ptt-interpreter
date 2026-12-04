// migration-truth/03：只读横幅与写入被拒共用同一份原因文案；两种原因各一条，不合并成「出错了」。
import { afterEach, describe, expect, it } from 'vitest';
import {
  isReadOnlyWriteError,
  readOnlyBannerText,
  readOnlyWriteMessage,
  setReadOnlyInfo,
} from './read-only';

afterEach(() => setReadOnlyInfo(null));

describe('只读原因文案', () => {
  it('两种原因逐字各一条', () => {
    expect(readOnlyBannerText('newer_version')).toBe('这份数据由更新版本的应用写入，当前只能查看；请使用更新版本');
    expect(readOnlyBannerText('migration_failed')).toBe('数据未能升级，已保留原文件与备份；当前只能查看');
  });

  it('写入被拒的说明与当前横幅同一条原因', () => {
    setReadOnlyInfo({ reason: 'newer_version', found: 99 });
    expect(readOnlyWriteMessage()).toBe(readOnlyBannerText('newer_version'));
    setReadOnlyInfo({ reason: 'migration_failed', found: 13 });
    expect(readOnlyWriteMessage()).toBe(readOnlyBannerText('migration_failed'));
  });

  it('拿不到原因时给中性只读事实，不静默', () => {
    setReadOnlyInfo(null);
    expect(readOnlyWriteMessage()).toBe('当前只读，改不了；原因见顶部提示');
  });

  it('识别只读写入被拒的两种 detail，其他错误不算', () => {
    expect(isReadOnlyWriteError({ dto: { detail: 'config_read_only' } })).toBe(true);
    expect(isReadOnlyWriteError({ dto: { detail: 'store_read_only' } })).toBe(true);
    expect(isReadOnlyWriteError({ dto: { detail: 'config_io:NotFound' } })).toBe(false);
    expect(isReadOnlyWriteError(new Error('boom'))).toBe(false);
    expect(isReadOnlyWriteError(null)).toBe(false);
  });
});
