// 演示命令表：权限快照的 `required` 必须与后端 `required_perms` 同口径（PERM-8）。
import { describe, expect, it } from 'vitest';
import { handlers } from './commands';

const noop = () => {};

function permsAt(mode: string) {
  const h = handlers('idle', { speak: { mode } }, noop);
  const check = (kind: string) => h.perms_check!({ kind });
  return { h, check };
}

describe('mock perms_check · required 跟有效发言模式走', () => {
  it('off（只听）：麦克风不是必需，系统声音恒必需', () => {
    const { check } = permsAt('off');
    expect(check('microphone')).toMatchObject({ required: false });
    expect(check('system_audio')).toMatchObject({ required: true });
  });

  it('hold / auto（含发言）：麦克风必需', () => {
    for (const mode of ['hold', 'auto']) {
      const { check } = permsAt(mode);
      expect(check('microphone')).toMatchObject({ required: true });
      expect(check('system_audio')).toMatchObject({ required: true });
    }
  });

  it('切换发言方式后立即反映新的 required（不再恒为 true）', () => {
    const { h, check } = permsAt('hold');
    expect(check('microphone')).toMatchObject({ required: true });
    h.speak_mode_set!({ mode: 'off' });
    expect(check('microphone')).toMatchObject({ required: false });
    h.speak_mode_set!({ mode: 'hold' });
    expect(check('microphone')).toMatchObject({ required: true });
  });

  it('其它权限不在启动必需清单里', () => {
    const { check } = permsAt('hold');
    expect(check('input_monitoring')).toMatchObject({ required: false });
    expect(check('accessibility')).toMatchObject({ required: false });
  });
});
