// 票 31：设置单页三组（主窗口 §4.2–§4.7）。断言结构、保存反馈、Key 掩码与热键自动开运行。
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import SettingsShell from '../SettingsShell.svelte';
import type { ConfigView } from '../types';

// 票 08：MoreGroup 的「已安装」改为真实探测；测试里固定为未安装，走「去安装」分支。
vi.mock('../subpages/services', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../subpages/services')>();
  return {
    ...actual,
    realSubpageServices: {
      ...actual.realSubpageServices,
      virtualMicStatus: async () => ({ installed: false, display_name: 'BlackHole 2ch', steps: [], needs_admin: false }),
    },
  };
});

afterEach(cleanup);

const cfg = (over: Record<string, unknown> = {}): ConfigView => ({
  preset: 'careful',
  lang: { peer: 'en', mine: 'zh', per_sentence: false },
  llm: {
    tasks: { translate: { mode: 'cloud', primary: 'deepseek', fallback: null } },
    backends: { deepseek: { kind: 'deepseek', base_url: 'https://api.deepseek.com/v1/', model: 'deepseek-chat', api_key: '********' } },
  },
  speak: { mode: 'off', confirm: true, auto_send_guard: true },
  hotkeys: { hold: 'Ctrl+Alt+Return', toggle: 'Ctrl+Alt+T' },
  voice: { catchup: { skip_to_latest: true } },
  perf: { asr_share: 'auto', idle_unload_min: 10 },
  devices: { virtual_mic: 'BlackHole 2ch', virtual_mic_uid: '' },
  ...over,
});

const langs = [
  { code: 'zh', name: '中文' },
  { code: 'en', name: 'English' },
];

const groups = (root: HTMLElement) => Array.from(root.querySelectorAll<HTMLElement>('[data-setting-group]'));

