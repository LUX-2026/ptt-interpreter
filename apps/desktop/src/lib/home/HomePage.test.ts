// 首页（票 25，主窗口 §2.5）：只留配置 + 设备状态六组（运行 / 设备 / 听 / 说 / 记 / 语言），
// 同一配置键与面板同源同值（GF-4），设备行显示实际在用，听组有「继续」（WB-11），
// 首页无「上次会议」聚合（UX-12）、无术语表/出口。真实 HomePage + HomeStore，只替换 IPC。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import '@testing-library/jest-dom/vitest';
import { invoke } from '@tauri-apps/api/core';
import type { AudioDevicesDto, CheckItem, TrayState } from '$lib/bindings';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn(), once: vi.fn(), emitTo: vi.fn() }));

import { QuickController } from '$lib/quick/controller.svelte';
import { fakeQuick } from '$lib/quick/testkit';
import trayIdle from '../../../../../tests/fixtures/quick/tray_state.idle.json';
import HostHarness from './HomeHarness.test.svelte';
import { HomeStore } from './home.svelte';
import { fakeHome } from './testkit';
import { SelfTestStore } from '$lib/selftest/store.svelte';
import { checkItem, fakeSelfTest, result } from '$lib/selftest/testkit';

const tray = (over: Record<string, unknown> = {}): TrayState =>
  ({ ...(trayIdle as unknown as TrayState), ai_unconfigured: false, banner: null, speak_mode: 'off', ...over }) as TrayState;

const BASE_CONFIG: Record<string, unknown> = {
  run: { enabled: true },
  subtitle: { enabled: false },
  listen: { enabled: false, voice: false },
  llm: { tasks: { minutes: { enabled: false } } },
  devices: { mic: null, tts_out: null },
  lang: { mine: 'zh', peer: 'en' },
  voice: { fixed_voice: 'default' },
};

const DEVICES: AudioDevicesDto = {
  inputs: [
    { id: 'i1', uid: 'u-i1', name: 'AirPods 麦克风' },
    { id: 'i2', uid: 'u-i2', name: 'MacBook 麦克风' },
  ],
  outputs: [
    { id: 'o1', uid: 'u-o1', name: 'AirPods' },
    { id: 'o2', uid: 'u-o2', name: 'MacBook 扬声器' },
  ],
  auto_selected_output: { id: 'o2', uid: 'u-o2', name: 'MacBook 扬声器' },
  rejected: [],
  self_monitor: { allowed: true, reason: null },
};

async function setup(
  opts: {
    tray?: TrayState;
    config?: Record<string, unknown>;
    devices?: AudioDevicesDto | null;
    unread?: import('$lib/bindings').ListenUnreadSnapshot | null;
    recordState?: import('$lib/bindings').RecordStateDto | null;
    aiConfigured?: boolean | null;
    onboardingGuided?: boolean;
    ui?: Partial<import('$lib/bindings').UiState>;
    vmicBlockedMode?: 'off' | 'hold';
    cloudStatus?: import('$lib/bindings').CloudStatusDto | null;
    sessionRunning?: boolean;
    /** 应用版本；null = 读取失败（一次性提示不写版本戳）。 */
    appVersion?: string | null;
    /** 只在这些用例里挂真实体检行：用于验证首页与检查行之间的去重。 */
    selfTestItems?: CheckItem[];
  } = {},
) {
  const t0 = opts.tray ?? tray();
  const q = fakeQuick({ tray: t0, config: opts.config ?? structuredClone(BASE_CONFIG) });
  const controller = new QuickController(q.api, q.events);
  const h = fakeHome({ devices: opts.devices ?? DEVICES, unread: opts.unread ?? null, recordState: opts.recordState ?? null, ui: opts.ui, vmicBlockedMode: opts.vmicBlockedMode, cloudStatus: opts.cloudStatus ?? null, appVersion: opts.appVersion });
  const home = new HomeStore(h.api, controller);
  const navigate = vi.fn();
  controller.state.applyTray(t0);
  home.applyTray(t0, 'idle');
  const detachHome = await home.attach();
  let selftest: SelfTestStore | null = null;
  let detachSelftest: (() => void) | null = null;
  let selfTestActions: ReturnType<typeof fakeSelfTest>['actions'] | undefined;
  if (opts.selfTestItems) {
    const k = fakeSelfTest({ last: result({ items: opts.selfTestItems }) });
    selftest = new SelfTestStore(k.api);
    detachSelftest = selftest.attach();
    selfTestActions = k.actions;
  }
  render(HostHarness, {
    controller,
    home,
    navigate,
    // 显式传 null（读失败）必须保留 unknown，不能被 `??` 当成「已配置」。
    aiConfigured: opts.aiConfigured === undefined ? true : opts.aiConfigured,
    onboardingGuided: opts.onboardingGuided ?? true,
    sessionRunning: opts.sessionRunning ?? false,
    selftest,
    selfTestActions,
  });
  await tick();
  return { q, h, controller, home, navigate, detach: () => { detachSelftest?.(); detachHome(); }, selftest };
}

beforeEach(() => {
  vi.useRealTimers();
  // 每个用例从「什么都没发生」开始：未被拒过时通知入口必须不出现。
  vi.mocked(invoke).mockReset();
  vi.mocked(invoke).mockImplementation(async () => null);
});
afterEach(cleanup);

