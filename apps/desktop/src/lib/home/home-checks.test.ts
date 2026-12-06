// 票 26：设备状态页六行——虚拟麦未装=需处理（不是受限）、权限读不到=无法确认+再检查、全部重测覆盖全项、
// 进度三词各在其位、模型正常态不出现模型名。
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import '@testing-library/jest-dom/vitest';
import type { TrayState } from '$lib/bindings';
import { checkItem, fakeSelfTest, result } from '$lib/selftest/testkit';
import { deriveStatusBar } from '$lib/status-bar/conclusion';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn(), once: vi.fn(), emitTo: vi.fn() }));

import { QuickController } from '$lib/quick/controller.svelte';
import { fakeQuick } from '$lib/quick/testkit';
import trayIdle from '../../../../../tests/fixtures/quick/tray_state.idle.json';
import { SelfTestStore } from '$lib/selftest/store.svelte';
import HostHarness from './HomeHarness.test.svelte';
import { HomeStore } from './home.svelte';
import { fakeHome } from './testkit';
import { deriveDeviceChecks } from '$lib/status/deviceChecks';

const tray = { ...(trayIdle as unknown as TrayState), ai_unconfigured: false, banner: null } as TrayState;

const vmicMissing = [
  checkItem('env.vmic_driver', { state: 'fail', reason: 'driver_missing', fix: { label: '安装', action: 'driver_install' } }),
  checkItem('env.vmic_path', { state: 'na', reason: 'not_running' }),
];
const permissionUnknown = [
  checkItem('auth.microphone', { state: 'need_you', reason: 'not_determined' }),
  checkItem('auth.system_audio', { state: 'pass', reason: 'granted' }),
];
const healthy = [
  checkItem('env.mic_path', { state: 'pass', reason: 'frames_ok', proof: 'probe' }),
  checkItem('env.capture_path', { state: 'pass', reason: 'loopback_ok', proof: 'probe' }),
  checkItem('env.vmic_driver', { state: 'pass', reason: 'ok' }),
  checkItem('env.vmic_path', { state: 'pass', reason: 'loopback_ok', proof: 'probe' }),
  checkItem('env.models', { state: 'pass', reason: 'loaded', proof: 'probe' }),
  checkItem('env.translate', { state: 'pass', reason: 'reachable', proof: 'probe' }),
  ...permissionUnknown.slice(1),
];

async function mount(
  items: ReturnType<typeof checkItem>[] | null,
  opts: {
    start?: () => Promise<{ run_id: string; joined: null; rejected: null }>;
    devices?: import('$lib/bindings').AudioDevicesDto | null;
    micRoutes?: import('$lib/bindings').MicRoutingFactsDto | null;
  } = {},
) {
  const q = fakeQuick({ tray });
  const controller = new QuickController(q.api, q.events);
  controller.state.applyTray(tray);
  const h = fakeHome({ devices: opts.devices, micRoutes: opts.micRoutes ?? null });
  const home = new HomeStore(h.api, controller);
  home.applyTray(tray, 'idle');
  await home.attach();
  const k = fakeSelfTest({ last: items ? result({ items }) : null, start: opts.start });
  const selftest = new SelfTestStore(k.api);
  const detach = selftest.attach();
  const navigate = vi.fn();
  render(HostHarness, { controller, home, navigate, selftest, selfTestActions: k.actions });
  await waitFor(() => expect(selftest.loaded).toBe(true));
  await tick();
  return { k, selftest, detach, navigate, home, h };
}

afterEach(cleanup);

