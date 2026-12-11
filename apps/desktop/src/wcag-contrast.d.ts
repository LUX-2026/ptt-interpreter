// 测试专用的最小类型声明（项目不引入 @types/node）：
// ① wcag-contrast 3.x 不带类型，只声明用到的 hex()（两个 #rrggbb 之间的 WCAG 对比度）；
// ② contrast.test.ts 读 styles/*.css 需要 node:fs 与 process.cwd()（vitest 的 css 处理会把 `?raw` 的 CSS 清空，只能读磁盘）。
declare module 'wcag-contrast' {
  export function hex(a: string, b: string): number;
}
declare module 'node:fs' {
  export function readFileSync(path: string, encoding: 'utf8'): string;
}
declare module 'node:path' {
  export function resolve(...parts: string[]): string;
  export function join(...parts: string[]): string;
  export function relative(from: string, to: string): string;
  export const sep: string;
}
// i18n-sync.test.ts：用临时目录跑 scripts/i18n-sync.py
declare module 'node:fs' {
  export function existsSync(path: string): boolean;
  export function mkdtempSync(prefix: string): string;
  export function writeFileSync(path: string, data: string): void;
  export function rmSync(path: string, opts?: { recursive?: boolean; force?: boolean }): void;
}
// select-unification.test.ts（票 77）：递归扫描 src 下的 .svelte，守卫裸 <select>
declare module 'node:fs' {
  export interface Dirent {
    name: string;
    isDirectory(): boolean;
  }
  export function readdirSync(path: string, opts: { withFileTypes: true }): Dirent[];
}
declare module 'node:os' {
  export function tmpdir(): string;
}
declare module 'node:child_process' {
  export function spawnSync(cmd: string, args: string[], opts: { encoding: 'utf8' }): { status: number | null; stdout: string; stderr: string };
}
declare const process: { cwd(): string };
