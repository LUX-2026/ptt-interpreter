import { describe, expect, it } from 'vitest';
import { primaryStatus } from './status';
import { isNotReady, unwrap, IpcError } from './ipc';

describe('primaryStatus', () => {
  it('speak 优先于 listen', () => {
    expect(primaryStatus('recognizing', 'capturing').id).toBe('recording');
  });
  it('全空闲为 idle', () => {
    expect(primaryStatus('idle', 'idle').id).toBe('idle');
  });
  it('未知 speak 值不穿透为 listen 的错误状态', () => {
    expect(primaryStatus('idle', 'bogus' as never).id).toBe('idle');
  });
  it('只旁听', () => {
    expect(primaryStatus('listening' as never, 'idle').id).toBe('listening');
  });
});

describe('ipc', () => {
  const dto = { code: 'E_INTERNAL', user_message: 'm', buttons: [], retryable: false, detail: 'not_ready:x' };
  it('isNotReady', () => {
    expect(isNotReady(new IpcError(dto))).toBe(true);
    expect(isNotReady(new IpcError({ ...dto, detail: null }))).toBe(false);
  });
  it('unwrap error 抛 IpcError', () => {
    expect(() => unwrap({ status: 'error', error: dto })).toThrow(IpcError);
    expect(unwrap({ status: 'ok', data: 1 })).toBe(1);
  });
});
