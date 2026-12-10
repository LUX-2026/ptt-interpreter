// 首次引导（票 35）：4 步流程（欢迎 / 权限 / 翻译服务 / 语言对）、进度「第 N 步，共 4 步」、
// done 只看四项地基、done-degraded 不写完成标记、关闭/Esc 即暂停、权限被拒与自动复查、Key 三阶段。
// 外部能力全部注入假服务（WizardServices）。
import { afterEach, beforeEach, describe, expect, it, vi, type Mock } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import WizardWindow from './WizardWindow.svelte';
import type { AiTestOutcome, PermEntry, PermKind, PermState, Persisted, WizardServices } from '$lib/wizard/types';
import { keyFingerprint } from '$lib/wizard/flow';
import { idleModelsServices, type ModelsServices } from '$lib/settings/models/services';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}) }));

const ok = (over: Partial<AiTestOutcome> = {}): AiTestOutcome => ({ stage: 'translate', ok: true, translated_nonempty: true, ...over });

const vmic = (over: Record<string, unknown> = {}) => ({
  state: 'not_installed',
  display_name: '同传箱麦克风',
  device_id: null,
  device_name: null,
  target_uid: '',
  target_name: 'BlackHole 2ch',
  acknowledged: false,
  confirmation_pending: false,
  selected_target_missing: false,
  read_only: false,
  devices: [],
  suggestions: [],
  steps: ['安装虚拟麦克风', '装好后重启一次'],
  needs_admin: true,
  official_url: 'https://example.test/driver.pkg',
  restarts: [
    { kind: 'app', command: null, app_can_execute: true },
    { kind: 'audio_service', command: 'sudo killall coreaudiod', app_can_execute: false },
    { kind: 'computer', command: null, app_can_execute: false },
  ],
  ...over,
});

const persisted = (over: Partial<Persisted> = {}): Persisted => ({
  step: 1,
  done: false,
  ai_choice: null,
  done_steps: [],
  later_steps: [],
  flow_finished: false,
  ...over,
});

/** 权限快照的一项（PERM-8）：窗口只读 `required` / `satisfied`，用例按快照给值，不再另建清单。 */
const perm = (kind: PermKind, state: PermState, required = true): PermEntry => ({
  kind,
  state,
  required,
  satisfied: state === 'granted' || state === 'not_applicable',
});

function fakeServices(over: Partial<WizardServices> = {}) {
  let perms: PermEntry[] = [
    perm('system_audio', 'granted'),
    perm('microphone', 'granted'),
  ];
  let permChangedCb: ((kind: PermKind, state: PermState) => void) | undefined;
  const s = {
    runCheck: vi.fn(async () => ({ outcome: 'passed' as const, tier: 'A' as const })),
    getPerms: vi.fn(async () => perms),
    authorize: vi.fn(async (kind: PermKind) => (perms.find((p) => p.kind === kind)?.state ?? 'granted') as PermState),
    openSystemSettings: vi.fn(async () => {}),
    onPermChanged: vi.fn((cb: (kind: PermKind, state: PermState) => void) => {
      permChangedCb = cb;
      return () => {
        permChangedCb = undefined;
      };
    }),
    virtualMicStatus: vi.fn(async () =>
      vmic({ state: 'ready', device_id: 'bh', device_name: 'BlackHole 2ch', steps: [], needs_admin: false }),
    ),
    virtualMicSetTarget: vi.fn(async (uid: string, name: string) => vmic({ state: 'ready', target_uid: uid, target_name: name })),
    openVmicInstaller: vi.fn(async () => {}),
    openSoundSettings: vi.fn(async () => {}),
    restartApp: vi.fn(async () => {}),
    testAi: vi.fn(async (): Promise<AiTestOutcome> => ok()),
    commitTranslation: vi.fn(async () => {}),
    loadConfig: vi.fn(async () => ({ lang: { mine: 'zh', peer: 'en', per_sentence: false } })),
    probeLocal: vi.fn(async () => ({ reachable: true, state: 'ready', models: [{ name: 'qwen3:4b' }], hint: '' })),
    realtimeState: vi.fn(async () => ({
      provider: 'gemini' as const,
      auth: 'adc' as const,
      project: 'proj-1',
      saved: { gemini: false, doubaoApi: false, doubaoApp: false, doubaoAccess: false },
      consent: { gemini: false, doubao: false },
      adc: 'logged_in' as const,
      bothCloud: false,
      doubaoClones: false,
    })),
    saveRealtime: vi.fn(async () => {}),
    systemMtStatus: vi.fn(async () => ({
      state: 'installed',
      pair: { src: 'zh-Hans', dst: 'en' },
      forward_state: 'installed',
      reverse_state: 'installed',
      reverse_pair: { src: 'en', dst: 'zh-Hans' },
    })),
    systemMtPrepare: vi.fn(async () => ({
      outcome: 'installed' as const,
      state: {
        state: 'installed',
        pair: { src: 'zh-Hans', dst: 'en' },
        forward_state: 'installed',
        reverse_state: 'installed',
        reverse_pair: { src: 'en', dst: 'zh-Hans' },
      },
    })),
    translateSample: vi.fn(async () => ''),
    setSpeakMode: vi.fn(async () => {}),
    getSpeakMode: vi.fn(async () => 'hold' as const),
    setLanguages: vi.fn(async () => {}),
    diskCheck: vi.fn(async () => ({ kind: 'nothing' as const })),
    saveProgress: vi.fn(async () => {}),
    loadPersisted: vi.fn(async () => null),
    openPending: vi.fn(async () => null),
    openStatusPage: vi.fn(async () => {}),
    openTranslateSettings: vi.fn(async () => {}),
    openModelsSettings: vi.fn(async () => {}),
    // 默认「已看过关窗提示」：老用例走 Esc 直接关；新用例单独覆盖未看过分支。
    closeHintSeen: vi.fn(async () => true),
    markCloseHintSeen: vi.fn(async () => {}),
    onOpen: undefined,
    closeWindow: vi.fn(async () => {}),
    ...over,
  } satisfies WizardServices & Record<string, unknown>;
  return {
    s: s as unknown as Record<keyof typeof s, Mock>,
    setPerms: (p: PermEntry[]) => (perms = p),
    /** 模拟后端 `perm_changed`（只测试事件到达后的界面行为）。 */
    firePermChanged: (kind: PermKind, state: PermState) => permChangedCb?.(kind, state),
  };
}

const mount = (services: Record<string, Mock>, modelsSupply: ModelsServices = idleModelsServices) =>
  render(WizardWindow, { services: services as unknown as WizardServices, modelsSupply });

const loaded = () => waitFor(() => expect(screen.getByTestId('wizard-root')).toHaveAttribute('data-loaded', 'true'));
const expectStep = (n: string) => waitFor(() => expect(screen.getByTestId('wizard-root')).toHaveAttribute('data-step', n));

async function start() {
  await loaded();
  await fireEvent.click(screen.getByTestId('wizard-next'));
  await expectStep('2');
}

async function toStep3() {
  await start();
  await fireEvent.click(screen.getByTestId('wizard-next'));
  await expectStep('3');
}

async function toStep4() {
  await toStep3();
  await fireEvent.click(screen.getByTestId('wizard-tr-local'));
  await fireEvent.click(screen.getByTestId('wizard-next'));
  await expectStep('4');
}

async function toCompletion() {
  await toStep4();
  await fireEvent.click(screen.getByTestId('wizard-next'));
  await screen.findByTestId('wizard-completion');
}

/**
 * PERM-8 后第 2 步缺权限不可前进，缺权限的完成页场景改为「已过第 2 步的用户续走」
 * （例如授权后被系统撤回）：从保存的 step=3 继续，不再假装能带着缺口点过权限步。
 */
async function resumeToCompletion() {
  expect(await screen.findByTestId('wizard-step-3')).toBeInTheDocument();
  await fireEvent.click(screen.getByTestId('wizard-tr-local'));
  await fireEvent.click(screen.getByTestId('wizard-next'));
  await expectStep('4');
  await fireEvent.click(screen.getByTestId('wizard-next'));
  await screen.findByTestId('wizard-completion');
}

beforeEach(() => {
  location.hash = '';
  localStorage.clear();
});
afterEach(cleanup);

