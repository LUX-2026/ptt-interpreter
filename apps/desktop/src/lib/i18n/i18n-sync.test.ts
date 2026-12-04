// scripts/i18n-sync.py：幂等、冲突键拒绝、沿用别名不新增（08 §3a）。用临时 05/zh 夹具，不碰真实文件。
import { spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';

const SCRIPT = join(process.cwd(), '../../scripts/i18n-sync.py');
let dir = '';
let doc = '';
let zh = '';

const DOC = `# t
## 对照规则与统计
### 键冲突清单
| 键 | 现有 | 本表 | 建议 |
## 文案正文（按屏幕分组）
### 0. 通用
| 键名 | 中文原句 | 位置 | 对照 | 备注 |
|---|---|---|---|---|
| \`demo.new\` | 新文案 | x | 新增 |  |
| \`demo.same\` | 相同 | x | 沿用 \`demo.same\` |  |
| \`demo.alias\` | 别名文案 | x | 沿用 \`demo.old\`（键名不同） |  |
| \`demo.note\` | 备注里提到沿用 | x | 新增（原沿用 \`demo.old\` 语义偏差） |  |
| \`demo.conflict\` | 05 的新句 | x | 新增 |  |
| \`demo.rewrite\` | 允许改的新句 | x | 改文案 \`demo.rewrite\`（旧：旧句） |  |
| \`other.skip\` | 不在前缀内 | x | 新增 |  |
## 20. 术语表
| \`demo.after\` | 不解析 | x | 新增 |  |
`;

function run(args: string[], keys: string[]) {
  return spawnSync('python3', ['-I', SCRIPT, '--doc', doc, '--zh', zh, ...args, ...keys], { encoding: 'utf8' });
}
const load = () => JSON.parse(readFileSync(zh, 'utf8')) as Record<string, string>;

beforeAll(() => {
  dir = mkdtempSync(join(tmpdir(), 'i18n-sync-'));
  doc = join(dir, '05.md');
  zh = join(dir, 'zh.json');
  writeFileSync(doc, DOC);
});
afterAll(() => rmSync(dir, { recursive: true, force: true }));

describe('i18n-sync.py', { timeout: 30_000 }, () => {
  it('冲突键拒绝（不写任何东西）；沿用/备注里的“沿用”不新增别名键', () => {
    writeFileSync(zh, JSON.stringify({ 'demo.old': '旧', 'demo.same': '相同', 'demo.conflict': '现有的不同句', 'demo.rewrite': '旧句' }, null, 2) + '\n');
    const before = readFileSync(zh, 'utf8');
    const r = run([], ['demo.']);
    expect(r.status).toBe(1);
    expect(r.stderr).toContain('demo.conflict');
    expect(readFileSync(zh, 'utf8')).toBe(before);
  });

  it('无冲突时灌入：新键追加末尾；“改文案 该键”允许覆盖；二次运行无改动（幂等）', () => {
    writeFileSync(zh, JSON.stringify({ 'demo.old': '旧', 'demo.same': '相同', 'demo.rewrite': '旧句' }, null, 2) + '\n');
    const r1 = run([], ['demo.']);
    expect(r1.status).toBe(0);
    const z = load();
    expect(z['demo.new']).toBe('新文案');
    expect(z['demo.note']).toBe('备注里提到沿用');
    expect(z['demo.conflict']).toBe('05 的新句');
    expect(z['demo.rewrite']).toBe('允许改的新句');
    expect('demo.alias' in z).toBe(false); // 沿用 demo.old：直接用现键，不新增
    expect('other.skip' in z).toBe(false);
    expect('demo.after' in z).toBe(false); // 第 20 节之后不解析
    expect(Object.keys(z).slice(0, 3)).toEqual(['demo.old', 'demo.same', 'demo.rewrite']);
    const after1 = readFileSync(zh, 'utf8');
    const r2 = run([], ['demo.']);
    expect(r2.status).toBe(0);
    expect(r2.stdout).toContain('无改动');
    expect(readFileSync(zh, 'utf8')).toBe(after1);
  });

  it('沿用的现键不存在 → 报缺键；--check 有待灌项退出 1 且不写；未知参数退出 2', () => {
    writeFileSync(zh, JSON.stringify({}, null, 2) + '\n');
    const miss = run([], ['demo.alias']);
    expect(miss.status).toBe(1);
    expect(miss.stderr).toContain('demo.old');
    const chk = run(['--check'], ['demo.new']);
    expect(chk.status).toBe(1);
    expect(load()).toEqual({});
    expect(run(['--nope'], ['demo.']).status).toBe(2);
  });
});