// 票 13：get_config 读失败 / 未返回 = unknown，不按 schema 缺省值显示；重试成功回真值。
describe('票 13：配置读不到', () => {
  async function setupFailingConfig() {
    const q = fakeQuick({ tray: tray(), config: structuredClone(BASE_CONFIG) });
    const controller = new QuickController(q.api, q.events);
    const h = fakeHome({ devices: DEVICES });
    const home = new HomeStore(h.api, controller);
    const navigate = vi.fn();
    let fail = true;
    vi.mocked(q.api.getConfig).mockImplementation(async () => {
      if (fail) throw new Error('read failed');
      return structuredClone(BASE_CONFIG);
    });
    controller.state.applyTray(tray());
    home.applyTray(tray(), 'idle');
    const detach = await home.attach();
    render(HostHarness, { controller, home, navigate, aiConfigured: true });
    await tick();
    return { home, detach, recover: () => (fail = false) };
  }

  it('读失败：不渲染六组默认值，只写「暂时读不到配置」+ 重试', async () => {
    const s = await setupFailingConfig();
    expect(s.home.configState).toBe('failed');
    expect(screen.getByTestId('home-config-unknown')).toHaveTextContent('暂时读不到配置');
    expect(screen.queryByTestId('home-groups')).toBeNull();
    expect(screen.queryByTestId('lang-mine')).toBeNull();
    expect(screen.queryByTestId('run-switch')).toBeNull();
    s.detach();
  });

  it('重试成功：unknown 消失，六组与真值恢复', async () => {
    const s = await setupFailingConfig();
    s.recover();
    await fireEvent.click(screen.getByTestId('home-config-retry'));
    await waitFor(() => expect(screen.getByTestId('home-groups')).toBeInTheDocument());
    expect(screen.queryByTestId('home-config-unknown')).toBeNull();
    expect(screen.getByTestId('lang-mine')).toHaveValue('zh');
    expect(screen.getByTestId('lang-peer')).toHaveValue('en');
    s.detach();
  });
});

describe('首页只留六组（配置 + 设备状态）', () => {
  it('六组齐全、顺序固定；无术语表、无出口、无「上次会议」聚合（UX-12）', async () => {
    const s = await setup();
    const groups = Array.from(document.querySelectorAll('[data-testid="home-groups"] [data-group]')).map((el) =>
      el.getAttribute('data-group'),
    );
    expect(groups).toEqual(['run', 'device', 'listen', 'speak', 'record', 'language']);
    expect(document.querySelector('[data-testid="home-groups"]')).toBeTruthy();
    expect(screen.queryByText('术语表')).toBeNull();
    expect(screen.queryByText('出口')).toBeNull();
    expect(screen.queryByText(/上次会议/)).toBeNull();
    expect(screen.queryByTestId('last-record')).toBeNull();
    expect(screen.queryByTestId('recent-view')).toBeNull();
    s.detach();
  });
});

// 首页整屏（本批必修）：非检查项六组默认折叠，且这是正常模式的行为——不随 selftest / 截图开关分叉。
// 断言读 `<details>.open` 这个真实状态位，不看 class 名。
describe('首页整屏：非检查项分组默认折叠', () => {
  const groupsDetails = () => screen.getByTestId('home-groups-details') as HTMLDetailsElement;

  it('普通数据（不带 selftest）：六组初始折叠，内容挂在同一个折叠块里', async () => {
    const s = await setup();
    const d = groupsDetails();
    expect(d.open).toBe(false);
    // 六个配置组确实在这一个折叠块内，而不是靠样式假装收起。
    expect(within(d).getByTestId('group-run')).toBeInTheDocument();
    expect(within(d).getByTestId('group-language')).toBeInTheDocument();
    s.detach();
  });

  it('能展开：点摘要后同一状态位变为展开，组内控件可见', async () => {
    const s = await setup();
    const d = groupsDetails();
    const summary = d.querySelector('summary');
    expect(summary).not.toBeNull();
    await fireEvent.click(summary as HTMLElement);
    expect(d.open).toBe(true);
    expect(within(d).getByTestId('run-switch')).toBeVisible();
    s.detach();
  });

  it('有 selftest 时与普通数据同一折叠状态：不按 selftest 分叉', async () => {
    const s = await setup({ selfTestItems: [checkItem('env.mic_path', { state: 'pass', reason: 'frames_ok' })] });
    await waitFor(() => expect(s.selftest?.loaded).toBe(true));
    expect(groupsDetails().open).toBe(false);
    s.detach();
  });
});

describe('同源同值（GF-4）：面板改配置后首页同键同值', () => {
  it('面板打开字幕 → config://changed → 首页字幕开关同值', async () => {
    const s = await setup();
    expect(screen.getByTestId('subtitle-switch')).toHaveAttribute('aria-checked', 'false');
    // 面板写入同一份配置后，后端广播；首页重读配置而不是自存镜像
    await s.q.api.setConfig({ subtitle: { enabled: true } });
    s.h.emit.config(['subtitle.enabled']);
    await waitFor(() => expect(screen.getByTestId('subtitle-switch')).toHaveAttribute('aria-checked', 'true'));
    s.detach();
  });

  it('首页开关写的是同一配置键：字幕 / 听译文 / 及时总结', async () => {
    const s = await setup();
    await fireEvent.click(screen.getByTestId('subtitle-switch'));
    await waitFor(() => expect(s.q.api.setConfig).toHaveBeenCalledWith({ subtitle: { enabled: true } }));
    await fireEvent.click(screen.getByTestId('listen-switch'));
    await waitFor(() => expect(s.q.api.setConfig).toHaveBeenCalledWith({ listen: { voice: true } }));
    await fireEvent.click(screen.getByTestId('minutes-switch'));
    await waitFor(() =>
      expect(s.q.api.setConfig).toHaveBeenCalledWith({ llm: { tasks: { minutes: { enabled: true } } } }),
    );
    s.detach();
  });
});