describe('首启四步骨架（票 35）', () => {
  it('首屏是欢迎步：4 个进度点、「第 1 步，共 4 步」、居中 hero 与通栏「开始」', async () => {
    mount(fakeServices().s);
    await loaded();
    const step1 = screen.getByTestId('wizard-step-1');
    expect(step1).toBeInTheDocument();
    expect(step1).toContainElement(screen.getByTestId('wizard-title'));
    expect(screen.getByTestId('wizard-title')).toHaveTextContent('同传箱');
    // 标题只出现一次：页头不再重复产品名。
    expect(screen.getByTestId('wizard-header')).not.toContainElement(screen.getByTestId('wizard-title'));
    expect(step1).toHaveTextContent('会议里说的话，实时变成字幕');
    expect(step1).toHaveTextContent('四步，几分钟；没有 Key 可以稍后再填');
    expect(['wizard-dot-1', 'wizard-dot-2', 'wizard-dot-3', 'wizard-dot-4'].every((id) => screen.getByTestId(id))).toBe(true);
    expect(screen.getByTestId('wizard-progress')).toHaveTextContent('第 1 步，共 4 步');
    expect(screen.getByTestId('wizard-next')).toHaveTextContent('开始');
    expect(screen.getByTestId('wizard-next')).toHaveClass('w-full');
    expect(screen.queryByTestId('wizard-back')).toBeNull();
  });

  it('进度只播报一次：nav 不再用 aria-label 与 sr-only 重复同一句', async () => {
    mount(fakeServices().s);
    await loaded();
    const nav = screen.getByTestId('wizard-header').querySelector('nav');
    expect(nav).not.toBeNull();
    expect(nav).not.toHaveAttribute('aria-label');
    expect(nav!.querySelectorAll('.sr-only')).toHaveLength(1);
    expect(nav!.querySelector('.sr-only')).toHaveTextContent('第 1 步，共 4 步');
    expect(screen.getByTestId('wizard-progress')).toHaveAttribute('aria-hidden', 'true');
  });

  it('标题区不参与正文滚动：内容超出 480 高时只滚正文，标题不被正文压住', async () => {
    mount(fakeServices().s);
    await start();
    const header = screen.getByTestId('wizard-title').closest('header');
    expect(header).toHaveClass('shrink-0');
    expect(screen.getByTestId('wizard-body')).toHaveClass('overflow-y-auto');
  });

  it('开始 → 权限步，进度「第 2 步，共 4 步」，并保存 step=2', async () => {
    const { s } = fakeServices();
    mount(s);
    await start();
    expect(screen.getByTestId('wizard-step-2')).toBeInTheDocument();
    expect(screen.getByTestId('wizard-progress')).toHaveTextContent('第 2 步，共 4 步');
    expect(s.saveProgress).toHaveBeenLastCalledWith(expect.objectContaining({ step: 2, done: false }));
  });

  it('PERM-4：系统声音未授权时第 2 步不能下一步；授权后（不重启应用）恢复', async () => {
    const { s, setPerms, firePermChanged } = fakeServices();
    setPerms([
      perm('microphone', 'granted'),
      perm('system_audio', 'denied'),
    ]);
    mount(s);
    await start();
    expect(screen.getByTestId('wizard-next')).toBeDisabled();
    // 点不动：仍停在第 2 步，没有降级放行的路。
    await fireEvent.click(screen.getByTestId('wizard-next'));
    await expectStep('2');
    // PERM-5：应用运行中在系统设置里授权，回来后即时反映，不需要重启。
    setPerms([
      perm('system_audio', 'granted'),
      perm('microphone', 'granted'),
    ]);
    firePermChanged('system_audio', 'granted');
    await waitFor(() => expect(screen.getByTestId('wizard-next')).toBeEnabled(), { timeout: 2000 });
    await fireEvent.click(screen.getByTestId('wizard-next'));
    await expectStep('3');
  });

  it('PERM-8：含发言用法缺麦克风时第 2 步「下一步」不可用，并指向缺的那一行', async () => {
    const { s, setPerms } = fakeServices();
    setPerms([
      perm('system_audio', 'granted'),
      perm('microphone', 'denied'),
    ]);
    mount(s);
    await start();
    // 判定与 required_perms/perms_satisfied 同源：任一必需权限缺失都不放行，不只是系统声音。
    expect(screen.getByTestId('wizard-next')).toBeDisabled();
    await fireEvent.click(screen.getByTestId('wizard-next'));
    await expectStep('2');
    // 缺口行自己给出路：状态「需处理」+「去授权」。
    expect(screen.getByTestId('wizard-perm-microphone')).toHaveAttribute('data-state', 'denied');
    expect(screen.getByTestId('wizard-perm-allow-microphone')).toBeInTheDocument();
  });

  it('PERM-3：麦克风被拒 → 行显示「需处理」与原因、不能下一步，且不自动再请求一次', async () => {
    const { s, setPerms } = fakeServices();
    setPerms([perm('system_audio', 'granted'), perm('microphone', 'denied')]);
    mount(s);
    await start();
    // 行状态与原因就位：需处理 + 被拒提示。
    expect(screen.getByTestId('wizard-perm-status-microphone')).toHaveTextContent('需处理');
    expect(screen.getByTestId('wizard-perm-denied-microphone')).toHaveTextContent('系统没有允许「麦克风」');
    // 被拒后系统不会再弹；组件也不在加载/刷新时自动调用 authorize。
    expect(s.authorize).not.toHaveBeenCalled();
    expect(screen.getByTestId('wizard-next')).toBeDisabled();
    await fireEvent.click(screen.getByTestId('wizard-perm-allow-microphone'));
    await waitFor(() => expect(s.authorize).toHaveBeenCalledTimes(1));
    expect(s.authorize).toHaveBeenCalledWith('microphone');
    // denied → 退化打开系统设置，第二次点击也不会产生新的系统请求。
    await waitFor(() => expect(s.openSystemSettings).toHaveBeenCalledWith('microphone'));
    expect(s.authorize).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId('wizard-next')).toBeDisabled();
    await expectStep('2');
  });

  it('PERM-8：缺的麦克风授权后，第 2 步「下一步」恢复（不用重启应用）', async () => {
    const { s, setPerms, firePermChanged } = fakeServices();
    setPerms([
      perm('system_audio', 'granted'),
      perm('microphone', 'denied'),
    ]);
    mount(s);
    await start();
    expect(screen.getByTestId('wizard-next')).toBeDisabled();
    setPerms([
      perm('system_audio', 'granted'),
      perm('microphone', 'granted'),
    ]);
    firePermChanged('microphone', 'granted');
    await waitFor(() => expect(screen.getByTestId('wizard-next')).toBeEnabled(), { timeout: 2000 });
    await fireEvent.click(screen.getByTestId('wizard-next'));
    await expectStep('3');
  });

  it('PERM-8：第 2 步只读快照的 required / satisfied——state 是 granted 而 satisfied=false 仍不可前进', async () => {
    // 快照即真相：窗口不再按 state 或用途清单自己判。这里故意让两项冲突，只有读 satisfied 才会拦住。
    const { s } = fakeServices({
      getPerms: vi.fn(async (): Promise<PermEntry[]> => [
        { kind: 'system_audio', state: 'granted', required: true, satisfied: true },
        { kind: 'microphone', state: 'granted', required: true, satisfied: false },
      ]),
    });
    mount(s);
    await start();
    expect(screen.getByTestId('wizard-next')).toBeDisabled();
    await fireEvent.click(screen.getByTestId('wizard-next'));
    await expectStep('2');
  });

  it('PERM-9：getSpeakMode 读失败不回落成只听——快照要求麦克风时该行仍渲染、不报错', async () => {
    const { s } = fakeServices({
      getSpeakMode: vi.fn(async () => {
        throw new Error('读取失败');
      }),
      getPerms: vi.fn(async (): Promise<PermEntry[]> => [
        perm('system_audio', 'granted'),
        perm('microphone', 'not_determined'),
      ]),
    });
    mount(s);
    await start();
    // 行由快照的 required 决定，读不到发言方式不影响；也不弹错误提示。
    expect(screen.getByTestId('wizard-perm-microphone')).toBeInTheDocument();
    expect(screen.queryByTestId('wizard-notice')).toBeNull();
    // 麦克风还没满足：仍按快照的 satisfied 拦住下一步。
    expect(screen.getByTestId('wizard-next')).toBeDisabled();
  });

  it('翻译服务 → 语言对：新装预选「中文 / 自动识别」，进度「第 4 步，共 4 步」', async () => {
    mount(fakeServices().s);
    await toStep4();
    expect(screen.getByTestId('wizard-step-4')).toBeInTheDocument();
    expect(screen.getByTestId('wizard-progress')).toHaveTextContent('第 4 步，共 4 步');
    expect(screen.getByTestId('wizard-lang-mine')).toHaveValue('zh');
    expect(screen.getByTestId('wizard-lang-peer')).toHaveValue('auto');
  });

  it('新装不操作直接下一步：把预选的「自动识别」真正写入 per_sentence=true', async () => {
    const { s } = fakeServices();
    mount(s);
    await toStep4();
    expect(s.setLanguages).not.toHaveBeenCalled();
    await fireEvent.click(screen.getByTestId('wizard-next'));
    await waitFor(() => expect(s.setLanguages).toHaveBeenLastCalledWith({ per_sentence: true }));
  });

  it('新装只改「我说」：预选的自动识别仍要在下一步落盘 per_sentence=true（票 15 P1-2）', async () => {
    const { s } = fakeServices();
    mount(s);
    await toStep4();
    await fireEvent.change(screen.getByTestId('wizard-lang-mine'), { target: { value: 'en' } });
    expect(s.setLanguages).toHaveBeenLastCalledWith({ mine: 'en' });
    await fireEvent.click(screen.getByTestId('wizard-next'));
    await waitFor(() => expect(s.setLanguages).toHaveBeenLastCalledWith({ per_sentence: true }));
  });

  it('改语言对只提交改动的一侧；自动识别写 per_sentence=true，不写 peer=auto（P1-5 / P1-6）', async () => {
    const { s } = fakeServices();
    mount(s);
    await toStep4();
    await fireEvent.change(screen.getByTestId('wizard-lang-mine'), { target: { value: 'en' } });
    expect(s.setLanguages).toHaveBeenLastCalledWith({ mine: 'en' });
    await fireEvent.change(screen.getByTestId('wizard-lang-peer'), { target: { value: 'zh' } });
    expect(s.setLanguages).toHaveBeenLastCalledWith({ peer: 'zh', per_sentence: false });
    await fireEvent.change(screen.getByTestId('wizard-lang-peer'), { target: { value: 'auto' } });
    expect(s.setLanguages).toHaveBeenLastCalledWith({ per_sentence: true });
  });

  it('重开语言步按已保存语言对反解：per_sentence=true 显示自动识别，否则显示真语言码（P1-6）', async () => {
    const withLang = (per_sentence: boolean) =>
      fakeServices({
        loadConfig: vi.fn(async () => ({
          lang: { mine: 'en', peer: 'zh', per_sentence },
          llm: { backends: {}, tasks: { translate: { primary: 'openai' } } },
        })),
      });
    const on = withLang(true);
    mount(on.s);
    await toStep4();
    expect(screen.getByTestId('wizard-lang-mine')).toHaveValue('en');
    expect(screen.getByTestId('wizard-lang-peer')).toHaveValue('auto');
    await fireEvent.click(screen.getByTestId('wizard-next'));
    await screen.findByTestId('wizard-completion');
    expect(on.s.setLanguages).not.toHaveBeenCalled();
    cleanup();

    const off = withLang(false);
    mount(off.s);
    await toStep4();
    expect(screen.getByTestId('wizard-lang-peer')).toHaveValue('zh');
    await fireEvent.click(screen.getByTestId('wizard-next'));
    await screen.findByTestId('wizard-completion');
    expect(off.s.setLanguages).not.toHaveBeenCalled();
  });

  it('四项地基全通：进入完成页即写 done=true + flow_finished，完成按钮只关窗', async () => {
    const { s } = fakeServices();
    mount(s);
    await toCompletion();
    await waitFor(() =>
      expect(s.saveProgress).toHaveBeenCalledWith(expect.objectContaining({ done: true, flow_finished: true, step: 4 })),
    );
    expect(screen.getByTestId('wizard-verdict-ready')).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('wizard-finish'));
    await waitFor(() => expect(s.closeWindow).toHaveBeenCalled());
  });

  it('进入完成页只写 flow_finished，不写 guided=true（不提前开主窗口）', async () => {
    const { s } = fakeServices();
    mount(s);
    await toCompletion();
    await waitFor(() =>
      expect(s.saveProgress).toHaveBeenCalledWith(expect.objectContaining({ done: true, flow_finished: true, step: 4 })),
    );
    const last = s.saveProgress.mock.calls.at(-1)?.[0] as Persisted;
    expect(last.guided).not.toBe(true);
    expect(s.openStatusPage).not.toHaveBeenCalled();
  });

  it('点「完成」选择出口后才写 guided=true', async () => {
    const { s } = fakeServices();
    mount(s);
    await toCompletion();
    await fireEvent.click(screen.getByTestId('wizard-finish'));
    await waitFor(() => expect(s.closeWindow).toHaveBeenCalled());
    const last = s.saveProgress.mock.calls.at(-1)?.[0] as Persisted;
    expect(last.guided).toBe(true);
    expect(last.flow_finished).toBe(true);
  });

  it('flow_finished 且 guided=false 重开：直接回到完成页，不从头走', async () => {
    const { s } = fakeServices({
      loadPersisted: vi.fn(async () =>
        persisted({ step: 4, done: true, ai_choice: 'later', flow_finished: true, guided: false }),
      ),
    });
    mount(s);
    expect(await screen.findByTestId('wizard-completion')).toBeInTheDocument();
    expect(screen.queryByTestId('wizard-step-1')).toBeNull();
    expect(s.openStatusPage).not.toHaveBeenCalled();
  });

  it('权限被拒 → 降级完成：不写 done、写 flow_finished；下次从权限步续走', async () => {
    const { s } = fakeServices({
      getPerms: vi.fn(async (): Promise<PermEntry[]> => [
        perm('microphone', 'denied'),
        perm('system_audio', 'granted'),
      ]),
      loadPersisted: vi.fn(async () => persisted({ step: 3, ai_choice: 'later' })),
    });
    mount(s);
    await resumeToCompletion();
    await waitFor(() =>
      expect(s.saveProgress).toHaveBeenCalledWith(expect.objectContaining({ done: false, flow_finished: true, step: 2 })),
    );
    expect(screen.getByTestId('wizard-verdict-todo')).toBeInTheDocument();
    expect(screen.queryByTestId('wizard-verdict-ready')).toBeNull();
  });

  it('翻译服务「稍后再填」：直接到完成页，done=false、进度停在第 3 步，共 4 步', async () => {
    const { s } = fakeServices();
    mount(s);
    await toStep3();
    await fireEvent.click(screen.getByTestId('wizard-tr-later'));
    await screen.findByTestId('wizard-completion');
    await waitFor(() =>
      expect(s.saveProgress).toHaveBeenCalledWith(expect.objectContaining({ done: false, flow_finished: true, step: 3 })),
    );
    expect(screen.getByTestId('wizard-verdict-todo')).toHaveTextContent('还差 1 项设置');
    expect(screen.getByTestId('wizard-missing-translate')).toHaveTextContent('翻译服务还没接上');
    expect(screen.getByTestId('wizard-fix-translate')).toHaveTextContent('去设置');
    expect(screen.getByTestId('wizard-progress')).toHaveTextContent('第 3 步，共 4 步');
  });

  it('续走：保存的未完成步骤在重开时恢复并显示对应进度', async () => {
    const { s } = fakeServices({ loadPersisted: vi.fn(async (): Promise<Persisted | null> => persisted({ step: 3, ai_choice: 'later' })) });
    mount(s);
    expect(await screen.findByTestId('wizard-step-3')).toBeInTheDocument();
    expect(screen.getByTestId('wizard-progress')).toHaveTextContent('第 3 步，共 4 步');
    await fireEvent.click(screen.getByTestId('wizard-back'));
    await expectStep('2');
    expect(s.saveProgress).toHaveBeenLastCalledWith(expect.objectContaining({ step: 2, done: false }));
  });

  it('Esc = 暂停：保存进度并关窗（不标记完成）', async () => {
    const { s } = fakeServices();
    mount(s);
    await start();
    await fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' });
    await waitFor(() => expect(s.closeWindow).toHaveBeenCalled());
    expect(s.saveProgress).toHaveBeenLastCalledWith(expect.objectContaining({ done: false, flow_finished: false }));
  });

  it('缺项横幅的落点（wizard/permissions）直接到权限步', async () => {
    const { s } = fakeServices({ openPending: vi.fn(async () => 'wizard/permissions') });
    mount(s);
    await expectStep('2');
  });
});

