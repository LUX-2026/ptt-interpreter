// 测试替身（只给 *.test.ts 用）：可观察调用、可手动触发事件的 HomeApi。
import { vi } from 'vitest';
import type { CapabilityReportDto, CloudStatusDto, PanicResumeDto, RecordSetResultDto, SelfTestResult, SpeakModeStateData } from '$lib/bindings';
import type { HomeApi } from './home.svelte';

export function fakeHome(
  over: {
    lastSelftest?: SelfTestResult | null;
    ui?: Partial<import('$lib/bindings').UiState>;
    devices?: import('$lib/bindings').AudioDevicesDto | null;
    micRoutes?: import('$lib/bindings').MicRoutingFactsDto | null;
    unread?: import('$lib/bindings').ListenUnreadSnapshot | null;
    recordState?: import('$lib/bindings').RecordStateDto | null;
    capability?: CapabilityReportDto | null;
    cloudStatus?: CloudStatusDto | null;
    recovery?: import('$lib/bindings').RecoveryAbnormalDto | null;
    subtitleContent?: boolean;
    /** 当前应用版本（一次性提示的版本戳；票 #134 6.2）。null = 读取失败。 */
    appVersion?: string | null;
    /** 复现「切一直说被同传箱麦克风前置门拦下」：请求 auto 时只回这个旧模式。 */
    vmicBlockedMode?: 'off' | 'hold';
  } = {},
) {
  type Cb<T> = (d: T) => void;
  const cbs = {
    final: [] as Cb<never>[],
    patch: [] as Cb<never>[],
    mode: [] as Cb<never>[],
    mute: [] as Cb<{ on: boolean }>[],
    lock: [] as Cb<{ locked: boolean }>[],
    speakMode: [] as Cb<SpeakModeStateData>[],
    done: [] as Cb<unknown>[],
    unread: [] as Cb<never>[],
    config: [] as Cb<{ paths: string[] }>[],
    device: [] as Cb<import('$lib/bindings').DeviceChangedData>[],
    perf: [] as Cb<import('$lib/bindings').PerfWarningData>[],
  };
  const listen =
    <T>(list: Cb<T>[]) =>
    async (cb: Cb<T>) => (list.push(cb), () => {});
  let ui = {
    close_hint_seen: false,
    wizard_close_hint_seen: false,
    last_seen_version: null,
    hints_seen: [] as import('$lib/bindings').HintSeenDto[],
    settings_tab: null,
    mic_hint_collapsed: false,
    ...over.ui,
  };
  const api = {
    recordSet: vi.fn(async (on: boolean): Promise<RecordSetResultDto> => (on ? { record_id: null, count: null, duration_s: null } : { record_id: 7, count: 38, duration_s: 2460 })),
    recordStateGet: vi.fn(async () => over.recordState ?? { on: false, since_ms: null, count: 0 }),
    panicStop: vi.fn(async () => {}),
    panicResume: vi.fn(async (): Promise<PanicResumeDto> => ({ resumed: true, prev: { mode: 'hold', record: true, listen_visible: true } })),
    speakModeSet: vi.fn(async (mode: string): Promise<SpeakModeStateData> => ({
      mode: mode === 'auto' && over.vmicBlockedMode ? over.vmicBlockedMode : mode,
      auto_confirm_s: null,
    })),
    speakMute: vi.fn(async () => {}),
    selftestLastGet: vi.fn(async () => over.lastSelftest ?? null),
    uiStateGet: vi.fn(async () => ui),
    appVersion: vi.fn(async () => {
      if (over.appVersion === null) throw new Error('version unavailable');
      return over.appVersion ?? '1.0.0';
    }),
    uiStateSet: vi.fn(async (patch: Record<string, unknown>) => {
      ui = { ...ui, ...patch } as typeof ui;
      return ui;
    }),
    subtitleFinal: listen(cbs.final) as HomeApi['subtitleFinal'],
    subtitlePatch: listen(cbs.patch) as HomeApi['subtitlePatch'],
    overlayMode: listen(cbs.mode) as HomeApi['overlayMode'],
    muteState: listen(cbs.mute),
    outputLock: listen(cbs.lock),
    speakModeState: listen(cbs.speakMode),
    selftestDone: listen(cbs.done),
    audioDevicesList: vi.fn(async () => over.devices ?? null),
    micRoutingFacts: vi.fn(async () =>
      over.micRoutes === undefined
        ? { readable: true, apps: [] }
        : over.micRoutes,
    ),
    capabilityReport: vi.fn(async () => over.capability ?? null),
    cloudStatus: vi.fn(async () => over.cloudStatus ?? null),
    listenUnreadCount: vi.fn(async () => over.unread ?? null),
    listenVoiceResume: vi.fn(async () => {}),
    subtitleUnread: listen(cbs.unread) as HomeApi['subtitleUnread'],
    configChanged: listen(cbs.config),
    deviceChanged: listen(cbs.device),
    perfWarning: listen(cbs.perf),
    recoveryAbnormalGet: vi.fn(async () => over.recovery ?? null),
    recoveryAbnormalDismiss: vi.fn(async () => {}),
    unsavedSubtitleHasContent: vi.fn(async () => over.subtitleContent ?? false),
  } satisfies HomeApi;
  const emit = {
    final: (d: unknown) => cbs.final.forEach((f) => f(d as never)),
    patch: (d: unknown) => cbs.patch.forEach((f) => f(d as never)),
    overlayMode: (mode: string) => cbs.mode.forEach((f) => f({ mode, reason: 'fullscreen' } as never)),
    mute: (on: boolean) => cbs.mute.forEach((f) => f({ on })),
    lock: (locked: boolean) => cbs.lock.forEach((f) => f({ locked })),
    selftestDone: () => cbs.done.forEach((f) => f(null)),
    unread: (d: unknown) => cbs.unread.forEach((f) => f(d as never)),
    config: (paths: string[]) => cbs.config.forEach((f) => f({ paths })),
    device: (d: import('$lib/bindings').DeviceChangedData) => cbs.device.forEach((f) => f(d)),
    perfWarning: (kind: string) => cbs.perf.forEach((f) => f({ kind, value: null, threshold: null, hint: null })),
  };
  return { api, emit };
}