describe('设备组显示「实际在用」', () => {
  it('输入显示配置选中的设备；输出跟随系统时显示后端探测到的实际输出（同一事实只写一次）', async () => {
    const cfg = structuredClone(BASE_CONFIG);
    cfg.devices = { mic: 'AirPods 麦克风', tts_out: null };
    const s = await setup({ config: cfg });
    const input = (await screen.findByTestId('device-input-select')) as HTMLSelectElement;
    expect(input.selectedOptions[0]?.textContent).toBe('AirPods 麦克风');
    const output = screen.getByTestId('device-output-select') as HTMLSelectElement;
    expect(output.selectedOptions[0]?.textContent).toBe('跟随系统输出（当前：MacBook 扬声器）');
    expect(screen.queryByTestId('device-input-name')).toBeNull();
    expect(screen.queryByTestId('device-output-name')).toBeNull();
    s.detach();
  });

  it('N-1185：保存的设备不在当前设备列表时，下拉仍显示该值而不是空白', async () => {
    const cfg = structuredClone(BASE_CONFIG);
    cfg.devices = { mic: '已拔出的麦克风', tts_out: '已拔出的耳机' };
    const s = await setup({ config: cfg });
    const input = (await screen.findByTestId('device-input-select')) as HTMLSelectElement;
    expect(input.selectedOptions[0]?.textContent).toBe('已拔出的麦克风');
    const output = screen.getByTestId('device-output-select') as HTMLSelectElement;
    expect(output.selectedOptions[0]?.textContent).toBe('已拔出的耳机');
    s.detach();
  });

  it('探测不到具体设备时只写「跟随系统输入 / 输出」，不重复成「（当前：跟随系统…）」', async () => {
    const s = await setup({
      devices: {
        inputs: [],
        outputs: [],
        auto_selected_output: null,
        rejected: [],
        self_monitor: { allowed: false, reason: 'output_unavailable' },
      },
    });
    const input = (await screen.findByTestId('device-input-select')) as HTMLSelectElement;
    expect(input.selectedOptions[0]?.textContent).toBe('跟随系统输入');
    const output = screen.getByTestId('device-output-select') as HTMLSelectElement;
    expect(output.selectedOptions[0]?.textContent).toBe('跟随系统输出');
    s.detach();
  });

  it('改选设备写同一配置键（名称 + UID）；运行关着也能改并写「开运行后生效」', async () => {
    const cfg = structuredClone(BASE_CONFIG);
    cfg.run = { enabled: false };
    const s = await setup({ config: cfg });
    const input = screen.getByTestId('device-input-select') as HTMLSelectElement;
    expect(input).not.toBeDisabled();
    await fireEvent.change(input, { target: { value: 'MacBook 麦克风' } });
    await waitFor(() =>
      expect(s.q.api.setConfig).toHaveBeenCalledWith({ devices: { mic: 'MacBook 麦克风', mic_uid: 'u-i2' } }),
    );
    expect(screen.getByTestId('device-after-run')).toHaveTextContent('开运行后生效');
    s.detach();
  });
});

describe('自动切换系统默认输入（票 16）', () => {
  it('默认关；开关写同一配置键，说明行逐字', async () => {
    const s = await setup();
    const sw = screen.getByTestId('auto-default-input-switch');
    expect(sw).toHaveAttribute('aria-checked', 'false');
    expect(screen.getByTestId('auto-default-input-note')).toHaveTextContent('开始说话时把系统默认输入切到同传箱麦克风，说完还原');
    await fireEvent.click(sw);
    await waitFor(() =>
      expect(s.q.api.setConfig).toHaveBeenCalledWith({ devices: { auto_default_input: true } }),
    );
    s.detach();
  });

  it('听源=同室/两者时置灰，并写明同室收音时不会切换', async () => {
    const cfg = structuredClone(BASE_CONFIG);
    cfg.link = { listen: { source: 'room' } };
    const s = await setup({ config: cfg });
    expect(screen.getByTestId('auto-default-input-switch')).toBeDisabled();
    expect(screen.getByTestId('auto-default-input-note')).toHaveTextContent('同室收音时不会切换');
    s.detach();
  });
});

describe('听组：暂停原因与「继续」（WB-11）', () => {
  it('字幕窗/面板暂停朗读时，首页有「继续」，点了调用同一个恢复动作', async () => {
    const s = await setup({ unread: { count: 3, first_utt_id: 7, first_seq: 7, pause_reasons: ['unread'] } });
    await waitFor(() => expect(screen.getByTestId('listen-pause')).toHaveTextContent('暂停朗读'));
    await fireEvent.click(screen.getByTestId('listen-continue'));
    await waitFor(() => expect(s.h.api.listenVoiceResume).toHaveBeenCalledTimes(1));
    s.detach();
  });

  it('没填 Key 是一等状态：听组就地写「翻译服务还没配置」并给去设置出口（不挡原文/直通）', async () => {
    const s = await setup({ aiConfigured: false });
    await waitFor(() => expect(screen.getByTestId('listen-no-key')).toHaveTextContent('翻译服务还没配置'));
    await fireEvent.click(screen.getByTestId('listen-go-settings'));
    expect(s.navigate).toHaveBeenCalledWith('settings/translate');
    expect(screen.getByTestId('subtitle-switch')).not.toBeDisabled();
    s.detach();
  });

  it('N-1298：纯云端实时不显示本地 LLM 警告；单方向云端时警告带方向', async () => {
    const both = structuredClone(BASE_CONFIG);
    both.link = { listen: { scheme: 'cloud' }, speak: { scheme: 'cloud' } };
    const s = await setup({ config: both, aiConfigured: false });
    await waitFor(() => expect(screen.queryByTestId('listen-no-key')).toBeNull());
    s.detach();
    cleanup();

    const listenOnly = structuredClone(BASE_CONFIG);
    listenOnly.link = { listen: { scheme: 'cloud' }, speak: { scheme: 'local' } };
    const t = await setup({ config: listenOnly, aiConfigured: false });
    await waitFor(() =>
      expect(screen.getByTestId('listen-no-key')).toHaveTextContent('云端实时（旁听）· 发言仍需本地翻译服务'),
    );
    t.detach();
    cleanup();

    const speakOnly = structuredClone(BASE_CONFIG);
    speakOnly.link = { listen: { scheme: 'local' }, speak: { scheme: 'cloud' } };
    const u = await setup({ config: speakOnly, aiConfigured: false });
    await waitFor(() =>
      expect(screen.getByTestId('listen-no-key')).toHaveTextContent('云端实时（发言）· 旁听仍需本地翻译服务'),
    );
    u.detach();
  });

  it('输出设备不可用与系统音量为 0 是两个独立原因，各写各的恢复出口', async () => {
    const a = await setup({ unread: { count: 0, first_utt_id: null, first_seq: null, pause_reasons: ['device_unavailable'] } });
    await waitFor(() => expect(screen.getByTestId('listen-pause')).toHaveTextContent('输出设备不可用'));
    expect(screen.getByTestId('listen-recheck')).toBeTruthy();
    a.detach();
    cleanup();
    const b = await setup({ unread: { count: 0, first_utt_id: null, first_seq: null, pause_reasons: ['output_volume_zero'] } });
    await waitFor(() => expect(screen.getByTestId('listen-pause')).toHaveTextContent('系统音量是 0'));
    b.detach();
  });

  it('多个暂停原因同时存在时全部写出，不互相盖掉（含「继续」出口）', async () => {
    const s = await setup({
      unread: {
        count: 0,
        first_utt_id: null,
        first_seq: null,
        pause_reasons: ['device_unavailable', 'output_volume_zero', 'unread'],
      },
    });
    const pause = await screen.findByTestId('listen-pause');
    await waitFor(() => expect(pause).toHaveTextContent('输出设备不可用'));
    expect(pause).toHaveTextContent('系统音量是 0');
    expect(pause).toHaveTextContent('暂停朗读');
    expect(screen.getByTestId('listen-recheck')).toBeInTheDocument();
    expect(screen.getByTestId('listen-continue')).toBeInTheDocument();
    s.detach();
  });
});

