// 测试替身（只给 *.test.ts 用，生产代码不引用）：可手动触发事件、可观察调用的 QuickApi / QuickEvents。
import { vi } from 'vitest';
import type { AppErrorDto, ChainTag } from '$lib/bindings';
import type { QuickApi, QuickErrorEvent, QuickEvents } from './api';
import type { ListenHealthData, QuickReceipt, QuickToast, SceneChangedData, SceneDto, SceneList, TrayState } from './types';

export function fakeQuick(over: { tray?: TrayState; config?: Record<string, unknown> | null; scenes?: SceneList } = {}) {
  const cbs = {
    toast: [] as ((p: QuickToast) => void)[],
    open: [] as ((p: unknown) => void)[],
    tray: [] as ((p: TrayState) => void)[],
    health: [] as ((p: ListenHealthData) => void)[],
    scene: [] as ((p: SceneChangedData) => void)[],
    error: [] as ((p: QuickErrorEvent) => void)[],
    config: [] as ((p: { paths: string[] }) => void)[],
  };
  const emit = {
    toast: (p: QuickToast) => cbs.toast.forEach((f) => f(p)),
    open: (p: unknown) => cbs.open.forEach((f) => f(p)),
    tray: (p: TrayState) => cbs.tray.forEach((f) => f(p)),
    health: (p: ListenHealthData) => cbs.health.forEach((f) => f(p)),
    scene: (p: SceneChangedData) => cbs.scene.forEach((f) => f(p)),
    error: (p: AppErrorDto, chain: ChainTag = 'global') => cbs.error.forEach((f) => f({ dto: p, chain })),
    config: (p: { paths: string[] }) => cbs.config.forEach((f) => f(p)),
  };
  const events: QuickEvents = {
    toast: async (cb) => (cbs.toast.push(cb), () => {}),
    open: async (cb) => (cbs.open.push(cb), () => {}),
    trayState: async (cb) => (cbs.tray.push(cb), () => {}),
    listenHealth: async (cb) => (cbs.health.push(cb), () => {}),
    sceneChanged: async (cb) => (cbs.scene.push(cb), () => {}),
    error: async (cb) => (cbs.error.push(cb), () => {}),
    configChanged: async (cb) => (cbs.config.push(cb), () => {}),
  };
  let config: Record<string, unknown> | null =
    over.config === undefined ? { subtitle: { show: 'both', font_size: 20 } } : over.config;
  const api = {
    // 带签名，测试可按 id 分支（如 MIC-5 的 dismiss 命令）；默认一律 ok。
    quickRun: vi.fn<QuickApi['quickRun']>(async () => ({ ok: true })),
    quickUndo: vi.fn(async () => ({ ok: true, restored: [], conflicts: [] as string[] })),
    sceneList: vi.fn(async () => over.scenes ?? null),
    sceneSave: vi.fn(async (): Promise<SceneDto | null> => null),
    sceneUpdate: vi.fn(async (): Promise<SceneDto | null> => null),
    sceneDelete: vi.fn(async (): Promise<QuickReceipt | null> => null),
    trayState: vi.fn(async () => over.tray ?? null),
    getConfig: vi.fn(async () => config),
    setConfig: vi.fn(async (patch: Record<string, unknown>) => {
      const base = config ?? {};
      const sub = { ...((base.subtitle as object) ?? {}), ...((patch.subtitle as object) ?? {}) };
      config = { ...base, ...patch, subtitle: sub };
      return config;
    }),
    openMain: vi.fn(async () => {}),
    openPending: vi.fn(async (): Promise<string | null> => null),
    openWizard: vi.fn(async () => {}),
    openPermSettings: vi.fn(async () => {}),
    permCheck: vi.fn(async (): Promise<string | null> => null),
    speakMute: vi.fn(async () => {}),
    speakPhrase: vi.fn<QuickApi['speakPhrase']>(async () => ({ direct: false })),
    replayLast: vi.fn(async () => {}),
    speakCancel: vi.fn(async () => {}),
    speakUndo: vi.fn(async () => {}),
    speakRetry: vi.fn(async () => {}),
    confirmSend: vi.fn(async () => {}),
    speakOffChoice: vi.fn(async () => {}),
    confirmDiscard: vi.fn(async () => {}),
    stopPlayback: vi.fn(async () => {}),
    ttsReplay: vi.fn(async (): Promise<'speak' | 'listen' | 'none'> => 'listen'),
    subtitleListen: vi.fn(async () => {}),
    uttEditTranslation: vi.fn(async () => {}),
  } satisfies QuickApi;
  return { api, events, emit };
}
