// 首次设置向导的真实服务（T-0052a）：把 `WizardServices` 接到后端已有命令。
// 波 4b-D 起，试听真翻译（translate_test）、检查这台电脑（bench_run）、虚拟麦驱动步骤（driver_*）、磁盘检查
// （models_disk_check）都接了真后端。模型下载（必需模型自动备齐、可选大模型）不在这里：由 `$lib/settings/models/services.ts`
// 的 `realModelsServices` 经 `WizardWindow` 的 `modelsSupply` 注入（波 5 P1），与设置→语音模型页共用。
import { listen } from '@tauri-apps/api/event';
import { commands, events } from '$lib/bindings';
import type {
  BenchReport,
  CloudStatusDto,
  DiskCheckResult,
  DriverLoopback,
  DriverStatus,
  PackStatusDto,
  PlatformCapsDto,
  SpeakModeStateData,
  TranslateTestResult,
  VirtualMicStatus,
  Value,
} from '$lib/bindings';
import { t } from '$lib/i18n';
import { unwrap, type IpcResult } from '$lib/ipc';
import { backendEntry, buildPrimaryPatch, buildSavePatch, formFor, WIZARD_DRAFT_BACKEND } from '../settings/ai/logic';
import { DEFAULT_PROVIDER_ID, providerById, type AiProvider } from '../settings/ai/providers';
import { adcState } from '../settings/page/cloud.logic';
import { cloudConsent, doubaoVoiceClones, readLinkConfig } from '../link/scheme';
import { realAiServices } from '../settings/ai/services';
import type { AiServices } from '../settings/ai/types';
import type {
  AiTestOutcome,
  CheckOutcome,
  DiskVerdict,
  PackStatus,
  PermEntry,
  PermKind,
  PermState,
  Persisted,
  RealtimeSaveInput,
  RealtimeState,
  Tier,
  VmicPhase,
  VmicStatusView,
  WizardServices,
} from './types';

/** 向导用到的命令子集（便于测试注入）。 */
export interface WizardApi {
  getPlatformCaps(): Promise<IpcResult<PlatformCapsDto>>;
  permsCheck(kind: string): Promise<IpcResult<string>>;
  permsRequest(kind: string): Promise<IpcResult<string>>;
  speakModeGet(): Promise<IpcResult<SpeakModeStateData>>;
  speakModeSet(mode: string): Promise<IpcResult<unknown>>;
  permsOpenSettings(kind: string): Promise<IpcResult<null>>;
  virtualMicStatus(): Promise<IpcResult<VirtualMicStatus>>;
  virtualMicOpenInstaller(): Promise<IpcResult<null>>;
  appRestart(): Promise<void>;
  onboardingSet(p: Persisted): Promise<IpcResult<null>>;
  /** 云端凭据可用性（只读配置 + ADC 文件存在性，不联网）；命令抛错即视为读不到。 */
  cloudStatus(): Promise<CloudStatusDto>;
  closeWindow(kind: 'wizard'): Promise<IpcResult<null>>;
  benchRun(): Promise<IpcResult<BenchReport>>;
  translateTest(text: string | null): Promise<IpcResult<TranslateTestResult>>;
  driverStatus(fresh: boolean): Promise<IpcResult<DriverStatus>>;
  driverInstall(): Promise<IpcResult<DriverStatus>>;
  driverRepair(): Promise<IpcResult<DriverStatus>>;
  driverLoopbackTest(): Promise<IpcResult<DriverLoopback>>;
  modelsDiskCheck(ids: string[]): Promise<IpcResult<DiskCheckResult>>;
  packStatus(): Promise<IpcResult<PackStatusDto>>;
  rehearsalSet(active: boolean): Promise<IpcResult<null>>;
  quickOpenMain(route: string): Promise<IpcResult<null>>;
  wizardOpenPending(): Promise<IpcResult<string | null>>;
  /**
   * 一次性提示标记（票 76）：引导窗关窗与主窗关窗 / 自动出字幕共用 `state.json.ui.hints_seen`
   * 里的 `menu_bar_hint`（同会话最多一条）；`wizard_close_hint_seen` 保留给旧版本兼容。
   */
  uiStateGet(): Promise<IpcResult<{ wizard_close_hint_seen: boolean; hints_seen?: string[] }>>;
  uiStateSet(patch: Value): Promise<IpcResult<{ wizard_close_hint_seen: boolean; hints_seen?: string[] }>>;
  /** 订阅 `quick://open`（载荷是路由字符串）；返回取消订阅函数。 */
  onOpenRoute(cb: (route: string) => void): () => void;
  /** 订阅 `perm_changed`：权限在系统弹窗 / 系统设置里变化时通知向导；返回取消订阅函数。 */
  onPermChanged(cb: (kind: string, state: string) => void): () => void;
}