describe('窗口与吸底布局（票 73 / N-253）', () => {
  // jsdom 不做真实排版：这里钉「与视口无关的结构顺序 + 样式类」，两个视口只证明布局不依赖固定像素。
  // 真实高度、滚动位置、系统字号放大后的观感无法在 jsdom 判定，交真机（见票末）。
  const setViewport = (w: number, h: number) => {
    Object.defineProperty(window, 'innerWidth', { configurable: true, writable: true, value: w });
    Object.defineProperty(window, 'innerHeight', { configurable: true, writable: true, value: h });
  };
  const parts = () => ({
    dialog: screen.getByTestId('wizard-dialog'),
    header: screen.getByTestId('wizard-header'),
    body: screen.getByTestId('wizard-body'),
    footer: screen.getByTestId('wizard-footer'),
  });
  afterEach(() => setViewport(1024, 768));

  it.each([
    [560, 640],
    [1280, 800],
  ])('%i×%i：标题区 / 正文 / 页脚三段，只有正文滚动、页脚常驻', async (w, h) => {
    setViewport(w, h);
    mount(fakeServices().s);
    await loaded();
    const root = screen.getByTestId('wizard-root');
    const { dialog, header, body, footer } = parts();
    expect(root).toHaveClass('h-screen', 'overflow-hidden');
    expect(dialog).toHaveClass('flex', 'min-h-0', 'flex-1', 'flex-col');
    expect(Array.from(dialog.children)).toEqual([header, body, footer]);
    expect(dialog.lastElementChild).toBe(footer);
    expect(header).toHaveClass('shrink-0');
    expect(body).toHaveClass('min-h-0', 'flex-1', 'overflow-y-auto', 'break-words');
    expect(body).not.toHaveClass('overflow-hidden');
    expect(footer).toHaveClass('shrink-0', 'min-h-16');
    // 组件里不得写死窗口级高度（例如历史 480 高），窗口尺寸只从真源来。
    expect(dialog.innerHTML).not.toMatch(/\b(?:h|min-h)-\[\d+px\]/);
    expect(screen.getByTestId('wizard-next')).toHaveTextContent('开始');
  });

  it('最小窗口尺寸下第 3 步与完成页的出口仍在页脚', async () => {
    setViewport(480, 480);
    mount(fakeServices().s);
    await toStep3();
    let { dialog, footer } = parts();
    expect(dialog.lastElementChild).toBe(footer);
    const later = screen.getByTestId('wizard-tr-later');
    expect(later).toHaveTextContent('稍后再填');
    expect(footer).toContainElement(later);
    expect(footer).toContainElement(screen.getByTestId('wizard-next'));
    await fireEvent.click(later);
    await screen.findByTestId('wizard-completion');
    ({ dialog, footer } = parts());
    expect(dialog.lastElementChild).toBe(footer);
    // 第 3 步稍后再填 → 完成页有阻塞：去修 / 稍后再说都必须留在吸底页脚。
    expect(footer).toContainElement(screen.getByTestId('wizard-done-fix'));
    expect(footer).toContainElement(screen.getByTestId('wizard-done-later'));
  });

  it('Key 验证失败文案完整可读，正文可换行且下一步仍禁用', async () => {
    const { s } = fakeServices({
      testAi: vi.fn(async (): Promise<AiTestOutcome> => ({ stage: 'auth', ok: false, translated_nonempty: false, message: 'x' })),
    });
    mount(s);
    await toStep3();
    await fireEvent.click(screen.getByTestId('wizard-tr-cloud'));
    await fireEvent.input(screen.getByTestId('wizard-key-input'), { target: { value: 'sk-wrong-0002' } });
    const msg = await screen.findByText('验证失败：这个 Key 不对，请检查后重新粘贴', {}, { timeout: 2000 });
    expect(msg).toBeInTheDocument();
    const status = screen.getByTestId('wizard-key-status');
    expect(status).toHaveTextContent('验证失败：这个 Key 不对，请检查后重新粘贴');
    expect(status.className).not.toMatch(/truncate|line-clamp|text-ellipsis/);
    expect(screen.getByTestId('wizard-body')).toHaveClass('break-words');
    expect(screen.getByTestId('wizard-next')).toBeDisabled();
  });
});

describe('引导第 3 步本机 AI 探测与完成页判定（2026-11-25）', () => {
  it('选本机 AI 就按所选后端探测；可用时写「可以用」+ 当前模型', async () => {
    const { s } = fakeServices();
    mount(s);
    await toStep3();
    await fireEvent.click(screen.getByTestId('wizard-tr-local'));
    await waitFor(() => expect(s.probeLocal).toHaveBeenCalledWith('ollama', null));
    expect(await screen.findByTestId('wizard-local-state')).toHaveTextContent('可以用');
    expect(screen.getByTestId('wizard-local-state')).toHaveTextContent('当前模型：qwen3:4b');
  });

  it('切到 LM Studio 后按 LM Studio 重探，不再只探 Ollama', async () => {
    const { s } = fakeServices({
      probeLocal: vi.fn(async () => ({ reachable: false, state: 'not_running', models: [], hint: '' })),
    });
    mount(s);
    await toStep3();
    await fireEvent.click(screen.getByTestId('wizard-tr-local'));
    await fireEvent.change(screen.getByTestId('wizard-local-provider'), { target: { value: 'lmstudio' } });
    await waitFor(() => expect(s.probeLocal).toHaveBeenCalledWith('lmstudio', null));
    expect(await screen.findByTestId('wizard-local-state')).toHaveTextContent('已安装 LM Studio，但还没启动');
  });

  it('本机 AI 未就绪：完成页写具体缺口与就地动作，用「稍后再说」离开（不锁死）', async () => {
    const { s } = fakeServices({
      probeLocal: vi.fn(async () => ({ reachable: false, state: 'no_model', models: [], hint: '' })),
    });
    mount(s);
    await toCompletion();
    expect(screen.getByTestId('wizard-verdict-todo')).toBeInTheDocument();
    expect(screen.getByTestId('wizard-missing-translate-local')).toHaveTextContent('本机 AI 还没有可用模型');
    expect(screen.getByTestId('wizard-fix-translate-local')).toHaveTextContent('查看下载方法');
    expect(screen.getByTestId('wizard-local-later')).toHaveTextContent('也可以稍后再说，之后在设置里补上。');
    await waitFor(() =>
      expect(s.saveProgress).toHaveBeenCalledWith(expect.objectContaining({ done: false, flow_finished: true, step: 3 })),
    );
    await fireEvent.click(screen.getByTestId('wizard-done-later'));
    await waitFor(() => expect(s.closeWindow).toHaveBeenCalled());
  });
});

describe('引导第 3 步云端同传（票 03）', () => {
  it('选云端同传即读真实配置；确认告知后才可下一步，保存写真实方案并完成页显示「Gemini 实时同传」', async () => {
    const { s } = fakeServices();
    mount(s);
    await toStep3();
    await fireEvent.click(screen.getByTestId('wizard-tr-realtime'));
    await waitFor(() => expect(s.realtimeState).toHaveBeenCalled());
    expect(await screen.findByTestId('wizard-tr-realtime-box')).toBeInTheDocument();
    expect(screen.getByTestId('wizard-rt-project')).toHaveValue('proj-1');
    expect(screen.getByTestId('wizard-rt-consent')).toBeInTheDocument();
    expect(screen.getByTestId('wizard-next')).toBeDisabled();

    await fireEvent.click(screen.getByTestId('wizard-rt-consent-confirm'));
    await waitFor(() => expect(screen.getByTestId('wizard-next')).not.toBeDisabled());
    await fireEvent.click(screen.getByTestId('wizard-next'));
    await waitFor(() =>
      expect(s.saveRealtime).toHaveBeenCalledWith(
        expect.objectContaining({ provider: 'gemini', auth: 'adc', project: 'proj-1', geminiKey: '' }),
      ),
    );
    await expectStep('4');
    await fireEvent.click(screen.getByTestId('wizard-next'));
    await screen.findByTestId('wizard-completion');
    expect(screen.getByTestId('wizard-current-translate')).toHaveTextContent('现在用：Gemini 实时同传');
    expect(screen.queryByTestId('wizard-verdict-todo')).toBeNull();
    await waitFor(() => expect(s.saveProgress).toHaveBeenCalledWith(expect.objectContaining({ done: true })));
  });

  it('ADC 未登录：下一步不可用，并就地写原因', async () => {
    const { s } = fakeServices({
      realtimeState: vi.fn(async () => ({
        provider: 'doubao' as const,
        auth: 'adc' as const,
        project: 'proj-1',
        saved: { gemini: false, doubaoApi: false, doubaoApp: false, doubaoAccess: false },
        consent: { gemini: false, doubao: false },
        adc: 'logged_out' as const,
        bothCloud: false,
        doubaoClones: false,
      })),
    });
    mount(s);
    await toStep3();
    await fireEvent.click(screen.getByTestId('wizard-tr-realtime'));
    await waitFor(() => expect(s.realtimeState).toHaveBeenCalled());
    expect(screen.getByTestId('wizard-next')).toBeDisabled();
    expect(screen.getByTestId('wizard-rt-hint')).toHaveTextContent('先填服务商凭据');
  });
});