describe('说 / 记 / 语言', () => {
  it('N-1176：发言方式三态各说各的；一直说时不再写「按住说话暂不可用」', async () => {
    const s = await setup({ tray: tray({ speak_mode: 'auto' }) });
    await waitFor(() => expect(screen.getByTestId('hold-reason')).toHaveTextContent('一直在听，说完自动翻译送出。'));
    expect(screen.getByTestId('hold-reason')).not.toHaveTextContent('按住说话暂不可用');
    expect(screen.getByTestId('segmented-auto')).toHaveAttribute('data-state', 'on');
    s.detach();
  });

  it('N-1185：保存的语言不在可用选项时仍显示名称，并保持既有排序', async () => {
    const cfg = structuredClone(BASE_CONFIG);
    cfg.lang = { mine: 'ja', peer: 'en' };
    const s = await setup({ config: cfg });
    const mine = (await screen.findByTestId('lang-mine')) as HTMLSelectElement;
    expect(mine.selectedOptions[0]?.textContent).toBe('日本語');
    expect(Array.from(mine.options).map((o) => o.value)).toEqual(['zh', 'en', 'ja']);
    s.detach();
  });

  it('N-1164：发言方式选「按住说话」写同一份 speak.mode，并显示热键', async () => {
    const s = await setup({ tray: tray({ speak_mode: 'off' }) });
    await fireEvent.click(screen.getByTestId('segmented-hold'));
    await waitFor(() => expect(s.h.api.speakModeSet).toHaveBeenCalledWith('hold'));
    s.detach();
  });

  it('P2-5：选「一直说」被同传箱麦克风拦下时就地写原因 + 去安装，不拿旧模式冒充切换成功', async () => {
    const s = await setup({ tray: tray({ speak_mode: 'off' }), vmicBlockedMode: 'off' });
    await fireEvent.click(screen.getByTestId('segmented-auto'));
    await waitFor(() => expect(screen.getByTestId('home-speak-vmic-blocked')).toHaveTextContent('同传箱麦克风还没装好'));
    expect(screen.getByTestId('home-speak-vmic-blocked-install')).toHaveTextContent('去安装');
    expect(s.h.api.speakModeSet).toHaveBeenCalledWith('auto');
    // 被拦不是一次成功切换：不再弹「发言方式：不翻译」这种旧模式提示。
    expect(s.controller.toasts.current).toBeNull();
    // 就地入口打开同传箱麦克风指引（与面板「去安装」同一落点）。
    await fireEvent.click(screen.getByTestId('home-speak-vmic-blocked-install'));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith('quick_run', { id: 'cmd.window.vmic', arg: null }));
    s.detach();
  });

  it('虚拟麦缺失已在检查行报出时，说组不再重复同一条提示（triage：只留横幅 + 检查行）', async () => {
    const s = await setup({
      tray: tray({ speak_mode: 'off' }),
      vmicBlockedMode: 'off',
      selfTestItems: [
        checkItem('env.vmic_driver', { state: 'fail', reason: 'missing' }),
        checkItem('env.vmic_path', { state: 'fail', reason: 'missing' }),
      ],
    });
    await waitFor(() => expect(s.selftest?.loaded).toBe(true));
    await waitFor(() => expect(screen.getByTestId('check-status-vmic')).toHaveTextContent('需处理'));
    await fireEvent.click(screen.getByTestId('segmented-auto'));
    await waitFor(() => expect(s.h.api.speakModeSet).toHaveBeenCalledWith('auto'));
    expect(screen.queryByTestId('home-speak-vmic-blocked')).toBeNull();
    s.detach();
  });

  it('运行关闭时不出现试说卡：按住说话也不给可点的「试一试」', async () => {
    const cfg = structuredClone(BASE_CONFIG);
    cfg.run = { enabled: false };
    const s = await setup({ config: cfg, tray: tray({ speak_mode: 'hold' }) });
    await waitFor(() => expect(screen.getByTestId('home-groups')).toBeInTheDocument());
    expect(screen.queryByTestId('home-try-slot')).toBeNull();
    s.detach();
  });

  it('票 26：按住说话时出现试说卡，按下 / 松开走真实 speak_press / speak_release', async () => {
    const s = await setup({ tray: tray({ speak_mode: 'hold' }) });
    const card = await screen.findByTestId('home-try');
    expect(card).toHaveTextContent('试一试按住说话');
    expect(card).toHaveTextContent('真实使用按住 ⌃⌥Return');
    const b = screen.getByTestId('home-try-hold');
    await fireEvent.pointerDown(b, { button: 0 });
    await waitFor(() => expect(invoke).toHaveBeenCalledWith('speak_press'));
    await fireEvent.pointerUp(b);
    await waitFor(() => expect(invoke).toHaveBeenCalledWith('speak_release'));
    s.detach();
  });

  it('票 05：按住说话时两处方案行留固定状态行占位（会话开始/结束不推挤试说卡）', async () => {
    const s = await setup({ tray: tray({ speak_mode: 'hold' }) });
    await screen.findByTestId('home-try');
    expect(screen.getByTestId('scheme-listen-lock-slot')).toBeInTheDocument();
    expect(screen.getByTestId('scheme-speak-lock-slot')).toBeInTheDocument();
    s.detach();
    cleanup();
    const auto = await setup({ tray: tray({ speak_mode: 'auto' }) });
    expect(screen.queryByTestId('scheme-listen-lock-slot')).toBeNull();
    expect(screen.queryByTestId('scheme-speak-lock-slot')).toBeNull();
    auto.detach();
  });

  it('票 26：发言方式切到按住说话时即时出现；off / auto 不出现', async () => {
    const s = await setup({ tray: tray({ speak_mode: 'off' }) });
    expect(screen.queryByTestId('home-try')).toBeNull();
    await fireEvent.click(screen.getByTestId('segmented-hold'));
    await waitFor(() => expect(screen.getByTestId('home-try')).toBeInTheDocument());
    s.detach();
    cleanup();
    const auto = await setup({ tray: tray({ speak_mode: 'auto' }) });
    await waitFor(() => expect(screen.getByTestId('hold-reason')).toBeInTheDocument());
    expect(screen.queryByTestId('home-try')).toBeNull();
    auto.detach();
  });

  it('票 26：同室收音（room / both）说组不可用时试说卡不出现', async () => {
    const cfg = structuredClone(BASE_CONFIG);
    cfg.link = { listen: { source: 'both', room_mic: 'u-i1' } };
    const s = await setup({ config: cfg, tray: tray({ speak_mode: 'hold' }) });
    await waitFor(() => expect(screen.getByTestId('home-speak-room-blocked')).toBeInTheDocument());
    expect(screen.queryByTestId('home-try')).toBeNull();
    s.detach();
  });

  it('记录中显示「正在记录 · 已记 N 分钟」', async () => {
    const s = await setup({ recordState: { on: true, since_ms: Date.now() - 2 * 60_000, count: 3 } });
    await waitFor(() => expect(screen.getByTestId('record-line')).toHaveTextContent('正在记录 · 已记 2 分钟'));
    s.detach();
  });

  it('自动停记录回执按 GD-2 三分支：首页只在「菜单栏留痕」落点说明原因', async () => {
    const toggles = { overlay_visible: false, listen_voice: false, speak_confirm: true, rehearsal: false };
    // ① 有字幕窗 → 字幕窗回执，首页不重复。
    let s = await setup({ tray: tray({ toggles: { ...toggles, overlay_visible: true }, record_stopped: null }) });
    expect(screen.queryByTestId('record-stopped')).toBeNull();
    s.detach();
    cleanup();
    // ② 只听 → 系统通知，首页不重复。
    s = await setup({ tray: tray({ listen: 'on', toggles, record_stopped: null }) });
    expect(screen.queryByTestId('record-stopped')).toBeNull();
    s.detach();
    cleanup();
    // ③ 都没有 → 菜单栏图标留痕，点开首页看到原因。
    s = await setup({
      tray: tray({
        toggles,
        record_stopped: { reason: 'idle', text: '长时间没有操作，记录已停止' },
      }),
    });
    await waitFor(() =>
      expect(screen.getByTestId('record-stopped')).toHaveTextContent('长时间没有操作，记录已停止'),
    );
    s.detach();
  });

  it('N-1102：自动停记录后总结配置仍开时，组内明写「总结不会运行」', async () => {
    const cfg = structuredClone(BASE_CONFIG);
    (cfg.llm as { tasks: { minutes: { enabled: boolean } } }).tasks.minutes.enabled = true;
    const s = await setup({
      config: cfg,
      tray: tray({
        toggles: { overlay_visible: false, listen_voice: false, speak_confirm: true, rehearsal: false },
        record_stopped: { reason: 'idle', text: '长时间没有操作，记录已停止' },
      }),
    });
    await waitFor(() => expect(screen.getByTestId('minutes-stopped')).toHaveTextContent('记录停了，总结不会运行'));
    s.detach();
  });

  it('对调互换真实语言码，并清掉逐句判方向（否则界面变了但不生效）', async () => {
    const s = await setup();
    await fireEvent.click(screen.getByTestId('lang-swap'));
    await waitFor(() =>
      expect(s.q.api.setConfig).toHaveBeenCalledWith({ lang: { mine: 'en', peer: 'zh', per_sentence: false } }),
    );
    s.detach();
  });

  it('票 08：自动识别由 per_sentence 派生，首页显示自动识别；选具体语言清 per_sentence', async () => {
    const cfg = structuredClone(BASE_CONFIG);
    cfg.lang = { mine: 'zh', peer: 'en', per_sentence: true };
    const s = await setup({ config: cfg });
    const peer = (await screen.findByTestId('lang-peer')) as HTMLSelectElement;
    expect(peer.value).toBe('auto');
    expect(peer.selectedOptions[0]?.textContent).toBe('自动识别');
    await fireEvent.change(peer, { target: { value: 'zh' } });
    await waitFor(() =>
      expect(s.q.api.setConfig).toHaveBeenCalledWith({ lang: { peer: 'zh', per_sentence: false } }),
    );
    s.detach();
  });

  it('票 08：首页选自动识别只写 per_sentence，不写 peer=auto', async () => {
    const s = await setup();
    const peer = (await screen.findByTestId('lang-peer')) as HTMLSelectElement;
    await fireEvent.change(peer, { target: { value: 'auto' } });
    await waitFor(() => expect(s.q.api.setConfig).toHaveBeenCalledWith({ lang: { per_sentence: true } }));
    s.detach();
  });

  it('票 08：读不到 setup 时首页不冒充「已配置」，写无法确认并保留去设置入口', async () => {
    const s = await setup({ aiConfigured: null });
    await waitFor(() => expect(screen.getByTestId('listen-no-key')).toHaveTextContent('无法确认是否已配好'));
    expect(screen.getByTestId('listen-go-settings')).toBeInTheDocument();
    s.detach();
  });
});