const realApi: WizardApi = {
  getPlatformCaps: () => commands.getPlatformCaps(),
  permsCheck: (k) => commands.permsCheck(k),
  permsRequest: (k) => commands.permsRequest(k),
  speakModeGet: () => commands.speakModeGet(),
  speakModeSet: (m) => commands.speakModeSet(m),
  permsOpenSettings: (k) => commands.permsOpenSettings(k),
  virtualMicStatus: () => commands.virtualMicStatus(),
  virtualMicOpenInstaller: () => commands.virtualMicOpenInstaller(),
  appRestart: () => commands.appRestart(),
  onboardingSet: (p) => commands.onboardingSet(p),
  cloudStatus: () => commands.cloudStatus(),
  closeWindow: (k) => commands.closeWindow(k),
  benchRun: () => commands.benchRun(),
  translateTest: (text) => commands.translateTest(text),
  driverStatus: (fresh) => commands.driverStatus(fresh),
  driverInstall: () => commands.driverInstall(),
  driverRepair: () => commands.driverRepair(),
  rehearsalSet: (active) => commands.rehearsalSet(active),
  quickOpenMain: (route) => commands.quickOpenMain(route),
  wizardOpenPending: () => commands.wizardOpenPending(),
  uiStateGet: () => commands.uiStateGet(),
  uiStateSet: (patch) => commands.uiStateSet(patch),
  onOpenRoute: (cb) => {
    let off: (() => void) | undefined;
    let cancelled = false;
    void listen<unknown>('quick://open', (e) => typeof e.payload === 'string' && cb(e.payload))
      .then((un) => (cancelled ? un() : (off = un)))
      .catch(() => {});
    return () => {
      cancelled = true;
      off?.();
    };
  },
  onPermChanged: (cb) => {
    let off: (() => void) | undefined;
    let cancelled = false;
    void events.permChanged
      .listen((e) => cb(e.payload.data.kind, e.payload.data.state))
      .then((un) => (cancelled ? un() : (off = un)))
      .catch(() => {});
    return () => {
      cancelled = true;
      off?.();
    };
  },
  driverLoopbackTest: () => commands.driverLoopbackTest(),
  modelsDiskCheck: (ids) => commands.modelsDiskCheck(ids),
  packStatus: () => commands.packStatus(),
};

const VMIC_PHASES: readonly VmicPhase[] = [
  'explain',
  'waiting_device',
  'device_missing',
  'reboot_required',
  'ready_to_test',
  'ready',
  'install_failed',
  'loopback_failed',
];
/** 后端给了不认识的阶段：当作“还没装”回到说明页，不让界面卡在空白。 */
const asVmicPhase = (s: string): VmicPhase => ((VMIC_PHASES as readonly string[]).includes(s) ? (s as VmicPhase) : 'explain');

const asTier = (s: string | null): Tier | null => (s === 'A' || s === 'B' || s === 'C' ? s : null);

/** 后端包型/组合只认已知值；不认识按坏包/推荐（不自动下载）处理，不猜。 */
function asPackStatus(r: PackStatusDto): PackStatus {
  const pack = r.pack === 'minimal' || r.pack === 'recommended' || r.pack === 'broken' ? r.pack : 'broken';
  const plan = r.plan === 'minimal' || r.plan === 'custom' || r.plan === 'recommended' ? r.plan : 'recommended';
  return { pack, plan, coreReady: r.core_ready === true };
}

function asDiskVerdict(r: DiskCheckResult): DiskVerdict {
  const need = r.need_bytes ?? 0;
  const free = r.free_bytes ?? 0;
  switch (r.verdict) {
    case 'ok':
      return { kind: 'ok', need_bytes: need, free_bytes: free };
    case 'insufficient':
      return { kind: 'insufficient', need_bytes: need, free_bytes: free, short_by: r.short_by ?? Math.max(0, need - free) };
    case 'unknown':
      return { kind: 'unknown', need_bytes: need };
    default:
      return { kind: 'nothing' };
  }
}