describe('同传箱麦克风未装 = 需处理 · 还没装好（不是受限）', () => {
  it('行状态与结论逐字正确，行内「送出测试音」不可用，且不出现「已接通」', () => {
    const row = deriveDeviceChecks({ items: vmicMissing }).find((r) => r.key === 'vmic')!;
    expect(row.state).toBe('needs');
    expect(row.status).toBe('需处理');
    expect(row.conclusion).toBe('还没装好');
    expect(row.retestEnabled).toBe(false);
    expect(row.guidance).toBeNull();
    expect(row.conclusion).not.toContain('受限');
    expect(row.conclusion).not.toContain('已接通');
  });

  it('唯一缺口时全局结论「还差一步 · 只差会前装麦克风」，级别仍是还差一步', () => {
    const s = deriveStatusBar({ checking: false, items: vmicMissing });
    expect(s.level).toBe('setup_incomplete');
    expect(s.text).toBe('还差一步 · 只差会前装麦克风');
    expect(s.text).not.toContain('受限');
    expect(s.firstProblemId).toBe('vmic');
  });

  it('已安装：结论「已安装」+ 固定指引，仍不得出现「已接通」', () => {
    const items = [checkItem('env.vmic_driver', { state: 'pass', reason: 'ok' }), checkItem('env.vmic_path', { state: 'pass', reason: 'loopback_ok' })];
    const row = deriveDeviceChecks({ items }).find((r) => r.key === 'vmic')!;
    expect(row.status).toBe('正常');
    expect(row.conclusion).toBe('已安装');
    expect(row.guidance).toBe('在会议软件的麦克风里选同传箱麦克风');
    expect(row.retestEnabled).toBe(true);
    expect(row.conclusion).not.toContain('已接通');
  });

  it('读不到驱动：如实「无法确认」，给可用的重测，不冒充未安装', () => {
    const items = [
      checkItem('env.vmic_driver', { state: 'na', reason: 'probe_unavailable' }),
      checkItem('env.vmic_path', { state: 'na', reason: 'not_running' }),
    ];
    const row = deriveDeviceChecks({ items }).find((r) => r.key === 'vmic')!;
    expect(row.state).toBe('unknown');
    expect(row.status).toBe('无法确认');
    expect(row.conclusion).toBe('现在读不到，重测一次');
    expect(row.action).toBe('retest');
    expect(row.retestEnabled).toBe(true);
    expect(row.retestLabel).toBe('device.action.retest');
    expect(row.conclusion).not.toContain('还没装好');
  });

  it('状态行「麦克风指引」进设置二级页并带 focus=vmic（键盘可点）', async () => {
    const { navigate } = await mount(vmicMissing);
    const guide = await screen.findByTestId('check-vmic-guide');
    await fireEvent.click(guide);
    expect(navigate).toHaveBeenCalledWith('settings/sub/mic-guide?focus=vmic');
  });

  it('行内修复执行期间焦点被移走，动作结束后仍回到该动作（键盘用户不丢位置）', async () => {
    // 打开系统设置型动作不会触发再测，焦点回来时按钮仍可用。
    const { k } = await mount([
      checkItem('auth.microphone', { state: 'fail', reason: 'denied', fix: { label: '打开系统设置', action: 'open_settings:microphone' } }),
      checkItem('auth.system_audio', { state: 'pass', reason: 'granted' }),
    ]);
    const fix = screen.getByTestId('check-fix-permission') as HTMLElement;
    fix.focus();
    k.actions.run.mockImplementation(async () => {
      fix.blur();
    });
    await fireEvent.click(fix);
    await waitFor(() => expect(k.actions.run).toHaveBeenCalled());
    await waitFor(() => expect(document.activeElement).toBe(fix));
  });
});