describe('N-1165：待命时的一次性带路「打开字幕窗」', () => {
  it('运行开、待命、从没用过字幕 → 出带路；点击后打开字幕并记下已看过', async () => {
    const s = await setup();
    await waitFor(() => expect(screen.getByTestId('run-subtitle-nudge')).toBeInTheDocument());
    expect(screen.getByTestId('run-subtitle-nudge-action')).toHaveTextContent('打开字幕窗');
    await fireEvent.click(screen.getByTestId('run-subtitle-nudge-action'));
    await waitFor(() => expect(s.q.api.setConfig).toHaveBeenCalledWith({ subtitle: { enabled: true } }));
    expect(s.h.api.uiStateSet).toHaveBeenCalledWith({ hints_seen: [{ id: 'subtitle_discovery', version: '1.0.0' }] });
    s.detach();
  });

  it('票 #134 6.1：「不用了」只记已看过，不改字幕配置且立即收起', async () => {
    const s = await setup();
    await waitFor(() => expect(screen.getByTestId('run-subtitle-nudge')).toBeInTheDocument());
    const dismiss = screen.getByTestId('run-subtitle-nudge-dismiss');
    expect(dismiss).toHaveTextContent('不用了');
    await fireEvent.click(dismiss);
    await waitFor(() =>
      expect(s.h.api.uiStateSet).toHaveBeenCalledWith({ hints_seen: [{ id: 'subtitle_discovery', version: '1.0.0' }] }),
    );
    expect(s.q.api.setConfig).not.toHaveBeenCalledWith({ subtitle: { enabled: true } });
    await waitFor(() => expect(screen.queryByTestId('run-subtitle-nudge')).toBeNull());
    s.detach();
  });

  it('票 #134 6.1：读不到版本时点「不用了」本次收起，但不写 hints_seen', async () => {
    const s = await setup({ appVersion: null });
    await waitFor(() => expect(screen.getByTestId('run-subtitle-nudge')).toBeInTheDocument());
    await fireEvent.click(screen.getByTestId('run-subtitle-nudge-dismiss'));
    await waitFor(() => expect(screen.queryByTestId('run-subtitle-nudge')).toBeNull());
    expect(s.h.api.uiStateSet).not.toHaveBeenCalledWith(expect.objectContaining({ hints_seen: expect.anything() }));
    s.detach();
  });

  it('票 #134 6.2：读不到版本时不写 hints_seen（缺省版本等于“所有版本都看过”）', async () => {
    const s = await setup({ appVersion: null });
    await waitFor(() => expect(screen.getByTestId('run-subtitle-nudge')).toBeInTheDocument());
    await fireEvent.click(screen.getByTestId('run-subtitle-nudge-action'));
    // 打开字幕照常发生，但版本戳不写：留给下次能读到版本时再记。
    await waitFor(() => expect(s.q.api.setConfig).toHaveBeenCalledWith({ subtitle: { enabled: true } }));
    expect(s.h.api.uiStateSet).not.toHaveBeenCalledWith(expect.objectContaining({ hints_seen: expect.anything() }));
    s.detach();
  });

  it('已经点过（hints_seen 里有）→ 不再出现', async () => {
    const s = await setup({ ui: { hints_seen: [{ id: 'subtitle_discovery', version: '1.0.0' }] } });
    await waitFor(() => expect(screen.getByTestId('run-scope')).toBeInTheDocument());
    expect(screen.queryByTestId('run-subtitle-nudge')).toBeNull();
    s.detach();
  });

  it('票 #134 6.2：上一版看过 → 升级后可以再出现一次；旧文件（无版本）算已看过', async () => {
    const s = await setup({
      ui: { hints_seen: [{ id: 'subtitle_discovery', version: '0.9.0' }] },
    });
    await waitFor(() => expect(screen.getByTestId('run-subtitle-nudge')).toBeInTheDocument());
    s.detach();
    cleanup();

    const legacy = await setup({ ui: { hints_seen: [{ id: 'subtitle_discovery', version: null }] } });
    await waitFor(() => expect(screen.getByTestId('run-scope')).toBeInTheDocument());
    expect(screen.queryByTestId('run-subtitle-nudge')).toBeNull();
    legacy.detach();
  });

  it('已经开着字幕（开过）→ 不出现，并把已看过补记一次', async () => {
    const cfg = structuredClone(BASE_CONFIG);
    cfg.subtitle = { enabled: true };
    const s = await setup({ config: cfg });
    await waitFor(() => expect(screen.getByTestId('subtitle-switch')).toHaveAttribute('aria-checked', 'true'));
    expect(screen.queryByTestId('run-subtitle-nudge')).toBeNull();
    await waitFor(() => expect(s.h.api.uiStateSet).toHaveBeenCalledWith({ hints_seen: [{ id: 'subtitle_discovery', version: '1.0.0' }] }));
    s.detach();
  });

  it('有其它消费者在跑（非待命）→ 不出现', async () => {
    const cfg = structuredClone(BASE_CONFIG);
    cfg.listen = { enabled: false, voice: true };
    const s = await setup({ config: cfg });
    await waitFor(() => expect(screen.getByTestId('run-scope')).toHaveTextContent('听译文'));
    expect(screen.queryByTestId('run-subtitle-nudge')).toBeNull();
    s.detach();
  });
});