describe('权限步（票 36）', () => {
  type ModelRows = Awaited<ReturnType<ModelsServices['status']>>;
  const modelRow = (status: ModelRows[number]['status']): ModelRows[number] =>
    ({ id: 'm1', name: '语音模型', size_bytes: 1, status, note: '语音模型', in_plan: true, source: 'download', job: null }) as ModelRows[number];
  const modelsSupplyOf = (status: () => Promise<ModelRows>, download: Mock = vi.fn(async () => [])): ModelsServices =>
    ({
      status,
      verify: vi.fn(async () => []),
      repair: vi.fn(async () => []),
      download,
      cancel: vi.fn(async () => {}),
      remove: vi.fn(async () => []),
      pack: vi.fn(async () => ({ pack: 'minimal' as const, plan: 'minimal' as const, diskFreeBytes: null })),
      leftovers: vi.fn(async () => ({ totalBytes: 0, items: [] })),
      deleteLeftover: vi.fn(async () => ({ freedBytes: 0, totalBytes: 0, items: [] })),
      onProgress: vi.fn(async () => () => {}),
    }) as unknown as ModelsServices;

  it('两行按系统声音 / 麦克风排列；未授权时各自写明后果；不再出现输入监控', async () => {
    const { s, setPerms } = fakeServices();
    setPerms([
      perm('system_audio', 'not_determined'),
      perm('microphone', 'not_determined'),
    ]);
    mount(s);
    await start();
    const rows = screen.getByTestId('wizard-perms').querySelectorAll('div[data-testid^="wizard-perm-"][data-state]');
    expect(Array.from(rows).map((r) => r.getAttribute('data-testid'))).toEqual([
      'wizard-perm-system_audio',
      'wizard-perm-microphone',
    ]);
    expect(screen.getByTestId('wizard-perm-consequence-system_audio')).toHaveTextContent('字幕将不可用，但说话照常');
    expect(screen.getByTestId('wizard-perm-consequence-microphone')).toHaveTextContent('跳过则说话不可用');
    expect(screen.queryByTestId('wizard-perm-input_monitoring')).toBeNull();
    // L5-02 帧卡 / 引导 §九-4·5：每行都必须有文字状态（正常 / 需处理），不能只靠按钮或颜色。
    for (const kind of ['system_audio', 'microphone']) {
      expect(screen.getByTestId(`wizard-perm-status-${kind}`)).toHaveTextContent('需处理');
    }
    // PERM-4：系统声音是字幕的命脉，未授权时向导不前进。
    expect(screen.getByTestId('wizard-next')).toBeDisabled();
  });

  it('PERM-1：只听（有效发言方式 off）的快照把麦克风标为非必需，本步只出系统声音一行', async () => {
    const { s } = fakeServices({
      getSpeakMode: vi.fn(async () => 'off' as const),
      getPerms: vi.fn(async (): Promise<PermEntry[]> => [
        perm('system_audio', 'granted'),
        // 后端 `required_perms(usage)` 在只听下不带麦克风，快照如实标 false。
        perm('microphone', 'denied', false),
      ]),
    });
    mount(s);
    await start();
    expect(screen.getByTestId('wizard-perm-system_audio')).toBeInTheDocument();
    expect(screen.queryByTestId('wizard-perm-microphone')).toBeNull();
    // 麦克风被拒也不出现在本步，更不会触发授权请求。
    expect(s.authorize).not.toHaveBeenCalled();
  });

  it('PERM-6：旧值 speak.trigger=live（后端读作 auto）按含发言处理，出麦克风行', async () => {
    const { s, setPerms } = fakeServices({ getSpeakMode: vi.fn(async () => 'auto' as const) });
    setPerms([
      perm('system_audio', 'granted'),
      perm('microphone', 'not_determined'),
    ]);
    mount(s);
    await start();
    // 权限步就是麦克风的落点：系统声音在前，麦克风紧随其后。
    const rows = screen.getAllByTestId(/^wizard-perm-(system_audio|microphone)$/);
    expect(rows.map((r) => r.getAttribute('data-testid'))).toEqual([
      'wizard-perm-system_audio',
      'wizard-perm-microphone',
    ]);
    // 麦克风行可直接请求，不借助完成页。
    await fireEvent.click(screen.getByTestId('wizard-perm-allow-microphone'));
    expect(s.authorize).toHaveBeenCalledWith('microphone');
  });

  it('首次加载权限未返回：两行都写「读取中」，不给刷新 / 去授权', async () => {
    let resolvePerms!: (p: PermEntry[]) => void;
    const pending = new Promise<PermEntry[]>((r) => (resolvePerms = r));
    const { s } = fakeServices({ getPerms: vi.fn(() => pending) });
    mount(s);
    await loaded();
    await fireEvent.click(screen.getByTestId('wizard-next'));
    await expectStep('2');
    for (const kind of ['system_audio', 'microphone']) {
      expect(screen.getByTestId(`wizard-perm-status-${kind}`)).toHaveTextContent('读取中');
      expect(screen.queryByTestId(`wizard-perm-allow-${kind}`)).toBeNull();
      expect(screen.queryByTestId(`wizard-perm-retry-${kind}`)).toBeNull();
    }
    // 读不到时不冒充「会缺字幕 / 会缺说话」。
    expect(screen.queryByTestId('wizard-perm-consequence-system_audio')).toBeNull();
    expect(screen.queryByTestId('wizard-perm-consequence-microphone')).toBeNull();
    resolvePerms([
      perm('system_audio', 'granted'),
      perm('microphone', 'granted'),
    ]);
    await waitFor(() => expect(screen.getByTestId('wizard-perm-status-system_audio')).toHaveTextContent('正常'));
  });

  it('权限读取失败且仍为空：保持「读取中」，不写成「需处理」也不给动作', async () => {
    const { s } = fakeServices({
      getPerms: vi.fn(async (): Promise<PermEntry[]> => {
        throw new Error('读不到权限');
      }),
    });
    mount(s);
    await start();
    await waitFor(() => expect(s.getPerms).toHaveBeenCalled());
    for (const kind of ['system_audio', 'microphone']) {
      expect(screen.getByTestId(`wizard-perm-status-${kind}`)).toHaveTextContent('读取中');
      expect(screen.getByTestId(`wizard-perm-status-${kind}`)).not.toHaveTextContent('需处理');
      expect(screen.queryByTestId(`wizard-perm-allow-${kind}`)).toBeNull();
      expect(screen.queryByTestId(`wizard-perm-retry-${kind}`)).toBeNull();
    }
  });

  it('已授权且无需重启：行内写「正常」，不给权限动作，也不出现重启提示', async () => {
    mount(fakeServices().s);
    await start();
    expect(screen.getByTestId('wizard-perm-status-system_audio')).toHaveTextContent('正常');
    expect(screen.queryByTestId('wizard-perm-allow-system_audio')).toBeNull();
    expect(screen.queryByTestId('wizard-perm-retry-system_audio')).toBeNull();
    expect(screen.queryByTestId('wizard-perm-restart')).toBeNull();
  });

  it('「去授权」先触发一次系统授权请求；通过后行内进入「需重启」，不再开系统设置', async () => {
    const { s, setPerms } = fakeServices();
    setPerms([
      perm('system_audio', 'not_determined'),
      perm('microphone', 'granted'),
    ]);
    mount(s);
    await start();
    setPerms([
      perm('system_audio', 'granted'),
      perm('microphone', 'granted'),
    ]);
    await fireEvent.click(await screen.findByTestId('wizard-perm-allow-system_audio'));
    expect(s.authorize).toHaveBeenCalledWith('system_audio');
    await waitFor(() => expect(screen.getByTestId('wizard-perm-status-system_audio')).toHaveTextContent('需重启'));
    expect(screen.getByTestId('wizard-perm-system_audio')).toHaveAttribute('data-state', 'granted');
    expect(screen.queryByTestId('wizard-perm-allow-system_audio')).toBeNull();
    expect(screen.queryByTestId('wizard-perm-retry-system_audio')).toBeNull();
    expect(s.openSystemSettings).not.toHaveBeenCalled();
  });

  it('系统声音授权后行内写「授权后要重启同传箱」并给「重启同传箱」动作', async () => {
    const { s, setPerms } = fakeServices();
    setPerms([
      perm('system_audio', 'not_determined'),
      perm('microphone', 'granted'),
    ]);
    mount(s);
    await start();
    setPerms([
      perm('system_audio', 'granted'),
      perm('microphone', 'granted'),
    ]);
    await fireEvent.click(await screen.findByTestId('wizard-perm-allow-system_audio'));
    expect(await screen.findByTestId('wizard-perm-restart')).toHaveTextContent('授权后要重启同传箱');
    // 已授权但未重启：状态是「需重启」，不再给「去授权 / 再试」。
    expect(screen.getByTestId('wizard-perm-status-system_audio')).toHaveTextContent('需重启');
    expect(screen.queryByTestId('wizard-perm-allow-system_audio')).toBeNull();
    expect(screen.queryByTestId('wizard-perm-retry-system_audio')).toBeNull();
    await fireEvent.click(screen.getByTestId('wizard-perm-restart-app'));
    await waitFor(() => expect(s.restartApp).toHaveBeenCalled());
    // 重启前先落盘进度，别把本次引导丢了。
    expect(s.saveProgress).toHaveBeenCalled();
  });

  it('被拒才退化为打开系统设置，并提示去系统设置打开', async () => {
    const { s, setPerms } = fakeServices();
    setPerms([
      perm('system_audio', 'granted'),
      perm('microphone', 'denied'),
    ]);
    mount(s);
    await start();
    await fireEvent.click(await screen.findByTestId('wizard-perm-allow-microphone'));
    expect(s.authorize).toHaveBeenCalledWith('microphone');
    await waitFor(() => expect(s.openSystemSettings).toHaveBeenCalledWith('microphone'));
    expect(screen.getByTestId('wizard-perm-denied-microphone')).toBeInTheDocument();
  });

  it('请求后仍无法判定（retry）：也打开系统设置，点击不静默', async () => {
    const { s, setPerms } = fakeServices();
    setPerms([
      perm('system_audio', 'not_determined'),
      perm('microphone', 'granted'),
    ]);
    mount(s);
    await start();
    await fireEvent.click(await screen.findByTestId('wizard-perm-allow-system_audio'));
    expect(s.authorize).toHaveBeenCalledWith('system_audio');
    await waitFor(() => expect(s.openSystemSettings).toHaveBeenCalledWith('system_audio'));
    // 只是打开了设置页，并没有假装授权成功；行内仍是「需处理」。
    expect(screen.getByTestId('wizard-perm-status-system_audio')).toHaveTextContent('需处理');
    expect(screen.queryByTestId('wizard-perm-restart')).toBeNull();
  });

  it('收到 perm_changed 后自动复查并刷新两行，无需手动点「再试」；系统声音按 WA-5 提示重启', async () => {
    const { s, setPerms, firePermChanged } = fakeServices();
    setPerms([
      perm('system_audio', 'not_determined'),
      perm('microphone', 'not_determined'),
    ]);
    mount(s);
    await start();
    await screen.findByTestId('wizard-perm-system_audio');
    const before = s.getPerms.mock.calls.length;
    setPerms([
      perm('system_audio', 'granted'),
      perm('microphone', 'granted'),
    ]);
    firePermChanged('system_audio', 'granted');
    await waitFor(() => expect(s.getPerms.mock.calls.length).toBeGreaterThan(before), { timeout: 2000 });
    await waitFor(() => expect(screen.getByTestId('wizard-perm-system_audio')).toHaveAttribute('data-state', 'granted'));
    expect(screen.getByTestId('wizard-perm-microphone')).toHaveAttribute('data-state', 'granted');
    expect(await screen.findByTestId('wizard-perm-restart')).toHaveTextContent('授权后要重启同传箱');
  });

  it('perm_changed 收到非向导权限（如 input_monitoring）不触发复查', async () => {
    const { s, setPerms, firePermChanged } = fakeServices();
    setPerms([
      perm('system_audio', 'granted'),
      perm('microphone', 'granted'),
    ]);
    mount(s);
    await start();
    const before = s.getPerms.mock.calls.length;
    firePermChanged('input_monitoring' as PermKind, 'granted');
    await new Promise((r) => setTimeout(r, 400));
    expect(s.getPerms.mock.calls.length).toBe(before);
  });

  it('模型下载失败：三个动作上方写明「下载 / 重试 / 换镜像」的区别', async () => {
    const failed = {
      ...modelRow('corrupt'),
      job: {
        state: 'failed',
        done_bytes: 0,
        total_bytes: 1,
        mirror: null,
        failure: { kind: 'download', short_bytes: null, message: '网络中断' },
      },
    } as ModelRows[number];
    mount(fakeServices().s, modelsSupplyOf(vi.fn(async () => [failed])));
    await start();
    const card = await screen.findByTestId('wizard-model');
    expect(card).toHaveAttribute('data-state', 'failed');
    expect(card).toHaveTextContent('已自动试过 2 个下载源。检查网络后重试，或换一个源。');
    expect(screen.getByTestId('wizard-model-download')).toBeInTheDocument();
    expect(screen.getByTestId('wizard-model-retry')).toBeInTheDocument();
    expect(screen.getByTestId('wizard-model-mirror')).toBeInTheDocument();
  });

  it('组合为 custom 时「稍后」分支的下载按钮写「改用最小组合下载」，并真的写最小组合', async () => {
    const setPlan = vi.fn(async () => {});
    const supply = { ...modelsSupplyOf(vi.fn(async () => [] as ModelRows)), setPlan };
    const { s } = fakeServices({
      packStatus: vi.fn(async () => ({ pack: 'minimal' as const, plan: 'custom' as const, coreReady: false })),
    });
    mount(s, supply as unknown as ModelsServices);
    await start();
    await fireEvent.click(await screen.findByTestId('wizard-model-later-action'));
    const download = await screen.findByTestId('wizard-model-download');
    expect(download).toHaveTextContent('改用最小组合下载');
    await fireEvent.click(download);
    await waitFor(() => expect(setPlan).toHaveBeenCalledWith('minimal'));
  });

  it('权限步的系统声音说明与隐私说明用正文色 ink-2，不用 ink-3', async () => {
    mount(fakeServices().s);
    await start();
    const nameHint = screen.getByTestId('wizard-perm-sys-note');
    expect(nameHint).toHaveTextContent(
      '系统音频录制权限，macOS 可能显示在「屏幕录制」页；只录声音，不录画面',
    );
    const privacy = screen.getByTestId('wizard-perm-privacy');
    for (const el of [nameHint, privacy]) {
      expect(el).toHaveClass('text-[var(--ink-2)]');
      expect(el).not.toHaveClass('text-[var(--ink-3)]');
    }
  });

  it('最小包有暂停任务（job.state=cancelled + 已下载字节）：显示暂停态与「继续」，不回到选择组合', async () => {
    const paused = {
      ...modelRow('missing'),
      job: { state: 'cancelled', done_bytes: 1024, total_bytes: 4096, mirror: null, failure: null },
    } as ModelRows[number];
    const download = vi.fn(async () => [paused]);
    const supply = modelsSupplyOf(vi.fn(async () => [paused]), download);
    const { s } = fakeServices({
      packStatus: vi.fn(async () => ({ pack: 'minimal' as const, plan: 'minimal' as const, coreReady: false })),
    });
    mount(s, supply);
    await start();
    const card = await screen.findByTestId('wizard-model');
    await waitFor(() => expect(card).toHaveAttribute('data-state', 'paused'));
    expect(card).toHaveTextContent('已暂停');
    const resume = screen.getByTestId('wizard-model-resume');
    expect(resume).toHaveTextContent('继续');
    const before = download.mock.calls.length;
    await fireEvent.click(resume);
    expect(download.mock.calls.length).toBe(before + 1);
  });

  it('虚拟麦未装：四态文案 + 安装步骤与动作，写「下载并安装」，不阻塞下一步', async () => {
    const { s } = fakeServices({ virtualMicStatus: vi.fn(async () => vmic()) });
    mount(s);
    await start();
    const card = await screen.findByTestId('wizard-vmic');
    expect(card).toHaveAttribute('data-state', 'not_installed');
    expect(screen.getByTestId('vmic-state')).toHaveTextContent('还没装好同传箱麦克风');
    expect(screen.getByTestId('vmic-steps')).toBeInTheDocument();
    expect(screen.getByTestId('vmic-install')).toHaveTextContent('去安装');
    expect(screen.getByTestId('wizard-next')).toBeEnabled();
    await fireEvent.click(screen.getByTestId('vmic-install'));
    expect(s.openVmicInstaller).toHaveBeenCalled();
    expect(await screen.findByTestId('wizard-vmic-after-install')).toBeInTheDocument();
  });

  it('虚拟麦已就绪：写设备名与选麦指引 +「打开系统声音设置」，不是「去安装」', async () => {
    const { s } = fakeServices({
      virtualMicStatus: vi.fn(async () =>
        vmic({ state: 'ready', device_id: 'bh', device_name: 'BlackHole 2ch', steps: [], needs_admin: false }),
      ),
    });
    mount(s);
    await start();
    const card = await screen.findByTestId('wizard-vmic');
    expect(card).toHaveAttribute('data-state', 'ready');
    expect(screen.getByTestId('vmic-state')).toHaveTextContent('同传箱麦克风 (BlackHole 2ch) 已可用');
    expect(screen.getByTestId('vmic-pick-hint')).toHaveTextContent('在会议软件的麦克风设置里选「BlackHole 2ch」');
    expect(screen.getByTestId('vmic-open-sound')).toHaveTextContent('打开声音设置');
    // spec 04a:14：就绪态固定「设备选择 + 打开声音设置 + 重新检查」，向导第 2 步也不例外。
    expect(screen.getByTestId('vmic-recheck')).toHaveTextContent('重新检查');
    expect(screen.queryByTestId('vmic-install')).toBeNull();
    await fireEvent.click(screen.getByTestId('vmic-open-sound'));
    expect(s.openSoundSettings).toHaveBeenCalled();
  });

  // 视觉走查（2026-12-06）：一次性确认卡只在首次发言/进入设置时出现（spec/ipc/04a 第 14 条）。
  // 引导步还没开过会，提前 ack 会把提醒写死；这里只留就地选麦指引。
  it('虚拟麦就绪且待确认：引导第 2 步不出一次性确认卡，只留就地指引', async () => {
    const { s } = fakeServices({
      virtualMicStatus: vi.fn(async () =>
        vmic({ state: 'ready', device_id: 'bh', device_name: 'BlackHole 2ch', steps: [], needs_admin: false, confirmation_pending: true }),
      ),
    });
    mount(s);
    await start();
    await screen.findByTestId('wizard-vmic');
    expect(screen.queryByTestId('vmic-confirm-card')).toBeNull();
    expect(screen.getByTestId('vmic-pick-hint')).toHaveTextContent('在会议软件的麦克风设置里选「BlackHole 2ch」');
  });

  it('文案不出现虚拟声卡 / 驱动 / pkg，也不写「已接通」', async () => {
    const { s } = fakeServices({ virtualMicStatus: vi.fn(async () => vmic()) });
    mount(s);
    await start();
    await screen.findByTestId('wizard-vmic');
    const body = screen.getByTestId('wizard-step-2').textContent ?? '';
    expect(body).toContain('还没装好同传箱麦克风');
    for (const word of ['虚拟声卡', '驱动', 'pkg', '已接通', 'BlackHole 2ch']) expect(body).not.toContain(word);
  });

  // N-1149 / 引导 §六 / 帧卡 L5-02：模型块只在未就绪时出现；就绪时整块不出现、不写「已准备好」。
  it('模型已就绪：整块不出现，也不写「已准备好」', async () => {
    const statusSpy = vi.fn(async () => [modelRow('ready')]);
    const { s } = fakeServices();
    mount(s, modelsSupplyOf(statusSpy));
    await start();
    await waitFor(() => expect(statusSpy).toHaveBeenCalled());
    expect(screen.queryByTestId('wizard-model')).toBeNull();
    expect(screen.getByTestId('wizard-step-2').textContent).not.toContain('语音模型');
    expect(screen.getByTestId('wizard-next')).toBeEnabled();
  });

  it('模型缺失：就地出现选择块（无进度、无体积、不自动下载），不阻塞下一步', async () => {
    const statusSpy = vi.fn(async () => [modelRow('missing')]);
    const download = vi.fn(async () => [modelRow('missing')]);
    const { s } = fakeServices();
    // 进入本步只读清单，不自动开始下载（最小包在用户确认前零网络，工单 07）。
    mount(s, modelsSupplyOf(statusSpy, download));
    await start();
    const card = await screen.findByTestId('wizard-model');
    expect(card).toHaveAttribute('data-state', 'choose');
    expect(card).toHaveTextContent('语音模型');
    expect(card).toHaveTextContent('选择要准备的语音模型');
    expect(card.textContent).not.toContain('%');
    expect(download).not.toHaveBeenCalled();
    expect(screen.getByTestId('wizard-next')).toBeEnabled();
  });

  // N-1150 / 帧卡 L5-02 / WA-10：失败态三动作与完成页同一套，下载走同一下载入口。
  it('模型下载失败：失败态给「下载 / 重试 / 换镜像」，下载走与完成页同一入口', async () => {
    const failedRow = {
      id: 'm1',
      name: '语音模型',
      size_bytes: 1,
      status: 'missing',
      note: '语音模型',
      in_plan: true,
      source: 'download',
      job: { state: 'failed', done_bytes: 0, total_bytes: 1, mirror: null, failure: { kind: 'download', short_bytes: null, message: '下载失败' } },
    } as ModelRows[number];
    const download = vi.fn(async () => [failedRow] as ModelRows);
    const statusSpy = vi.fn(async () => [failedRow]);
    const { s } = fakeServices();
    mount(s, modelsSupplyOf(statusSpy, download));
    await start();
    const card = await screen.findByTestId('wizard-model');
    expect(card).toHaveAttribute('data-state', 'failed');
    expect(screen.getByTestId('wizard-model-download')).toHaveTextContent('下载');
    expect(screen.getByTestId('wizard-model-retry')).toHaveTextContent('重试');
    expect(screen.getByTestId('wizard-model-mirror')).toHaveTextContent('换镜像');
    await fireEvent.click(screen.getByTestId('wizard-model-download'));
    expect(download).toHaveBeenCalledWith([], false);
    expect(screen.getByTestId('wizard-next')).toBeEnabled();
  });
});

