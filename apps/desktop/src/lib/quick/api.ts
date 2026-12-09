// 快捷操作体系的 IPC 与事件接线：组件和 store 只依赖这里的接口，测试注入替身；生产用 tauri 实现。
// 事实来源在 Rust：前端不判断平台、不拼错误码，失败文案取后端的 user_message。
import { listen } from '@tauri-apps/api/event';
import { commands, events, type AppErrorDto, type ChainTag } from '$lib/bindings';
import { unwrap, type IpcResult } from '$lib/ipc';
import type {
  ListenHealthData,
  QuickResult,
  QuickToast,
  QuickUndoResult,
  QuickReceipt,
  SceneChangedData,
  SceneDto,
  SceneGroup,
  SceneList,
  TrayState,
} from './types';

export interface SceneUpdatePatch {
  name?: string | null;
  pinned?: boolean | null;
  /** 空串 = 清除热键绑定。 */
  hotkey?: string | null;
}

export type PermKindArg = 'microphone' | 'system_audio' | 'input_monitoring' | 'accessibility';

export interface QuickApi {
  quickRun(id: string, arg?: unknown): Promise<QuickResult | null>;
  quickUndo(opId: number): Promise<QuickUndoResult | null>;
  sceneList(): Promise<SceneList | null>;
  sceneSave(name: string | null, groups?: SceneGroup[] | null, overwriteId?: string | null): Promise<SceneDto | null>;
  sceneUpdate(id: string, patch: SceneUpdatePatch): Promise<SceneDto | null>;
  sceneDelete(id: string): Promise<QuickReceipt | null>;
  trayState(): Promise<TrayState | null>;
  getConfig(): Promise<Record<string, unknown> | null>;
  /** JSON merge patch；返回新配置（密钥已脱敏）。 */
  setConfig(patch: Record<string, unknown>): Promise<Record<string, unknown> | null>;
  /** 打开主窗口并导航到 route（字幕窗等非主窗口使用）。 */
  openMain(route: string): Promise<void>;
  /** 取一次“主窗口创建前被请求的落点”（后端取走即清；没有则 null）。主窗口挂载并订阅 `quick://open` 后调用。 */
  openPending(): Promise<string | null>;
  /** 打开设置向导（授权/虚拟麦克风的安装与检查都在向导里）。 */
  openWizard(): Promise<void>;
  /** 直接打开系统设置里的某类权限页（`perms_open_settings`；B410：缺权限引导不再绕向导）。 */
  openPermSettings(kind: PermKindArg): Promise<void>;
  /** 只读查一次权限状态（`perms_check`，不弹系统框；返回状态名）；缺省/失败 = 不细分提示。 */
  permCheck?(kind: PermKindArg): Promise<string | null>;
  /** 运行态发言静音（`speak_mute`，不改配置）；`muted=false` 即恢复。 */
  speakMute(muted: boolean): Promise<void>;
  /** 说一条常用语（`speak_phrase`）；`direct` = 命中预翻译缓存直接发出。失败同上抛 AppErrorDto。 */
  speakPhrase(id: string): Promise<{ direct: boolean }>;
  /** 重播上一句（`replay_last`）。失败同上抛 AppErrorDto。 */
  replayLast(): Promise<void>;
  /** 取消本句（`speak_cancel`，录音/识别/翻译/合成阶段的 [取消]）。失败抛 AppErrorDto。 */
  speakCancel(): Promise<void>;
  /** 撤回窗口内撤回（`speak_undo`）。失败抛 AppErrorDto。 */
  speakUndo(): Promise<void>;
  /** 整句重发（`speak_retry{utt_id,src?,dst?}`，失败句红点）：从发送阶段重走，不重新识别。 */
  speakRetry(uttId: number, src: string | null, dst: string | null): Promise<void>;
  /** 待确认时发送（`confirm_send`）：`translated` 为编辑后的译文，null = 采用翻译结果。 */
  confirmSend(uttId: number, translated: string | null): Promise<void>;
  /** 待确认时放弃（`confirm_discard`）：不发送、不进会议记录。 */
  confirmDiscard(uttId: number): Promise<void>;
  /** 关闭态按发言热键的一次性三选一（`speak_off_choice`，票 11）。 */
  speakOffChoice(choice: 'once' | 'always' | 'keep'): Promise<void>;
  /** 停止正在播放的译音（`stop_playback`，播放阶段的 [停止]）。失败抛 AppErrorDto。 */
  stopPlayback(): Promise<void>;
  /** 补读/重播某句（`tts_replay`）；`none` = 这一句已过期没法补读。失败抛 AppErrorDto。 */
  ttsReplay(uttId: number): Promise<'speak' | 'listen' | 'none'>;
  /** 字幕行内「听」（`subtitle_listen`）：只把这一句译文合成到本机耳机，不重发、不写虚拟麦。
   *  `chain` 决定译文语言；失败由 `tts_listen_failed` 事件给句级提示。 */
  subtitleListen(uttId: number, chain: 'speak' | 'listen', text: string): Promise<void>;
  /** 字幕行内编辑译文（`utt_edit_translation`）；失败抛 AppErrorDto（带白话 user_message）。 */
  uttEditTranslation(uttId: number, text: string): Promise<void>;
}