describe('设置单页三组', () => {
  it('D3：分组顺序固定：语言与翻译 → 说话方式 → 更多；云端技术项不在默认页', () => {
    const onPatch = vi.fn(async () => undefined);
    const { container } = render(SettingsShell, { props: { config: cfg(), languages: langs, onPatch } });
    const page = screen.getByTestId('settings-page');
    expect(page).toHaveAttribute('data-group-count', '3');
    expect(groups(container).map((g) => g.dataset.testid)).toEqual([
      'settings-group-language',
      'settings-group-speak',
      'settings-group-more',
    ]);
    expect(screen.queryByTestId('settings-group-cloud')).toBeNull();
    expect(screen.queryByRole('tablist')).toBeNull();
    expect(screen.queryByRole('tab')).toBeNull();
    expect(screen.queryByText('保存设置')).toBeNull();
  });

  it('行结构（票 12）：标签 → 一句人话 → 控件，控件在行尾，读屏标题仍指向本行', () => {
    render(SettingsShell, { props: { config: cfg(), languages: langs, onPatch: vi.fn(async () => undefined) } });
    const row = screen.getByTestId('set-lang-mine');
    const label = row.querySelector('[data-row-label]') as HTMLElement;
    const description = row.querySelector('[data-row-description]') as HTMLElement;
    const control = row.querySelector('[data-row-control]') as HTMLElement;
    expect(label).toBeTruthy();
    expect(description).toBeTruthy();
    expect(control).toBeTruthy();
    const follows = (a: Node, b: Node) => Boolean(a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING);
    expect(follows(label, description)).toBe(true);
    expect(follows(description, control)).toBe(true);
    expect(control.querySelector('[data-testid="set-lang-mine-select"]')).toBeTruthy();
    expect(label.querySelector('#lbl-set-lang-mine')).toBeTruthy();
  });

  it('D3：默认页不出现 ADC / gcloud / 项目 / 区域 / 能力矩阵，也没有旧的服务商 / Key / 测试连接行', () => {
    render(SettingsShell, { props: { config: cfg(), languages: langs, onPatch: vi.fn(async () => undefined) } });
    const text = screen.getByTestId('settings-page').textContent ?? '';
    for (const word of ['gcloud', 'ADC', '项目', '区域', '能力对照', '词表投递预览']) {
      expect(text, word).not.toContain(word);
    }
    expect(screen.queryByTestId('set-lang-cloud-realtime')).toBeNull();
    expect(screen.queryByTestId('set-lang-provider')).toBeNull();
    expect(screen.queryByTestId('set-lang-key')).toBeNull();
    expect(screen.queryByTestId('set-lang-test')).toBeNull();
    expect(screen.getByTestId('set-lang-config-local')).toBeInTheDocument();
  });

  it('D3：高级设置云端分区默认折叠；深链 section=link-cloud 强制展开并挂载云端配置', async () => {
    const props = { config: cfg(), languages: langs, onPatch: vi.fn(async () => undefined) };
    const first = render(SettingsShell, { props: { ...props, tab: 'adv' } });
    expect(screen.getByTestId('set-adv-link-cloud')).toBeInTheDocument();
    expect(screen.queryByTestId('settings-group-cloud')).toBeNull();
    first.unmount();
    render(SettingsShell, { props: { ...props, tab: 'adv', section: 'link-cloud' } });
    await waitFor(() => expect(document.querySelector('[data-section="link-cloud"] details')).toHaveAttribute('open'));
    expect(await screen.findByTestId('settings-group-cloud')).toBeInTheDocument();
    expect(screen.getByTestId('set-cloud-provider')).toBeInTheDocument();
    expect(screen.getByText(/gcloud/i)).toBeInTheDocument();
  });

  it('组一：我说 / 对方说 / 对调 / 两行翻译方式 / 三个配置按钮', () => {
    render(SettingsShell, { props: { config: cfg(), languages: langs, onPatch: vi.fn(async () => undefined) } });
    const g = screen.getByTestId('settings-group-language');
    for (const id of ['mine', 'peer', 'swap', 'method-listen', 'method-speak', 'config-local', 'config-text', 'config-cloud']) {
      expect(within(g).getByTestId(`set-lang-${id}`)).toBeInTheDocument();
    }
    expect(within(g).queryByText('测试并保存')).toBeNull();
  });

  it('组二：默认直通说明 / 原声送出 / 发言方式三态 / 发送前确认 / 这几种先问我 / 自我监听 / 热键自动开运行', () => {
    render(SettingsShell, { props: { config: cfg(), languages: langs, onPatch: vi.fn(async () => undefined) } });
    const g = screen.getByTestId('settings-group-speak');
    const rows = Array.from(g.querySelectorAll<HTMLElement>('[data-setting-row]'));
    expect(rows).toHaveLength(7);
    expect(within(g).getByTestId('set-speak-baseline')).toHaveTextContent('默认原声送出');
    // 票 23：原声直通（speak.passthrough）进「说话方式」，三态下拉。
    expect(within(g).getByTestId('set-speak-passthrough')).toHaveTextContent('原声送出');
    expect(within(g).getByTestId('set-speak-passthrough-select')).toBeInTheDocument();
    expect(within(g).getByTestId('set-speak-mode')).toHaveTextContent('发言方式');
    // N-1164 / D4：不说话 / 按住说话 / 一直说三态是唯一入口。
    for (const m of ['off', 'hold', 'auto']) expect(within(g).getByTestId(`segmented-${m}`)).toBeInTheDocument();
    expect(within(g).getByTestId('segmented-off')).toHaveTextContent('不说话');
    expect(within(g).getByTestId('segmented-hold')).toHaveTextContent('按住说话');
    expect(within(g).getByTestId('segmented-auto')).toHaveTextContent('一直说');
    expect(within(g).getByTestId('set-speak-confirm')).toHaveTextContent('发送前确认');
    expect(within(g).getByTestId('set-speak-guard')).toHaveTextContent('这几种先问我');
    // 票 23：自我监听（speak.self_monitor）进「说话方式」。
    expect(within(g).getByTestId('set-speak-self-monitor')).toHaveTextContent('听到自己的译音');
    expect(within(g).getByTestId('set-speak-auto-open-run')).toHaveTextContent('热键自动开运行');
    // 五条规则名都在组内；总开关关则五条全关（同一事实）
    for (const name of ['数字', '超长', '低置信', '串音', '语种不符']) expect(within(g).getByText(name)).toBeInTheDocument();
  });

  it('发言方式选「按住说话」写 speak.mode（未接三态命令时回落到 set_config）', async () => {
    const onPatch = vi.fn(async () => undefined);
    render(SettingsShell, { props: { config: cfg(), languages: langs, onPatch } });
    await fireEvent.click(screen.getByTestId('segmented-hold'));
    expect(onPatch).toHaveBeenCalledWith('speak.mode', 'hold', 'set-speak-mode');
  });

  it('N-1176：选「一直说」时行下说它自己的工作方式，不写按住说话不可用', () => {
    render(SettingsShell, {
      props: { config: cfg({ speak: { mode: 'auto', confirm: true, auto_send_guard: true } }), languages: langs, onPatch: vi.fn(async () => undefined) },
    });
    const row = within(screen.getByTestId('settings-group-speak')).getByTestId('set-speak-mode');
    expect(row).toHaveTextContent('一直在听，说完自动翻译送出。');
    expect(row).not.toHaveTextContent('按住说话暂不可用');
  });

  it('P2-5：选「一直说」被同传箱麦克风拦下时就地写原因 + 去安装', async () => {
    const onSpeakMode = vi.fn(async () => cfg({ speak: { mode: 'off', confirm: true, auto_send_guard: true } }));
    render(SettingsShell, { props: { config: cfg(), languages: langs, onPatch: vi.fn(async () => undefined), onSpeakMode } });
    const g = screen.getByTestId('settings-group-speak');
    await fireEvent.click(within(g).getByTestId('segmented-auto'));
    await waitFor(() => expect(screen.getByTestId('set-speak-mode-blocked')).toHaveTextContent('同传箱麦克风还没装好'));
    expect(screen.getByTestId('set-speak-mode-blocked-install')).toHaveTextContent('去安装');
    expect(onSpeakMode).toHaveBeenCalledWith('auto');
  });

  it('组三：二级页入口 + 就地设置 + 朗读小节 + 同网络看字幕，恰好 14 行；含高级设置与常用方案入口', () => {
    render(SettingsShell, { props: { config: cfg(), languages: langs, onPatch: vi.fn(async () => undefined) } });
    const g = screen.getByTestId('settings-group-more');
    const rows = Array.from(g.querySelectorAll<HTMLElement>('[data-setting-row]'));
    expect(rows).toHaveLength(14);
    for (const id of ['scenes', 'terms', 'phrases', 'models', 'shortcuts', 'advanced', 'mic-guide', 'about']) expect(within(g).getByTestId(`set-more-entry-${id}`)).toBeInTheDocument();
    expect(within(g).getByTestId('set-more-entry-scenes')).toHaveTextContent('常用方案');
    expect(within(g).getByTestId('set-more-entry-advanced')).toHaveTextContent('高级设置');
    for (const id of ['mic', 'skip-old', 'perf']) expect(within(g).getByTestId(`set-more-${id}`)).toBeInTheDocument();
    // 票 23：朗读小节收拢语速 / 追赶倍率 / 跳过旧句。
    const readaloud = within(g).getByTestId('set-more-readaloud');
    expect(readaloud).toHaveTextContent('朗读');
    for (const id of ['set-voice-speed', 'set-voice-catchup-rate', 'set-more-skip-old']) {
      expect(within(readaloud).getByTestId(id)).toBeInTheDocument();
    }
    // 票 09：同网络看字幕就地开关，默认关（后端状态读不到也不误报已开）。
    expect(within(g).getByTestId('set-more-lan')).toHaveTextContent('打开同网络看字幕');
    expect(within(g).getByTestId('set-more-lan-switch')).toBeInTheDocument();
    // 票 04：有界面没消费者的控件必须移除，不许留半截。
    expect(within(g).queryByTestId('set-more-speed')).toBeNull();
    expect(within(g).queryByTestId('set-more-perf-accuracy')).toBeNull();
  });

  it('版本号只在「关于」出现：设置首屏不含版本号', () => {
    render(SettingsShell, { props: { config: cfg(), languages: langs, onPatch: vi.fn(async () => undefined) } });
    expect(screen.getByTestId('settings-page').textContent).not.toContain('版本');
  });

  it('二级页入口经 onNavigate 去对应路由', async () => {
    const onNavigate = vi.fn();
    render(SettingsShell, { props: { config: cfg(), languages: langs, onPatch: vi.fn(async () => undefined), onNavigate } });
    await fireEvent.click(screen.getByTestId('set-more-entry-shortcuts-go'));
    expect(onNavigate).toHaveBeenCalledWith('settings/adv/keys');
    await fireEvent.click(screen.getByTestId('set-more-entry-advanced-go'));
    expect(onNavigate).toHaveBeenCalledWith('settings/adv');
    await fireEvent.click(screen.getByTestId('set-more-entry-terms-go'));
    expect(onNavigate).toHaveBeenCalledWith('settings/sub/terms');
    await fireEvent.click(screen.getByTestId('set-more-entry-scenes-go'));
    expect(onNavigate).toHaveBeenCalledWith('settings/sub/scenes');
  });
});