const PERM_STATES: readonly PermState[] = ['granted', 'denied', 'not_determined', 'not_applicable', 'needs_system_settings'];
const asPermState = (s: string): PermState => (PERM_STATES as readonly string[]).includes(s) ? (s as PermState) : 'not_determined';

/** 向导里的服务商名 → AI 服务页清单里的服务商（兼容旧名 `openai_compat`）。 */
function knownProvider(wizardId: string): AiProvider {
  const id = wizardId === 'openai_compat' ? 'openai' : wizardId;
  const p = providerById(id);
  if (!p) throw new Error(`unknown provider: ${wizardId}`);
  return p;
}

const failed = (message: string): AiTestOutcome => ({ stage: 'connect', ok: false, translated_nonempty: false, message });

/** 只读配置路径；缺失/非字符串返回空串（云端凭据只判断有没有，不读内容）。 */
function strAt(raw: Record<string, unknown> | null, path: string): string {
  let cur: unknown = raw;
  for (const seg of path.split('.')) {
    if (cur === null || typeof cur !== 'object') return '';
    cur = (cur as Record<string, unknown>)[seg];
  }
  return typeof cur === 'string' ? cur : '';
}

/** 草稿后端名见 `WIZARD_DRAFT_BACKEND`：自动测试只写这里，绝不碰用户已保存的 `llm.backends.<provider>`（P1-3 / P2-2）。 */

const okOutcome = (): AiTestOutcome => ({ stage: 'translate', ok: true, translated_nonempty: true });

/**
 * 自动测试（P1-3 / P2-2）：新 Key / 地址 / 模型写到草稿后端再测，测完清空草稿；
 * 已保存 Key（输入框留空）直接测已保存后端，一个字都不写。测试结果永不改 `llm.tasks`。
 */
async function draftTest(
  ai: AiServices,
  p: AiProvider,
  key: string | null,
  modelOverride?: string,
  baseUrlOverride?: string,
): Promise<AiTestOutcome> {
  if (key === null || key === '') {
    // 没有新 Key：用已保存的后端原样测（只读，不写配置）。
    const r = await ai.testBackend(p.id);
    return r.ok ? okOutcome() : failed(r.error?.user_message || t('wizard.error.generic'));
  }
  const cfg = await ai.getConfig();
  const form = formFor(cfg, p);
  if (baseUrlOverride !== undefined) form.baseUrl = baseUrlOverride;
  if (modelOverride !== undefined) form.model = modelOverride;
  const save = buildSavePatch(p, form, key) as { llm: { backends: Record<string, unknown> } };
  await ai.patchConfig({ llm: { backends: { [WIZARD_DRAFT_BACKEND]: save.llm.backends[p.id] } } });
  try {
    const r = await ai.testBackend(WIZARD_DRAFT_BACKEND);
    return r.ok ? okOutcome() : failed(r.error?.user_message || t('wizard.error.generic'));
  } finally {
    // 草稿里不得留下明文 Key；条目本身留在配置里（不可见、不参与路由）。
    await ai
      .patchConfig({ llm: { backends: { [WIZARD_DRAFT_BACKEND]: { kind: p.kind, base_url: '', model: '', api_key: '' } } } })
      .catch(() => {});
  }
}

/**
 * 两方向 scheme 收敛补丁（票 14 / P1-2）：运行时按 `link.<dir>.scheme` 逐句选路，
 * 引导提交时必须把**两个方向**都写到本次选择；先存云端同传再回退改选时由此撤销 `cloud`。
 * `commitTranslation` 里 `choice=cloud` 表示云端**文字**，对应 `scheme=text`。
 */
function schemePatch(choice: 'cloud' | 'local' | 'system_mt'): {
  link: { listen: { scheme: string }; speak: { scheme: string } };
} {
  const scheme = choice === 'cloud' ? 'text' : 'local';
  return { link: { listen: { scheme }, speak: { scheme } } };
}

