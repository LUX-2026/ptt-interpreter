// U6b：设置→字幕浮层里的会议检测开关（N-107）。
// N-1123：旧 `tabs/speak/SpeakTab` 壳已删（其“三态发言方式”用例随之移除，新页由 `page/SpeakGroup` 承接）。
import { describe, expect, it } from 'vitest';
import { meetingDetect } from './logic';

describe('逻辑：会议检测的取值', () => {
  it('会议检测缺省关，开启后为真', () => {
    expect(meetingDetect(null)).toBe(false);
    expect(meetingDetect({ meeting_detect: { enabled: true } })).toBe(true);
  });
});
