<script lang="ts">
  // 首次引导（票 35）：4 步（欢迎 → 权限 → 翻译服务 → 语言对），完成页不占步骤编号。
  // `onboarding.done` 只看四项地基（系统声音、麦克风、翻译服务、随包组件）；虚拟麦不参与（WA-1 / WA-3）。
  // 至少一项未通 → 降级完成页：不写 done，关闭后下次从第一个缺口续走（G13）；进入完成页即视为本次流程走完（WA-13 放行采集）。
  // 状态与外部能力全部经 `WizardServices`（生产注入 realServices，测试注入假服务）；纯判定在 `$lib/wizard/flow`。
  import { onDestroy, onMount, tick } from 'svelte';
  import { t, tf, type MessageKey } from '$lib/i18n';
  import { commands } from '$lib/bindings';
  import Alert from '$lib/components/Alert.svelte';
  import Button from '$lib/components/Button.svelte';
  import { ModelsController } from '$lib/settings/models/controller.svelte';
  import { idleModelsServices, type ModelsServices } from '$lib/settings/models/services';
  import StepTranslate, {
    type TrChoice,
    type SystemMtView,
    type RealtimeKeys,
    type RealtimeView,
  } from '$lib/wizard/StepTranslate.svelte';
  import StepAuthorize from '$lib/wizard/StepAuthorize.svelte';
  import StepFinish from '$lib/wizard/StepFinish.svelte';
  import StepLanguage, { type LangPick } from '$lib/wizard/StepLanguage.svelte';
  import { friendlyMessage } from '$lib/wizard/logic';
  import {
    aiConfigured,
    backendEntry,
    currentTranslateName,
    FORM_PROBLEM_KEY,
    formFor,
    formProblem,
    initialProviderId,
    translatePrimary,
    wizardTranslateName,
  } from '$lib/settings/ai/logic';
  import type { ConfigView } from '$lib/settings/types';
  import { getPath } from '$lib/settings/logic';
  import { DEFAULT_PROVIDER_ID, keyHintHost, providerById, showsEndpoint } from '$lib/settings/ai/providers';
  import { providerLabel, readLinkConfig } from '$lib/link/scheme';
  import {
    clampStepNo,
    completionView,
    foundationCompletion,
    keyFailReason,
    keyFingerprint,
    localGapOf,
    localProbeView,
    modelBlock,
    permFollowUp,
    permFoundation,
    reachedStep,
    realtimeReady,
    translateReady,
    usageIncludesSpeak,
    KEY_MIN_LEN,
    type Foundations,
    type LocalProbeView,
    type ModelBlockKind,
    type PackType,
    type WizardStepNo,
    WIZARD_TOTAL_STEPS,
  } from '$lib/wizard/flow';
  import { trapFocus } from '$lib/wizard/focusTrap';
  import { parseWizardRoute } from '$lib/wizard/route';
  import { SPEAK_ROUTE } from '$lib/listen/source';
  import { notReadyServices } from '$lib/wizard/services';
  import type {
    AdcState,
    AiTestOutcome,
    PermEntry,
    PermKind,
    PermState,
    PackStatus,
    RealtimeAuth,
    RealtimeProvider,
    RealtimeSaved,
    WizardServices,
    Persisted,
    VmicStatusView,
  } from '$lib/wizard/types';
  import type { VmicState } from '$lib/vmic/logic';

  let {
    services = {
      ...notReadyServices,
      closeWindow: async () => {
        await commands.closeWindow('wizard');
      },
    },
    modelsSupply = idleModelsServices,
  }: { services?: WizardServices; modelsSupply?: ModelsServices } = $props();

  // 模型供给：只读现状，不自动下载；包型分流与下载都要用户显式确认（工单 07）。
  // svelte-ignore state_referenced_locally
  const mctl = new ModelsController(modelsSupply, friendlyMessage);

  /** 后端 `pack_status`；null = 还没读到/未接线，按未知处理（不猜包型、不自动下载）。 */
  let packStatus = $state<PackStatus | null>(null);
  /** 本步选了「稍后」：不挡下一步，仍保留下载入口。 */
  let modelLater = $state(false);

  let step = $state<WizardStepNo>(1);
  /** 「第 N 步，共 4 步」：本次实际到达的最远步。 */
  let maxReached = $state<WizardStepNo>(1);
  /** 完成页（不占步骤编号）。 */
  let onCompletion = $state(false);
  let notice = $state<string | null>(null);
  let perms = $state<PermEntry[]>([]);
  /** 有效发言模式（后端 `speak_mode_get`，旧值 `speak.trigger=live` 已归一为 auto）：决定这次用途要不要麦克风（票 132）。 */
  let usageMode = $state<'off' | 'hold' | 'auto' | null>(null);
  /** 首次权限读取还没返回：权限行显示「读取中」，不给动作。 */
  let permsLoading = $state(true);
  /** 系统声音刚在本步授权：行内告知要重启同传箱（WA-5）。 */
  let sysAudioRestart = $state(false);
  /** 同传箱麦克风四态快照（工单 21）；null = 还没读到。 */
  let vmicStatus = $state<VmicStatusView | null>(null);
  /** 已点过「去安装」：提示装完重启，并给重启动作。 */
  let vmicInstallerOpened = $state(false);
  /** 完成页按四态判断虚拟麦：null = 还没读到，按未知处理（不误报未装）。 */
  const vmicState = $derived(vmicStatus ? (vmicStatus.state as VmicState) : null);
  let trChoice = $state<TrChoice | null>(null);
  const defaultCloud = providerById(DEFAULT_PROVIDER_ID)!;
  let trProvider = $state(defaultCloud.id);
  let trBaseUrl = $state(defaultCloud.baseUrl);
  let trModel = $state(defaultCloud.model);
  let trLocalProvider = $state('ollama');
  /** 本机 AI 真实探测结果（`local_llm_probe`）；null = 还没结果 / 未接线。 */
  let localProbe = $state<LocalProbeView | null>(null);
  let localProbing = $state(false);
  let localProbeSeq = 0;
  let keyValue = $state('');
  /** 该服务商配置里已有 Key（只知有没有，读不到内容）；输入框留空 = 保留已保存 Key。 */
  let keySaved = $state(false);
  let keyBusy = $state(false);
  let keyVerified = $state<boolean | null>(null);
  let keyFail = $state<'connect' | 'auth' | 'empty_result' | null>(null);
  /** 系统翻译语言包：三态 + 下载中 + 四结果反馈（与设置页同源命令）。 */
  let sysmtState = $state<SystemMtView>('checking');
  let sysmtDetail = $state<string | null>(null);
  let sysmtBusy = $state(false);
  let sysmtOutcome = $state<'installed' | 'cancelled' | 'unsupported' | 'failed' | null>(null);
  // 云端同传（票 03）：草稿只在点「下一步」时落盘；已保存凭据只判断有没有，不回显。
  let rtProvider = $state<RealtimeProvider>('gemini');
  let rtAuth = $state<RealtimeAuth>('adc');
  let rtProject = $state('');
  let rtKeys = $state<RealtimeKeys>({ geminiKey: '', doubaoApiKey: '', doubaoAppKey: '', doubaoAccessKey: '' });
  let rtSaved = $state<RealtimeSaved>({ gemini: false, doubaoApi: false, doubaoApp: false, doubaoAccess: false });
  let rtAdc = $state<AdcState>('unknown');
  let rtConsent = $state<Record<RealtimeProvider, boolean>>({ gemini: false, doubao: false });
  let rtBothCloud = $state(false);
  let rtClones = $state(false);
  /** 本次向导里已点过告知确认的服务商（尚未落盘）。 */
  let rtConfirmedProvider = $state<RealtimeProvider | null>(null);
  let rtLoaded = $state(false);
  let doneSteps = $state<string[]>([]);
  let laterSteps = $state<string[]>([]);
  let loaded = $state(false);
  let langMine = $state<LangPick>('zh');
  let langPeer = $state<LangPick>('auto');
  /** 已落盘的语言对（保存失败回滚 / 只提交改动一侧的基线）。 */
  let langSaved = { mine: 'zh', peer: 'auto' } as { mine: LangPick; peer: LangPick };
  let langPending: { which: 'mine' | 'peer'; value: LangPick } | null = null;
  let langSaving: Promise<void> | null = null;
  let langSaveFailed = $state(false);
  /** 新装/首次引导：界面先预选「自动识别」，不操作直接下一步时补写 `per_sentence=true`。 */
  let langNeedsAutoWrite = $state(false);
  /** 本次会话用户动过语言选择；动过后不再按新装口径改回自动识别。 */
  let langUserTouched = false;
  /** 当前真实配置（进入/恢复/从设置返回时重读；完成页结论以此为准）。 */
  let config = $state<ConfigView | null>(null);
  /** 重看引导：从欢迎页开始，关闭不把已完成的 `onboarding.done` 降级。 */
  let reviewMode = $state(false);
  let originalDone = $state(false);
  /** 关窗前/完成页落盘的最新结论（去重：同一份结论只写一次）。 */
  let lastCompletionSignature = '';
  /** 首次关窗 / Esc 轻提示是否已看过；true 还包括同会话别处一次性提示已出现过（票 76 共享 `menu_bar_hint`）；null = 还没读到。 */
  let closeHintSeen = $state<boolean | null>(null);
  let showCloseHint = $state(false);
  /** 程序自身正在关窗：放行 onCloseRequested，不再拦截。 */
  let closing = false;

  let keyTimer: ReturnType<typeof setTimeout> | undefined;
  // 最近一次验证的 Key（只在内存里，不落盘、不进日志）；改动后旧结果作废（V1 行为保留）。
  let verifying = 0;
  /** dev 截图专用：直接摆出完成页，不落盘。 */
  let devPreview = false;

  const modelState = $derived<'ready' | 'working' | 'failed' | 'idle' | 'unreadable'>(
    // 清单读不出来 ≠ 无必需模型：与完成页同一判定（未就绪 + 可重试），不能整块隐藏冒充就绪（P2-6）。
    mctl.loadError !== null
      ? 'unreadable'
      : mctl.required.kind === 'ready' || mctl.required.kind === 'none'
        ? 'ready'
        : mctl.required.failed.length > 0 && mctl.required.kind !== 'working'
          ? 'failed'
          : mctl.required.kind === 'working'
            ? 'working'
            : 'idle',
  );
  const modelReady = $derived(modelState === 'ready' && mctl.loadError === null);

  /** 推荐包缺随包成员（非核心）→ 只报“安装包不完整”，不给下载入口。 */
  const recommendedIncomplete = $derived(
    packStatus?.pack === 'recommended' && mctl.rows.some((r) => r.source === 'bundled' && r.status !== 'ready'),
  );
  /** 最小包 + 用户目录已有可用核心产物 + 还没选过组合：先给「找到已下载的模型」。 */
  const foundExisting = $derived(
    packStatus?.pack === 'minimal' &&
      packStatus.plan === 'recommended' &&
      mctl.rows.some((r) => r.source === 'installed' && r.core && r.status === 'ready'),
  );
  /** 暂停任务已下载字节：重启后没有后台任务但有 `.part`（spec/ipc/04:16），恢复「已暂停 / 继续」。 */
  const modelPausedBytes = $derived(
    mctl.rows.reduce((sum, r) => (r.job?.state === 'cancelled' ? sum + (r.job.done_bytes ?? 0) : sum), 0),
  );
  /** 第 2 步模型块分支：包型判据来自后端，不在这里猜。 */
  const modelBlockKind = $derived<ModelBlockKind>(
    packStatus === null
      ? mctl.loadError !== null
        ? 'unreadable'
        : modelReady
          ? 'hidden'
          : modelState === 'failed'
            ? 'failed'
            : modelPausedBytes > 0
              ? 'paused'
              : 'choose'
      : modelBlock({
          pack: packStatus.pack as PackType,
          coreReady: packStatus.coreReady,
          incomplete: recommendedIncomplete,
          unreadable: mctl.loadError !== null,
          busy: mctl.busy,
          failed: mctl.required.failed.length,
          paused: modelPausedBytes > 0,
          later: modelLater,
          found: foundExisting,
        }),
  );
  /** 失败逐条原因（模型名 + 白话原因），不显示“完成”。 */
  const modelFailures = $derived(
    mctl.rows
      .filter((r) => r.status === 'corrupt' || r.job?.state === 'failed')
      .map((r) => ({ id: r.id, name: r.name, reason: r.job?.failure?.message ?? r.reason ?? t('wizard.model.failed_item_fallback') })),
  );

  /** 当前所选本机后端（Ollama / LM Studio）。 */
  const localKind = $derived<'ollama' | 'lmstudio'>(trLocalProvider === 'lmstudio' ? 'lmstudio' : 'ollama');

  /** 当前本机后端的已保存地址（P1-1：探测必须用已存的 base_url，不能固定 null）。 */
  const localBaseUrl = $derived(config ? (backendEntry(config, trLocalProvider)?.baseUrl ?? null) : null);

  /** 当前配置里的语言对 → 界面选择（自动识别只由 `per_sentence` 派生；peer 不写 auto）。 */
  function applyLangFromConfig(cfg: ConfigView | null): void {
    const lang = (cfg?.lang ?? {}) as Record<string, unknown>;
    const mine: LangPick = lang.mine === 'en' ? 'en' : 'zh';
    const peer: LangPick = lang.per_sentence === true ? 'auto' : lang.peer === 'zh' ? 'zh' : 'en';
    // 新装/首次引导且语言仍是 schema 默认（zh/en、per_sentence=false）：显示=设计口径的
    // 「自动识别」，等下一步时再真正写 per_sentence=true；已有非默认选择按真值反解。
    const atSchemaDefault =
      cfg !== null &&
      (lang.mine ?? 'zh') === 'zh' &&
      (lang.peer ?? 'en') === 'en' &&
      lang.per_sentence !== true;
    const seedAuto = atSchemaDefault && !originalDone && !reviewMode && !langUserTouched;
    langMine = mine;
    langPeer = seedAuto ? 'auto' : peer;
    langSaved = { mine, peer: seedAuto ? 'auto' : peer };
    langNeedsAutoWrite = seedAuto;
  }

  // ───── 云端 Key「测试通过」的指纹对账（spec/ipc/05-wizard-auto.md:10） ─────
  // 只存 {provider, key_fingerprint}，不存明文、不进日志；换服务商或换 Key 即失效并自动重测。
  const KEY_PROOF_STORAGE = 'ptt.wizard.key_proof';
  type KeyProof = { provider: string; fingerprint: string };

  function readKeyProof(): KeyProof | null {
    try {
      const raw = globalThis.localStorage?.getItem(KEY_PROOF_STORAGE);
      if (!raw) return null;
      const o = JSON.parse(raw) as Partial<KeyProof>;
      return typeof o.provider === 'string' && typeof o.fingerprint === 'string'
        ? { provider: o.provider, fingerprint: o.fingerprint }
        : null;
    } catch {
      return null;
    }
  }

  function writeKeyProof(provider: string, key: string): void {
    if (key === '') return;
    try {
      globalThis.localStorage?.setItem(
        KEY_PROOF_STORAGE,
        JSON.stringify({ provider, fingerprint: keyFingerprint(provider, key) }),
      );
    } catch {
      // 存不了只是下次重测，不影响本次通过。
    }
  }

  /** 配置里该后端的已保存 Key（只在内存里做指纹，不发给 UI）；读不到为空串。 */
  function savedApiKey(pid: string): string {
    const raw = getPath(config, `llm.backends.${pid}.api_key`);
    return typeof raw === 'string' ? raw : '';
  }

  /** 同一服务商 + 同一 Key 的旧通过态才可沿用；缺指纹（旧数据）也重测一次。 */
  function savedKeyTrusted(pid: string): boolean {
    if (!doneSteps.includes('ai')) return false;
    const key = savedApiKey(pid);
    const proof = readKeyProof();
    return key !== '' && proof !== null && proof.provider === pid && proof.fingerprint === keyFingerprint(pid, key);
  }


  /** 读真实配置：初始化第 3/4 步、恢复云端 Key、从设置返回后刷新完成判定（P1-2 / P1-3 / P1-4 / P1-6）。 */
  async function refreshConfig(applyForm = false): Promise<ConfigView | null> {
    if (!services.loadConfig) return null;
    try {
      const cfg = await services.loadConfig();
      config = cfg;
      if (!cfg) return null;
      applyLangFromConfig(cfg);
      const pid = initialProviderId(cfg);
      const entry = backendEntry(cfg, pid);
      const p = providerById(pid);
      if (p?.local) trLocalProvider = pid;
      if (applyForm) {
        trProvider = pid;
        trBaseUrl = entry?.baseUrl ?? p?.baseUrl ?? defaultCloud.baseUrl;
        trModel = entry?.model ?? p?.model ?? defaultCloud.model;
      }
      keySaved = backendEntry(cfg, trProvider)?.hasKey ?? false;
      // 恢复云端测试态：同一服务商 + 同一 Key 指纹才沿用；换 Key / 换服务商 / 旧数据无指纹都自动重测（契约 §七 / 05:10）。
      if (trChoice === 'cloud' && trProvider === pid && keySaved) {
        if (savedKeyTrusted(pid)) keyVerified = true;
        else {
          keyVerified = null;
          void verifySaved(pid);
        }
      }
      return cfg;
    } catch (e) {
      notice = friendlyMessage(e);
      return null;
    }
  }

  /** 20 秒封顶（P2-5）：超时按「Key 没用通」处理，不跟随全局翻译超时。 */
  function withTimeout<T>(p: Promise<T>, ms = 20_000): Promise<T> {
    return new Promise<T>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(t('wizard.tr.fail_connect'))), ms);
      p.then(
        (v) => {
          clearTimeout(timer);
          resolve(v);
        },
        (e) => {
          clearTimeout(timer);
          reject(e);
        },
      );
    });
  }

  /** 已保存 Key 的后台复测（不写配置）：通过才保留「验证通过」，失败按真实原因显示。 */
  async function verifySaved(pid: string): Promise<void> {
    const mine = ++verifying;
    keyBusy = true;
    try {
      const o = await withTimeout(services.testAi({ choice: 'cloud', provider: pid, apiKey: '' }));
      if (mine !== verifying || trChoice !== 'cloud' || trProvider !== pid) return;
      keyVerified = o.ok && o.translated_nonempty;
      keyFail = keyVerified ? null : keyFailReason(o);
      if (keyVerified) writeKeyProof(pid, savedApiKey(pid));
    } catch {
      if (mine !== verifying || trChoice !== 'cloud' || trProvider !== pid) return;
      keyVerified = false;
      keyFail = 'connect';
    } finally {
      if (mine === verifying) keyBusy = false;
    }
  }

  /** 云端同传：凭据判定只按界面可见事实（已保存凭据 / 新输入 / ADC 状态），不联网。 */
  const rtCredentialView = $derived({
    provider: rtProvider,
    auth: rtAuth,
    project: rtProject,
    keys: rtKeys,
    saved: rtSaved,
    adc: rtAdc,
  });
  const rtConsented = $derived(rtConsent[rtProvider] === true || rtConfirmedProvider === rtProvider);
  const realtimeUsable = $derived(realtimeReady(rtCredentialView, rtConsented));
  const realtimeView = $derived<RealtimeView>({
    provider: rtProvider,
    auth: rtAuth,
    project: rtProject,
    keys: rtKeys,
    saved: rtSaved,
    adc: rtAdc,
    consent: rtConsented,
    clones: rtClones,
  });

  /** 当前配置里的翻译真值（完成页与恢复都以它为准，不只看本次向导里的选择）。 */
  const configPrimary = $derived(translatePrimary(config));
  const configEntry = $derived(configPrimary ? backendEntry(config, configPrimary) : null);
  const configConfigured = $derived(config !== null && aiConfigured(config));

  /**
   * 完成页「当前翻译」按方向 scheme 反解（票 14）：与实际逐句选路同一口径——
   * cloud → 实时同传；local → `llm.local.primary`（空 = 未配置，不冒充系统翻译）；text → 云端文字主后端。
   * 读不到完整配置（`link` / `llm` 段缺失或本机主后端为空）时返回 null，由调用方回落到本次选择的名字。
   */
  function configuredTranslateName(cfg: ConfigView | null): string | null {
    if (!cfg) return null;
    const linkRaw = getPath(cfg, 'link');
    if (linkRaw === null || typeof linkRaw !== 'object') return null;
    const link = readLinkConfig(cfg);
    if (link.listenScheme === 'cloud' || link.speakScheme === 'cloud') {
      return tf('wizard.tr.realtime_name', { provider: providerLabel(link.provider) });
    }
    if (link.listenScheme === 'local' || link.speakScheme === 'local') {
      const primary = getPath(cfg, 'llm.local.primary');
      // 空 = 还没配置：运行时虽会默认落系统翻译，但完成页按产品口径写「还没设置」（见 `docs/design/DESIGN.md`），
      // 显式选系统翻译时 commitTranslation 会写 system_mt，不会命中这里。
      if (typeof primary !== 'string' || primary.trim() === '') return null;
      const id = primary.trim();
      return providerById(id)?.display ?? id;
    }
    return currentTranslateName(cfg);
  }

  /** 四项地基（虚拟麦不参与）。翻译服务：本机看真实探测结果（ready）、系统翻译看语言包、云端看已验证或已保存 Key。 */
  const foundations = $derived<Foundations>({
    // 系统声音刚授权但还没重启：链路尚未生效，不能算完成；完成页给「重启同传箱」（P2-1）。
    systemAudio: permFoundation(perms, 'system_audio') && !sysAudioRestart,
    // 只听用途不欠麦克风：不该因此挡住完成，也不该在完成页出麦克风缺口行（票 132 PERM-1）。
    microphone: !usageIncludesSpeak(usageMode) || permFoundation(perms, 'microphone'),
    translate:
      trChoice === 'local'
        ? localProbe?.ready === true
        : trChoice === 'system_mt'
          ? sysmtState === 'installed'
          : trChoice === 'realtime'
            ? realtimeUsable && rtBothCloud
            : trChoice === 'cloud'
              ? keyVerified === true ||
                (keyVerified === null && configPrimary === trProvider && configEntry?.hasKey === true)
              : configConfigured,
    // 清单读不出来 = 无法确认随包组件可用，按缺失处理（只有这一支才给「重新安装同传箱」）。
    models: modelReady,
  });
  const completion = $derived(foundationCompletion(foundations));

  /** 完成页呈现（票 37）：结论按四项地基实况，缺失行 / 能力行 / 会前建议分支互斥按 WA-9/10/12。 */
  const view = $derived(
    completionView({
      missing: completion.missing,
      vmicState,
      // 清单读不出来 = 模型文件损坏到无法识别：只有这一支才写「重新安装同传箱」。
      modelsUnreadable: mctl.loadError !== null,
      // 「现在用」以当前配置真值为准；配置还没接上时才回落到本次选择（与设置页同源，P1-1 / 走查 B P1-6）。
      translateProviderName:
        configuredTranslateName(config) ??
        wizardTranslateName(
          trChoice,
          trChoice === 'local'
            ? trLocalProvider
            : trChoice === 'system_mt'
              ? 'system_mt'
              : trChoice === 'realtime'
                ? rtProvider
                : trProvider,
        ),
      systemAudioRestart: sysAudioRestart,
      // 本机 AI 缺口只按真实探测结果；加载中 / 未知也按可重检的缺口处理，不冒充可用。
      localGap: trChoice === 'local' ? localGapOf(localProbe) : null,
      localKind: trChoice === 'local' ? localKind : null,
      localModel: trChoice === 'local' ? (localProbe?.model ?? null) : null,
    }),
  );

  /** 完成页页标题统一「设置完成」（票 22 去重）：阻塞结论只由状态条说一次，不再与页标题重复。 */
  const COMPLETION_HEADING: MessageKey = 'wizard.done.heading';

  const trProviderObj = $derived(providerById(trProvider) ?? defaultCloud);
  const trFormProblem = $derived(formProblem(trProviderObj, { baseUrl: trBaseUrl, model: trModel }));
  const trFieldError = $derived(trFormProblem ? t(FORM_PROBLEM_KEY[trFormProblem] as MessageKey) : null);

  function persistedNow(done: boolean, flowFinished: boolean, atStep: WizardStepNo = step, guided = false): Persisted {
    return {
      step: atStep,
      // 重看引导不降级已完成的 onboarding.done（P2-7）。
      done: reviewMode ? originalDone || done : done,
      ai_choice: trChoice,
      done_steps: doneSteps as Persisted['done_steps'],
      later_steps: laterSteps as Persisted['later_steps'],
      flow_finished: flowFinished,
      // 流程层 guided 只在用户选择出口（完成 / 稍后）时写；进入完成页本身不写（spec 05:32）。
      guided: guided ? true : undefined,
      // 完成页提交四项地基实况；后端据此派生 done（前端不直接决定 done）。
      pending: flowFinished ? completion.missing : undefined,
    };
  }

  /** 保存进度；返回是否成功（P2-5：完成时保存失败不得关窗，否则用户以为做完了、下次又被叫回来）。 */
  async function save(done = false, flowFinished = false, atStep: WizardStepNo = step, guided = false): Promise<boolean> {
    try {
      await services.saveProgress(persistedNow(done, flowFinished, atStep, guided));
      return true;
    } catch (e) {
      notice = friendlyMessage(e);
      return false;
    }
  }

  // ───── 权限 / 同传箱麦克风 / 模型 ─────
  /** 读三项权限状态。回到本窗口（focus/可见）时静默复查，麦克风等授权后自动更新。 */
  async function refreshPerms() {
    permsLoading = perms.length === 0;
    try {
      perms = await services.getPerms();
    } catch (e) {
      notice = friendlyMessage(e);
    } finally {
      permsLoading = false;
    }
  }

  /** 「去授权」先触发一次系统授权请求（WA-4）；被拒/已拒/请求后仍无法判定都退化为打开系统设置，保证点击总有可见结果。 */
  async function authorize(kind: PermKind) {
    const before = perms.find((p) => p.kind === kind)?.state ?? 'not_determined';
    try {
      const after = await services.authorize(kind);
      await refreshPerms();
      const next = permFollowUp(kind, before, after);
      // `retry`：系统音频建 tap 成功但 TCC 弹窗异步，请求返回时仍无法判定（2026-12-03 票 01）。
      if (next === 'open_settings' || next === 'retry') await services.openSystemSettings(kind);
      if (next === 'restart') sysAudioRestart = true;
    } catch (e) {
      notice = friendlyMessage(e);
    }
  }

  /** 同传箱麦克风：读后端四态快照（唯一判断），不在前端另判装没装。 */
  async function refreshVmic() {
    if (!services.virtualMicStatus) return;
    try {
      vmicStatus = await services.virtualMicStatus();
      if (vmicStatus.state === 'ready') vmicInstallerOpened = false;
    } catch {
      // 读不到设备不等于没装：保留上次快照，首次则保持 null。
    }
  }

  async function setVmicTarget(uid: string, name: string) {
    try {
      if (!services.virtualMicSetTarget) return;
      vmicStatus = await services.virtualMicSetTarget(uid, name);
      notice = null;
    } catch (e) {
      notice = friendlyMessage(e);
    }
  }

  async function installVmic() {
    try {
      await services.openVmicInstaller?.();
      vmicInstallerOpened = true;
      notice = null;
    } catch (e) {
      notice = friendlyMessage(e);
    }
  }

  async function openSoundSettings() {
    try {
      await services.openSoundSettings?.();
    } catch (e) {
      notice = friendlyMessage(e);
    }
  }

  /** 「重启同传箱」：先落盘进度，再让应用重启（系统声音/虚拟麦生效）。 */
  async function restartApp() {
    // 重启不是“选择出口”：完成页只落盘完成状态，guided 保持 false，重开后回到完成页。
    const ok = onCompletion ? await persistCompletion(true, false) : await save(false);
    if (!ok) return;
    try {
      await services.restartApp?.();
    } catch (e) {
      notice = friendlyMessage(e);
    }
  }

  /** 读一次包型/组合/核心就绪（只读，不联网）；读不到按未知处理。 */
  async function refreshPack(): Promise<void> {
    if (!services.packStatus) {
      packStatus = null;
      return;
    }
    try {
      packStatus = await services.packStatus();
    } catch {
      packStatus = null;
    }
  }

  function startModels() {
    // 只挂进度监听 + 读清单；自动下载已移除：最小包在用户确认前零网络（工单 07）。
    void mctl.start();
  }

  async function modelsRun(fn: () => Promise<void>) {
    try {
      await fn();
    } catch (e) {
      notice = friendlyMessage(e);
    }
  }

  /** 最小包：用户显式选组合并开始下载；下载在后台，不挡后续步骤。 */
  async function choosePlanAndDownload(plan: 'recommended' | 'minimal'): Promise<void> {
    modelLater = false;
    await modelsRun(async () => {
      await modelsSupply.setPlan(plan);
      await refreshPack();
      await mctl.downloadRequired();
    });
  }

  /** 「稍后」：记入 later_steps 后仍可下一步；阻断横幅由主界面常驻，核心就绪后自动消失。 */
  async function modelLaterNow(): Promise<void> {
    modelLater = true;
    if (!laterSteps.includes('models')) laterSteps = [...laterSteps, 'models'];
    await save(false);
  }

  /** 找到已下载的模型：确认后只写组合，不再下载。 */
  async function useFoundModels(): Promise<void> {
    await modelsRun(async () => {
      await modelsSupply.setPlan('minimal');
      await refreshPack();
      await mctl.refresh();
    });
  }

  // ───── 翻译服务 ─────
  /** 按当前所选本机后端真实探测；结果只收成可行动状态，不新造探测通道、不下载。 */
  async function probeLocalNow(): Promise<void> {
    if (!services.probeLocal) {
      localProbe = null;
      localProbing = false;
      return;
    }
    const seq = ++localProbeSeq;
    localProbing = true;
    try {
      // P1-1：用配置里该本机后端已保存的地址探测；只有完全没存过才交给后端默认。
      const r = await services.probeLocal(localKind, localBaseUrl);
      if (seq === localProbeSeq) localProbe = localProbeView(r);
    } catch {
      if (seq === localProbeSeq) localProbe = localProbeView(null);
    } finally {
      if (seq === localProbeSeq) localProbing = false;
    }
  }

  function chooseTr(c: TrChoice) {
    // 切走即作废在途验证：清定时器并递增代次，慢请求回来也不再写状态/配置（P2-3）。
    clearTimeout(keyTimer);
    verifying++;
    keyBusy = false;
    trChoice = c;
    if (c !== 'cloud') {
      keyVerified = null;
      keyFail = null;
    } else if (keySaved && keyVerified === null) {
      if (savedKeyTrusted(trProvider)) keyVerified = true;
      else void verifySaved(trProvider);
    }
    if (c === 'local') {
      void probeLocalNow();
    } else {
      localProbe = null;
      localProbing = false;
      localProbeSeq++;
    }
    if (c === 'system_mt') void loadSystemMt();
    if (c === 'realtime') void loadRealtime(!rtLoaded);
  }

  /** 切换本机服务商：按新后端立即重探（不沿用上一家的结果）。 */
  function chooseLocalProvider(id: string) {
    trLocalProvider = id;
    localProbe = null;
    void probeLocalNow();
  }

  // ───── 云端同传（票 03） ─────
  /** 读真实配置 + ADC 状态。`applyDrafts` 只在该选项首次进入时把配置值带进表单，避免覆盖用户正在输入的内容。 */
  async function loadRealtime(applyDrafts: boolean) {
    if (!services.realtimeState) {
      rtLoaded = true;
      return;
    }
    try {
      const st = await services.realtimeState();
      rtSaved = st.saved;
      rtAdc = st.adc;
      rtConsent = st.consent;
      rtBothCloud = st.bothCloud;
      rtClones = st.doubaoClones;
      if (applyDrafts) {
        rtProvider = st.provider;
        rtAuth = st.auth;
        rtProject = st.project;
        rtKeys = { geminiKey: '', doubaoApiKey: '', doubaoAppKey: '', doubaoAccessKey: '' };
      }
      rtLoaded = true;
    } catch (e) {
      rtLoaded = true;
      notice = friendlyMessage(e);
    }
  }

  function updateRealtime(patch: Partial<Pick<RealtimeView, 'provider' | 'auth' | 'project' | 'keys'>>) {
    if (patch.provider !== undefined) rtProvider = patch.provider;
    if (patch.auth !== undefined) rtAuth = patch.auth;
    if (patch.project !== undefined) rtProject = patch.project;
    if (patch.keys !== undefined) rtKeys = { ...rtKeys, ...patch.keys };
  }

  /** 告知卡确认：只记在本次向导，点「下一步」时才与 scheme/凭据一次落盘。 */
  function confirmRealtime() {
    rtConfirmedProvider = rtProvider;
  }

  /** 告知卡「改用本地」：与本机 AI 选项的语义一致（不写云端配置）。 */
  function declineRealtime() {
    chooseTr('local');
  }

  /**
   * 点「下一步」时保存云端同传：两个方向 scheme=cloud + provider + 凭据 + 告知。
   * 空输入 = 保留已保存凭据（后端占位语义），不把已存 Key 覆盖成空串。
   */
  async function saveRealtimeNow(): Promise<boolean> {
    if (!services.saveRealtime) {
      notice = t('wizard.error.generic');
      return false;
    }
    try {
      await services.saveRealtime({
        provider: rtProvider,
        auth: rtAuth,
        project: rtProject.trim(),
        geminiKey: rtKeys.geminiKey.trim(),
        doubaoApiKey: rtKeys.doubaoApiKey.trim(),
        doubaoAppKey: rtKeys.doubaoAppKey.trim(),
        doubaoAccessKey: rtKeys.doubaoAccessKey.trim(),
      });
      // 已提交的明文立即从内存丢弃；只记「有保存」这一事实。
      if (rtKeys.geminiKey.trim() !== '') rtSaved = { ...rtSaved, gemini: true };
      if (rtKeys.doubaoApiKey.trim() !== '') rtSaved = { ...rtSaved, doubaoApi: true };
      if (rtKeys.doubaoAppKey.trim() !== '') rtSaved = { ...rtSaved, doubaoApp: true };
      if (rtKeys.doubaoAccessKey.trim() !== '') rtSaved = { ...rtSaved, doubaoAccess: true };
      rtKeys = { geminiKey: '', doubaoApiKey: '', doubaoAppKey: '', doubaoAccessKey: '' };
      rtConsent = { ...rtConsent, [rtProvider]: true };
      rtConfirmedProvider = rtProvider;
      rtBothCloud = true;
      return true;
    } catch (e) {
      notice = friendlyMessage(e);
      return false;
    }
  }

  const SYSMT_STATES = ['installed', 'supported', 'unsupported'] as const;
  const asSysmtState = (s: string): SystemMtView =>
    (SYSMT_STATES as readonly string[]).includes(s) ? (s as SystemMtView) : 'error';
  /** 语言包按方向判定：两向不同时分别写发言/旁听，避免只装一个方向就放行。 */
  const sysmtDetailOf = (st: { forward_state: string; reverse_state: string }): string | null => {
    if (st.forward_state === st.reverse_state) return null;
    const label = (s: string) => t(`settings.ai.sysmt.short.${s}` as MessageKey);
    return tf('settings.ai.sysmt.direction_detail', {
      speak: label(st.forward_state),
      listen: label(st.reverse_state),
    });
  };

  async function loadSystemMt() {
    if (!services.systemMtStatus) {
      sysmtState = 'error';
      sysmtDetail = null;
      return;
    }
    sysmtState = 'checking';
    sysmtDetail = null;
    try {
      const st = await services.systemMtStatus();
      sysmtState = asSysmtState(st.state);
      sysmtDetail = sysmtDetailOf(st);
    } catch {
      sysmtState = 'error';
      sysmtDetail = null;
    }
  }

  /** 下载语言包：系统窗口确认不能代点，等待时就地写「等待系统确认」；四结果都留在界面上。 */
  async function prepareSystemMt() {
    if (sysmtBusy || sysmtState !== 'supported' || !services.systemMtPrepare) return;
    sysmtBusy = true;
    sysmtOutcome = null;
    try {
      // 点下载前重查一次真实状态：语言包可能已在系统后台装好 / 激活，不能再走一遍「下载」。
      if (services.systemMtStatus) {
        const fresh = await services.systemMtStatus();
        sysmtState = asSysmtState(fresh.state);
        sysmtDetail = sysmtDetailOf(fresh);
        if (fresh.state === 'installed') {
          sysmtOutcome = 'installed';
          return;
        }
        if (fresh.state !== 'supported') return;
      }
      const r = await services.systemMtPrepare();
      sysmtState = asSysmtState(r.state.state);
      sysmtDetail = sysmtDetailOf(r.state);
      const o = r.outcome;
      sysmtOutcome =
        o === 'installed' || o === 'cancelled' || o === 'unsupported' || o === 'failed' ? o : 'failed';
    } catch {
      sysmtOutcome = 'failed';
      sysmtState = 'supported';
    } finally {
      sysmtBusy = false;
    }
  }

  /** 选系统翻译后点「下一步」：语言包已装才写后端并设为默认；失败留在本步给白话原因。 */
  async function activateSystemMt(): Promise<boolean> {
    try {
      const o = await services.testAi({ choice: 'system_mt', provider: 'system_mt', apiKey: '' });
      if (!o.ok) {
        notice = o.message ?? t('wizard.tr.system_mt_need_pack');
        return false;
      }
      await services.commitTranslation?.({ choice: 'system_mt', provider: 'system_mt', apiKey: '' });
      await refreshConfig(false);
      return true;
    } catch (e) {
      notice = friendlyMessage(e);
      return false;
    }
  }

  /** 换在线服务商：用该家已保存的地址/模型（没有才用预设）；先前的「验证通过」立即失效。 */
  function chooseProvider(id: string) {
    const p = providerById(id);
    if (!p) return;
    const form = formFor(config, p);
    trProvider = id;
    trBaseUrl = form.baseUrl;
    trModel = form.model;
    keySaved = backendEntry(config, id)?.hasKey ?? false;
    keyValue = '';
    resetKeyResult();
  }

  function resetKeyResult() {
    keyVerified = null;
    keyFail = null;
    verifying++;
    keyBusy = false;
    clearTimeout(keyTimer);
    if (keyValue.length >= KEY_MIN_LEN) keyTimer = setTimeout(() => void verifyKey(), 400);
  }

  function onKey(v: string) {
    keyValue = v;
    resetKeyResult();
  }

  /** 地址 / 模型改动：地址或模型校验不过时不发测试，也不留下旧的「通过」。 */
  function onBaseUrl(v: string) {
    trBaseUrl = v;
    resetKeyResult();
  }
  function onModel(v: string) {
    trModel = v;
    resetKeyResult();
  }

  async function verifyKey() {
    // P2-3：只在仍处于第 3 步且仍选云端时验证；选项/步骤已变则结果作废。
    if (step !== 3 || trChoice !== 'cloud') return;
    const mine = ++verifying;
    keyBusy = true;
    // 与设置页同一套校验：地址空/格式不对、模型名为空时不发请求，界面就地写原因。
    if (trFormProblem !== null) {
      if (mine === verifying) {
        keyBusy = false;
        keyVerified = null;
        keyFail = null;
      }
      return;
    }
    try {
      const endpoint = showsEndpoint(trProviderObj) ? { baseUrl: trBaseUrl, model: trModel } : {};
      const o: AiTestOutcome = await withTimeout(
        services.testAi({
          choice: 'cloud',
          provider: trProviderObj.id,
          apiKey: keyValue,
          ...endpoint,
        }),
      );
      if (mine !== verifying || step !== 3 || trChoice !== 'cloud') return;
      keyVerified = o.ok && o.translated_nonempty;
      keyFail = keyVerified ? null : keyFailReason(o);
      if (keyVerified) {
        keySaved = keySaved || keyValue !== '';
        writeKeyProof(trProviderObj.id, keyValue !== '' ? keyValue : savedApiKey(trProviderObj.id));
      }
    } catch {
      if (mine !== verifying || step !== 3 || trChoice !== 'cloud') return;
      keyVerified = false;
      keyFail = 'connect';
    } finally {
      if (mine === verifying) keyBusy = false;
    }
  }

  /** 失败 / 超时后的「重试」：复用 verifyKey，保留当前 Key / 地址 / 模型，不重建草稿。 */
  function retryKey() {
    if (keyBusy) return;
    void verifyKey();
  }

  function openSite() {
    // 官网入口只给出地址、不在向导里跳转（系统浏览器跳转待 V2-13 统一做，见 git 历史 N-311）。
    const host = keyHintHost(trProviderObj, trBaseUrl);
    notice = host ? tf('wizard.tr.site_hint', { site: host }) : t('wizard.tr.get_key_desc_generic');
  }

  // ───── 语言对 ─────
  /** canonical：自动识别只写 `per_sentence=true`（peer 保持真语言码）；具体语言写 peer 并关掉自动识别。 */
  function langPatch(which: 'mine' | 'peer', value: LangPick): { mine?: string; peer?: string; per_sentence?: boolean } {
    if (which === 'mine') return { mine: value };
    return value === 'auto' ? { per_sentence: true } : { peer: value, per_sentence: false };
  }

  /** 串行保存、最后一次为准；失败回滚界面并阻止「未保存」继续（P2-4）。 */
  async function flushLanguage(): Promise<void> {
    if (langSaving) return langSaving;
    langSaving = (async () => {
      while (langPending !== null) {
        const next = langPending;
        langPending = null;
        try {
          await services.setLanguages?.(langPatch(next.which, next.value));
          langSaved =
            next.which === 'mine' ? { ...langSaved, mine: next.value } : { ...langSaved, peer: next.value };
          langSaveFailed = false;
          // 改语言对后重查系统翻译语言包（P2-8）：完成页判定不能沿用旧语言对的「已装好」。
          if (trChoice === 'system_mt' || translatePrimary(config) === 'system_mt') void loadSystemMt();
        } catch (e) {
          langPending = null;
          langSaveFailed = true;
          langMine = langSaved.mine;
          langPeer = langSaved.peer;
          notice = friendlyMessage(e);
        }
      }
    })().finally(() => {
      langSaving = null;
    });
    return langSaving;
  }

  function pickLang(which: 'mine' | 'peer', value: LangPick) {
    const changed = which === 'mine' ? value !== langMine : value !== langPeer;
    if (changed) {
      // 用户一旦明确改过语言，就不再按新装口径替他补写「自动识别」。
      langUserTouched = true;
      // 只有改「对方说」才决定自动识别去留：改「我说」不影响预选的自动识别，
      // 仍须在离开本步时落盘 `per_sentence=true`（票 15 P1-2）。
      if (which === 'peer') langNeedsAutoWrite = false;
    }
    if (which === 'mine') langMine = value;
    else langPeer = value;
    langPending = { which, value };
    void flushLanguage();
  }

  // ───── 步骤切换 ─────
  function markDone(s: string) {
    if (!doneSteps.includes(s)) doneSteps = [...doneSteps, s];
  }

  function goStep(n: WizardStepNo) {
    if (step === 3 && n !== 3) {
      // 离开翻译步：作废延迟/在途验证，慢请求回来不得写状态或配置（P2-3）。
      clearTimeout(keyTimer);
      verifying++;
      keyBusy = false;
    }
    step = n;
    if (n > maxReached) maxReached = n;
    notice = null;
    // 回到翻译步：本机 AI 重探；系统翻译 / 云端同传重读真实状态，不沿用可能过期的结果。
    if (n === 3 && trChoice === 'local') void probeLocalNow();
    if (n === 3 && trChoice === 'system_mt' && !sysmtBusy) void loadSystemMt();
    if (n === 3 && trChoice === 'realtime' && rtLoaded) void loadRealtime(false);
    focusStepTitle();
  }

  /** 换步后把焦点移到新步骤标题（14 票）：读屏立即播报到了哪一步；标题 tabindex=-1，仅程序聚焦、不进 Tab 序列。 */
  function focusStepTitle() {
    void tick().then(() => document.getElementById('wiz-title')?.focus());
  }

  /** 按当前地基把最新 done 落盘（进入完成页、页内补齐、点完成 / 关窗前都走这里）。 */
  async function persistCompletion(force = false, guided = false): Promise<boolean> {
    if (devPreview) return true;
    const c = completion;
    const signature = `${c.done}:${c.resume}:${c.missing.join(',')}:${doneSteps.join(',')}:${laterSteps.join(',')}`;
    if (!force && signature === lastCompletionSignature) return true;
    const at: WizardStepNo = c.done ? 4 : c.resume;
    const ok = await save(c.done, true, at, guided);
    if (ok) lastCompletionSignature = signature;
    return ok;
  }

  /** 进入完成页：四项全通写 `onboarding.done`；有缺口写 done=false 并记录续走步。两种都标记本次流程走完。 */
  async function enterCompletion() {
    if (onCompletion) return;
    // 本机 AI 以真实探测结果判定：进完成页前补一次探测，避免把「还没检测」当成就绪。
    if (trChoice === 'local') await probeLocalNow();
    // 确认页要以真实配置显示「现在用」，先重读一次（P1-1 / P1-4）。
    await refreshConfig(false);
    const ok = await persistCompletion(true);
    if (!ok) return;
    onCompletion = true;
    notice = null;
    focusStepTitle();
  }

  /** 云端「下一步」：与设置页同一补丁（保留 fallback）落盘并等真实测试结果（P1-3 / P2-2）。 */
  async function commitCloud(): Promise<boolean> {
    if (!services.commitTranslation) return true;
    try {
      await services.commitTranslation({
        choice: 'cloud',
        provider: trProviderObj.id,
        apiKey: keyValue,
        baseUrl: trBaseUrl,
        model: trModel,
      });
      keySaved = true;
      await refreshConfig(false);
      return true;
    } catch (e) {
      notice = friendlyMessage(e);
      return false;
    }
  }

  /** 本机「下一步」：写 backend + `llm.local.primary` + 两方向 scheme 并等真实测试（P1-1 / 票 14）。 */
  async function commitLocal(): Promise<boolean> {
    if (!services.commitTranslation) return true;
    // 探测未通过时没有可保存的模型：带着缺口进完成页（与既有缺口分支一致），不伪造后端配置；
    // 但仍要把两方向 scheme 收敛到 local——否则先存过云端同传的用户会继续把音频送上云（P1-2）。
    if (localProbe?.ready !== true) {
      try {
        await services.commitTranslation({
          choice: 'local',
          provider: trLocalProvider,
          apiKey: '',
          applySchemesOnly: true,
        });
        await refreshConfig(false);
        return true;
      } catch (e) {
        notice = friendlyMessage(e);
        return false;
      }
    }
    try {
      await services.commitTranslation({ choice: 'local', provider: trLocalProvider, apiKey: '' });
      await refreshConfig(false);
      await probeLocalNow();
      return true;
    } catch (e) {
      notice = friendlyMessage(e);
      return false;
    }
  }

  async function next() {
    // 票 132 PERM-4：条件未满足（按钮禁用）时，程序化点击也不得放行。
    if (!canNext) return;
    if (step === 3) {
      // 切步即作废在途验证与延迟测试（P2-3）。
      clearTimeout(keyTimer);
      verifying++;
      if (trChoice === 'cloud' && !(await commitCloud())) return;
      if (trChoice === 'local' && !(await commitLocal())) return;
      if (trChoice === 'system_mt' && !(await activateSystemMt())) return;
      if (trChoice === 'realtime' && !(await saveRealtimeNow())) return;
    }
    if (step === 4) {
      await flushLanguage();
      if (langSaveFailed) return;
      // 新装预选的「自动识别」也必须在离开本步前真正落盘，不能只显示。
      if (langNeedsAutoWrite) {
        try {
          await services.setLanguages?.({ per_sentence: true });
          langNeedsAutoWrite = false;
          langSaved = { ...langSaved, peer: 'auto' };
        } catch (e) {
          langSaveFailed = true;
          notice = friendlyMessage(e);
          return;
        }
      }
    }
    if (step === 3) markDone('ai');
    if (step === 2) markDone('perms');
    if (step < WIZARD_TOTAL_STEPS) {
      goStep((step + 1) as WizardStepNo);
      await save(false);
    } else {
      await enterCompletion();
    }
  }

  async function back() {
    if (onCompletion) return;
    if (step > 1) {
      goStep((step - 1) as WizardStepNo);
      await save(false);
    }
  }

  // 完成页停留期间地基变化（页内去授权、模型下载完成、从设置返回）：重算并落盘最新 done（P1-4）。
  $effect(() => {
    if (!onCompletion) return;
    // 读取地基签名作为依赖；persistCompletion 内部按签名去重。
    const signature = `${completion.done}:${completion.resume}:${completion.missing.join(',')}:${doneSteps.join(',')}:${laterSteps.join(',')}`;
    void signature;
    void persistCompletion();
  });

  const canNext = $derived(
    step === 2
      ? // 票 132 PERM-4 / PERM-8：只读权限快照自带的 `required` / `satisfied`（Rust 一份真相），
        // 任一必需项未满足都不放行；快照还没回来（读取中）也不放行。
        // 系统声音刚授权未重启的提示留在完成页（WA-5），不在这里拦下一步。
        perms.length > 0 && perms.every((p) => !p.required || p.satisfied)
      : step === 3
        ? translateReady(trChoice, keyVerified === true, sysmtState === 'installed', realtimeUsable)
        : true,
  );

  /** 真正关窗：程序自身发起时放行 onCloseRequested，避免再被轻提示拦一次。 */
  async function performClose() {
    if (closing) return;
    closing = true;
    try {
      await services.closeWindow();
    } catch (e) {
      closing = false;
      notice = friendlyMessage(e);
    }
  }

  /** 关窗 / Esc：首次先给一次「关掉 ≠ 退出」轻提示；看过后直接关（WA-11）。票 76：与主窗关窗 / 自动出字幕共用会话标记，先到者胜。 */
  async function requestClose(opts: { save: boolean }) {
    if (closing) return;
    if (showCloseHint) {
      await acknowledgeCloseHint();
      return;
    }
    if (closeHintSeen === false) {
      showCloseHint = true;
      // 展示即占位：同会话别处的一次性提示不再叠加（写失败不阻断，收起时再试一次）。
      try {
        await services.markCloseHintSeen?.();
      } catch {
        // 忽略：acknowledgeCloseHint 还会再写一次。
      }
      // 未完成时先落盘进度；完成页写最新结论（页内可能已补齐缺口，P1-4）。
      if (opts.save) {
        if (onCompletion) await persistCompletion(true);
        else await save(false);
      }
      return;
    }
    if (opts.save) {
      if (onCompletion) await persistCompletion(true);
      else await save(false);
    }
    await performClose();
  }

  /** 「知道了」：先写标记（失败不打断，下次仍按未看过处理），再关窗。 */
  async function acknowledgeCloseHint() {
    try {
      await services.markCloseHintSeen?.();
    } catch {
      // 写配置失败不阻断关闭；本次已展示过，下次仍会再提示一次。
    }
    closeHintSeen = true;
    showCloseHint = false;
    await performClose();
  }

  /** 第 3 步「稍后再填」：直接到完成页，语言对保持默认；完成页标「翻译服务还没接上」。 */
  async function skipTranslate() {
    clearTimeout(keyTimer);
    verifying++;
    keyBusy = false;
    chooseTr('later');
    await enterCompletion();
  }

  /** 完成页「去修」：只滚到并聚焦第一处缺项行，不关闭引导、不代替行内动作（§4.5 D5 / §九-39）。 */
  function focusFirstGap() {
    const first = view.rows[0];
    if (!first) return;
    const row = document.querySelector<HTMLElement>(`[data-wizard-gap="${first}"]`);
    row?.scrollIntoView?.({ block: 'nearest' });
    row?.focus();
  }

  /** 完成页「完成 / 稍后再说」：先按最新地基落盘 done，再关窗；保存失败不关窗（P1-4）。 */
  async function finish() {
    // 用户选择出口：这里才写 guided=true（进入完成页本身不写，避免提前开主窗口 / 抢焦点）。
    const ok = await persistCompletion(true, true);
    if (!ok) return;
    await performClose();
  }

  async function openTranslateSettings() {
    try {
      await services.openTranslateSettings?.();
    } catch (e) {
      notice = friendlyMessage(e);
    }
  }

  /** 模型清单损坏分支的「去设置」：打开主窗口模型设置页（N-1175）。 */
  async function openModelsSettings() {
    try {
      await services.openModelsSettings?.();
    } catch (e) {
      notice = friendlyMessage(e);
    }
  }

  /** 「试一试」可用分支（票 22）：用户主动点即意图——先把发言方式切到「按住说话」，再打开主窗口首页。
   *  已经是 hold 不重复写；读取失败不改配置；设置失败仍打开主窗口，只给一句轻提示。 */
  async function openMainWindow() {
    let mode: 'off' | 'hold' | 'auto' | null = null;
    try {
      mode = await services.getSpeakMode();
    } catch {
      // 读不到当前发言方式：不猜、不改配置，仍让用户去主窗口自己看。
    }
    if (mode !== null && mode !== 'hold') {
      try {
        await services.setSpeakMode('hold');
      } catch {
        notice = t('wizard.done.try.mode_failed');
      }
    }
    try {
      // 票 29：落到首页说组并聚焦发言提示（spec/ipc/09 `focus=speak`），不再只开首页。
      await services.openStatusPage?.(SPEAK_ROUTE);
    } catch (e) {
      notice = friendlyMessage(e);
    }
  }

  /** 模型缺失三动作（WA-10）：下载 / 重试 / 换镜像；只处理必需且失败的项。 */
  function modelFailedIds(): string[] {
    return mctl.required.failed.map((r) => r.id);
  }

  // ───── 生命周期 ─────
  let unsubOpen: (() => void) | undefined;
  let unsubPerm: (() => void) | undefined;
  let unCloseRequested: (() => void) | undefined;
  /** 权限事件的防抖刷新手柄（系统设置里连续变化时避免刷新风暴）。 */
  let permRefreshTimer: ReturnType<typeof setTimeout> | undefined;
  // 授权后回到本窗口（重新激活/重新可见）自动复查，不要用户点“重新检查”。
  const onReturn = () => {
    void refreshPerms();
    void refreshVmic();
    // 用户可能刚在设置页改好翻译 / 在终端登录 Google / 装好语言包：回来时重读配置，完成页重算（P1-4）。
    void refreshConfig(false);
    void refreshPack();
    if (trChoice === 'realtime' && rtLoaded) void loadRealtime(false);
    if ((trChoice === 'system_mt' || translatePrimary(config) === 'system_mt') && !sysmtBusy) void loadSystemMt();
  };
  const onVisible = () => {
    if (document.visibilityState === 'visible') onReturn();
  };
  /** `perm_changed`（2026-12-03 票 01）：授权在系统弹窗 / 系统设置里完成时，不靠用户手动点「再试」。 */
  function onPermChanged(kind: PermKind, state: PermState) {
    if (kind !== 'microphone' && kind !== 'system_audio') return;
    // 系统声音从非已授权→已授权：按 WA-5 行内提示「需要重启同传箱」。
    // `perms.length > 0`：首次加载完成前不据此判断，避免把启动时的初始 granted 事件当成刚授权。
    if (
      kind === 'system_audio' &&
      state === 'granted' &&
      perms.length > 0 &&
      (perms.find((p) => p.kind === kind)?.state ?? 'not_determined') !== 'granted'
    ) {
      sysAudioRestart = true;
    }
    clearTimeout(permRefreshTimer);
    permRefreshTimer = setTimeout(() => {
      void refreshPerms();
    }, 250);
  }

  async function applyRoute(route: unknown): Promise<void> {
    const target = parseWizardRoute(route);
    if (!target) return;
    if (target === 'reset') {
      // 显式重置：清空完成进度与本次选择，从欢迎页重新走（P2-7）。
      reviewMode = false;
      originalDone = false;
      doneSteps = [];
      laterSteps = [];
      trChoice = null;
      // 重置按新装口径回到「自动识别」并真正落盘；mine 等其它已有选择保持真值。
      langMine = 'zh';
      langPeer = 'auto';
      langSaved = { mine: 'zh', peer: 'auto' };
      langNeedsAutoWrite = false;
      langUserTouched = false;
      langSaveFailed = false;
      try {
        await services.setLanguages?.({ per_sentence: true });
        await refreshConfig(false);
      } catch (e) {
        notice = friendlyMessage(e);
      }
      // 重新引导必须同时清 guided/pending，否则下次启动不会再自动开向导（spec §6.10）。
      try {
        await services.saveProgress({
          ...persistedNow(false, false, 1),
          guided: false,
          pending: [],
        });
      } catch (e) {
        notice = friendlyMessage(e);
      }
      goStep(1);
      return;
    }
    if (target === 'replay') {
      // 重看：从欢迎页开始；关窗不把已完成的 done 降级（P2-7）。
      reviewMode = originalDone;
      goStep(1);
      return;
    }
    goStep(2);
  }

  function onKeydown(e: KeyboardEvent) {
    if (e.key === 'Escape') void requestClose({ save: !onCompletion });
  }

  onMount(() => {
    void (async () => {
      let pending: string | null = null;
      try {
        const p = await services.loadPersisted?.();
        if (p && !p.done) {
          // 保存步即「下次从这继续」；降级完成会把它写成第一个缺口步。
          step = clampStepNo(p.step);
          maxReached = step;
        }
        if (p) {
          originalDone = p.done;
          doneSteps = [...(p.done_steps as string[])];
          laterSteps = [...(p.later_steps as string[])];
          // 「稍后」状态随 later_steps 恢复：重开第 2 步仍给下载入口，不回到选择组合。
          modelLater = laterSteps.includes('models');
          if (
            p.ai_choice === 'cloud' ||
            p.ai_choice === 'local' ||
            p.ai_choice === 'system_mt' ||
            p.ai_choice === 'realtime' ||
            p.ai_choice === 'later'
          ) {
            trChoice = p.ai_choice;
          }
        }
        // 第 3/4 步与完成判定都以真实配置初始化（P1-2 / P1-3 / P1-6）。
        await refreshConfig(true);
        // 票 132 PERM-9：完成页地基按有效发言模式判；读不到按含发言处理（null），不回落成只听。
        // 权限步的行与「下一步」不依赖这次读取：快照的 required / satisfied 由后端给。
        try {
          usageMode = await services.getSpeakMode();
        } catch {
          usageMode = null;
        }
        pending = (await services.openPending?.()) ?? null;
        // 到达过完成页但还没选择出口（guided=false，例如完成页重启同传箱）：重开直接回完成页。
        // 有显式落点（缺项横幅 / 深链）时以落点为准，不抢到完成页。
        if (p?.flow_finished === true && p.guided !== true && !pending) {
          step = clampStepNo(p.step);
          maxReached = step;
          onCompletion = true;
        }
        // 已走过完成页的用户从设置/菜单重开：默认是「重看」，从欢迎页开始且不降级 done（P2-7）。
        // 判据用流程层 guided；旧数据没有该键时回落到迁移后的 done。
        if ((p?.guided === true || (p?.guided == null && p?.done === true)) && !pending) {
          reviewMode = true;
          step = 1;
          maxReached = 1;
        }
      } catch (e) {
        notice = friendlyMessage(e);
      }
      // 仅供 dev 截图脚本：?wizdone=1 直接摆出完成页（生产构建 DEV=false，不生效）。
      if (import.meta.env.DEV && new URLSearchParams(location.search).get('wizdone') === '1') {
        onCompletion = true;
        devPreview = true;
      }
      // 仅供 dev 截图脚本：?wizprov=<服务商 id> / ?wizlocal=<本机 id> / ?wizchoice=cloud|local 预选（生产构建不生效）。
      if (import.meta.env.DEV) {
        const params = new URLSearchParams(location.search);
        const wp = params.get('wizprov');
        const p = wp ? providerById(wp) : undefined;
        if (p) {
          trProvider = p.id;
          trBaseUrl = p.baseUrl;
          trModel = p.model;
        }
        const wl = params.get('wizlocal');
        const lp = wl ? providerById(wl) : undefined;
        if (lp?.local) trLocalProvider = lp.id;
        const wc = params.get('wizchoice');
        if (wc === 'cloud' || wc === 'local' || wc === 'system_mt' || wc === 'realtime' || wc === 'later') trChoice = wc;
      }
      if (pending) await applyRoute(pending);
      if (trChoice === 'system_mt' || translatePrimary(config) === 'system_mt') await loadSystemMt();
      if (trChoice === 'realtime') await loadRealtime(true);
      // 续走 / 深链落到本机 AI：按所选后端立即探测，池里不沿用空结果。
      if (trChoice === 'local') void probeLocalNow();
      // 关窗轻提示读共享标记（旧 `wizard_close_hint_seen` 兼容）；读失败按「已看过」处理，避免反复打扰。
      try {
        closeHintSeen = (await services.closeHintSeen?.()) ?? true;
      } catch {
        closeHintSeen = true;
      }
      loaded = true;
      try {
        // 系统版本过低（os_unsupported）只作诊断，启动时已记一条 E_OS_TOO_OLD warn；
        // 版本门禁只有 Info.plist 的 LSMinimumSystemVersion，界面不得据此弹窗或禁用继续。
        await services.runCheck();
      } catch (e) {
        notice = friendlyMessage(e);
      }
      await refreshPerms();
      await refreshVmic();
      await refreshPack();
      startModels();
    })();
    unsubOpen = services.onOpen?.((r) => void applyRoute(r));
    unsubPerm = services.onPermChanged?.(onPermChanged);
    // 系统关闭按钮（红叉）：拦一次，先给同样的轻提示；看过后或程序自己关窗时放行。
    void (async () => {
      try {
        const { getCurrentWindow } = await import('@tauri-apps/api/window');
        const un = await getCurrentWindow().onCloseRequested((e) => {
          if (closing) return;
          e.preventDefault();
          void requestClose({ save: !onCompletion });
        });
        unCloseRequested = un;
      } catch {
        // 测试 / 非 Tauri 环境没有窗口 API；Esc 路径仍然有效。
      }
    })();
    window.addEventListener('focus', onReturn);
    document.addEventListener('visibilitychange', onVisible);
  });

  onDestroy(() => {
    unsubOpen?.();
    unsubPerm?.();
    unCloseRequested?.();
    window.removeEventListener('focus', onReturn);
    document.removeEventListener('visibilitychange', onVisible);
    clearTimeout(keyTimer);
    clearTimeout(permRefreshTimer);
    verifying++;
    mctl.stop();
  });

  // Tab 循环由 trapFocus 处理；Esc = 暂停（关窗但保留进度）。
  const trap = (node: HTMLElement) => trapFocus(node, { initial: true });

  const progress = $derived(tf('wizard.step.progress', { n: String(reachedStep(maxReached)), total: String(WIZARD_TOTAL_STEPS) }));
  // 票 132：只听态标题不提「说」；快照没回来时按含发言处理（PERM-9）。
  const speakRequired = $derived(perms.length === 0 || perms.some((p) => p.kind === 'microphone' && p.required));
  // 票 132：最小窗口下内容仍溢出时，正文底部给渐隐（不加第二条滚动条）；滚到底即撤掉。
  let bodyEl = $state<HTMLElement | null>(null);
  let bodyMore = $state(false);
  function syncBodyFade(): void {
    const el = bodyEl;
    if (!el) return;
    bodyMore = el.scrollHeight - el.clientHeight - el.scrollTop > 4;
  }
  $effect(() => {
    void step;
    void onCompletion;
    void perms;
    void permsLoading;
    void vmicStatus;
    void modelBlockKind;
    const id = setTimeout(syncBodyFade, 0);
    return () => clearTimeout(id);
  });
  /** 步骤内容按步重挂（14 票）：换步时播放 150ms 淡入，不把上一步的浮层状态带进来。 */
  const stepKey = $derived(onCompletion ? 'done' : step);
  const titles: Record<WizardStepNo, MessageKey> = {
    1: 'wizard.welcome.title',
    2: 'wizard.perm.heading',
    3: 'wizard.tr.heading',
    4: 'wizard.lang.heading',
  };
  const descs: Record<WizardStepNo, MessageKey> = {
    1: 'wizard.welcome.tip',
    2: 'wizard.perm.desc',
    3: 'wizard.tr.desc',
    4: 'wizard.lang.desc',
  };