describe('权限读不到 = 无法确认 + 再检查', () => {
  it('行显示「无法确认」并给再检查；全局降为「还差一步 · 去确认权限」', () => {
    const row = deriveDeviceChecks({ items: permissionUnknown }).find((r) => r.key === 'permission')!;
    expect(row.state).toBe('unknown');
    expect(row.status).toBe('无法确认');
    expect(row.action).toBe('recheck');
    expect(row.conclusion).toBe('读不到授权状态');

    const s = deriveStatusBar({ checking: false, items: permissionUnknown });
    expect(s.level).toBe('permission_unknown');
    expect(s.text).toBe('还差一步 · 去确认权限');
    expect(s.action).toBe('recheck');
  });

  it('权限被拒：行写「受限」并展开具体缺项；父行「去修」走子项的授权动作，不是重启', () => {
    const items = [
      checkItem('auth.microphone', { state: 'fail', reason: 'denied', fix: { label: '打开系统设置', action: 'open_settings:microphone' } }),
      checkItem('auth.system_audio', { state: 'pass', reason: 'granted' }),
      checkItem('auth.input_monitoring', { state: 'na', reason: 'unused' }),
    ];
    const row = deriveDeviceChecks({ items }).find((r) => r.key === 'permission')!;
    expect(row.state).toBe('limited');
    expect(row.status).toBe('受限');
    expect(row.subrows.map((s) => s.key)).toEqual(['auth.microphone']);
    expect(row.subrows[0]!.conclusion).toBe('有权限被关掉了');
    expect(row.subrows[0]!.fix?.action).toBe('open_settings:microphone');
    // 被拒的权限重启也修不好：父行必须给「去修」并带上子项的授权动作。
    expect(row.action).toBe('fix');
    expect(row.fix?.action).toBe('open_settings:microphone');
    expect(row.fact).toBeNull();
  });

  it('权限已授权但需重启：行写「需处理 · 需重启」+ 重启动作与唯一一句提示，不给去授权', () => {
    const items = [
      checkItem('auth.microphone', { state: 'pass', reason: 'granted' }),
      checkItem('auth.system_audio', { state: 'need_you', reason: 'need_restart_app' }),
    ];
    const row = deriveDeviceChecks({ items }).find((r) => r.key === 'permission')!;
    expect(row.state).toBe('needs');
    expect(row.status).toBe('需处理');
    expect(row.conclusion).toBe('需重启');
    expect(row.action).toBe('restart');
    expect(row.fact).toBe('授权后要重启同传箱');
    expect(row.subrows).toEqual([]);
  });

  it('票 23：父行按实际受限子项数汇总，子行保留具体原因（不重复同一句）', () => {
    const one = [
      checkItem('auth.microphone', { state: 'fail', reason: 'denied' }),
      checkItem('auth.system_audio', { state: 'pass', reason: 'granted' }),
    ];
    const oneRow = deriveDeviceChecks({ items: one }).find((r) => r.key === 'permission')!;
    expect(oneRow.subrows).toHaveLength(1);
    expect(oneRow.conclusion).toBe('1 项需处理');
    expect(oneRow.subrows[0]!.conclusion).toBe('有权限被关掉了');

    const two = [
      checkItem('auth.microphone', { state: 'fail', reason: 'denied' }),
      checkItem('auth.system_audio', { state: 'fail', reason: 'denied' }),
    ];
    const twoRow = deriveDeviceChecks({ items: two }).find((r) => r.key === 'permission')!;
    expect(twoRow.subrows).toHaveLength(2);
    expect(twoRow.conclusion).toBe('2 项需处理');
    expect(twoRow.subrows.map((s) => s.conclusion)).toEqual(['有权限被关掉了', '有权限被关掉了']);
  });

  it('界面点「再检查」会重读权限（发起一次检查），不是去修', async () => {
    const { k } = await mount(permissionUnknown);
    await fireEvent.click(screen.getByTestId('check-recheck-permission'));
    await waitFor(() => expect(k.api.start).toHaveBeenCalledWith('manual'));
  });
});

describe('全部重测（票 09：唯一入口在结论条）', () => {
  it('检查卡标题行不再放「全部重测」，避免与结论条的主结论分离并重复动作', async () => {
    await mount(healthy);
    expect(screen.getByTestId('device-checks')).not.toHaveTextContent('全部重测');
    expect(screen.queryByTestId('checks-retest-all')).toBeNull();
  });
});

describe('行结构（票 12）：名称 → 一句人话 → 状态 → 动作', () => {
  it('每行按可扫读顺序排列，状态点只和状态词同组，不再占行首', async () => {
    await mount(healthy);
    const row = screen.getByTestId('check-row-mic');
    const conclusion = within(row).getByTestId('check-conclusion-mic');
    const status = within(row).getByTestId('check-status-mic');
    const action = within(row).getByTestId('check-retest-mic');
    const follows = (a: Node, b: Node) => Boolean(a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING);
    expect(follows(conclusion, status)).toBe(true);
    expect(follows(status, action)).toBe(true);
    expect(row.querySelector('.dot')?.parentElement).toBe(status.parentElement);
  });
});

