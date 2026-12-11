// 最低系统版本守卫（C4）：打包配置与产品约束必须写同一个 macOS 下限（≥15.0）。
// 改了任一处忘了另一处，这里红；Info.plist 不重复写，注释已说明由 bundle 配置生成。
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';

const root = process.cwd(); // vitest 的工作目录是 apps/desktop
const read = (rel: string) => readFileSync(join(root, rel), 'utf8');

describe('最低系统 macOS 15.0（C4）', () => {
  it('tauri.conf.json 的 minimumSystemVersion 是 15.0', () => {
    const conf = JSON.parse(read('src-tauri/tauri.conf.json')) as {
      bundle?: { macOS?: { minimumSystemVersion?: string } };
    };
    expect(conf.bundle?.macOS?.minimumSystemVersion).toBe('15.0');
  });

  it('docs/constraints.md 的 C4 与打包配置同口径（≥15.0）', () => {
    const doc = read('../../docs/constraints.md');
    const c4 = doc.split('\n').find((line) => line.startsWith('| C4 |'));
    expect(c4).toBeDefined();
    expect(c4).toContain('macOS ≥ 15.0');
  });

  it('crates/capability 的 MIN_SUPPORTED 与打包配置同口径（15.0.0）', () => {
    const src = read('../../crates/capability/src/tier.rs');
    expect(src).toMatch(/MIN_SUPPORTED:\s*OsVersion\s*=\s*OsVersion::new\(15,\s*0,\s*0\)/);
  });

  it('Info.plist 不另写 LSMinimumSystemVersion（避免两处漂移）', () => {
    const plist = read('src-tauri/Info.plist');
    expect(plist).not.toMatch(/<key>\s*LSMinimumSystemVersion\s*<\/key>/);
  });
});
