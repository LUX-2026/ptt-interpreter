import { mkdirSync } from 'node:fs';
import { join } from 'node:path';
import { test } from '@playwright/test';
import { ALL_SIZES, DEFAULT_SIZES, isKnownWindow, parseNames, pickShots, SHOTS } from './shots-data';
import { revealShot } from './shot-actions';

// 快环批量截图：不依赖 Rust，页面内 mock（?mock=1 + 各覆盖开关）逐场景出图。
// 只由 scripts/ui-shots-fast.sh 触发（PTT_SHOT=1），不进入普通冒烟与 CI。
// 场景表与几何断言共用 ./shots-data.ts；几何断言见 geometry.spec.ts。

const enabled = process.env.PTT_SHOT === '1';

if (enabled) {
  const windows = parseNames(process.env.PTT_SHOT_WINDOWS || 'main,panel,wizard,overlay');
  for (const name of windows) {
    if (!isKnownWindow(name)) throw new Error(`未知窗口：${name}（可选：${Object.keys(SHOTS).join(', ')}）`);
  }
  const only = parseNames(process.env.PTT_SHOT_NAMES);
  const sizes = process.env.PTT_SHOT_ALL_SIZES === '1' ? ALL_SIZES : DEFAULT_SIZES;
  const outDir = process.env.PTT_SHOT_DIR || '';

  test.describe.configure({ timeout: 600_000 });

  for (const name of windows) {
    test(`@shots ${name}`, async ({ page }) => {
      if (!outDir) throw new Error('PTT_SHOT_DIR 未设置（应由 scripts/ui-shots-fast.sh 传入）');
      const dir = join(outDir, name);
      mkdirSync(dir, { recursive: true });
      const shots = pickShots(name, only);
      for (const [width, height] of sizes[name] ?? DEFAULT_SIZES.main) {
        await page.setViewportSize({ width, height });
        for (const shot of shots) {
          await page.goto(`/src/windows/${name}/index.html?mock=1${shot.query}`);
          // mock 里有 700–1500ms 的界面点击与提示定时器，等它们落地再截，避免拍到过渡中间态。
          await page.waitForTimeout(1600);
          await revealShot(page, shot);
        await page.screenshot({ path: join(dir, `${shot.name}-${width}x${height}.png`) });
        }
      }
    });
  }
}