describe('进度三词只在各自位置', () => {  it('顶部条「正在检查」；行内只出现「检查中 / 等待检查」', async () => {
    const { k, selftest } = await mount(null);
    await selftest.start('manual');
    k.emit.progress('run-1', 'mic', 'running');
    await tick();
    const checks = screen.getByTestId('device-checks');
    expect(checks).not.toHaveTextContent('正在检查');
    expect(screen.getByTestId('check-status-mic')).toHaveTextContent('检查中');
    expect(screen.getByTestId('check-status-permission')).toHaveTextContent('等待检查');
    expect(deriveStatusBar({ checking: true, items: null }).text).toBe('正在检查');
  });
});

describe('模型行正常态不显示模型名', () => {
  it('已就绪只有「能用」，没有组件名、没有模型文件名', () => {
    const row = deriveDeviceChecks({ items: healthy }).find((r) => r.key === 'models')!;
    expect(row.status).toBe('正常');
    expect(row.conclusion).toBe('能用');
    expect(row.components).toEqual([]);
  });

  it('模型下载中：「进行中 · 正在下载」，不写成「需处理」，也不给行内动作', () => {
    const row = deriveDeviceChecks({
      // 即便后端带了修复动作，下载中也只报进度；取消在模型页。
      items: [checkItem('env.models', { state: 'need_you', reason: 'downloading', fix: { label: '去模型页', action: 'open_route:settings/sub/models' } })],
    }).find((r) => r.key === 'models')!;
    expect(row.state).not.toBe('needs');
    expect(row.status).toBe('进行中');
    expect(row.conclusion).toBe('正在下载');
    expect(row.action).toBeNull();
    expect(row.fix).toBeNull();
  });

  it('界面正常态不渲染组件名，也不把后端标题/模型名带出来', async () => {
    await mount(healthy);
    expect(screen.queryByTestId('check-components-models')).toBeNull();
    expect(screen.getByTestId('device-checks')).not.toHaveTextContent('I-env.models');
  });
});

