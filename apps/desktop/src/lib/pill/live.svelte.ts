// 状态胶囊的真实信号接线：字幕窗与主窗口首页共用（N-299：原 windows/overlay 下的重复副本已删）。
// 字幕窗的状态胶囊 + “记录中”：把真实信号接到 `createPillStore`（07 §A0），组件只读 `state/rec/level`。
// 信号来自 `PillApi`（生产 = bindings 的 events/commands；测试注入替身），再加 OverlayWindow 推进来的 tray_state / speak 链相位。
import type { AudioLevelsData } from '$lib/bindings';
import { commands, events } from '$lib/bindings';
import { unwrap } from '$lib/ipc';
import { createPillStore, type PillClock, type PillPatch, type PillStore } from './store';
import type { PillState } from './pill';
import { subscribeAll } from '$lib/quick/subscribe';
import {
  levelsPatch,
  llmPatch,
  micReadyPatch,
  mutePatch,
  passthroughPatch,
  permPatch,
  voicedPatch,
} from './signals';
import type { LlmStatusData, MicReadyData, MicVoicedData, MuteStateData, PassthroughStateData, PermChangedData, PowerEventData, RecordChangedData } from '$lib/bindings';

type Listen<T> = (cb: (data: T) => void) => Promise<() => void>;

export interface PillApi {
  /** `levels_watch{on}`（G09）：只有订阅时后端才发 `audio_levels`；窗口关闭后端自动 off。 */
  levelsWatch(on: boolean): Promise<void>;
  /** `record_state_get`（G07）。 */
  recordState(): Promise<{ on: boolean; count: number } | null>;
  audioLevels: Listen<AudioLevelsData>;
  micVoiced: Listen<MicVoicedData>;
  muteState: Listen<MuteStateData>;
  micReady: Listen<MicReadyData>;
  passthroughState: Listen<PassthroughStateData>;
  llmStatus: Listen<LlmStatusData>;
  permChanged: Listen<PermChangedData>;
  powerEvent: Listen<PowerEventData>;
  recordChanged: Listen<RecordChangedData>;
}

const on = <T>(src: { listen: (cb: (e: { payload: { data: T } }) => void) => Promise<() => void> }): Listen<T> => (cb) =>
  src.listen((e) => cb(e.payload.data));

export const tauriPillApi: PillApi = {
  levelsWatch: async (onOff) => {
    unwrap(await commands.levelsWatch(onOff));
  },
  recordState: async () => {
    const r = unwrap(await commands.recordStateGet());
    return r ? { on: r.on, count: r.count } : null;
  },
  audioLevels: on<AudioLevelsData>(events.audioLevels),
  micVoiced: on<MicVoicedData>(events.micVoiced),
  muteState: on<MuteStateData>(events.muteState),
  micReady: on<MicReadyData>(events.micReady),
  passthroughState: on<PassthroughStateData>(events.passthroughState),
  llmStatus: on<LlmStatusData>(events.llmStatus),
  permChanged: on<PermChangedData>(events.permChanged),
  powerEvent: on<PowerEventData>(events.powerEvent),
  recordChanged: on<RecordChangedData>(events.recordChanged),
};

/** 送出电平（dBFS）→ 0..1（−60 dBFS 以下算 0）；无数据 = null（条不渲染，D59：不得用动画占位）。 */
export const dbToLevel = (db: number | null | undefined): number | null =>
  typeof db === 'number' && Number.isFinite(db) ? Math.min(1, Math.max(0, (db + 60) / 60)) : null;

const noopListen = async () => () => {};
/** 不订阅任何信号（测试默认 / 没有 quick 时）：胶囊只读 OverlayWindow 推进来的输入。 */
export const noopPillApi: PillApi = {
  levelsWatch: async () => {},
  recordState: async () => null,
  audioLevels: noopListen,
  micVoiced: noopListen,
  muteState: noopListen,
  micReady: noopListen,
  passthroughState: noopListen,
  llmStatus: noopListen,
  permChanged: noopListen,
  powerEvent: noopListen,
  recordChanged: noopListen,
};

export class PillLive {
  /** 稳定化后的胶囊状态（红行 ≥1 秒去抖等已在 store 里做完）。 */
  state = $state.raw<PillState>(undefined as unknown as PillState);
  /** 读屏用文案（节流 ≥1.5 秒后）。 */
  announce = $state('');
  /** 记录开关（G07）：true 时手柄条显示“● 记录中”。 */
  rec = $state(false);
  /** 同传箱送出的声音电平 0..1；无数据 null。 */
  level = $state<number | null>(null);

  private store: PillStore;
  private off: (() => void) | null = null;
  private token = 0;

  constructor(
    private api: PillApi,
    clock?: PillClock,
  ) {
    this.store = createPillStore(clock ? { clock } : {});
    // `mic_ready` 只在状态变化时发（没有快照命令）；窗口比采集晚开时收不到“已就绪”，缺省取 true，
    // 否则启动后一秒会闪“没收到你的声音”。收到 mic_ready{false}（准备中）才落红行（07 §A0，经 1 秒去抖）。
    this.store.set({ micReady: true });
    this.store.subscribe((s) => {
      this.state = s;
      this.announce = this.store.announce;
    });
  }

  /** 推入输入（tray_state / speak 链相位 / 撤回窗口等由 OverlayWindow 汇总后调用）。 */
  patch(p: PillPatch): void {
    this.store.set(p);
  }

  /** 订阅全部信号；任何一个失败只影响自己（胶囊落最保守行），不抛。返回取消函数。 */
  async attach(): Promise<() => void> {
    this.off?.();
    this.off = null;
    const token = ++this.token;
    const a = this.api;
    const pick = (f: () => PillPatch | null) => {
      const p = f();
      if (p) this.store.set(p);
    };
    try {
      const off = await subscribeAll([
        () =>
          a.audioLevels((d) => {
            this.store.set(levelsPatch(d));
            this.level = dbToLevel(d.out_dbfs);
          }),
        () => a.micVoiced((d) => this.store.set(voicedPatch(d))),
        () => a.muteState((d) => this.store.set(mutePatch(d))),
        () => a.micReady((d) => this.store.set(micReadyPatch(d))),
        () => a.passthroughState((d) => this.store.set(passthroughPatch(d))),
        () => a.llmStatus((d) => pick(() => llmPatch(d))),
        () => a.permChanged((d) => pick(() => permPatch(d))),
        () =>
          a.powerEvent((d) => {
            if (d.kind === 'wake') this.store.wake();
          }),
        () => a.recordChanged((d) => (this.rec = d.on === true)),
      ]);
      if (token !== this.token) {
        off();
        return () => {};
      }
      this.off = off;
    } catch {
      /* 订阅失败：胶囊停在最保守行（待命），不影响字幕 */
    }
    // 先订阅再取快照，避免两者之间丢变化
    void a
      .levelsWatch(true)
      .catch(() => {});
    void a
      .recordState()
      .then((r) => {
        if (r && token === this.token) this.rec = r.on;
      })
      .catch(() => {});
    return () => this.detach();
  }

  detach(): void {
    this.token++;
    this.off?.();
    this.off = null;
    void this.api.levelsWatch(false).catch(() => {});
  }

  dispose(): void {
    this.detach();
    this.store.dispose();
  }
}