describe('翻译服务步（Key 三阶段）', () => {
  it('Key 满 8 位自动验证，通过后显示「✓ 验证通过」并可下一步；Key 不落盘', async () => {
    const { s } = fakeServices();
    mount(s);
    await toStep3();
    await fireEvent.click(screen.getByTestId('wizard-tr-cloud'));
    await fireEvent.input(screen.getByTestId('wizard-key-input'), { target: { value: 'sk-test-0001' } });
    expect(await screen.findByText('✓ 验证通过', {}, { timeout: 2000 })).toBeInTheDocument();
    expect(s.testAi).toHaveBeenCalledWith({
      choice: 'cloud',
      provider: 'openai',
      apiKey: 'sk-test-0001',
      baseUrl: 'https://api.deepseek.com/v1/',
      model: 'deepseek-chat',
    });
    expect(screen.getByTestId('wizard-next')).toBeEnabled();
    await fireEvent.click(screen.getByTestId('wizard-next'));
    await expectStep('4');
    expect(JSON.stringify(s.saveProgress.mock.calls)).not.toContain('sk-test-0001');
  });

  it('Key 被拒绝显示「这个 Key 不对」，下一步保持禁用', async () => {
    const { s } = fakeServices({
      testAi: vi.fn(async (): Promise<AiTestOutcome> => ({ stage: 'auth', ok: false, translated_nonempty: false, message: 'x' })),
    });
    mount(s);
    await toStep3();
    await fireEvent.click(screen.getByTestId('wizard-tr-cloud'));
    await fireEvent.input(screen.getByTestId('wizard-key-input'), { target: { value: 'sk-wrong-0002' } });
    expect(await screen.findByText('验证失败：这个 Key 不对，请检查后重新粘贴', {}, { timeout: 2000 })).toBeInTheDocument();
    expect(screen.getByTestId('wizard-next')).toBeDisabled();
  });

  it('失败 →「重试」→ 成功：复用同一 Key / 地址 / 模型，通过后可下一步（P2-2）', async () => {
    let calls = 0;
    const testAi = vi.fn(async (): Promise<AiTestOutcome> =>
      calls++ === 0
        ? { stage: 'auth', ok: false, translated_nonempty: false, message: 'x' }
        : { stage: 'translate', ok: true, translated_nonempty: true },
    );
    const { s } = fakeServices({ testAi });
    mount(s);
    await toStep3();
    await fireEvent.click(screen.getByTestId('wizard-tr-cloud'));
    await fireEvent.input(screen.getByTestId('wizard-key-input'), { target: { value: 'sk-retry-0001' } });
    expect(await screen.findByText('验证失败：这个 Key 不对，请检查后重新粘贴', {}, { timeout: 2000 })).toBeInTheDocument();
    expect(screen.getByTestId('wizard-next')).toBeDisabled();

    await fireEvent.click(screen.getByTestId('wizard-key-retry'));
    expect(await screen.findByText('✓ 验证通过', {}, { timeout: 2000 })).toBeInTheDocument();
    expect(testAi).toHaveBeenCalledTimes(2);
    expect(testAi).toHaveBeenLastCalledWith({
      choice: 'cloud',
      provider: 'openai',
      apiKey: 'sk-retry-0001',
      baseUrl: 'https://api.deepseek.com/v1/',
      model: 'deepseek-chat',
    });
    expect(screen.getByTestId('wizard-next')).toBeEnabled();
  });
});