describe('运行关着：其余各组可见但置灰，设备组例外', () => {
  it('字幕/听译文/发言方式/记录/及时总结/语言均禁用；设备可改', async () => {
    const cfg = structuredClone(BASE_CONFIG);
    cfg.run = { enabled: false };
    const s = await setup({ config: cfg });
    for (const id of ['subtitle-switch', 'listen-switch', 'record-switch', 'minutes-switch', 'lang-swap']) {
      expect(screen.getByTestId(id), id).toBeDisabled();
    }
    // N-1164：发言方式三态在运行关着时同样不可改。
    expect(screen.getByTestId('segmented-off')).toBeDisabled();
    expect(screen.getByTestId('segmented-hold')).toBeDisabled();
    expect(screen.getByTestId('segmented-auto')).toBeDisabled();
    expect(screen.getByTestId('device-input-select')).not.toBeDisabled();
    expect(screen.getByTestId('run-scope')).toHaveTextContent('不采集');
    // N-1165：运行关着不是“待命”，一次性带路不出现。
    expect(screen.queryByTestId('run-subtitle-nudge')).toBeNull();
    s.detach();
  });
});

describe('引导未走完：页顶「继续设置」（主窗口 §2.10）', () => {
  it('未完成时显示入口，点击打开向导；已完成时入口消失', async () => {
    const s = await setup({ onboardingGuided: false });
    expect(screen.getByTestId('home-onboarding')).toHaveTextContent('引导还没走完');
    await fireEvent.click(screen.getByTestId('home-onboarding-continue'));
    await waitFor(() => expect(s.q.api.openWizard).toHaveBeenCalled());
    s.detach();

    cleanup();
    await setup({ onboardingGuided: true });
    expect(screen.queryByTestId('home-onboarding')).toBeNull();
  });
});