describe('翻译服务行带「现在用」只读事实（2026-11-22，票 76 三态）', () => {
  it('内联真值原样落在翻译行；没有真值时不写假状态', () => {
    const row = deriveDeviceChecks({ items: healthy, translateInline: '现在用：deepseek-chat' }).find((r) => r.key === 'translate')!;
    expect(row.fact).toBe('现在用：deepseek-chat');
    const unset = deriveDeviceChecks({ items: healthy }).find((r) => r.key === 'translate')!;
    expect(unset.fact).toBeNull();
  });

  it('设备状态页真的把标准句渲染在翻译服务行（不是只在派生函数里）', async () => {
    const { home } = await mount(healthy);
    // P2-4：云端文字要先选中 text 方案；夹具缺 link.*.scheme 会按默认 local 判，tasks 里的 Key 不参与。
    home.config = {
      link: { listen: { scheme: 'text' }, speak: { scheme: 'text' } },
      llm: {
        backends: { openai: { kind: 'openai_compat', base_url: 'https://api.deepseek.com/v1/', model: 'deepseek-chat', api_key: '********' } },
        tasks: { translate: { mode: 'cloud', primary: 'openai', fallback: null } },
      },
    };
    await tick();
    expect(screen.getByTestId('check-fact-translate')).toHaveTextContent('现在用：deepseek-chat');
    home.config = {
      link: { listen: { scheme: 'text' }, speak: { scheme: 'text' } },
      llm: {
        backends: { openai: { kind: 'openai_compat', base_url: 'https://api.deepseek.com/v1/', model: 'deepseek-chat', api_key: '' } },
        tasks: { translate: { mode: 'cloud', primary: 'openai', fallback: null } },
      },
    };
    await tick();
    // 结论用「翻译服务还没配置」；实时配置文案仍作为事实行优先显示。
    expect(screen.getByTestId('check-fact-translate')).toHaveTextContent('还没填 Key');
    expect(screen.getByTestId('check-conclusion-translate')).toHaveTextContent('翻译服务还没配置');
    expect(screen.getByTestId('check-status-translate')).toHaveTextContent('需处理');
    expect(screen.getByTestId('check-status-translate')).not.toHaveTextContent('正常');
    expect(screen.getByTestId('check-conclusion-translate')).not.toHaveTextContent('能用了');
  });

  it('配置尚未加载（home.config === null）时不把缓存 pass 误覆写成「需处理 · 翻译服务还没配置」', async () => {
    const { home } = await mount(healthy);
    home.config = null;
    await tick();
    expect(screen.getByTestId('check-status-translate')).toHaveTextContent('正常');
    expect(screen.getByTestId('check-conclusion-translate')).toHaveTextContent('能用了');
    expect(screen.queryByTestId('check-fact-translate')).toBeNull();
  });

  it('旧自测为 no_key 时保留去修出口；重填 Key 后行状态不再与「现在用」自相矛盾', () => {
    const noKeyItems = healthy.map((i) =>
      i.id === 'env.translate' ? checkItem('env.translate', { state: 'na', reason: 'no_key' }) : i,
    );
    const before = deriveDeviceChecks({ items: noKeyItems }).find((r) => r.key === 'translate')!;
    expect(before.state).toBe('needs');
    expect(before.action).toBe('fix');
    expect(before.fix?.action).toBe('open_route:settings/translate');

    const refilled = deriveDeviceChecks({
      items: noKeyItems,
      translateInline: '现在用：deepseek-chat',
      translateKind: 'in_use',
    }).find((r) => r.key === 'translate')!;
    expect(refilled.state).toBe('waiting');
    expect(refilled.conclusion).not.toBe('还没填 Key');
    expect(refilled.fact).toBe('现在用：deepseek-chat');
    expect(refilled.retestEnabled).toBe(true);
  });

  it('自测旧结果仍为 pass 但实时配置为「还没填 Key / 没用通」时，结论不写「还没填 Key」，也不与「正常 · 能用了」共存', () => {
    const missing = deriveDeviceChecks({ items: healthy, translateInline: '还没填 Key', translateKind: 'missing_key' }).find(
      (r) => r.key === 'translate',
    )!;
    expect(missing.state).toBe('needs');
    expect(missing.status).toBe('需处理');
    expect(missing.conclusion).toBe('翻译服务还没配置');
    // 实时配置文案有值时仍优先显示在事实行。
    expect(missing.fact).toBe('还没填 Key');
    expect(missing.action).toBe('fix');

    // 没有实时文案时用兜底事实；与结论同句则只留结论，不重复。
    const fallback = deriveDeviceChecks({ items: healthy, translateKind: 'missing_key' }).find((r) => r.key === 'translate')!;
    expect(fallback.conclusion).toBe('翻译服务还没配置');
    expect(fallback.fact).toBeNull();

    const bad = deriveDeviceChecks({ items: healthy, translateInline: '没用通', translateKind: 'unusable' }).find(
      (r) => r.key === 'translate',
    )!;
    expect(bad.state).toBe('needs');
    expect(bad.status).toBe('需处理');
    expect(bad.conclusion).toBe('没用通');
    expect(bad.fact).toBeNull();
    expect(bad.action).toBe('fix');

    // 票 02：状态只认结构化三态；只有展示文案时不得按字面反推（措辞随方案变化，字面比对必漏）。
    const textOnly = deriveDeviceChecks({ items: healthy, translateInline: '还没填 Key' }).find(
      (r) => r.key === 'translate',
    )!;
    expect(textOnly.state).toBe('ok');
    expect(textOnly.fact).toBe('还没填 Key');

    const byKindMissing = deriveDeviceChecks({
      items: healthy,
      translateInline: '自定义提示文案',
      translateKind: 'missing_key',
    }).find((r) => r.key === 'translate')!;
    expect(byKindMissing.state).toBe('needs');
    expect(byKindMissing.conclusion).toBe('翻译服务还没配置');
    expect(byKindMissing.fact).toBe('自定义提示文案');

    const byKindBad = deriveDeviceChecks({
      items: healthy,
      translateInline: '自定义失败文案',
      translateKind: 'unusable',
    }).find((r) => r.key === 'translate')!;
    expect(byKindBad.state).toBe('needs');
    expect(byKindBad.conclusion).toBe('没用通');
    expect(byKindBad.fact).toBe('自定义失败文案');
  });
});