describe('完成页四分支与关窗轻提示（票 37）', () => {
  type ModelRows = Awaited<ReturnType<ModelsServices['status']>>;
  const modelRow = (status: ModelRows[number]['status']): ModelRows[number] =>
    ({ id: 'm1', name: '语音模型', size_bytes: 1, status, note: '语音模型', in_plan: true, source: 'download', job: null }) as ModelRows[number];
  const modelsSupplyOf = (status: () => Promise<ModelRows>, download: Mock = vi.fn(async () => [])): ModelsServices =>
    ({
      status,
      verify: vi.fn(async () => []),
      repair: vi.fn(async () => []),
      download,
      cancel: vi.fn(async () => {}),
      remove: vi.fn(async () => []),
      pack: vi.fn(async () => ({ pack: 'minimal' as const, plan: 'minimal' as const, diskFreeBytes: null })),
      leftovers: vi.fn(async () => ({ totalBytes: 0, items: [] })),
      deleteLeftover: vi.fn(async () => ({ freedBytes: 0, totalBytes: 0, items: [] })),
      onProgress: vi.fn(async () => () => {}),
    }) as unknown as ModelsServices;
  // PERM-4 之后第 2 步不允许在系统声音未授权时继续；用「上次已走完、权限后来被收回」的续走落点
  // 直接回到完成页，继续守完成页自己的缺口呈现。
  const deniedSys = () =>
    fakeServices({
      getPerms: vi.fn(async (): Promise<PermEntry[]> => [
        perm('system_audio', 'denied'),
        perm('microphone', 'granted'),
      ]),
      loadPersisted: vi.fn(async () =>
        persisted({ step: 3, done: false, ai_choice: 'system_mt', flow_finished: true, guided: false }),
      ),
    });

  it('四项全通 + 虚拟麦已装：可以开会了，无缺失行、无装机建议；旧 7 步内容不出现', async () => {
    mount(fakeServices().s);
    await toCompletion();
    expect(screen.getByTestId('wizard-verdict-ready')).toHaveTextContent('可以开会了');
    expect(screen.queryByTestId('wizard-missing')).toBeNull();
    expect(screen.queryByTestId('wizard-vmic-hint')).toBeNull();
    expect(screen.queryByTestId('wizard-vmic-suggest')).toBeNull();
    expect(screen.queryByTestId('wizard-vmic-install')).toBeNull();
    const body = screen.getByTestId('wizard-completion').textContent ?? '';
    for (const old of ['状态与诊断', '检查依据', '看一段示例字幕', '重新安装同传箱', '还差一步']) expect(body).not.toContain(old);
  });

  it('仅虚拟麦未装：还差一步 · 只差会前装麦克风 + 会前建议 + 就地「去安装」；能力提示不再重复一行', async () => {
    const { s } = fakeServices({ virtualMicStatus: vi.fn(async () => vmic()) });
    mount(s);
    await toCompletion();
    expect(screen.getByTestId('wizard-verdict-ready')).toHaveTextContent('还差一步 · 只差会前装麦克风');
    expect(screen.queryByTestId('wizard-vmic-hint')).toBeNull();
    expect(screen.getByTestId('wizard-vmic-suggest')).toHaveTextContent('建议现在把同传箱麦克风装好');
    await fireEvent.click(screen.getByTestId('wizard-vmic-install'));
    expect(s.openVmicInstaller).toHaveBeenCalled();
  });

  it('驱动已在盘、系统未加载：结论写重启后再检查，只给「重新检查」，点击重新读虚拟麦状态', async () => {
    const { s } = fakeServices({ virtualMicStatus: vi.fn(async () => vmic({ state: 'driver_on_disk_not_visible' })) });
    mount(s);
    await toCompletion();
    expect(screen.getByTestId('wizard-verdict-ready')).toHaveTextContent('还差一步 · 重启电脑后再检查麦克风');
    expect(screen.queryByTestId('wizard-vmic-install')).toBeNull();
    expect(screen.queryByTestId('wizard-vmic-suggest')).toBeNull();
    expect(screen.getByTestId('wizard-vmic-recheck')).toHaveTextContent('重新检查');
    const before = s.virtualMicStatus.mock.calls.length;
    await fireEvent.click(screen.getByTestId('wizard-vmic-recheck'));
    await waitFor(() => expect(s.virtualMicStatus.mock.calls.length).toBeGreaterThan(before));
  });

  it('设备读取失败：结论写「麦克风状态待确认」，不冒充未安装，只给「重新检查」', async () => {
    const { s } = fakeServices({ virtualMicStatus: vi.fn(async () => vmic({ state: 'read_failed' })) });
    mount(s);
    await toCompletion();
    expect(screen.getByTestId('wizard-verdict-ready')).toHaveTextContent('麦克风状态待确认');
    expect(screen.queryByTestId('wizard-vmic-install')).toBeNull();
    expect(screen.queryByTestId('wizard-vmic-suggest')).toBeNull();
    expect(screen.queryByTestId('wizard-vmic-hint')).toBeNull();
    expect(screen.getByTestId('wizard-vmic-recheck')).toBeInTheDocument();
    const before = s.virtualMicStatus.mock.calls.length;
    await fireEvent.click(screen.getByTestId('wizard-vmic-recheck'));
    await waitFor(() => expect(s.virtualMicStatus.mock.calls.length).toBeGreaterThan(before));
  });

  it('虚拟麦状态读不到（null）：不声称未装，也不给安装 / 重启 / 待确认动作', async () => {
    const { s } = fakeServices({ virtualMicStatus: vi.fn(async () => Promise.reject(new Error('read failed'))) });
    mount(s);
    await toCompletion();
    expect(screen.getByTestId('wizard-verdict-ready')).toHaveTextContent('可以开会了');
    expect(screen.queryByTestId('wizard-vmic-install')).toBeNull();
    expect(screen.queryByTestId('wizard-vmic-suggest')).toBeNull();
    expect(screen.queryByTestId('wizard-vmic-hint')).toBeNull();
    expect(screen.queryByTestId('wizard-vmic-recheck')).toBeNull();
  });

  it('地基缺失：还差一步 + 缺失行 + 去授权；点它触发一次系统授权请求', async () => {
    const { s } = deniedSys();
    mount(s);
    await screen.findByTestId('wizard-completion');
    await waitFor(() => expect(screen.getByTestId('wizard-verdict-todo')).toHaveTextContent('还差 1 项设置'));
    expect(screen.queryByTestId('wizard-verdict-ready')).toBeNull();
    expect(screen.getByTestId('wizard-missing-system_audio')).toHaveTextContent('字幕还要授权才能用');
    expect(screen.getByTestId('wizard-fix-system_audio')).toHaveTextContent('去授权');
    expect(screen.queryByTestId('wizard-vmic-suggest')).toBeNull();
    await fireEvent.click(screen.getByTestId('wizard-fix-system_audio'));
    expect(s.authorize).toHaveBeenCalledWith('system_audio');
  });

  it('地基缺失 + 虚拟麦未装：能力行在，但不出现会前建议', async () => {
    const { s } = deniedSys();
    s.virtualMicStatus.mockResolvedValue(vmic());
    mount(s);
    await screen.findByTestId('wizard-completion');
    await waitFor(() => expect(screen.getByTestId('wizard-vmic-hint')).toBeInTheDocument());
    expect(screen.getByTestId('wizard-verdict-todo')).toBeInTheDocument();
    expect(screen.queryByTestId('wizard-vmic-suggest')).toBeNull();
  });

  it('模型缺失：三动作「下载 / 重试 / 换镜像」，不出现「重新安装同传箱」', async () => {
    // 进入完成页后控制器的「必需模型备齐」会自动起一次后台补下（§六）；补下中的清单仍是未就绪。
    const download = vi.fn(async () => [modelRow('downloading')] as ModelRows);
    const statusSpy = vi.fn(async () => [modelRow('missing')]);
    const supply = modelsSupplyOf(statusSpy, download);
    mount(fakeServices().s, supply);
    await toCompletion();
    await waitFor(() => expect(screen.getByTestId('wizard-verdict-todo')).toBeInTheDocument());
    expect(screen.getByTestId('wizard-missing-models')).toHaveTextContent('字幕和说话还用不了');
    expect(screen.getByTestId('wizard-model-download')).toHaveTextContent('下载');
    expect(screen.getByTestId('wizard-model-retry')).toHaveTextContent('重试');
    expect(screen.getByTestId('wizard-model-mirror')).toHaveTextContent('换镜像');
    expect(screen.queryByTestId('wizard-fix-models-reinstall')).toBeNull();
    const before = download.mock.calls.length;
    await fireEvent.click(screen.getByTestId('wizard-model-download'));
    expect(download.mock.calls.length).toBe(before + 1);
  });

  it('模型清单读不出来（损坏到无法识别）：写「重新安装同传箱」，同时给「重新检测 / 去设置」可操作出口', async () => {
    const { s } = fakeServices();
    const statusSpy = vi.fn(async (): Promise<ModelRows> => {
      throw new Error('清单损坏');
    });
    const supply = modelsSupplyOf(statusSpy);
    mount(s, supply);
    await toCompletion();
    await waitFor(() => expect(screen.getByTestId('wizard-fix-models-reinstall')).toBeInTheDocument());
    expect(screen.getByTestId('wizard-fix-models-reinstall')).toHaveTextContent('字幕和说话还用不了 · 退出后双击安装包重装');
    expect(screen.queryByTestId('wizard-model-download')).toBeNull();
    const before = statusSpy.mock.calls.length;
    await fireEvent.click(screen.getByTestId('wizard-model-recheck'));
    await waitFor(() => expect(statusSpy.mock.calls.length).toBeGreaterThan(before));
    await fireEvent.click(screen.getByTestId('wizard-model-settings'));
    expect(s.openModelsSettings).toHaveBeenCalled();
  });

  it('自检提醒指向主窗口「全部重测」；去向句与运行默认句都在', async () => {
    mount(fakeServices().s);
    await toCompletion();
    expect(screen.getByTestId('wizard-selftest-hint')).toHaveTextContent('想确认全都能用，去主窗口点「全部重测」');
    expect(screen.getByTestId('wizard-pointer')).toHaveTextContent('软件在菜单栏，点图标就能用');
    expect(screen.getByTestId('wizard-completion')).toHaveTextContent('运行默认开启');
  });

  it('首次 Esc：先给一次「关掉 ≠ 退出」轻提示；「知道了」写标记并关窗', async () => {
    const { s } = fakeServices({ closeHintSeen: vi.fn(async () => false) });
    mount(s);
    await start();
    await fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' });
    expect(await screen.findByTestId('wizard-close-hint')).toHaveTextContent('关掉窗口 ≠ 退出，它还在菜单栏运行');
    expect(s.closeWindow).not.toHaveBeenCalled();
    await fireEvent.click(screen.getByTestId('wizard-close-hint-ok'));
    await waitFor(() => expect(s.markCloseHintSeen).toHaveBeenCalled());
    await waitFor(() => expect(s.closeWindow).toHaveBeenCalled());
    expect(s.closeHintSeen).toHaveBeenCalled();
  });

  it('已看过关窗提示：Esc 直接关，不再出现提示', async () => {
    const { s } = fakeServices({ closeHintSeen: vi.fn(async () => true) });
    mount(s);
    await start();
    await fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' });
    await waitFor(() => expect(s.closeWindow).toHaveBeenCalled());
    expect(screen.queryByTestId('wizard-close-hint')).toBeNull();
  });

  it('写标记失败不打断关闭（下次仍按未看过处理）', async () => {
    const { s } = fakeServices({
      closeHintSeen: vi.fn(async () => false),
      markCloseHintSeen: vi.fn(async () => {
        throw new Error('写失败');
      }),
    });
    mount(s);
    await start();
    await fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' });
    await fireEvent.click(await screen.findByTestId('wizard-close-hint-ok'));
    await waitFor(() => expect(s.closeWindow).toHaveBeenCalled());
  });

  it('系统版本过低不再禁用下一步（E_OS_TOO_OLD 只作启动诊断日志）', async () => {
    const { s } = fakeServices({
      runCheck: vi.fn(async () => ({ outcome: 'os_unsupported' as const, tier: null })),
    });
    mount(s);
    await loaded();
    await waitFor(() => expect(s.runCheck).toHaveBeenCalled());
    expect(screen.queryByTestId('wizard-blocked')).toBeNull();
    expect(screen.getByTestId('wizard-next')).not.toBeDisabled();
  });
});

describe('完成页 D5 分支语义（07 票）', () => {
  const deniedSys = () =>
    fakeServices({
      getPerms: vi.fn(async (): Promise<PermEntry[]> => [
        perm('system_audio', 'denied'),
        perm('microphone', 'granted'),
      ]),
      // PERM-4：系统声音未授权时第 2 步不放行；用续走落点回到完成页测它自己的缺口呈现。
      loadPersisted: vi.fn(async () =>
        persisted({ step: 3, done: false, ai_choice: 'system_mt', flow_finished: true, guided: false }),
      ),
    });
  const localNoModel = () =>
    fakeServices({
      probeLocal: vi.fn(async () => ({ reachable: false, state: 'no_model', models: [], hint: '' })),
    });
  const vmicMissing = () =>
    fakeServices({ virtualMicStatus: vi.fn(async () => vmic()) });

  it('无阻塞（四项地基全通 + 虚拟麦已装）：设置完成 / 可以开会了 / 完成；没有去修与稍后再说', async () => {
    const { s } = fakeServices();
    mount(s);
    await toCompletion();
    expect(screen.getByTestId('wizard-title')).toHaveTextContent('设置完成');
    expect(screen.getByTestId('wizard-verdict-ready')).toHaveTextContent('可以开会了');
    expect(screen.getByTestId('wizard-finish')).toHaveTextContent('完成');
    expect(screen.queryByTestId('wizard-done-fix')).toBeNull();
    expect(screen.queryByTestId('wizard-done-later')).toBeNull();
    expect(screen.queryByTestId('wizard-done-warning')).toBeNull();
    expect(screen.getByTestId('wizard-completion')).not.toHaveTextContent('去开会就行');
    await fireEvent.click(screen.getByTestId('wizard-finish'));
    await waitFor(() => expect(s.closeWindow).toHaveBeenCalled());
  });

  it('PERM-1：只听完成页不欠麦克风——没有麦克风缺口行，结论是「可以开会了」', async () => {
    const { s } = fakeServices({
      getSpeakMode: vi.fn(async () => 'off' as const),
      getPerms: vi.fn(async (): Promise<PermEntry[]> => [
        perm('system_audio', 'granted'),
        // 只听用途下后端不把麦克风算必需；被拒也不该变成完成页缺口。
        perm('microphone', 'denied', false),
      ]),
      loadPersisted: vi.fn(async () =>
        persisted({ step: 3, done: false, ai_choice: 'system_mt', flow_finished: true, guided: false }),
      ),
    });
    mount(s);
    await screen.findByTestId('wizard-completion');
    await waitFor(() => expect(screen.getByTestId('wizard-verdict-ready')).toHaveTextContent('可以开会了'));
    expect(screen.queryByTestId('wizard-missing-microphone')).toBeNull();
    expect(screen.queryByTestId('wizard-verdict-todo')).toBeNull();
    expect(screen.getByTestId('wizard-finish')).toBeInTheDocument();
    expect(s.authorize).not.toHaveBeenCalled();
  });

  it('无阻塞 + 仅虚拟麦未装：设置完成 / 还差一步 · 只差会前装麦克风 / 完成，会前建议与就地去安装都在', async () => {
    const { s } = vmicMissing();
    mount(s);
    await toCompletion();
    expect(screen.getByTestId('wizard-title')).toHaveTextContent('设置完成');
    expect(screen.getByTestId('wizard-verdict-ready')).toHaveTextContent('还差一步 · 只差会前装麦克风');
    expect(screen.getByTestId('wizard-finish')).toHaveTextContent('完成');
    expect(screen.queryByTestId('wizard-done-fix')).toBeNull();
    expect(screen.queryByTestId('wizard-done-later')).toBeNull();
    expect(screen.queryByTestId('wizard-vmic-hint')).toBeNull();
    expect(screen.getByTestId('wizard-vmic-suggest')).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('wizard-vmic-install'));
    expect(s.openVmicInstaller).toHaveBeenCalled();
  });

  it('有阻塞：还差一步 / 去修 / 稍后再说 + 固定句；去修只聚焦第一处缺项，不代劳、不关窗', async () => {
    const { s } = deniedSys();
    mount(s);
    await screen.findByTestId('wizard-completion');
    // 票 22 去重：页标题统一「设置完成」，阻塞结论只在状态条说一次。
    await waitFor(() => expect(screen.getByTestId('wizard-verdict-todo')).toHaveTextContent('还差 1 项设置'));
    expect(screen.getByTestId('wizard-title')).toHaveTextContent('设置完成');
    expect(screen.getByTestId('wizard-done-fix')).toHaveTextContent('去修');
    expect(screen.getByTestId('wizard-done-later')).toHaveTextContent('稍后再说');
    expect(screen.queryByTestId('wizard-done-warning')).toBeNull();
    expect(screen.queryByTestId('wizard-finish')).toBeNull();

    const firstRow = screen.getByTestId('wizard-missing-system_audio');
    expect(firstRow).toHaveAttribute('tabindex', '-1');
    await fireEvent.click(screen.getByTestId('wizard-done-fix'));
    expect(document.activeElement).toBe(firstRow);
    expect(s.closeWindow).not.toHaveBeenCalled();
    expect(s.authorize).not.toHaveBeenCalled();

    await fireEvent.click(screen.getByTestId('wizard-done-later'));
    await waitFor(() => expect(s.closeWindow).toHaveBeenCalled());
    expect(s.saveProgress).toHaveBeenCalledWith(expect.objectContaining({ done: false }));
  });

  it('本机 AI 未就绪按翻译地基缺失进入有阻塞分支：去修聚焦本行，稍后再说离开', async () => {
    const { s } = localNoModel();
    mount(s);
    await toCompletion();
    // 票 22 去重：页标题统一「设置完成」，阻塞结论只在状态条说一次。
    expect(screen.getByTestId('wizard-title')).toHaveTextContent('设置完成');
    expect(screen.getByTestId('wizard-verdict-todo')).toHaveTextContent('还差 1 项设置');
    expect(screen.getByTestId('wizard-done-fix')).toHaveTextContent('去修');
    expect(screen.getByTestId('wizard-done-later')).toHaveTextContent('稍后再说');
    expect(screen.queryByTestId('wizard-done-warning')).toBeNull();
    expect(screen.queryByTestId('wizard-finish')).toBeNull();
    expect(screen.getByTestId('wizard-missing-translate-local')).toHaveTextContent('本机 AI 还没有可用模型');
    expect(screen.getByTestId('wizard-local-later')).toHaveTextContent('也可以稍后再说，之后在设置里补上。');

    const firstRow = screen.getByTestId('wizard-missing-translate');
    await fireEvent.click(screen.getByTestId('wizard-done-fix'));
    expect(document.activeElement).toBe(firstRow);
    expect(s.closeWindow).not.toHaveBeenCalled();

    await fireEvent.click(screen.getByTestId('wizard-done-later'));
    await waitFor(() => expect(s.closeWindow).toHaveBeenCalled());
  });

  it('跳过翻译步（稍后再填）后再离开：进度停在真实到达的「第 3 步，共 4 步」，不是 4/4', async () => {
    mount(fakeServices().s);
    await toStep3();
    await fireEvent.click(screen.getByTestId('wizard-tr-later'));
    await screen.findByTestId('wizard-completion');
    expect(screen.getByTestId('wizard-progress')).toHaveTextContent('第 3 步，共 4 步');
    expect(screen.getByTestId('wizard-progress')).not.toHaveTextContent('4/4');
  });
});

