import { describe, expect, it } from 'vitest';
import { speakModeBlockedByVmic, VMIC_BLOCKED_KEY, VMIC_INSTALL_KEY } from './vmic';

describe('一直说被同传箱麦克风前置门拦下', () => {
  it('只有请求 auto 且没切到 auto 才算被拦', () => {
    expect(speakModeBlockedByVmic('auto', 'off')).toBe(true);
    expect(speakModeBlockedByVmic('auto', 'hold')).toBe(true);
    expect(speakModeBlockedByVmic('auto', 'auto')).toBe(false);
    expect(speakModeBlockedByVmic('hold', 'hold')).toBe(false);
    expect(speakModeBlockedByVmic('off', 'off')).toBe(false);
  });

  it('原因与安装入口共用同一组文案键', () => {
    expect(VMIC_BLOCKED_KEY).toBe('settings.speak.vmic_missing');
    expect(VMIC_INSTALL_KEY).toBe('speak.vmic.install');
  });
});