describe('七态完整表（UX-7）落在设备状态页', () => {
  it('七态词表齐全且只读', async () => {
    await mount(healthy);
    const table = screen.getByTestId('ux7-table');
    for (const word of ['未运行', '待命', '翻译中', '原声 →', '原声 ←', '原声 ↔', '受限']) {
      expect(table).toHaveTextContent(word);
    }
    expect(table.querySelector('button')).toBeNull();
  });
});

describe('首屏不出现内部记账词（用户 2026-11-18 反馈）', () => {
  const banned = ['这次没测', '没测', '未测', '未验证', '原因见细节'];

  it('系统声音没有「无法确认」态：未放测试音但设备可读 = 正常 · 设备就绪（§2.2）', () => {
    const items = [
      checkItem('env.capture_path', { state: 'na', reason: 'auto_silent' }),
      checkItem('env.capture_path', { state: 'na', reason: 'listening_quiet' }),
    ];
    for (const item of items) {
      const row = deriveDeviceChecks({ items: [item] }).find((r) => r.key === 'system')!;
      expect(row.state).toBe('ok');
      expect(row.status).toBe('正常');
      expect(row.conclusion).toBe('设备就绪');
    }
  });

  it('没有结果时用进度词，六行都没有占位结论（权限行按 spec 如实写「读不到授权状态」）', () => {
    const rows = deriveDeviceChecks({ items: null });
    for (const row of rows) {
      if (row.key === 'permission') {
        expect(row.state).toBe('unknown');
        expect(row.conclusion).toBe('读不到授权状态');
        continue;
      }
      expect(['checking', 'waiting'], row.key).toContain(row.state);
      expect(row.conclusion, row.key).toBe('');
    }
  });

  it('六个首屏行（含真实挂载）的状态词与结论都不含内部词', () => {
    const rows = deriveDeviceChecks({
      items: [
        checkItem('env.mic_path', { state: 'na', reason: 'perm_pending' }),
        checkItem('env.capture_path', { state: 'na', reason: 'probe_unavailable' }),
        checkItem('env.vmic_driver', { state: 'na', reason: 'not_running' }),
        checkItem('env.models', { state: 'na', reason: 'not_running' }),
        checkItem('env.translate', { state: 'na', reason: 'not_running' }),
        ...permissionUnknown,
      ],
    });
    for (const row of rows) {
      for (const word of banned) {
        expect(row.status, `${row.key} 状态词`).not.toContain(word);
        expect(row.conclusion, `${row.key} 结论`).not.toContain(word);
      }
    }
  });
});

describe('模型行不设常驻入口（票 70）', () => {
  it('正常态模型行下方不出现任何模型入口', async () => {
    await mount(healthy);
    const row = screen.getByTestId('check-row-models');
    expect(screen.queryByTestId('check-models-more')).toBeNull();
    expect(row.querySelector('.models-more')).toBeNull();
    expect(screen.queryByText('更多可选模型')).toBeNull();
  });

  it('缺模型时只留「查看模型」深链，不叠加行内修或第二套入口', async () => {
    const items = [
      ...healthy.filter((i) => i.id !== 'env.models'),
      checkItem('env.models', { state: 'fail', reason: 'missing', fix: { label: '下载', action: 'models_repair' } }),
    ];
    const { navigate } = await mount(items);
    const row = screen.getByTestId('check-row-models');
    expect(row).toHaveTextContent('还缺模型');
    const action = within(row).getByTestId('check-models-page');
    expect(action).toHaveTextContent('查看模型');
    expect(within(row).queryByTestId('check-fix-models')).toBeNull();
    expect(within(row).queryByTestId('check-retest-models')).toBeNull();
    expect(screen.queryByTestId('check-models-more')).toBeNull();
    await fireEvent.click(action);
    expect(navigate).toHaveBeenCalledWith('settings/sub/models?focus=models-listen');
  });
});