describe('配置真值（票 07）', () => {
  const cfgWith = (over: Record<string, unknown> = {}) => ({
    lang: { mine: 'zh', peer: 'en', per_sentence: false },
    llm: {
      backends: { openai: { kind: 'openai_compat', base_url: 'https://custom/v1/', model: 'custom-model', api_key: '' } },
      tasks: { translate: { mode: 'cloud', primary: 'openai', fallback: 'deepseek' } },
    },
    ...over,
  });

  it('本机 AI 点下一步：与设置页同源落盘并等待结果（P1-1）', async () => {
    const { s } = fakeServices();
    mount(s);
    await toStep3();
    await fireEvent.click(screen.getByTestId('wizard-tr-local'));
    await waitFor(() => expect(s.probeLocal).toHaveBeenCalledWith('ollama', null));
    await fireEvent.click(screen.getByTestId('wizard-next'));
    await waitFor(() => expect(s.commitTranslation).toHaveBeenCalledWith({ choice: 'local', provider: 'ollama', apiKey: '' }));
    await expectStep('4');
  });

  it('完成页「现在用」按方向 scheme 反解，与运行时选路一致（不被旧云端文字配置带偏）', async () => {
    const { s } = fakeServices({
      loadConfig: vi.fn(async () => ({
        lang: { mine: 'zh', peer: 'en', per_sentence: false },
        llm: {
          backends: {
            openai: { kind: 'openai_compat', base_url: 'https://x/v1/', model: 'm', api_key: '********' },
            ollama: { kind: 'ollama', base_url: 'http://127.0.0.1:11434/', model: 'qwen3:4b', api_key: '' },
          },
          tasks: { translate: { mode: 'cloud', primary: 'openai', fallback: null } },
          local: { primary: 'ollama', system_mt_fallback: true },
        },
        link: { listen: { scheme: 'local' }, speak: { scheme: 'local' } },
      })),
    });
    mount(s);
    await toCompletion();
    // 运行时 scheme=local 只读 llm.local.primary（Ollama）；旧 llm.tasks.translate 的 OpenAI 配置不得冒充「现在用」。
    expect(screen.getByTestId('wizard-current-translate')).toHaveTextContent('现在用：Ollama（本机）');
  });

  it('完成页「现在用」：默认本机 scheme 但 llm.local.primary 为空（未配置）仍写「还没设置」', async () => {
    const { s } = fakeServices({
      loadConfig: vi.fn(async () =>
        cfgWith({
          llm: {
            backends: {},
            tasks: { translate: { mode: 'cloud', primary: '', fallback: null } },
            local: { primary: '', system_mt_fallback: true },
          },
          link: { listen: { scheme: 'local' }, speak: { scheme: 'local' } },
        }),
      ),
    });
    mount(s);
    await toStep3();
    await fireEvent.click(screen.getByTestId('wizard-tr-later'));
    await screen.findByTestId('wizard-completion');
    expect(screen.getByTestId('wizard-current-translate')).toHaveTextContent('现在用：还没设置');
  });

  it('本机 AI 探测未通过仍收敛方向 scheme（不伪造后端，但撤销旧云端路线）（P1-2）', async () => {
    const { s } = fakeServices({
      probeLocal: vi.fn(async () => ({ reachable: false, state: 'no_model', models: [], hint: '' })),
    });
    mount(s);
    await toStep3();
    await fireEvent.click(screen.getByTestId('wizard-tr-local'));
    await waitFor(() => expect(s.probeLocal).toHaveBeenCalled());
    await fireEvent.click(screen.getByTestId('wizard-next'));
    await waitFor(() =>
      expect(s.commitTranslation).toHaveBeenCalledWith({
        choice: 'local',
        provider: 'ollama',
        apiKey: '',
        applySchemesOnly: true,
      }),
    );
    await expectStep('4');
  });

  it('云端中断恢复：已保存 Key 显示掩码说明、已测试态恢复，下一步不再灰（P1-2）', async () => {
    localStorage.setItem(
      'ptt.wizard.key_proof',
      JSON.stringify({ provider: 'openai', fingerprint: keyFingerprint('openai', '********') }),
    );
    const { s } = fakeServices({
      loadPersisted: vi.fn(async () => persisted({ step: 3, ai_choice: 'cloud', done_steps: ['ai'] })),
      loadConfig: vi.fn(async () =>
        cfgWith({
          llm: {
            backends: { openai: { kind: 'openai_compat', base_url: 'https://custom/v1/', model: 'm', api_key: '********' } },
            tasks: { translate: { mode: 'cloud', primary: 'openai', fallback: 'deepseek' } },
          },
        }),
      ),
    });
    mount(s);
    await expectStep('3');
    await fireEvent.click(screen.getByTestId('wizard-tr-cloud'));
    expect(await screen.findByTestId('wizard-key-status')).toHaveTextContent('✓ 验证通过');
    await waitFor(() => expect(screen.getByTestId('wizard-next')).not.toBeDisabled());
    expect(s.testAi).not.toHaveBeenCalled();
  });

  it('已保存 Key 的指纹变了：旧「已验证」失效并自动重测', async () => {
    localStorage.setItem(
      'ptt.wizard.key_proof',
      JSON.stringify({ provider: 'openai', fingerprint: keyFingerprint('openai', 'old-key') }),
    );
    const testAi = vi.fn(async (): Promise<AiTestOutcome> => ok());
    const { s } = fakeServices({
      loadPersisted: vi.fn(async () => persisted({ step: 3, ai_choice: 'cloud', done_steps: ['ai'] })),
      loadConfig: vi.fn(async () =>
        cfgWith({
          llm: {
            backends: { openai: { kind: 'openai_compat', base_url: 'https://custom/v1/', model: 'm', api_key: 'new-key' } },
            tasks: { translate: { mode: 'cloud', primary: 'openai', fallback: 'deepseek' } },
          },
        }),
      ),
      testAi,
    });
    mount(s);
    await expectStep('3');
    await fireEvent.click(screen.getByTestId('wizard-tr-cloud'));
    await waitFor(() => expect(testAi).toHaveBeenCalledWith(expect.objectContaining({ provider: 'openai', apiKey: '' })));
  });

  it('第 3 步按真实配置初始化地址/模型，不回到预设（P1-3）', async () => {
    const { s } = fakeServices({
      loadPersisted: vi.fn(async () => persisted({ step: 3, ai_choice: 'cloud' })),
      loadConfig: vi.fn(async () => cfgWith()),
    });
    mount(s);
    await expectStep('3');
    await fireEvent.click(screen.getByTestId('wizard-tr-cloud'));
    expect(screen.getByTestId('wizard-provider')).toHaveValue('openai');
    expect(screen.getByTestId('wizard-base-url')).toHaveValue('https://custom/v1/');
    expect(screen.getByTestId('wizard-model')).toHaveValue('custom-model');
  });

  it('完成页页内补齐缺口后重算并落盘最新 done（P1-4）', async () => {
    let ready = false;
    const { s } = fakeServices({
      probeLocal: vi.fn(async () =>
        ready
          ? { reachable: true, state: 'ready', models: [{ name: 'qwen3:4b' }], hint: '' }
          : { reachable: false, state: 'no_model', models: [], hint: '' },
      ),
    });
    mount(s);
    await toStep3();
    await fireEvent.click(screen.getByTestId('wizard-tr-local'));
    await fireEvent.click(screen.getByTestId('wizard-next'));
    await expectStep('4');
    await fireEvent.click(screen.getByTestId('wizard-next'));
    await screen.findByTestId('wizard-completion');
    await waitFor(() => expect(screen.getByTestId('wizard-verdict-todo')).toBeInTheDocument());
    ready = true;
    await fireEvent.click(screen.getByTestId('wizard-fix-translate-local-recheck'));
    await waitFor(() => expect(screen.getByTestId('wizard-verdict-ready')).toBeInTheDocument());
    await waitFor(() =>
      expect(s.saveProgress).toHaveBeenCalledWith(expect.objectContaining({ done: true, flow_finished: true })),
    );
  });

  it('系统声音刚授权未重启：完成页不判完成，缺口行给重启动作（P2-1）', async () => {
    const { s, setPerms } = fakeServices();
    setPerms([
      perm('system_audio', 'not_determined'),
      perm('microphone', 'granted'),
    ]);
    mount(s);
    await start();
    setPerms([
      perm('system_audio', 'granted'),
      perm('microphone', 'granted'),
    ]);
    await fireEvent.click(await screen.findByTestId('wizard-perm-allow-system_audio'));
    await screen.findByTestId('wizard-perm-restart');
    await fireEvent.click(screen.getByTestId('wizard-next'));
    await expectStep('3');
    await fireEvent.click(screen.getByTestId('wizard-tr-local'));
    await fireEvent.click(screen.getByTestId('wizard-next'));
    await expectStep('4');
    await fireEvent.click(screen.getByTestId('wizard-next'));
    await screen.findByTestId('wizard-completion');
    expect(screen.getByTestId('wizard-missing-system_audio')).toHaveTextContent('重启同传箱后字幕才可用');
    expect(screen.getByTestId('wizard-fix-system_audio-restart')).toHaveTextContent('重启同传箱');
    expect(screen.queryByTestId('wizard-verdict-ready')).toBeNull();
    await fireEvent.click(screen.getByTestId('wizard-fix-system_audio-restart'));
    await waitFor(() => expect(s.restartApp).toHaveBeenCalled());
    // 重启不是“选择出口”：guided 仍为 false，重开后回到完成页而不是主窗口。
    const last = s.saveProgress.mock.calls.at(-1)?.[0] as Persisted;
    expect(last.flow_finished).toBe(true);
    expect(last.guided).not.toBe(true);
  });

  it('模型清单读不出来：推荐包也显示不可读 + 重新检测，不静默隐藏冒充就绪（P2-6 / 05:25）', async () => {
    const rows = (): never[] => [];
    const supply = {
      status: vi.fn(async () => {
        throw new Error('清单损坏');
      }),
      verify: vi.fn(async () => rows()),
      repair: vi.fn(async () => rows()),
      download: vi.fn(async () => rows()),
      cancel: vi.fn(async () => {}),
      remove: vi.fn(async () => rows()),
      pack: vi.fn(async () => ({ pack: 'minimal' as const, plan: 'minimal' as const, diskFreeBytes: null })),
      leftovers: vi.fn(async () => ({ totalBytes: 0, items: [] })),
      deleteLeftover: vi.fn(async () => ({ freedBytes: 0, totalBytes: 0, items: [] })),
      onProgress: vi.fn(async () => () => {}),
    } as unknown as ModelsServices;
    mount(
      fakeServices({
        packStatus: vi.fn(async () => ({ pack: 'recommended' as const, plan: 'recommended' as const, coreReady: true })),
      }).s,
      supply,
    );
    await start();
    const card = await screen.findByTestId('wizard-model');
    expect(card).toHaveAttribute('data-state', 'unreadable');
    expect(screen.getByTestId('wizard-model-recheck')).toHaveTextContent('重新检测');
    expect(screen.getByTestId('wizard-model')).toHaveTextContent('组件状态读不出来');
  });

  it('已完成的用户重开引导：从欢迎页重看，关窗不把 done 降级（P2-7）', async () => {
    const { s } = fakeServices({
      loadPersisted: vi.fn(async () =>
        persisted({ step: 4, done: true, ai_choice: 'later', done_steps: ['perms', 'ai'] }),
      ),
    });
    mount(s);
    await loaded();
    await expectStep('1');
    await fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' });
    await waitFor(() => expect(s.closeWindow).toHaveBeenCalled());
    const saved = s.saveProgress.mock.calls.at(-1)?.[0] as Persisted;
    expect(saved.done).toBe(true);
  });

  it('选云端后切走：400ms 延迟验证被取消，慢结果不写状态（P2-3）', async () => {
    const { s } = fakeServices();
    mount(s);
    await toStep3();
    await fireEvent.click(screen.getByTestId('wizard-tr-cloud'));
    await fireEvent.input(screen.getByTestId('wizard-key-input'), { target: { value: 'sk-test-0009' } });
    await fireEvent.click(screen.getByTestId('wizard-tr-local'));
    await new Promise((r) => setTimeout(r, 600));
    expect(s.testAi).not.toHaveBeenCalled();
  });

  it('语言保存失败：界面回滚到最后一次成功的语言对，并阻止下一步（P2-4）', async () => {
    const { s } = fakeServices({
      setLanguages: vi.fn(async () => {
        throw new Error('写配置失败');
      }),
    });
    mount(s);
    await toStep4();
    await fireEvent.change(screen.getByTestId('wizard-lang-peer'), { target: { value: 'zh' } });
    await waitFor(() => expect(s.setLanguages).toHaveBeenCalled());
    await waitFor(() => expect(screen.getByTestId('wizard-lang-peer')).toHaveValue('auto'));
    await fireEvent.click(screen.getByTestId('wizard-next'));
    await new Promise((r) => setTimeout(r, 50));
    expect(screen.queryByTestId('wizard-completion')).toBeNull();
  });

  it('改语言对后重查系统翻译语言包状态（P2-8）', async () => {
    const { s } = fakeServices();
    mount(s);
    await toStep3();
    await fireEvent.click(screen.getByTestId('wizard-tr-system-mt'));
    await waitFor(() => expect(s.systemMtStatus).toHaveBeenCalled());
    await fireEvent.click(screen.getByTestId('wizard-next'));
    await expectStep('4');
    const before = s.systemMtStatus.mock.calls.length;
    await fireEvent.change(screen.getByTestId('wizard-lang-peer'), { target: { value: 'zh' } });
    await waitFor(() => expect(s.systemMtStatus.mock.calls.length).toBeGreaterThan(before));
  });

  it('重看引导绝不给语言写配置：显示已有真值，不操作下一步也不补写自动识别', async () => {
    const { s } = fakeServices({
      loadPersisted: vi.fn(async () => persisted({ step: 4, done: true })),
      loadConfig: vi.fn(async () => ({ lang: { mine: 'zh', peer: 'en', per_sentence: false } })),
    });
    mount(s);
    await toStep4();
    expect(screen.getByTestId('wizard-lang-peer')).toHaveValue('en');
    await fireEvent.click(screen.getByTestId('wizard-next'));
    await screen.findByTestId('wizard-completion');
    expect(s.setLanguages).not.toHaveBeenCalled();
  });

  it('显式重置：回到欢迎页并按新装口径写入 per_sentence=true', async () => {
    const { s } = fakeServices({
      loadPersisted: vi.fn(async () => persisted({ step: 4, done: true })),
      openPending: vi.fn(async () => 'wizard/reset'),
    });
    mount(s);
    await waitFor(() => expect(s.setLanguages).toHaveBeenCalledWith({ per_sentence: true }));
    await expectStep('1');
    expect(s.saveProgress).toHaveBeenLastCalledWith(expect.objectContaining({ done: false, step: 1 }));
  });
});

