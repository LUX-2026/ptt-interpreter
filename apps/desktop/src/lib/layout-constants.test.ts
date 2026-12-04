// 票 03：窗口级尺寸的单一真源校验。
// 前端 `$lib/layout.ts` 与 Rust `src-tauri/src/window_layout.rs` 必须同值；窗口入口/布局里
// 不许再写窗口级尺寸字面量。改真源一处，这里的断言跟着变（不写死现值）。
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import {
  CLOSE_HINT,
  MAIN,
  OVERLAY,
  OVERLAY_DEFAULT,
  PANEL,
  WINDOW_LAYOUTS,
  WIZARD,
  layoutOf,
  type WindowLayout,
  type WindowSize,
} from './layout';

const RUST_SRC = join(process.cwd(), 'src-tauri/src/window_layout.rs');
const FIT_SRC = join(process.cwd(), 'src/windows/overlay/fit.ts');

/** 从 Rust 真源里抠出一个 `WindowLayout` 常量的尺寸（第一个 `Size` 是默认、`Some` 里的第二个是最小）。 */
function rustLayout(name: string): WindowLayout {
  const src = readFileSync(RUST_SRC, 'utf8');
  const block = src.match(
    new RegExp(`pub const ${name}: WindowLayout = WindowLayout \\{([\\s\\S]*?)\\n\\};`),
  );
  if (!block?.[1]) throw new Error(`window_layout.rs 缺少常量 ${name}`);
  const sizes = [...block[1].matchAll(/w: ([\d.]+), h: ([\d.]+)/g)].map(
    (m): WindowSize => ({ w: Number(m[1]), h: Number(m[2]) }),
  );
  const min = /min: Some\(/.test(block[1]) ? (sizes[1] ?? null) : null;
  return { size: sizes[0] as WindowSize, min };
}

const NAMES = ['MAIN', 'OVERLAY', 'WIZARD', 'PANEL', 'CLOSE_HINT'] as const;
/** Rust 常量名 → 窗口名（窗口名是 `windows.rs` 的 label / vite 入口名）。 */
const WINDOW_NAME: Record<(typeof NAMES)[number], string> = {
  MAIN: 'main',
  OVERLAY: 'overlay',
  WIZARD: 'wizard',
  PANEL: 'panel',
  CLOSE_HINT: 'close-hint',
};
const TS: Record<(typeof NAMES)[number], WindowLayout> = {
  MAIN,
  OVERLAY,
  WIZARD,
  PANEL,
  CLOSE_HINT,
};

describe('窗口尺寸单一真源：前端与 Rust 同值', () => {
  it.each(NAMES)('%s 的默认尺寸与最小尺寸都从真源读取', (name) => {
    expect(TS[name]).toEqual(rustLayout(name));
  });

  it('窗口清单与名字一一对应（新增窗口必须两边同时登记）', () => {
    expect(Object.keys(WINDOW_LAYOUTS).sort()).toEqual(
      NAMES.map((n) => WINDOW_NAME[n]).sort(),
    );
    expect(layoutOf('main')).toBe(MAIN);
  });

  it('字幕窗默认尺寸与窗口规格同源，不是第二份副本', () => {
    // 夹具联动：改 OVERLAY.size，DEFAULT_W/H 跟着变（`fit.ts` 直接读真源，不在本地写数）。
    expect(OVERLAY_DEFAULT).toBe(OVERLAY.size);
  });

  it('字幕窗布局文件不再定义窗口级尺寸字面量', () => {
    const src = readFileSync(FIT_SRC, 'utf8');
    // `export const DEFAULT_W = 720` / `BAR_H = 44` 这类第二处写死必须消失；
    // 允许出现 `= OVERLAY_DEFAULT.w` 这类从真源取的写法。
    expect(src).not.toMatch(
      /export const (?:DEFAULT_W|DEFAULT_H|BAR_H|BAR_MAX_W|BAR_SIDE)\s*=\s*[\d.]/,
    );
  });
});