/**
 * 确认落盘（P1-1 / P2-2 / P1-2）：按所选方式一次写全——后端 / 本机主后端 / 云端文字路由
 * + **两方向 scheme**（收敛到本次选择），写完再等一次真实测试。
 * 本机 AI 只写 `llm.local.primary`，不再写 `llm.tasks.translate`（票 14 两份配置互不覆盖）。
 */
async function commitTranslation(
  ai: AiServices,
  input: {
    choice: 'cloud' | 'local' | 'system_mt';
    provider: string;
    apiKey: string;
    baseUrl?: string;
    model?: string;
    applySchemesOnly?: boolean;
  },
): Promise<void> {
  if (input.applySchemesOnly === true) {
    // 本机探测未通过：只收敛方向，不写后端 / 路由，也不冒充测试通过。
    await ai.patchConfig(schemePatch(input.choice));
    return;
  }
  const cfg = await ai.getConfig();
  if (input.choice === 'system_mt') {
    const p = knownProvider('system_mt');
    const save = buildSavePatch(p, { baseUrl: '', model: '' }, null) as { llm: { backends: Record<string, unknown> } };
    await ai.patchConfig({
      llm: { backends: save.llm.backends, local: { primary: p.id } },
      ...schemePatch('system_mt'),
    });
    return;
  }
  if (input.choice === 'local') {
    const local = knownProvider(input.provider || 'ollama');
    const kind = local.kind === 'lmstudio' ? 'lmstudio' : 'ollama';
    const saved = backendEntry(cfg, local.id);
    const probe = await ai.probeLocal(kind, saved?.baseUrl || null);
    const model = probe.models[0]?.name;
    if (!probe.reachable || !model) throw new Error(probe.hint || t('wizard.error.generic'));
    const form = { baseUrl: saved?.baseUrl || local.baseUrl, model };
    const save = buildSavePatch(local, form, null) as { llm: { backends: Record<string, unknown> } };
    await ai.patchConfig({
      llm: { backends: save.llm.backends, local: { primary: local.id } },
      ...schemePatch('local'),
    });
    const r = await ai.testBackend(local.id);
    if (!r.ok) throw new Error(r.error?.user_message || t('wizard.error.generic'));
    return;
  }
  const p = knownProvider(input.provider);
  const form = formFor(cfg, p);
  if (input.baseUrl !== undefined) form.baseUrl = input.baseUrl;
  if (input.model !== undefined) form.model = input.model;
  const save = buildSavePatch(p, form, input.apiKey.trim() || null) as { llm: { backends: Record<string, unknown> } };
  const primary = buildPrimaryPatch(p) as { llm: { tasks: unknown } };
  await ai.patchConfig({ llm: { backends: save.llm.backends, tasks: primary.llm.tasks }, ...schemePatch('cloud') });
  const r = await ai.testBackend(p.id);
  if (!r.ok) throw new Error(r.error?.user_message || t('wizard.error.generic'));
}