type Listen<T> = (cb: (payload: T) => void) => Promise<() => void>;

/** 后端 `error` 事件：DTO + 所属链路（`E_TR_RATE` 等终态文案的 i18n 兜底按链路取，票 18）。 */
export interface QuickErrorEvent {
  dto: AppErrorDto;
  chain: ChainTag;
}

export interface QuickEvents {
  /** `quick://toast`：载荷 = QuickToast（原生菜单/热键等 Rust 侧入口发出的一行反馈）。 */
  toast: Listen<QuickToast>;
  /** `quick://open`：载荷 = 路由字符串（只发给主窗口）。 */
  open: Listen<unknown>;
  trayState: Listen<TrayState>;
  listenHealth: Listen<ListenHealthData>;
  sceneChanged: Listen<SceneChangedData>;
  /** 后端 `error` 事件（载荷 = DTO + 链路）：旁听缺模型/设备失败等的原因与下一步。 */
  error: Listen<QuickErrorEvent>;
  /** `config://changed`：载荷 {paths}（本次变化的配置路径，不含值；N-044）。字幕窗据此重读配置。 */
  configChanged?: Listen<{ paths: string[] }>;
}

/** 与 unwrap 同，但失败抛后端原样的 AppErrorDto（普通对象），常用语界面据此取白话文案。 */
export function plain<T>(r: IpcResult<T>): T {
  if (r.status === 'ok') return r.data;
  throw r.error;
}

const ok = async <T>(p: Promise<IpcResult<T>>): Promise<T | null> => (unwrap(await p) ?? null) as T | null;

export const tauriQuickApi: QuickApi = {
  quickRun: (id, arg) => ok(commands.quickRun(id, (arg ?? null) as never)),
  quickUndo: (opId) => ok(commands.quickUndo(opId)),
  sceneList: () => ok(commands.sceneList()),
  sceneSave: (name, groups, overwriteId) => ok(commands.sceneSave(name, groups ?? null, overwriteId ?? null)),
  sceneUpdate: (id, p) => ok(commands.sceneUpdate(id, p.name ?? null, p.pinned ?? null, p.hotkey ?? null)),
  sceneDelete: (id) => ok(commands.sceneDelete(id)),
  trayState: () => ok(commands.trayStateGet()),
  getConfig: async () => ((await ok(commands.getConfig())) as Record<string, unknown> | null),
  setConfig: async (patch) => ((await ok(commands.setConfig(patch as never))) as Record<string, unknown> | null),
  // 后端负责：主窗口已开 → 发事件；未开 → 存为待取落点再开窗（前端自己“先开窗再发事件”会丢事件）。
  openMain: async (route) => {
    unwrap(await commands.quickOpenMain(route));
  },
  openPending: async () => (unwrap(await commands.quickOpenPending()) ?? null) as string | null,
  openWizard: async () => {
    unwrap(await commands.openWindow('wizard'));
  },
  openPermSettings: async (kind) => {
    unwrap(await commands.permsOpenSettings(kind));
  },
  permCheck: async (kind) => {
    const r = unwrap(await commands.permsCheck(kind));
    return r ? r.state : null;
  },
  speakMute: async (muted) => {
    unwrap(await commands.speakMute(muted));
  },
  speakPhrase: async (id) => plain(await commands.speakPhrase(id)),
  replayLast: async () => {
    plain(await commands.replayLast());
  },
  speakCancel: async () => {
    plain(await commands.speakCancel());
  },
  speakUndo: async () => {
    plain(await commands.speakUndo());
  },
  speakRetry: async (uttId, src, dst) => {
    plain(await commands.speakRetry(uttId, src, dst));
  },
  confirmSend: async (uttId, translated) => {
    plain(await commands.confirmSend({ utt_id: uttId, raw: null, translated, voice: null, rate: null }));
  },
  confirmDiscard: async (uttId) => {
    plain(await commands.confirmDiscard(uttId));
  },
  speakOffChoice: async (choice) => {
    plain(await commands.speakOffChoice(choice));
  },
  stopPlayback: async () => {
    plain(await commands.stopPlayback());
  },
  ttsReplay: async (uttId) => plain(await commands.ttsReplay(uttId)).source,
  subtitleListen: async (uttId, chain, text) => {
    plain(await commands.subtitleListen(uttId, chain, text));
  },
  uttEditTranslation: async (uttId, text) => {
    plain(await commands.uttEditTranslation(uttId, text));
  },
};

export const tauriQuickEvents: QuickEvents = {
  toast: (cb) => listen<QuickToast>('quick://toast', (e) => cb(e.payload)),
  open: (cb) => listen<unknown>('quick://open', (e) => cb(e.payload)),
  trayState: (cb) => events.trayState.listen((e) => cb(e.payload.data)),
  listenHealth: (cb) => events.listenHealth.listen((e) => cb(e.payload.data)),
  sceneChanged: (cb) => events.sceneChanged.listen((e) => cb(e.payload.data)),
  error: (cb) => events.error.listen((e) => cb({ dto: e.payload.data, chain: e.payload.chain })),
  configChanged: (cb) => listen<{ paths: string[] }>('config://changed', (e) => cb(e.payload)),
};
