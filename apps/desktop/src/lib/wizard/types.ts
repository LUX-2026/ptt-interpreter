// 向导（T-0039）的前端类型。
// 手写镜像 `ptt_capability::wizard_steps` 与 `ptt_translate::conn_test` 的结构；
// IPC 接线并生成 bindings 后改为引用 bindings（不手改 bindings.ts）。字段取值与 Rust 枚举的 `as_str` 一致。

export type StepId = 'check' | 'perms' | 'ai' | 'preview' | 'models' | 'vmic' | 'voice' | 'guide' | 'rehearsal';
export type RequiredStep = 'check' | 'perms' | 'ai' | 'preview';
export type OptionalStep = 'models' | 'vmic' | 'voice' | 'guide' | 'rehearsal';
/** `onboarding.done_steps` 的取值：V1 可选步 + V2-11 新增完成标记（`perms|ai|mode|selftest`，只增不改）。 */
export type DoneStep = OptionalStep | 'perms' | 'ai' | 'mode' | 'selftest';

export const REQUIRED_STEPS: readonly RequiredStep[] = ['check', 'perms', 'ai', 'preview'];
export const OPTIONAL_STEPS: readonly OptionalStep[] = ['models', 'vmic', 'voice', 'guide', 'rehearsal'];

/** 主要用法 = `preset` 配置值。 */
export type Usage = 'subtitle_only' | 'listen_voice' | 'careful' | 'fast';
export type Tier = 'A' | 'B' | 'C';
export type AiChoice = 'cloud' | 'local' | 'system_mt' | 'realtime' | 'later';
export type RealtimeProvider = 'gemini' | 'doubao';
export type RealtimeAuth = 'adc' | 'api_key';
export type AdcState = 'logged_in' | 'logged_out' | 'expired' | 'unknown';

/** 云端同传凭据的已保存事实（读到的是占位/空串，只能判断有没有）。 */
export interface RealtimeSaved {
  gemini: boolean;
  doubaoApi: boolean;
  doubaoApp: boolean;
  doubaoAccess: boolean;
}

/** 引导第 3 步「云端同传」展开后的只读事实（来自 `get_config` + `cloud_status`）。 */
export interface RealtimeState {
  provider: RealtimeProvider;
  auth: RealtimeAuth;
  project: string;
  saved: RealtimeSaved;
  consent: Record<RealtimeProvider, boolean>;
  adc: AdcState;
  /** 配置里两个方向都已是 `scheme=cloud`（完成页地基只认已落盘真值）。 */
  bothCloud: boolean;
  /** 豆包 s2s 且未选固定音色：告知卡多一行音色克隆事实。 */
  doubaoClones: boolean;
}

/** 点「下一步」时写入的真实配置（空字符串 = 保留已保存的凭据，不覆盖）。 */
export interface RealtimeSaveInput {
  provider: RealtimeProvider;
  auth: RealtimeAuth;
  project: string;
  geminiKey: string;
  doubaoApiKey: string;
  doubaoAppKey: string;
  doubaoAccessKey: string;
}

export type CheckOutcome = 'passed' | 'os_unsupported' | 'failed';

/** 连接测试阶段：连得上 → 鉴权通过 → 真翻一句。 */
export type AiTestStage = 'connect' | 'auth' | 'translate';
export interface AiTestOutcome {
  stage: AiTestStage;
  ok: boolean;
  translated_nonempty: boolean;
  /** 一句白话原因（已不含错误码）。 */
  message?: string;
}

// 向导只展示真正需要的两项权限；输入监控不需要（热键走 Carbon RegisterEventHotKey），
// 后端仍保留 perms_check/perms_request 的 InputMonitoring 能力供应急流程使用，但不在向导里出现。
export type PermKind = 'microphone' | 'system_audio';
export type PermState = 'granted' | 'denied' | 'not_determined' | 'not_applicable' | 'needs_system_settings';
export interface PermEntry {
  kind: PermKind;
  state: PermState;
}

/** 同传箱麦克风两态（IA-4）：只回答装没装，不判断会议软件选了哪个麦。 */
export interface VmicStatusView {
  installed: boolean;
  display_name: string;
}

/** 与 `wizard_steps::VmicPhase` 一致。 */
export type VmicPhase =
  | 'explain'
  | 'waiting_device'
  | 'device_missing'
  | 'reboot_required'
  | 'ready_to_test'
  | 'ready'
  | 'install_failed'
  | 'loopback_failed';