</script>

<main class="flex h-screen w-full min-w-0 flex-col overflow-hidden bg-[var(--bg)] text-body text-[var(--ink)]" data-testid="wizard-root" data-step={onCompletion ? 'done' : step} data-loaded={loaded}>
  <div class="flex min-h-0 min-w-0 flex-1 flex-col" role="dialog" aria-modal="true" aria-labelledby="wiz-title" tabindex="-1" use:trap onkeydown={onKeydown} data-testid="wizard-dialog">
    <header class="flex shrink-0 flex-col gap-1 px-6 pt-5" data-testid="wizard-header">
      <nav class="flex items-center gap-1.5">
        {#each [1, 2, 3, 4] as n (n)}
          <i class="progress-seg {n <= maxReached ? 'on' : ''}" aria-hidden="true" data-testid="wizard-dot-{n}"></i>
        {/each}
        <span class="ml-2 text-small text-[var(--ink-3)]" aria-hidden="true" data-testid="wizard-progress">{progress}</span>
        <span class="sr-only">{progress}</span>
      </nav>
      <!-- 第 1 步的标题在正文 hero 里，页头不再重复产品名（票 22）；第 2–4 步与完成页保持左上标题。 -->
      {#if onCompletion || step > 1}
        <h2 id="wiz-title" class="m-0 mt-2 text-display font-semibold" tabindex="-1" data-testid="wizard-title">
          {t(onCompletion ? COMPLETION_HEADING : step === 2 && !speakRequired ? 'wizard.perm.heading_listen' : titles[step])}
        </h2>
        {#if !onCompletion}
          <p class="m-0 text-body text-[var(--ink-2)]">{t(descs[step])}</p>
        {/if}
      {/if}
    </header>

    <div
      class="min-h-0 min-w-0 flex-1 overflow-y-auto overflow-x-hidden break-words px-6 py-4 {!onCompletion && step === 1 ? 'flex flex-col' : ''}"
      class:body-fade={bodyMore}
      bind:this={bodyEl}
      onscroll={syncBodyFade}
      data-testid="wizard-body"
    >
      {#if notice}
        <Alert tone="info" role="status" class="mb-3 break-words" data-testid="wizard-notice">{notice}</Alert>
      {/if}

      {#key stepKey}
        <div class="step-panel {!onCompletion && step === 1 ? 'my-auto' : ''}" data-testid="wizard-step-panel">
          {#if onCompletion}
            <StepFinish
              {view}
              modelDownloading={mctl.busy}
              onAuthorize={(k) => void authorize(k)}
              onGoTranslate={() => void openTranslateSettings()}
              onLocalRecheck={() => void probeLocalNow()}
              onModelDownload={() => void modelsRun(() => mctl.downloadRequired())}
              onModelRetry={() => void modelsRun(() => mctl.download(modelFailedIds()))}
              onModelMirror={() => void modelsRun(() => mctl.download(modelFailedIds(), true))}
              onModelRecheck={() => void modelsRun(() => mctl.refresh())}
              onModelsSettings={() => void openModelsSettings()}
              onVmicInstall={() => void installVmic()}
              onVmicRetry={() => void refreshVmic()}
              onOpenMain={() => void openMainWindow()}
              onRestartApp={() => void restartApp()}
            />
          {:else if step === 1}
            <section class="flex flex-col items-center gap-2 text-center" data-testid="wizard-step-1">
              <h2 id="wiz-title" class="m-0 text-display font-semibold" tabindex="-1" data-testid="wizard-title">
                {t('wizard.welcome.title')}
              </h2>
              <p class="m-0 max-w-[42ch] text-body text-[var(--ink-2)]">{t('wizard.welcome.tip')}</p>
              <p class="m-0 text-small text-[var(--ink-3)]">{t('wizard.welcome.time')}</p>
            </section>
          {:else if step === 2}
            <StepAuthorize
              {perms}
              {permsLoading}
              {sysAudioRestart}
              {vmicStatus}
              {vmicInstallerOpened}
              modelBlock={modelBlockKind}
              {modelFailures}
              {modelPausedBytes}
              plan={packStatus?.plan ?? 'recommended'}
              onAuthorize={(k) => void authorize(k)}
              onRetry={() => void refreshPerms()}
              onRestartApp={() => void restartApp()}
              onVmicInstall={() => void installVmic()}
              onVmicSetTarget={(uid, name) => void setVmicTarget(uid, name)}
              onVmicRecheck={() => void refreshVmic()}
              onOpenSoundSettings={() => void openSoundSettings()}
              onModelDownload={() => void modelsRun(() => mctl.downloadRequired())}
              onModelRetry={() => void modelsRun(() => mctl.download(modelFailedIds()))}
              onModelMirror={() => void modelsRun(() => mctl.download(modelFailedIds(), true))}
              onModelRecheck={() => void modelsRun(async () => { await refreshPack(); await mctl.refresh(); })}
              onModelLater={() => void modelLaterNow()}
              onChoosePlan={(p) => void choosePlanAndDownload(p)}
              onUseFound={() => void useFoundModels()}
            />
          {:else if step === 3}
            <StepTranslate
              choice={trChoice}
              {keyValue}
              {keySaved}
              {keyVerified}
              {keyBusy}
              {keyFail}
              onChoose={chooseTr}
              {onKey}
              onOpenSite={openSite}
              onKeyRetry={retryKey}
              providerId={trProvider}
              onProvider={chooseProvider}
              localProviderId={trLocalProvider}
              onLocalProvider={chooseLocalProvider}
              {localProbe}
              {localProbing}
              onLocalRecheck={() => void probeLocalNow()}
              baseUrl={trBaseUrl}
              model={trModel}
              onBaseUrl={onBaseUrl}
              onModel={onModel}
              fieldError={trFieldError}
              systemMtState={sysmtState}
              systemMtDetail={sysmtDetail}
              systemMtBusy={sysmtBusy}
              systemMtOutcome={sysmtOutcome}
              onSystemMtPrepare={() => void prepareSystemMt()}
              onSystemMtRetry={() => void loadSystemMt()}
              realtime={realtimeView}
              onRealtimeChange={updateRealtime}
              onRealtimeConfirm={confirmRealtime}
              onRealtimeDecline={declineRealtime}
              onRealtimeRetry={() => void loadRealtime(false)}
            />
          {:else}
            <StepLanguage mine={langMine} peer={langPeer} onPick={(w, v) => void pickLang(w, v)} />
          {/if}
        </div>
      {/key}
    </div>

    {#if showCloseHint}
      <div
        class="mx-6 mb-2 flex shrink-0 flex-wrap items-center gap-x-3 gap-y-2 rounded-[var(--radius)] border border-[var(--line)] bg-[var(--surface)] px-3.5 py-2 text-small"
        role="status"
        data-testid="wizard-close-hint"
      >
        <span class="min-w-0 flex-1 break-words text-[var(--ink-2)]">{t('wizard.done.close_hint')}</span>
        <Button size="sm" onclick={() => void acknowledgeCloseHint()} data-testid="wizard-close-hint-ok">{t('wizard.done.close_hint_ok')}</Button>
      </div>
    {/if}

    <!-- 页脚吸底常驻：min-h 而非固定高，放大字号时随内容增高，不裁字；允许换行不出现横向溢出。 -->
    <footer class="flex min-h-16 shrink-0 flex-wrap items-center gap-2 border-t border-[var(--line)] px-6 py-2" data-testid="wizard-footer">
      {#if onCompletion}
        {#if view.ready}
          <Button class="ml-auto" variant="primary" onclick={() => void finish()} data-testid="wizard-finish">{t('common.finish')}</Button>
        {:else}
          <Button variant="ghost" onclick={() => void finish()} data-testid="wizard-done-later">{t('wizard.done.later')}</Button>
          <Button class="ml-auto" variant="primary" onclick={focusFirstGap} data-testid="wizard-done-fix">{t('wizard.done.action.fix')}</Button>
        {/if}
      {:else}
        {#if step > 1}
          <Button variant="ghost" onclick={back} data-testid="wizard-back">{t('common.prev')}</Button>
        {/if}
        {#if step === 3}
          <Button variant="ghost" onclick={() => void skipTranslate()} data-testid="wizard-tr-later">{t('wizard.tr.later')}</Button>
        {/if}
        <Button
          class={step === 1 ? '' : 'ml-auto'}
          full={step === 1}
          variant="primary"
          disabled={!canNext}
          onclick={() => void next()}
          data-testid="wizard-next"
        >
          {t(step === 1 ? 'wizard.welcome.start' : 'common.next')}
        </Button>
      {/if}
    </footer>
  </div>
</main>

<style>
  /* 进度细线：A · Console 的克制进度语言；只做颜色过渡，不扫光、不弹跳（14 票）。 */
  .progress-seg {
    display: inline-block;
    width: 36px;
    height: 3px;
    border-radius: 999px;
    background: var(--line);
    transition: background-color var(--dur) var(--ease);
  }
  .progress-seg.on {
    background: var(--ink-2);
  }
  /* 换步内容 160ms 淡入上移 4px；prefers-reduced-motion 由全局规则关闭。 */
  .step-panel {
    animation: wizard-step-in var(--dur) var(--ease) both;
  }
  /* 票 132：正文还有内容在视口下方时，底部渐隐提示可继续滚动；滚到底自动撤掉。 */
  .body-fade {
    mask-image: linear-gradient(to bottom, black calc(100% - 28px), transparent);
  }
  @keyframes wizard-step-in {
    from {
      opacity: 0;
      transform: translateY(4px);
    }
    to {
      opacity: 1;
      transform: none;
    }
  }
</style>
