// 快环截图与几何断言的共享场景表：窗口 → 场景 → mock 覆盖开关。
// 场景真源：src/lib/mock/index.ts（?st=、?voice=、?sp=、?trmode=、?wiz= 等）与 src/lib/mock/commands.ts。
export type Shot = {
  name: string;
  query: string;
  /** 截图前把该元素滚进最近的可滚动祖先（目标态在折叠区或滚动区时用）。 */
  scroll?: string;
  /** 截图前断言该元素可见，确认 mock 点击真的建立了场景状态。 */
  check?: string;
};

export const SCENARIOS = [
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
export const SHOTS: Record<string, Shot[]> = {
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
    {
      name: 'voice-missing',
      query: '&voice=missing',
      scroll: '[data-testid="voice-slot-zh-change"]',
      check: '[data-testid="voice-list-zh"]',
    },
    {
      name: 'voice-downloading',
      query: '&voice=downloading',
      scroll: '[data-testid="voice-slot-zh-change"]',
      check: '[data-testid="voice-list-zh"]',
    },
    {
      name: 'voice-melo-missing',
      query: '&voice=melo_missing',
      scroll: '[data-testid="voice-slot-zh-change"]',
      check: '[data-testid="voice-list-zh"]',
    },
    {
      name: 'voice-zh-all',
      query: '&voice=zh_all',
      scroll: '[data-testid="voice-slot-zh-change"]',
      check: '[data-testid="voice-list-zh"]',
    },
    {
      name: 'voice-en-all',
      query: '&voice=en_all',
      scroll: '[data-testid="voice-slot-en-change"]',
      check: '[data-testid="voice-list-en"]',
    },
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
    {
      name: 'live',
      query: '&live=1',
      scroll: '[data-testid="panel-speak-auto"]',
      check: '[data-testid="panel-speak-auto"][aria-checked="true"]',
    },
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
export const DEFAULT_SIZES: Record<string, [number, number][]> = {
  main: [[880, 600]],
  panel: [[360, 640]],
  wizard: [[560, 640]],
  overlay: [[720, 240]],
};
export const ALL_SIZES: Record<string, [number, number][]> = {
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

export function parseNames(raw: string | undefined): string[] {
  return (raw || '')
    .split(',')
    .map((s) => s.trim())
    .filter(Boolean);
}

/** 与截图循环一致的场景过滤：--only 按名字子串匹配。 */
export function pickShots(windowName: string, only: string[]): Shot[] {
  return (SHOTS[windowName] ?? []).filter((s) => only.length === 0 || only.some((k) => s.name.includes(k)));
}

export function isKnownWindow(name: string): boolean {
  return Object.prototype.hasOwnProperty.call(SHOTS, name);
}