export type DiskVerdict =
  | { kind: 'nothing' }
  | { kind: 'ok'; need_bytes: number; free_bytes: number }
  | { kind: 'insufficient'; need_bytes: number; free_bytes: number; short_by: number }
  | { kind: 'unknown'; need_bytes: number };

export type StepStatus = 'pending' | 'done' | 'later' | 'hidden';

/** `onboarding_set` 载荷，与 `wizard_steps::Persisted` 一致（写入 `onboarding.*`）；来自 bindings。 */
import type { Persisted, SystemMtPrepareDto, SystemMtStatusDto } from '../bindings';
export type { Persisted, SystemMtPrepareDto, SystemMtStatusDto };

/** 包型 + 当前组合 + 核心就绪（后端 `pack_status`；前端不猜包型）。 */
export interface PackStatus {
  pack: 'recommended' | 'minimal' | 'broken';
  plan: 'recommended' | 'minimal' | 'custom';
  coreReady: boolean;
}

/** 向导需要的外部能力。app 层接线前默认实现全部抛“还没准备好”。 */
export interface WizardServices {
  /** 包型/组合/核心就绪（`pack_status`）；未接线时返回 null，按未知处理（不自动下载、不猜包型）。 */
  packStatus?(): Promise<PackStatus>;
  /** 试听页能否真翻译（后端 `translate_test` 接线后为 true）；显式 false 时试听一律走“演示”，不冒充真实翻译。缺省视为可用。 */
  supportsLivePreview?: boolean;
  runCheck(): Promise<{ outcome: CheckOutcome; tier: Tier | null }>;
  /** 两项权限的状态（向导权限步固定两行：系统声音、麦克风；输入监控不需要）。 */
  getPerms(): Promise<PermEntry[]>;
  /** 第 4 步：写语言对（canonical：自动识别=`lang.per_sentence=true`，`lang.peer` 永远是真语言码；只提交改动的一侧）。可选。 */
  setLanguages?(patch: { mine?: string; peer?: string; per_sentence?: boolean }): Promise<void>;
  /** 第 3 步：写 `speak.mode`（D3）。 */
  setSpeakMode(mode: 'off' | 'hold' | 'auto'): Promise<void>;
  /** 当前发言方式（`speak_mode_get`）：完成页「试一试」先确认是否已按住说话，避免重复设置。 */
  getSpeakMode(): Promise<'off' | 'hold' | 'auto'>;
  /** 「去授权」：触发一次系统授权请求（WA-4），返回请求后的状态；被拒 / 请求后仍无法判定由调用方退化为 `openSystemSettings`。 */
  authorize(kind: PermKind): Promise<PermState>;
  openSystemSettings(kind: PermKind): Promise<void>;
  /**
   * 订阅系统权限变化（`perm_changed`，2026-12-03）：收到后在系统弹窗 / 系统设置完成授权时自动复查，
   * 不需用户手动点「再试」。只关心向导里的两项；返回取消订阅函数。可选：未接线时仍靠窗口焦点复查。
   */
  onPermChanged?(cb: (kind: PermKind, state: PermState) => void): () => void;
  /** 同传箱麦克风两态检测（IA-4）：只读设备，不录音、不触发授权。 */
  virtualMicStatus?(): Promise<VmicStatusView>;
  /** 「去安装」：用系统安装器打开随包安装包（不静默、不代填管理员密码，WA-6）。 */
  openVmicInstaller?(): Promise<void>;
  /** 「打开声音设置」：已安装时打开系统「声音 → 输入」页，让用户先确认 BlackHole 2ch 存在（2026-12-03）。 */
  openSoundSettings?(): Promise<void>;
  /** 「重启同传箱」：系统声音刚授权 / 虚拟麦刚装好时生效（WA-5）。 */
  restartApp?(): Promise<void>;
  /** 真翻一句；Key 只经这里传给后端，不进日志。地址/模型按用户当前编辑值（OpenAI 兼容时）。测试不覆盖已保存后端。 */
  testAi(input: { choice: AiChoice; provider: string; apiKey: string; baseUrl?: string; model?: string }): Promise<AiTestOutcome>;
  /** 点「下一步」时把当前选择落盘（与设置页同一套补丁：保留 fallback），并等真实测试结果；失败抛错留在本步。 */
  commitTranslation?(input: {
    choice: 'cloud' | 'local' | 'system_mt';
    provider: string;
    apiKey: string;
    baseUrl?: string;
    model?: string;
    /**
     * 只把两方向 `link.<dir>.scheme` 收敛到本次选择，不写后端 / 路由、不测试。
     * 本机 AI 探测未通过时用：用户已改选纯本地，必须撤销旧的云端 scheme（否则音频继续上云），
     * 但不能伪造一个不可用的本机后端配置。
     */
    applySchemesOnly?: boolean;
  }): Promise<void>;
  /** 读当前真实配置（`get_config`）：进入/恢复第 3、4 步与完成页判定用。未接线时返回 null。 */
  loadConfig?(): Promise<Record<string, unknown> | null>;
  /** 系统翻译语言包三态；未接线时不提供（界面按「读取失败」处理）。 */
  systemMtStatus?(): Promise<SystemMtStatusDto>;
  /** 下载系统翻译语言包；四结果 installed / cancelled / unsupported / failed。 */
  systemMtPrepare?(): Promise<SystemMtPrepareDto>;
  /** 云端同传现状：服务商 / 认证 / 项目 / 已保存凭据 / 告知 / ADC 状态（只读 get_config + cloud_status）。 */
  realtimeState?(): Promise<RealtimeState>;
  /** 云端同传落盘：两个方向 scheme=cloud + provider + 凭据 + 告知；沿用 set_config，不新增 IPC。 */
  saveRealtime?(input: RealtimeSaveInput): Promise<void>;
  /** 本机 AI 探测（`local_llm_probe`）：只检测与引导，不下载；`kind` 按当前所选本机后端。可选：未接线时视图按未知处理。 */
  probeLocal?(
    kind: 'ollama' | 'lmstudio',
    baseUrl?: string | null,
  ): Promise<{ state: string; hint?: string; reachable?: boolean; models?: { name: string; load?: string }[] }>;
  /** 试听页真翻一句（live 模式）；经 `translate_test` 扩展（spec/ipc.md 向导增强命令）。 */
  translateSample(text: string): Promise<string>;
  vmicStart(): Promise<VmicPhase>;
  vmicInstall(): Promise<VmicPhase>;
  vmicPoll(): Promise<VmicPhase>;
  vmicRepair(): Promise<VmicPhase>;
  vmicLoopback(): Promise<VmicPhase>;
  /** 平台给的虚拟麦安装引导步骤（最近一次状态里带回；没有则空）。可选：未接线的默认实现不提供。 */
  vmicGuide?(): string[];
  /** 演练模式开关（`rehearsal_set`）：开着时发往会议的输出被后端门控丢弃，只在自己耳机里听。可选：未接线的默认实现不提供。 */
  rehearsalSet?(active: boolean): Promise<void>;
  /** 打开主窗口首页（默认落设备状态）；`route` 供「试一试」带说组定位参数（票 29）。可选。 */
  openStatusPage?(route?: string): Promise<void>;
  /** 主窗口「语言与翻译」设置页（完成页「翻译服务还没接上 · 去设置」）。可选。 */
  openTranslateSettings?(): Promise<void>;
  /** 主窗口「模型」设置页（完成页模型清单损坏分支的「去设置」出口，N-1175）。可选。 */
  openModelsSettings?(): Promise<void>;
  /** 首次关窗 / Esc 轻提示是否已看过（票 76：与主窗关窗 / 自动出字幕共用 `ui.hints_seen.menu_bar_hint`；旧 `wizard_close_hint_seen` 兼容）。可选。 */
  closeHintSeen?(): Promise<boolean>;
  /** 写入「已看过关窗轻提示」（同一次 `ui_state_set`）。可选；失败不打断关闭、下次仍按未看过处理。 */
  markCloseHintSeen?(): Promise<void>;
  diskCheck(ids: string[]): Promise<DiskVerdict>;
  saveProgress(p: Persisted): Promise<void>;
  /** 读已保存的向导进度（`onboarding.*`）：从缺项横幅进来要按它恢复，不能从头走、更不能用空进度覆盖它。可选。 */
  loadPersisted?(): Promise<Persisted | null>;
  /** 取一次“窗口创建前被请求的落点”（`wizard_open_pending`；B436）。可选。 */
  openPending?(): Promise<string | null>;
  /** 订阅窗口已开时到达的落点（`quick://open`）；返回取消订阅函数。可选。 */
  onOpen?(cb: (route: string) => void): () => void;
  closeWindow(): Promise<void>;
}