describe('引导交互（14 票）', () => {
  it('换步后焦点移到新步骤标题：读屏能立即播报到了哪一步', async () => {
    mount(fakeServices().s);
    await loaded();
    await fireEvent.click(screen.getByTestId('wizard-next'));
    await expectStep('2');
    const title = screen.getByTestId('wizard-title');
    expect(title).toHaveTextContent('让同传箱听得到、说得上');
    await waitFor(() => expect(title).toHaveFocus());
  });
});

describe('完成页试一试与完成互不阻塞（票 22）', () => {
  it('可用：给「打开主窗口试一试」；点它走主窗口，页脚「完成」仍在并可关窗', async () => {
    const { s } = fakeServices();
    mount(s);
    await toCompletion();
    expect(screen.getByTestId('wizard-try-hint')).toHaveTextContent('点按钮会切到「按住说话」并打开主窗口');
    await fireEvent.click(screen.getByTestId('wizard-try-action'));
    expect(s.openStatusPage).toHaveBeenCalledTimes(1);
    expect(s.openStatusPage).toHaveBeenCalledWith('home?focus=speak');
    // 点「试一试」读一次有效发言模式；完成页的麦克风地基只看权限快照的 required，不再另读。
    expect(s.getSpeakMode).toHaveBeenCalledTimes(1);
    // 已经是按住说话：不重复写配置。
    expect(s.setSpeakMode).not.toHaveBeenCalled();
    expect(screen.getByTestId('wizard-finish')).toHaveTextContent('完成');
    await fireEvent.click(screen.getByTestId('wizard-finish'));
    await waitFor(() => expect(s.closeWindow).toHaveBeenCalled());
  });

  it.each(['off', 'auto'] as const)('发言方式为 %s：先切到按住说话，成功后再打开主窗口', async (mode) => {
    const { s } = fakeServices({ getSpeakMode: vi.fn(async () => mode) });
    mount(s);
    await toCompletion();
    await fireEvent.click(screen.getByTestId('wizard-try-action'));
    await waitFor(() => expect(s.openStatusPage).toHaveBeenCalledTimes(1));
    expect(s.setSpeakMode).toHaveBeenCalledWith('hold');
    expect(s.setSpeakMode.mock.invocationCallOrder[0]!).toBeLessThan(s.openStatusPage.mock.invocationCallOrder[0]!);
  });

  it('完成页的麦克风地基跟当前 required 走：off 时被拒不算缺口，切 hold 后立刻算', async () => {
    const { s, setPerms } = fakeServices({ getSpeakMode: vi.fn(async () => 'off' as const) });
    // 只听用途：麦克风不是必需项，即使被拒也不该挡住完成。
    setPerms([perm('system_audio', 'granted'), perm('microphone', 'denied', false)]);
    // 切到按住说话后，后端 required_perms 会把麦克风标回必需：同一份被拒状态立刻成为缺口。
    s.setSpeakMode.mockImplementation(async () => {
      setPerms([perm('system_audio', 'granted'), perm('microphone', 'denied', true)]);
    });
    mount(s);
    await toCompletion();
    expect(screen.getByTestId('wizard-verdict-ready')).toBeInTheDocument();
    expect(screen.queryByTestId('wizard-missing-microphone')).toBeNull();

    await fireEvent.click(screen.getByTestId('wizard-try-action'));
    await waitFor(() => expect(s.setSpeakMode).toHaveBeenCalledWith('hold'));
    expect(await screen.findByTestId('wizard-verdict-todo')).toBeInTheDocument();
    expect(screen.getByTestId('wizard-missing-microphone')).toBeInTheDocument();
  });

  it('切换发言方式失败：仍打开主窗口，并给一句轻提示', async () => {
    const { s } = fakeServices({
      getSpeakMode: vi.fn(async () => 'off' as const),
      setSpeakMode: vi.fn(async () => {
        throw new Error('写配置失败');
      }),
    });
    mount(s);
    await toCompletion();
    await fireEvent.click(screen.getByTestId('wizard-try-action'));
    await waitFor(() => expect(s.openStatusPage).toHaveBeenCalledTimes(1));
    expect(await screen.findByTestId('wizard-notice')).toHaveTextContent('没能切换发言方式');
  });

  it('读不到发言方式：不改配置，仍打开主窗口', async () => {
    const { s } = fakeServices({
      getSpeakMode: vi.fn(async () => {
        throw new Error('读取失败');
      }),
    });
    mount(s);
    await toCompletion();
    await fireEvent.click(screen.getByTestId('wizard-try-action'));
    await waitFor(() => expect(s.openStatusPage).toHaveBeenCalledTimes(1));
    expect(s.setSpeakMode).not.toHaveBeenCalled();
  });

  it('麦克风缺：试卡收起，缺口行给「去授权」；页脚「去修 / 稍后再说」照常', async () => {
    const { s } = fakeServices({
      getPerms: vi.fn(async (): Promise<PermEntry[]> => [
        perm('system_audio', 'granted'),
        perm('microphone', 'denied'),
      ]),
      loadPersisted: vi.fn(async () => persisted({ step: 3, ai_choice: 'later' })),
    });
    mount(s);
    await resumeToCompletion();
    // 票 31 P2-4：试一试与缺口行重复同一原因/动作时收起试卡，授权由缺口行承担。
    expect(screen.queryByTestId('wizard-try')).toBeNull();
    const gapAction = screen.getByTestId('wizard-fix-microphone');
    expect(gapAction).toHaveTextContent('去授权');
    await fireEvent.click(gapAction);
    expect(s.authorize).toHaveBeenCalledWith('microphone');
    expect(screen.getByTestId('wizard-done-fix')).toBeInTheDocument();
    expect(screen.getByTestId('wizard-done-later')).toBeInTheDocument();
  });

  it('PERM-2：含发言且未授权，完成页缺口行仍可点「去授权」；请求入口在权限步', async () => {
    const { s, setPerms } = fakeServices({
      // 旧值 live 在后端读作 auto；这里以后端已归一的 auto 表示「含发言」。
      getSpeakMode: vi.fn(async () => 'auto' as const),
      loadPersisted: vi.fn(async () => persisted({ step: 3, ai_choice: 'later' })),
    });
    setPerms([
      perm('system_audio', 'granted'),
      perm('microphone', 'not_determined'),
    ]);
    mount(s);
    await resumeToCompletion();
    const row = screen.getByTestId('wizard-missing-microphone');
    expect(row).toHaveTextContent('还差一步：发言需要麦克风');
    // 进入完成页不自动弹系统授权窗；只有用户点「去授权」才请求。
    expect(s.authorize).not.toHaveBeenCalled();
    await fireEvent.click(screen.getByTestId('wizard-fix-microphone'));
    expect(s.authorize).toHaveBeenCalledWith('microphone');
  });

  it('PERM-3：完成页拒绝麦克风后缺口行仍在，旁听侧不欠权限，仍可「稍后再说」离开引导', async () => {
    const { s, setPerms } = fakeServices({
      getSpeakMode: vi.fn(async () => 'hold' as const),
      loadPersisted: vi.fn(async () => persisted({ step: 3, ai_choice: 'later' })),
    });
    setPerms([
      perm('system_audio', 'granted'),
      perm('microphone', 'not_determined'),
    ]);
    mount(s);
    await resumeToCompletion();
    setPerms([
      perm('system_audio', 'granted'),
      perm('microphone', 'denied'),
    ]);
    await fireEvent.click(screen.getByTestId('wizard-fix-microphone'));
    await waitFor(() => expect(s.openSystemSettings).toHaveBeenCalledWith('microphone'));
    // 拒绝不等于卡死：缺口行还在、解释还在，旁听侧没有缺口，出口仍可用。
    expect(screen.getByTestId('wizard-missing-microphone')).toHaveTextContent('还差一步：发言需要麦克风');
    expect(screen.queryByTestId('wizard-missing-system_audio')).toBeNull();
    await fireEvent.click(screen.getByTestId('wizard-done-later'));
    await waitFor(() => expect(s.closeWindow).toHaveBeenCalled());
  });

  it('翻译服务缺：试卡收起，缺口行给「去设置」；页脚「去修 / 稍后再说」照常', async () => {
    const { s } = fakeServices();
    mount(s);
    await toStep3();
    await fireEvent.click(screen.getByTestId('wizard-tr-later'));
    await screen.findByTestId('wizard-completion');
    // 票 31 P2-4：缺口行已有「去设置」，不再重复试卡里的同一句话与动作。
    expect(screen.queryByTestId('wizard-try')).toBeNull();
    const gapAction = screen.getByTestId('wizard-fix-translate');
    expect(gapAction).toHaveTextContent('去设置');
    await fireEvent.click(gapAction);
    expect(s.openTranslateSettings).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId('wizard-done-fix')).toBeInTheDocument();
    expect(screen.getByTestId('wizard-done-later')).toBeInTheDocument();
  });

  it('仅系统声音缺口：试说链路不受影响，试一试卡保留', async () => {
    const { s } = fakeServices({
      getPerms: vi.fn(async (): Promise<PermEntry[]> => [
        perm('system_audio', 'denied'),
        perm('microphone', 'granted'),
      ]),
      // PERM-4：从续走落点进入完成页（上次已走完、系统声音后来被收回）。
      loadPersisted: vi.fn(async () =>
        persisted({ step: 3, done: false, ai_choice: 'system_mt', flow_finished: true, guided: false }),
      ),
    });
    mount(s);
    await screen.findByTestId('wizard-completion');
    await waitFor(() => expect(screen.getByTestId('wizard-try')).toBeInTheDocument());
    expect(screen.getByTestId('wizard-missing-system_audio')).toHaveTextContent('字幕还要授权才能用');
    expect(screen.getByTestId('wizard-try-action')).toHaveTextContent('打开主窗口试一试');
  });
});
