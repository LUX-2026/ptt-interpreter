import { mkdirSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from '@playwright/test';

// 快环批量截图：不依赖 Rust，页面内 mock（?mock=1 + 各覆盖开关）逐场景出图。
// 只由 scripts/ui-shots-fast.sh 触发（PTT_SHOT=1），不进入普通冒烟与 CI。
// 场景真源：src/lib/mock/index.ts（?st=、?voice=、?sp=、?trmode=、?wiz= 等）与 src/lib/mock/commands.ts。

type Shot = { name: string; query: string; scroll?: string; check?: string };

const SCENARIOS = [
  'listening',
  'idle',
  'speaking',
  'playing',
  'stopped',
  'paused',
  'muted',
  'lag',
  'noai',
  'waiting',
  'away',
  'recovery',
  'recovery_off',
  'quit',
  'runoff',
  'failed',
  'failed_noretry',
  'failed_edited',
  'mic_failed',
  'mic_unreadable',
];

// 每个窗口只列它真实会渲染的场景，避免大量重复图。
const SHOTS: Record<string, Shot[]> = {
  main: [
    { name: 'device-status', query: '' },
    { name: 'settings', query: '#/settings' },
    { name: 'history', query: '#/history' },
    { name: 'noai', query: '&st=noai' },
    { name: 'recovery', query: '&st=recovery' },
    { name: 'recovery-off', query: '&st=recovery_off' },
    { name: 'runoff', query: '&st=runoff' },
    { name: 'quit', query: '&st=quit' },
    { name: 'wiz-1', query: '&wiz=1' },
    { name: 'wiz-2', query: '&wiz=2' },
    { name: 'wiz-3', query: '&wiz=3' },
    { name: 'wiz-4', query: '&wiz=4' },
    { name: 'voice-missing', query: '&voice=missing' , scroll: '[data-testid="voice-slot-zh-change"]', check: '[data-testid="voice-list-zh"]' },
    { name: 'voice-downloading', query: '&voice=downloading' , scroll: '[data-testid="voice-slot-zh-change"]', check: '[data-testid="voice-list-zh"]' },
    { name: 'voice-melo-missing', query: '&voice=melo_missing' , scroll: '[data-testid="voice-slot-zh-change"]', check: '[data-testid="voice-list-zh"]' },
    { name: 'voice-zh-all', query: '&voice=zh_all' , scroll: '[data-testid="voice-slot-zh-change"]', check: '[data-testid="voice-list-zh"]' },
    { name: 'voice-en-all', query: '&voice=en_all' , scroll: '[data-testid="voice-slot-en-change"]', check: '[data-testid="voice-list-en"]' },
    { name: 'sp-off', query: '&sp=off#/settings' },
    { name: 'sp-hold', query: '&sp=hold#/settings' },
    { name: 'sp-auto', query: '&sp=auto#/settings' },
    { name: 'trmode-cloud', query: '&trmode=cloud#/settings' },
    { name: 'trmode-local', query: '&trmode=local#/settings' },
    { name: 'trmode-primary-fallback', query: '&trmode=primary_fallback#/settings' },
    { name: 'llmroute-mixed', query: '&llmroute=mixed#/settings' },
    { name: 'llmroute-mixed-blocked', query: '&llmroute=mixed_blocked#/settings' },
    { name: 'savedvals', query: '&savedvals=1#/settings' },
    { name: 'ls-room', query: '&ls=room#/settings' },
    { name: 'ls-both', query: '&ls=both#/settings' },
    { name: 'ls-mic-unset', query: '&ls=room&lsmic=unset#/settings' },
    { name: 'ls-mic-missing', query: '&ls=room&lsmic=missing#/settings' },
    { name: 'apps-selected', query: '&apps=selected#/settings' },
    { name: 'apps-quiet', query: '&apps=quiet#/settings' },
    { name: 'lout-subtitle', query: '&lout=subtitle#/settings' },
    { name: 'lout-both', query: '&lout=both#/settings' },
    { name: 'lout-voice', query: '&lout=voice#/settings' },
    { name: 'toast-speak-off', query: '&toast=speak_off_hold' },
    { name: 'toast-run-off', query: '&toast=run_off' },
    { name: 'vmicblock', query: '&vmicblock=1' },
  ],
  panel: [
    { name: 'default', query: '' },
    { name: 'on', query: '&on=1' },
    { name: 'subtitle-on', query: '&sub=1' },
    { name: 'glossary', query: '&gloss=1' },
    { name: 'voices-zh', query: '&voices=zh' },
    { name: 'voices-en-all', query: '&voices=en_all' },
    { name: 'live', query: '&live=1', scroll: '[data-testid="panel-speak-auto"]', check: '[data-testid="panel-speak-auto"][aria-checked="true"]' },
    { name: 'touch', query: '&touch=1' },
    { name: 'runoff', query: '&st=runoff' },
    { name: 'muted', query: '&st=muted' },
  ],
  wizard: [
    { name: 'step-1', query: '&wiz=1' },
    { name: 'step-2', query: '&wiz=2' },
    { name: 'step-3', query: '&wiz=3' },
    { name: 'step-3-local', query: '&wiz=3&wizchoice=local' },
    { name: 'step-3-later', query: '&wiz=3&wizchoice=later' },
    { name: 'step-4', query: '&wiz=4' },
  ],
  overlay: SCENARIOS.map((s) => ({ name: s, query: `&st=${s}` })),
};

// 各窗口默认内容区尺寸（真源：apps/desktop/src-tauri/src/window_layout.rs 与 src/lib/layout.ts）。
const DEFAULT_SIZES: Record<string, [number, number][]> = {
  main: [[880, 600]],
  panel: [[360, 640]],
  wizard: [[560, 640]],
  overlay: [[720, 240]],
};
const ALL_SIZES: Record<string, [number, number][]> = {
  main: [
    [880, 600],
    [760, 520],
  ],
  panel: [[360, 640]],
  wizard: [
    [560, 640],
    [480, 480],
  ],
  overlay: [
    [720, 240],
    [360, 80],
  ],
};

const enabled = process.env.PTT_SHOT === '1';
test.skip(!enabled, '批量截图仅由 scripts/ui-shots-fast.sh 触发');

const windows = (process.env.PTT_SHOT_WINDOWS || 'main,panel,wizard,overlay')
  .split(',')
  .map((s) => s.trim())
  .filter(Boolean);
for (const name of windows) {
  if (!SHOTS[name]) throw new Error(`未知窗口：${name}（可选：${Object.keys(SHOTS).join(', ')}）`);
}
const only = (process.env.PTT_SHOT_NAMES || '')
  .split(',')
  .map((s) => s.trim())
  .filter(Boolean);
const sizes = process.env.PTT_SHOT_ALL_SIZES === '1' ? ALL_SIZES : DEFAULT_SIZES;
const outDir = process.env.PTT_SHOT_DIR || '';

test.describe.configure({ timeout: 600_000 });

for (const name of windows) {
  test(`@shots ${name}`, async ({ page }) => {
    if (!outDir) throw new Error('PTT_SHOT_DIR 未设置（应由 scripts/ui-shots-fast.sh 传入）');
    const dir = join(outDir, name);
    mkdirSync(dir, { recursive: true });
    const shots = (SHOTS[name] ?? []).filter(
      (s) => only.length === 0 || only.some((k) => s.name.includes(k)),
    );
    for (const [width, height] of sizes[name] ?? DEFAULT_SIZES.main) {
      await page.setViewportSize({ width, height });
      for (const shot of shots) {
        await page.goto(`/src/windows/${name}/index.html?mock=1${shot.query}`);
        // mock 里有 700–1500ms 的界面点击与提示定时器，等它们落地再截，避免拍到过渡中间态。
        await page.waitForTimeout(1600);
        // 场景若靠 mock 点界面展开（如首页声音两槽），先确认展开结果真实可见，避免拍到折叠态。
        if (shot.check) await expect(page.locator(shot.check).first()).toBeVisible();
        if (shot.scroll) {
          // 首页声音槽在折叠区里，展开后由 main-content 滚动承载；把目标居中到最近的可滚动祖先。
          await page.evaluate((sel) => {
            const el = document.querySelector(sel) as HTMLElement | null;
            if (!el) return;
            let n: HTMLElement | null = el.parentElement;
            while (n) {
              const cs = getComputedStyle(n);
              if (
                (cs.overflowY === 'auto' || cs.overflowY === 'scroll') &&
                n.scrollHeight > n.clientHeight
              ) {
                const r = el.getBoundingClientRect();
                const nr = n.getBoundingClientRect();
                n.scrollTop += r.top - nr.top - nr.height / 2;
                return;
              }
              n = n.parentElement;
            }
            el.scrollIntoView({ block: 'center' });
          }, shot.scroll);
          await page.waitForTimeout(300);
        }
        await page.screenshot({ path: join(dir, `${shot.name}-${width}x${height}.png`) });
      }
    }
  });
}