describe('改即存与保存反馈', () => {
  it('改一行：保存中 → 已保存 ✓，常驻到该行下次改动', async () => {
    let release!: () => void;
    const onPatch = vi.fn(
      () =>
        new Promise<ConfigView | void>((resolve) => {
          release = () => resolve(cfg({ hotkeys: { auto_open_run: true } }));
        }),
    );
    render(SettingsShell, { props: { config: cfg(), languages: langs, onPatch } });
    const row = screen.getByTestId('set-speak-auto-open-run');
    await fireEvent.click(within(row).getByTestId('set-speak-auto-open-run-switch'));
    expect(onPatch).toHaveBeenCalledWith('hotkeys.auto_open_run', true, 'set-speak-auto-open-run');
    await new Promise((r) => setTimeout(r, 320));
    expect(screen.getByTestId('save-state-set-speak-auto-open-run')).toHaveTextContent('保存中');
    release();
    await waitFor(() => expect(screen.getByTestId('save-state-set-speak-auto-open-run')).toHaveTextContent('已保存 ✓'));
    // 常驻：不再 1.5 秒后消失。
    await new Promise((r) => setTimeout(r, 1600));
    expect(screen.getByTestId('save-state-set-speak-auto-open-run')).toHaveTextContent('已保存 ✓');
  });

  it('五条守卫规则与总开关都合并成一次补丁、一次等待', async () => {
    const config = cfg({
      speak: {
        mode: 'off',
        confirm: true,
        auto_send_guard: true,
        guard: {
          number: true,
          length_ratio: true,
          low_confidence: true,
          cross_talk: true,
          lang_mismatch: true,
        },
      },
    });
    const onPatch = vi.fn(async () => undefined);
    render(SettingsShell, { props: { config, languages: langs, onPatch } });
    // 单条规则关：一次写入本规则（此处「超长」），不并发补其它键。
    await fireEvent.click(screen.getByTestId('set-speak-guard-rule-1'));
    expect(onPatch).toHaveBeenCalledTimes(1);
    expect(onPatch).toHaveBeenCalledWith('speak', { guard: { length_ratio: false } }, 'set-speak-guard');
    // 总开关关：一次写入 auto_send_guard。
    await fireEvent.click(screen.getByTestId('set-speak-guard-switch'));
    expect(onPatch).toHaveBeenCalledTimes(2);
    expect(onPatch).toHaveBeenLastCalledWith('speak', { auto_send_guard: false }, 'set-speak-guard');

    // 总开关开（全关状态起步）：总开关 + 五条规则同一笔补丁。
    cleanup();
    const off = vi.fn(async () => undefined);
    render(SettingsShell, {
      props: {
        config: cfg({ speak: { mode: 'off', confirm: true, auto_send_guard: false, guard: { number: false, length_ratio: false, low_confidence: false, cross_talk: false, lang_mismatch: false } } }),
        languages: langs,
        onPatch: off,
      },
    });
    await fireEvent.click(screen.getByTestId('set-speak-guard-switch'));
    expect(off).toHaveBeenCalledTimes(1);
    expect(off).toHaveBeenCalledWith(
      'speak',
      {
        auto_send_guard: true,
        guard: { number: true, length_ratio: true, low_confidence: true, cross_talk: true, lang_mismatch: true },
      },
      'set-speak-guard',
    );
  });

  it('保存失败：回滚到改前值，就地原因 + 重试，不锁整页', async () => {
    const onPatch = vi.fn(async () => {
      throw new Error('boom');
    });
    render(SettingsShell, { props: { config: cfg(), languages: langs, onPatch } });
    const sw = screen.getByTestId('set-speak-auto-open-run-switch');
    expect(sw).toHaveAttribute('aria-checked', 'false');
    await fireEvent.click(sw);
    await waitFor(() => expect(screen.getByTestId('save-state-set-speak-auto-open-run')).toHaveTextContent('没保存上'));
    expect(screen.getByTestId('save-state-set-speak-auto-open-run')).toHaveTextContent('重试');
    expect(screen.getByTestId('set-speak-auto-open-run-switch')).toHaveAttribute('aria-checked', 'false');
    // 其它行仍可用
    expect(screen.getByTestId('set-speak-confirm-switch')).not.toBeDisabled();
  });
});