describe('设备设反提醒（票 71）', () => {
  const devices = (warnings?: import('$lib/bindings').DeviceWarningDto[]): import('$lib/bindings').AudioDevicesDto => ({
    inputs: [],
    outputs: [],
    auto_selected_output: null,
    rejected: [],
    self_monitor: { allowed: true, reason: null },
    warnings,
  });

  it('系统输出设成虚拟设备：界面出现那句人话 +「打开声音设置」出口', async () => {
    const { k } = await mount(healthy, {
      devices: devices([{ code: 'system_output_is_virtual', action: 'open_settings:sound_output' }]),
    });
    expect(screen.getByTestId('device-warning-system_output_is_virtual')).toHaveTextContent(
      '系统的声音输出被设成了虚拟设备。会议软件如果跟着系统走，你会听不到会议里的声音，还可能把声音重复送回会议。',
    );
    const fix = screen.getByTestId('device-warning-fix-system_output_is_virtual');
    expect(fix).toHaveTextContent('打开声音设置');
    await fireEvent.click(fix);
    await waitFor(() => expect(k.actions.run).toHaveBeenCalledWith({ kind: 'open_sound' }));
  });

  it('系统麦克风设成虚拟设备：给输入那一句，出口打开「声音 → 输入」', async () => {
    const { k } = await mount(healthy, {
      devices: devices([{ code: 'system_input_is_virtual', action: 'open_settings:sound_input' }]),
    });
    expect(screen.getByTestId('device-warning-system_input_is_virtual')).toHaveTextContent(
      '系统的麦克风被设成了虚拟设备。会议软件或同传箱如果跟着系统麦克风走，会把你刚翻译的声音当成说话录回去。',
    );
    const fix = screen.getByTestId('device-warning-fix-system_input_is_virtual');
    await fireEvent.click(fix);
    await waitFor(() => expect(k.actions.run).toHaveBeenCalledWith({ kind: 'open_sound_input' }));
  });

  it('读不到 / 判不准时没有 warnings：一条提醒都不出现', async () => {
    await mount(healthy, { devices: devices(undefined) });
    expect(screen.queryByTestId('device-warnings')).toBeNull();
  });
});

describe('应用麦克风事实卡（票 05）', () => {
  const routes = {
    readable: true,
    apps: [
      { name: 'Zoom', state: 'virtual', device: null },
      { name: 'Microsoft Teams', state: 'other', device: 'MacBook Pro 麦克风' },
      { name: '飞书', state: 'idle', device: null },
    ],
  };

  it('逐应用显示三态，位于检查项之后；不出现「已接通」', async () => {
    await mount(healthy, { micRoutes: routes });
    await waitFor(() => expect(screen.getAllByTestId('mic-route')).toHaveLength(3));
    const card = screen.getByTestId('mic-routes');
    expect(card).toHaveTextContent('谁在用麦克风');
    expect(card).toHaveTextContent('Zoom 正在用同传箱麦克风');
    expect(card).toHaveTextContent('Microsoft Teams 正在用 MacBook Pro 麦克风');
    expect(card).toHaveTextContent('飞书 没在用麦克风');
    expect(card).not.toHaveTextContent('已接通');
    const checks = screen.getByTestId('device-checks');
    expect(checks.compareDocumentPosition(card) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it('整块读不到 → 降级文案可见，不当成「没有应用」', async () => {
    await mount(healthy, { micRoutes: { readable: false, apps: [] } });
    await waitFor(() =>
      expect(screen.getByTestId('mic-routes-note')).toHaveTextContent('读不到应用正在用哪个麦克风'),
    );
    expect(screen.queryByTestId('mic-route')).toBeNull();
    expect(screen.getByTestId('mic-routes')).not.toHaveTextContent('没有应用在用麦克风');
  });

  it('读得到但没有应用 → 空态文案', async () => {
    await mount(healthy, { micRoutes: { readable: true, apps: [] } });
    await waitFor(() =>
      expect(screen.getByTestId('mic-routes-note')).toHaveTextContent('没有应用在用麦克风'),
    );
  });

  it('进页读一次；device_changed 再读一次；之后不轮询', async () => {
    const { h } = await mount(healthy, { micRoutes: { readable: true, apps: [] } });
    await waitFor(() => expect(h.api.micRoutingFacts).toHaveBeenCalledTimes(1));
    h.emit.device({ added: [], removed: [], default_in: null, default_out: null });
    await waitFor(() => expect(h.api.micRoutingFacts).toHaveBeenCalledTimes(2));
    await new Promise((r) => setTimeout(r, 30));
    expect(h.api.micRoutingFacts).toHaveBeenCalledTimes(2);
  });
});