export function createWizardServices(api: WizardApi = realApi, ai: AiServices = realAiServices): WizardServices {
  // 最近一次后端给的安装引导步骤（平台 `install_guide`），界面在“等设备出现”时显示。
  let guide: string[] = [];
  const phaseOf = (s: DriverStatus): VmicPhase => {
    guide = s.steps;
    return asVmicPhase(s.phase);
  };
  return {
    supportsLivePreview: true,
    // 基础版：读硬件与系统版本，给“预计档位”（未跑真实基准）；系统 <14.6 返回 os_unsupported。
    runCheck: async () => {
      const r = unwrap(await api.benchRun());
      const outcome: CheckOutcome = r.outcome === 'os_unsupported' ? 'os_unsupported' : r.outcome === 'passed' ? 'passed' : 'failed';
      return { outcome, tier: outcome === 'passed' ? asTier(r.tier) : null };
    },
    getPerms: async (): Promise<PermEntry[]> =>
      Promise.all(
        (['microphone', 'system_audio'] as const).map(async (kind) => ({ kind, state: asPermState(unwrap(await api.permsCheck(kind))) })),
      ),
    // 语言对与设置页「语言与翻译」同一语义：自动识别=per_sentence=true，peer 永远是真语言码；只写改动的一侧。
    setLanguages: async (patch) => {
      await ai.patchConfig({ lang: patch });
    },
    setSpeakMode: async (mode) => {
      unwrap(await api.speakModeSet(mode));
    },
    // 只认三值；后端给了不认识的值按 off（不翻译），让「试一试」仍会切到 hold。
    getSpeakMode: async () => {
      const r = unwrap(await api.speakModeGet());
      return r.mode === 'hold' || r.mode === 'auto' ? r.mode : 'off';
    },
    // 「去授权」先触发一次系统授权请求（WA-4）；被拒/已拒由界面退化为打开系统设置。
    authorize: async (kind: PermKind): Promise<PermState> => asPermState(unwrap(await api.permsRequest(kind))),
    openSystemSettings: async (kind: PermKind) => {
      unwrap(await api.permsOpenSettings(kind));
    },
    virtualMicStatus: async (): Promise<VmicStatusView> => {
      const r = unwrap(await api.virtualMicStatus());
      return { installed: r.installed, display_name: r.display_name };
    },
    openVmicInstaller: async () => {
      unwrap(await api.virtualMicOpenInstaller());
    },
    // 已安装卡的按钮目的 = 先让用户在系统「声音 → 输入」页确认 BlackHole 2ch 存在（2026-12-03）。
    openSoundSettings: async () => {
      unwrap(await api.permsOpenSettings('sound_input'));
    },
    restartApp: async () => {
      await api.appRestart();
    },
    // 本机 AI 探测：只检测与引导，不下载；按当前所选后端（Ollama / LM Studio）与保存的地址探测。
    probeLocal: async (kind, baseUrl) => {
      const r = unwrap(await commands.localLlmProbe(kind, baseUrl ?? null));
      return r;
    },
    testAi: async ({ choice, provider, apiKey, baseUrl, model }) => {
      if (choice === 'cloud') {
        // 空 Key = 用已保存 Key 测（恢复路径）；新 Key 走草稿后端，不覆盖已保存配置。
        return draftTest(ai, knownProvider(provider || DEFAULT_PROVIDER_ID), apiKey.trim(), model, baseUrl);
      }
      if (choice === 'system_mt') {
        const st = await ai.systemMtStatus();
        if (st.state !== 'installed') return failed(t('wizard.tr.system_mt_need_pack'));
        return okOutcome();
      }
      throw new Error('ai choice later has nothing to test');
    },
    commitTranslation: (input) => commitTranslation(ai, input),
    loadConfig: async () => (await ai.getConfig()) as Record<string, unknown> | null,
    systemMtStatus: async () => ai.systemMtStatus(),
    systemMtPrepare: async () => ai.systemMtPrepare(),
    // 云端同传（票 03）：只读同一份 `link.*` 配置与 `cloud_status`（不联网、不回传凭据内容）。
    realtimeState: async (): Promise<RealtimeState> => {
      const cfg = (await ai.getConfig()) as Record<string, unknown> | null;
      const link = readLinkConfig(cfg);
      const status = await api.cloudStatus();
      const has = (path: string): boolean => strAt(cfg, path) !== '';
      return {
        provider: link.provider,
        auth: strAt(cfg, 'link.cloud.gemini.auth') === 'api_key' ? 'api_key' : 'adc',
        project: strAt(cfg, 'link.cloud.gemini.project'),
        saved: {
          gemini: has('link.cloud.gemini.api_key'),
          doubaoApi: has('link.cloud.doubao.api_key'),
          doubaoApp: has('link.cloud.doubao.app_key'),
          doubaoAccess: has('link.cloud.doubao.access_key'),
        },
        consent: cloudConsent(cfg),
        adc: adcState(status),
        bothCloud: link.listenScheme === 'cloud' && link.speakScheme === 'cloud',
        doubaoClones: doubaoVoiceClones(cfg),
      };
    },
    // 保存云端同传：两个方向 scheme=cloud + provider + 凭据 + 告知；空凭据不写（保留已保存值）。
    saveRealtime: async (i: RealtimeSaveInput) => {
      const cloud: Record<string, unknown> = {
        provider: i.provider,
        consent: { [i.provider]: true },
      };
      if (i.provider === 'gemini') {
        const gemini: Record<string, unknown> = { auth: i.auth, project: i.project.trim() };
        const key = i.geminiKey.trim();
        if (key !== '') gemini.api_key = key;
        cloud.gemini = gemini;
      } else {
        const doubao: Record<string, unknown> = {};
        const apiKey = i.doubaoApiKey.trim();
        const appKey = i.doubaoAppKey.trim();
        const accessKey = i.doubaoAccessKey.trim();
        if (apiKey !== '') doubao.api_key = apiKey;
        if (appKey !== '') doubao.app_key = appKey;
        if (accessKey !== '') doubao.access_key = accessKey;
        cloud.doubao = doubao;
      }
      await ai.patchConfig({
        link: { listen: { scheme: 'cloud' }, speak: { scheme: 'cloud' }, cloud },
      });
    },
    // 试听逐句翻译走当前默认翻译后端；失败抛后端给的标准错误（白话，由界面 `friendlyMessage` 处理，试听退回演示译文）。
    translateSample: async (text: string) => {
      const r = unwrap(await api.translateTest(text));
      if (!r.ok || !r.sample) throw r.error ?? new Error('translate_test failed');
      return r.sample;
    },
    vmicStart: async () => phaseOf(unwrap(await api.driverStatus(true))),
    vmicInstall: async () => phaseOf(unwrap(await api.driverInstall())),
    vmicPoll: async () => phaseOf(unwrap(await api.driverStatus(false))),
    vmicRepair: async () => phaseOf(unwrap(await api.driverRepair())),
    vmicLoopback: async () => asVmicPhase(unwrap(await api.driverLoopbackTest()).phase),
    vmicGuide: () => guide,
    rehearsalSet: async (active) => {
      unwrap(await api.rehearsalSet(active));
    },
    openStatusPage: async (route = 'status') => {
      unwrap(await api.quickOpenMain(route));
    },
    openTranslateSettings: async () => {
      unwrap(await api.quickOpenMain('settings/translate'));
    },
    openModelsSettings: async () => {
      unwrap(await api.quickOpenMain('settings/models'));
    },
    closeHintSeen: async () => {
      const ui = unwrap(await api.uiStateGet());
      // 旧键兼容 + 同会话共享标记：别处一次性提示已出现过就不再弹引导关窗提示。
      return ui.wizard_close_hint_seen || (ui.hints_seen ?? []).includes('menu_bar_hint');
    },
    markCloseHintSeen: async () => {
      const ui = unwrap(await api.uiStateGet());
      const hints = new Set(ui.hints_seen ?? []);
      hints.add('menu_bar_hint');
      unwrap(await api.uiStateSet({ wizard_close_hint_seen: true, hints_seen: [...hints] }));
    },
    diskCheck: async (ids: string[]) => asDiskVerdict(unwrap(await api.modelsDiskCheck(ids))),
    packStatus: async () => asPackStatus(unwrap(await api.packStatus())),
    saveProgress: async (p) => {
      unwrap(await api.onboardingSet(p));
    },
    // B436：从缺项横幅进来时按已保存的进度恢复（`onboarding.*`），而不是从头走/用空进度覆盖。
    loadPersisted: async () => {
      const cfg = (await ai.getConfig()) as { onboarding?: Partial<Persisted> } | null;
      const o = cfg?.onboarding;
      if (!o || typeof o !== 'object') return null;
      return {
        step: typeof o.step === 'number' ? o.step : 0,
        done: o.done === true,
        ai_choice: (o.ai_choice ?? null) as Persisted['ai_choice'],
        done_steps: Array.isArray(o.done_steps) ? o.done_steps : [],
        later_steps: Array.isArray(o.later_steps) ? o.later_steps : [],
        // 流程层与地基层分开读；缺失按未走过处理（首启）。
        guided: o.guided === true,
        pending: Array.isArray(o.pending) ? o.pending : [],
        // 只放行本次运行，不落盘；读回来的旧配置恒为 false。
        flow_finished: false,
      };
    },
    openPending: async () => (unwrap(await api.wizardOpenPending()) ?? null) as string | null,
    onOpen: (cb) => api.onOpenRoute(cb),
    onPermChanged: (cb) =>
      api.onPermChanged((kind, state) => {
        // 后端还会发 input_monitoring / accessibility；向导只关心这两项（未知 kind 直接丢弃）。
        if (kind !== 'microphone' && kind !== 'system_audio') return;
        cb(kind, asPermState(state));
      }),
    closeWindow: async () => {
      unwrap(await api.closeWindow('wizard'));
    },
  };
}

export const realWizardServices: WizardServices = createWizardServices();