describe('Key 掩码与热键自动开运行', () => {
  it('热键自动开运行默认关，打开写 hotkeys.auto_open_run', async () => {
    const onPatch = vi.fn(async () => cfg({ hotkeys: { auto_open_run: true } }));
    render(SettingsShell, { props: { config: cfg(), languages: langs, onPatch } });
    const sw = screen.getByTestId('set-speak-auto-open-run-switch');
    expect(sw).toHaveAttribute('aria-checked', 'false');
    await fireEvent.click(sw);
    expect(onPatch).toHaveBeenCalledWith('hotkeys.auto_open_run', true, 'set-speak-auto-open-run');
    await waitFor(() => expect(screen.getByTestId('set-speak-auto-open-run-switch')).toHaveAttribute('aria-checked', 'true'));
  });

});

// 票 20：更多组的行尾动作恢复描边次级按钮，命中区 ≥28。
describe('票 08：会话锁说明', () => {
  it('默认设置页会话进行中使用行级同一口径：切换在下一句生效', () => {
    render(SettingsShell, { props: { config: cfg(), languages: langs, sessionRunning: true, onPatch: vi.fn(async () => undefined) } });
    expect(screen.getByTestId('settings-session-note')).toHaveTextContent('会话进行中，切换在下一句生效');
    expect(screen.getByTestId('settings-session-note')).not.toHaveTextContent('下次开始生效');
  });
});

describe('票 20：更多组行尾动作', () => {
  it('同传箱麦克风未装时的「去安装」与「恢复推荐」是描边次级按钮', async () => {
    const onPatch = vi.fn(async () => undefined);
    render(SettingsShell, {
      props: {
        config: cfg({ devices: { virtual_mic: '', virtual_mic_uid: '' } }),
        languages: langs,
        onPatch,
      },
    });
    await waitFor(() => expect(screen.getByTestId('set-more-mic-install')).toBeInTheDocument());
    for (const id of ['set-more-mic-install', 'set-more-perf-restore']) {
      const el = screen.getByTestId(id);
      expect(el.className).toContain('border-[var(--line-strong)]');
      expect(el.className).toContain('h-7');
    }
  });
});