describe('通知真的被拒过：页顶给一次出路（主窗口 §2.11 / N-1173）', () => {
  it('未被拒过时入口不出现', async () => {
    await setup();
    expect(screen.queryByTestId('home-notify-denied')).toBeNull();
  });

  it('被拒时显示「通知没开 · 去系统设置打开」，点动作打开通知设置后入口消失', async () => {
    vi.mocked(invoke).mockImplementation((async (cmd: string) =>
      cmd === 'notify_permission_denied' ? true : null) as never);
    const s = await setup();
    await waitFor(() => expect(screen.getByTestId('home-notify-denied')).toBeInTheDocument());
    // 文案逐字（「设备状态 · 通知被拒入口」）：通知没开 · 去系统设置打开
    const row = screen.getByTestId('home-notify-denied');
    expect(row).toHaveTextContent('通知没开');
    expect(row).toHaveTextContent('·');
    expect(row).toHaveTextContent('去系统设置打开');
    await fireEvent.click(screen.getByTestId('home-notify-open'));
    await waitFor(() =>
      expect(vi.mocked(invoke)).toHaveBeenCalledWith('perms_open_settings', { kind: 'notification' }),
    );
    expect(screen.queryByTestId('home-notify-denied')).toBeNull();
    s.detach();
  });
});

describe('双同传方案入口一致性（票 22）', () => {
  it('票 27：首页两个方向都常显方案后果句（不只在面板 compact 态）', async () => {
    const s = await setup();
    // 票 14：默认方案纯本地，该方向只走本机后端；文字路由配置不影响这句。
    expect(screen.getByTestId('scheme-listen-consequence')).toHaveTextContent('在这台 Mac 上翻译，不联网');
    expect(screen.getByTestId('scheme-speak-consequence')).toHaveTextContent('在这台 Mac 上翻译，不联网');
    s.detach();
  });

  const schemeConfig = (mode: 'cloud' | 'local', primary: 'openai' | 'ollama') => {
    const cfg = structuredClone(BASE_CONFIG);
    cfg.llm = {
      backends: { openai: { kind: 'openai_compat', base_url: 'https://api.deepseek.com/v1/', model: 'deepseek-chat', api_key: '********' }, ollama: { kind: 'ollama', base_url: 'http://127.0.0.1:11434/', model: 'qwen3:4b', api_key: '' } },
      tasks: { minutes: { enabled: false }, translate: { mode, primary, fallback: null } },
    };
    return cfg;
  };

  it('票 14：首页三选一按 scheme 选中；纯本地不按文字路由冒充云端文字', async () => {
    const s = await setup({ config: schemeConfig('cloud', 'openai') });
    const row = within(screen.getByTestId('scheme-listen'));
    expect(row.getByText('纯本地')).toBeInTheDocument();
    expect(row.getByText('云端文字')).toBeInTheDocument();
    expect(row.getByText('云端音到音')).toBeInTheDocument();
    expect(row.getByTestId('segmented-local').getAttribute('data-state')).toBe('on');
    expect(row.getByTestId('scheme-listen-consequence')).toHaveTextContent('在这台 Mac 上翻译，不联网');
    s.detach();
  });

  it('票 14：首页点纯本地只写本方向 scheme', async () => {
    const cfg = schemeConfig('cloud', 'openai');
    cfg.link = { listen: { scheme: 'text' }, speak: { scheme: 'local' } };
    const s = await setup({ config: cfg });
    const row = within(screen.getByTestId('scheme-listen'));
    await fireEvent.click(row.getByTestId('segmented-local'));
    await waitFor(() =>
      expect(s.q.api.setConfig).toHaveBeenCalledWith({ link: { listen: { scheme: 'local' } } }),
    );
    s.detach();
  });

  it('票 14：首页点云端文字只写本方向 scheme', async () => {
    const s = await setup({ config: schemeConfig('local', 'ollama') });
    const row = within(screen.getByTestId('scheme-listen'));
    expect(row.getByTestId('segmented-local').getAttribute('data-state')).toBe('on');
    await fireEvent.click(row.getByTestId('segmented-text'));
    await waitFor(() =>
      expect(s.q.api.setConfig).toHaveBeenCalledWith({ link: { listen: { scheme: 'text' } } }),
    );
    s.detach();
  });

  it('票 28 验收修正：首页云端音到音写本方向 scheme', async () => {
    const cfg = structuredClone(BASE_CONFIG);
    cfg.link = { listen: { scheme: 'local' }, speak: { scheme: 'local' }, cloud: { provider: 'gemini', consent: { gemini: true } } };
    // 票 13：云端可用性必须已知才允许切；读不到是 unknown，不冒充可用。
    const s = await setup({
      config: cfg,
      cloudStatus: { gemini: { available: true, reason: null }, doubao: { available: false, reason: 'key_missing' } },
    });
    const row = within(screen.getByTestId('scheme-listen'));
    await fireEvent.click(row.getByTestId('segmented-cloud'));
    await waitFor(() => expect(s.q.api.setConfig).toHaveBeenCalledWith({ link: { listen: { scheme: 'cloud' } } }));
    s.detach();
  });

  it('「去配置」落到设置单页的云端组锚点，不是旧的 settings/translate', async () => {
    const s = await setup({
      cloudStatus: {
        gemini: { available: false, reason: 'key_missing' },
        doubao: { available: false, reason: 'key_missing' },
      },
    });
    // 本地态不渲染云端噪音；点云端口后才就地展开原因与「去配置」（批 D）。
    await fireEvent.click(within(screen.getByTestId('scheme-listen')).getByTestId('segmented-cloud'));
    await waitFor(() => expect(screen.getByTestId('scheme-listen-configure')).toBeInTheDocument());
    await fireEvent.click(screen.getByTestId('scheme-listen-configure'));
    expect(s.navigate).toHaveBeenCalledWith('settings?section=link-cloud');
    s.detach();
  });

  it('会话进行中：首页方案控件就地切换，说明下一句生效', async () => {
    const s = await setup({ sessionRunning: true });
    expect(screen.getByTestId('scheme-listen-session-lock')).toHaveTextContent('会话进行中，切换在下一句生效');
    expect(screen.getByTestId('scheme-speak-session-lock')).toHaveTextContent('会话进行中，切换在下一句生效');
    s.detach();
  });
});

