// 票 76①：系统声音授权后“要重启同传箱”同一个事实只有一个真值——
// 引导 WA-5 / 设备状态权限行 / 快捷面板运行组三处必须引用同一组 i18n 键，文案只定义一次。
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

// decodeURIComponent 解码非 ASCII 路径；worktree 路径含中文时 `.pathname` 会是 percent-encoded。
const read = (rel: string) =>
  readFileSync(decodeURIComponent(new URL(rel, import.meta.url).pathname), 'utf8');

const PLACES = [
  ['引导 WA-5', ['../wizard/StepAuthorize.svelte'], 'perm.restart_hint'],
  ['设备状态权限行', ['../status/deviceChecks.ts', '../status/DeviceChecks.svelte'], 'perm.restart_hint'],
  // 票 21：面板把整句拆成「授权后要」+ 按钮「重启同传箱」，动作词只出现一次；拼起来仍是同一句。
  ['快捷面板运行组', ['../panel/RunGroup.svelte'], 'perm.restart_hint_prefix'],
] as const;

describe('权限重启口径三处同键同文案', () => {
  it('三处都引用重启提示 + perm.restart_action，且不含旧键', () => {
    for (const [name, files, hintKey] of PLACES) {
      const src = files.map(read).join('\n');
      expect(src, `${name} 缺重启提示`).toContain(hintKey);
      expect(src, `${name} 缺重启动作`).toContain('perm.restart_action');
      expect(src, `${name} 仍引用旧键`).not.toContain('wizard.perm.sys_restart');
      expect(src, `${name} 仍引用旧键`).not.toContain('wizard.perm.restart_app');
    }
  });

  it('文案只在 zh-CN.json 定义一次，逐字为「授权后要重启同传箱 / 重启同传箱」', () => {
    const zh = JSON.parse(read('./zh-CN.json')) as Record<string, string>;
    expect(zh['perm.restart_hint']).toBe('授权后要重启同传箱');
    expect(`${zh['perm.restart_hint_prefix'] ?? ''}${zh['perm.restart_action'] ?? ''}`).toBe(zh['perm.restart_hint']);
    expect(zh['perm.restart_action']).toBe('重启同传箱');
    expect(zh['wizard.perm.sys_restart']).toBeUndefined();
    expect(zh['wizard.perm.restart_app']).toBeUndefined();
    // 同一字符串不得在别的键里再定义一遍（避免两套措辞漂移）。
    const sameHint = Object.entries(zh).filter(([, v]) => v === '授权后要重启同传箱');
    expect(sameHint.map(([k]) => k)).toEqual(['perm.restart_hint']);
    const sameAction = Object.entries(zh).filter(([, v]) => v === '重启同传箱');
    expect(sameAction.map(([k]) => k)).toEqual(['perm.restart_action']);
  });
});