describe('下拉统一（票 77）：选项集合与默认值逐项锁定', () => {
  it.each([
    {
      testid: 'device-input-select',
      values: ['', 'AirPods 麦克风', 'MacBook 麦克风'],
      labels: ['跟随系统输入（当前：AirPods 麦克风）', 'AirPods 麦克风', 'MacBook 麦克风'],
      selected: '',
    },
    {
      testid: 'device-output-select',
      values: ['', 'AirPods', 'MacBook 扬声器'],
      labels: ['跟随系统输出（当前：MacBook 扬声器）', 'AirPods', 'MacBook 扬声器'],
      selected: '',
    },
    { testid: 'lang-mine', values: ['zh', 'en'], labels: ['中文', 'English'], selected: 'zh' },
    { testid: 'lang-peer', values: ['auto', 'zh', 'en'], labels: ['自动识别', '中文', 'English'], selected: 'en' },
  ])('$testid 仍是原生 select，选项与默认值不变', async ({ testid, values, labels, selected }) => {
    const s = await setup();
    const sel = (await screen.findByTestId(testid)) as HTMLSelectElement;
    expect(sel.tagName).toBe('SELECT');
    expect(Array.from(sel.options).map((o) => o.value)).toEqual(values);
    expect(Array.from(sel.options).map((o) => o.textContent?.trim() ?? '')).toEqual(labels);
    expect(sel.value).toBe(selected);
    s.detach();
  });
});

describe('听源（ADR-0023 / 票 A4）：显示配置真值、写同一份 link.listen.*、room/both 停用说组', () => {
  it('听源与房间麦显示配置真值；改房间麦写 link.listen.room_mic（按 UID，不按名称）', async () => {
    const cfg = structuredClone(BASE_CONFIG);
    cfg.link = { listen: { source: 'room', room_mic: 'u-i2' } };
    const s = await setup({ config: cfg });
    const src = (await screen.findByTestId('listen-source-select')) as HTMLSelectElement;
    expect(src.value).toBe('room');
    const mic = (await screen.findByTestId('listen-room-mic-select')) as HTMLSelectElement;
    expect(mic.value).toBe('u-i2');
    expect(mic.selectedOptions[0]?.textContent).toBe('MacBook 麦克风');
    await fireEvent.change(mic, { target: { value: 'u-i1' } });
    await waitFor(() => expect(s.q.api.setConfig).toHaveBeenCalledWith({ link: { listen: { room_mic: 'u-i1' } } }));
    s.detach();
  });

  it('切换听源写 link.listen.source；切回系统声音后说组恢复', async () => {
    const s = await setup();
    const src = (await screen.findByTestId('listen-source-select')) as HTMLSelectElement;
    expect(src.value).toBe('system');
    await fireEvent.change(src, { target: { value: 'both' } });
    await waitFor(() => expect(s.q.api.setConfig).toHaveBeenCalledWith({ link: { listen: { source: 'both' } } }));
    // 后端回流后（同一份配置）说组立刻置灰并写只读事实
    await waitFor(() => expect(screen.getByTestId('home-speak-room-blocked')).toBeInTheDocument());
    const fresh = screen.getByTestId('listen-source-select') as HTMLSelectElement;
    await fireEvent.change(fresh, { target: { value: 'system' } });
    await waitFor(() => expect(screen.queryByTestId('home-speak-room-blocked')).toBeNull());
    s.detach();
  });

  it('room / both：说组逐项禁用（不再整组压暗）+ inert，只读事实与出路逐字来自契约', async () => {
    const cfg = structuredClone(BASE_CONFIG);
    cfg.link = { listen: { source: 'both', room_mic: 'u-i1' } };
    const s = await setup({ config: cfg });
    const note = await screen.findByTestId('home-speak-room-blocked');
    expect(note).toHaveTextContent('同室收音中');
    expect(note).toHaveTextContent('要说话先把听源切回系统声音');
    const controls = screen.getByTestId('group-speak').querySelector('.speak-controls') as HTMLElement;
    expect(controls.classList.contains('muted')).toBe(false);
    expect(controls.inert).toBe(true);
    for (const id of ['segmented-off', 'segmented-hold', 'segmented-auto']) {
      expect(screen.getByTestId(id)).toBeDisabled();
    }
    s.detach();
  });

  it('both + 房间麦没选：行上写「只听电脑声音」，不把整条旁听说成停了', async () => {
    const cfg = structuredClone(BASE_CONFIG);
    cfg.link = { listen: { source: 'both', room_mic: null } };
    const s = await setup({ config: cfg });
    expect(await screen.findByTestId('listen-source-only-system')).toHaveTextContent('只听电脑声音');
    s.detach();
  });

  it('N-1293：both + 房间麦仍在，但运行期 room_leg=failed：行上写「只听电脑声音」；active 时不写', async () => {
    const cfg = structuredClone(BASE_CONFIG);
    cfg.link = { listen: { source: 'both', room_mic: 'u-i1' } };
    const failed = await setup({ config: cfg, tray: tray({ room_leg: { state: 'failed', reason: 'perm' } }) });
    expect(await screen.findByTestId('listen-source-only-system')).toHaveTextContent('只听电脑声音');
    failed.detach();
    cleanup();
    const active = await setup({ config: cfg, tray: tray({ room_leg: { state: 'active' } }) });
    expect(screen.queryByTestId('listen-source-only-system')).toBeNull();
    active.detach();
  });
});
