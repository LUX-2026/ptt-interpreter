// 设置→字幕标签（03 §4）：行与配置键对应、写入都带本行 rowId（N-413）、锁定/共享隐藏/读屏/说话人样式（原 OverlayPage 的覆盖并入这里）。
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import SubtitleTab from './SubtitleTab.svelte';
import type { ConfigView } from '../../types';
import zh from '$lib/i18n/zh-CN.json';
import { SETTING_DEFAULTS } from '../../defaultsScope.svelte';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));

// AC-01：`tap_caps` 事件与 `probe_tap_caps` 命令的先后顺序（慢响应不得覆盖后到的事件）。
const { commands, events, tapCapsListeners } = vi.hoisted(() => {
  const tapCapsListeners: ((e: { payload: { data: unknown } }) => void)[] = [];
  return {
    commands: {
      probeTapCaps: vi.fn(
        async (): Promise<{ status: string; data: unknown }> => ({ status: 'ok', data: { state: 'unprobed' } }),
      ),
    },
    events: {
      deviceChanged: { listen: vi.fn(async () => () => {}) },
      tapCaps: {
        listen: vi.fn(async (cb: (e: { payload: { data: unknown } }) => void) => {
          tapCapsListeners.push(cb);
          return () => {};
        }),
      },
    },
    tapCapsListeners,
  };
});
vi.mock('$lib/bindings', () => ({ commands, events }));

afterEach(cleanup);

const cfg = (over: Record<string, unknown> = {}): ConfigView => ({
  subtitle: { font_size: 20, opacity: 0.82, show: 'both', hide_when_sharing: false, speaker_style: 'color+letter', bg_mode: 'dark_translucent' },
  ui: { announce_subtitles: true },
  perf: { diarization: 'high' },
  ...over,
});

function mount(view: ConfigView | null, extra: Record<string, unknown> = {}) {
  const patch = vi.fn(async () => {});
  render(SubtitleTab, { props: { view, ready: view !== null, patch, ...extra } });
  return { patch };
}

describe('字幕标签：写入键与 rowId', () => {
  it('字号三档、共享隐藏、读屏、标识方式、区分说话人 → 各写对应键，并带所在行的 id', async () => {
    const { patch } = mount(cfg());
    await fireEvent.click(await screen.findByTestId('segmented-26'));
    expect(patch).toHaveBeenLastCalledWith('subtitle.font_size', 26, 'set-subtitle-font-size');

    await fireEvent.click(screen.getByTestId('share-hide'));
    expect(patch).toHaveBeenLastCalledWith('subtitle.hide_when_sharing', true, 'set-subtitle-share');

    await fireEvent.click(screen.getByTestId('announce-switch'));
    expect(patch).toHaveBeenLastCalledWith('ui.announce_subtitles', false, 'set-subtitle-announce');

    await fireEvent.click(screen.getByTestId('segmented-letter'));
    expect(patch).toHaveBeenLastCalledWith('subtitle.speaker_style', 'letter', 'set-subtitle-speaker-style');

    await fireEvent.click(screen.getByRole('switch', { name: '区分不同的人' }));
    expect(patch).toHaveBeenLastCalledWith('perf.diarization', 'off', 'set-subtitle-diar');
  });

  it('边说边显示草稿：自动/开/关三态写 listen.draft_asr（C 档可手动开启），说明里写明内存与 CPU 代价', async () => {
    const { patch } = mount(cfg({ listen: { draft_asr: 'auto' } }), { section: 'more' });
    const row = await screen.findByTestId('set-subtitle-draft');
    expect(zh['settings.sub.draft.desc']).toContain('160MB'); // 完整代价说明放在行标题旁的 HelpTip（N-837B），行内只留一句短说明
    expect(row.textContent).toContain(zh['settings.sub.draft.short']);
    expect(screen.getByTestId('help-set-subtitle-draft')).toBeInTheDocument();
    await fireEvent.click(within(row).getByTestId('segmented-on'));
    expect(patch).toHaveBeenLastCalledWith('listen.draft_asr', 'on', 'set-subtitle-draft');
    await fireEvent.click(within(row).getByTestId('segmented-off'));
    expect(patch).toHaveBeenLastCalledWith('listen.draft_asr', 'off', 'set-subtitle-draft');
  });

  it('出字节奏：默认逐词回显；对方/我说的各写自己的键，带本行 rowId（票 19）', async () => {
    const { patch } = mount(cfg());
    const row = await screen.findByTestId('set-subtitle-rhythm');
    const listen = within(row).getByTestId('set-subtitle-rhythm-listen') as HTMLSelectElement;
    const speak = within(row).getByTestId('set-subtitle-rhythm-speak') as HTMLSelectElement;
    expect(listen.value).toBe('word');
    expect(speak.value).toBe('word');
    expect(row.textContent).toContain(zh['settings.sub.rhythm.desc']);
    expect(row.dataset.settingPath).toBe('subtitle.rhythm.listen,subtitle.rhythm.speak');

    await fireEvent.change(listen, { target: { value: 'sentence' } });
    expect(patch).toHaveBeenLastCalledWith('subtitle.rhythm.listen', 'sentence', 'set-subtitle-rhythm');
    await fireEvent.change(speak, { target: { value: 'sentence' } });
    expect(patch).toHaveBeenLastCalledWith('subtitle.rhythm.speak', 'sentence', 'set-subtitle-rhythm');
  });

  it('识别：判断不准时的处理与发言增量识别，各写既有键并带本行 rowId（票 24）', async () => {
    const { patch } = mount(cfg({ lang: { uncertain: 'ask' }, speak: { incremental_asr: 'auto' } }));
    const uncertain = (await screen.findByTestId('set-adv-subtitle-uncertain-select')) as HTMLSelectElement;
    const incremental = screen.getByTestId('set-adv-subtitle-incremental-select') as HTMLSelectElement;
    expect(uncertain.value).toBe('ask');
    expect(incremental.value).toBe('auto');
    await fireEvent.change(uncertain, { target: { value: 'drop' } });
    expect(patch).toHaveBeenLastCalledWith('lang.uncertain', 'drop', 'set-adv-subtitle-uncertain');
    await fireEvent.change(incremental, { target: { value: 'on' } });
    expect(patch).toHaveBeenLastCalledWith('speak.incremental_asr', 'on', 'set-adv-subtitle-incremental');
  });

  it('出字节奏：已保存的整句值回显（两个方向各自独立）', async () => {
    const view = cfg();
    (view.subtitle as Record<string, unknown>).rhythm = { listen: 'sentence', speak: 'word' };
    mount(view);
    const row = await screen.findByTestId('set-subtitle-rhythm');
    expect((within(row).getByTestId('set-subtitle-rhythm-listen') as HTMLSelectElement).value).toBe('sentence');
    expect((within(row).getByTestId('set-subtitle-rhythm-speak') as HTMLSelectElement).value).toBe('word');
  });

  it('阅读速度成对写中/英每秒字数（父对象一次补丁）', async () => {
    const { patch } = mount(cfg(), { section: 'look' }); // 阅读速度在「更多外观」折叠里，深链展开
    await fireEvent.click(await screen.findByTestId('segmented-fast'));
    expect(patch).toHaveBeenLastCalledWith('subtitle', { read_cps_zh: 12, read_cps_en: 22 }, 'set-subtitle-cps');
  });

  it('原文字号范围 10–40：越界保留输入、行内红字、不写配置；合法值写 subtitle.font_size_raw（2026-11-27）', async () => {
    const { patch } = mount(cfg(), { section: 'more' });
    const row = await screen.findByTestId('set-subtitle-raw-size');
    const input = within(row).getByTestId('set-subtitle-raw-size-input') as HTMLInputElement;
    expect(input).not.toBeDisabled();
    expect(input.value).toBe('13');
    expect(row.textContent).not.toContain(zh['common.not_ready']);
    await fireEvent.change(input, { target: { value: '99' } });
    expect(patch).not.toHaveBeenCalled();
    expect(input.value).toBe('99');
    expect(within(row).getByTestId('set-subtitle-raw-size-input-error')).toHaveTextContent('范围 10–40');
    await fireEvent.change(input, { target: { value: '17' } });
    expect(patch).toHaveBeenLastCalledWith('subtitle.font_size_raw', 17, 'set-subtitle-raw-size');
  });

  it('共享隐藏的说明不承诺“别人一定看不到”；配置未就绪时控件置灰', () => {
    mount(null);
    expect(document.body.textContent).toContain('不保证别人看不到');
    expect(screen.getByTestId('share-hide')).toBeDisabled();
  });

  it('[找回字幕]：没有控制器时置灰；有控制器时发 cmd.overlay.reset_pos 并提示“字幕已显示”', async () => {
    mount(cfg());
    expect(screen.getByTestId('set-subtitle-recover')).toBeDisabled();
    cleanup();
    const run = vi.fn(async () => null);
    mount(cfg(), { controller: { run } });
    await fireEvent.click(screen.getByTestId('set-subtitle-recover'));
    await waitFor(() => expect(run).toHaveBeenCalledWith('cmd.overlay.reset_pos'));
    expect(run).toHaveBeenCalledWith('cmd.overlay.show');
    expect(await screen.findByTestId('set-subtitle-recovered')).toHaveTextContent('字幕已显示');
  });

  it('每个设置行都标注了它写的配置键（data-setting-path），写入的 rowId 就是行的 testid', () => {
    mount(cfg());
    const rows = [...document.querySelectorAll<HTMLElement>('[data-setting-row][data-setting-path]')];
    expect(rows.length).toBeGreaterThan(10);
    for (const r of rows) expect(r.dataset.settingRow).toBe(r.dataset.testid ?? r.getAttribute('data-testid'));
  });
});

describe('字幕标签：AC-01 tap 探测结果', () => {
  it('tap_caps 事件先到、probe_tap_caps 慢响应后到：旧结果不得把开关换回“不支持”', async () => {
    let resolveRead: (v: { status: string; data: unknown }) => void = () => {};
    commands.probeTapCaps.mockClear();
    commands.probeTapCaps.mockImplementationOnce(
      () => new Promise((res) => (resolveRead = res)),
    );
    mount(cfg());
    await waitFor(() => expect(commands.probeTapCaps).toHaveBeenCalled());
    await waitFor(() => expect(tapCapsListeners.length).toBeGreaterThan(0));

    // 探测完成（新的结论）：state=probed → 出现裁剪开关。
    tapCapsListeners.at(-1)!({ payload: { data: { state: 'probed', tap_channels: 2, mic_channels: 1 } } });
    await waitFor(() =>
      expect(within(screen.getByTestId('set-subtitle-trim-mic')).getByRole('switch')).toBeInTheDocument(),
    );

    // 重建中途发出的读取（旧结论 state=unprobed）此刻才返回：不覆盖事件结果。
    resolveRead({ status: 'ok', data: { state: 'unprobed' } });
    await new Promise((r) => setTimeout(r, 0)); // 让命令响应与 Svelte 刷新都落地
    expect(screen.queryByTestId('set-subtitle-trim-mic-unsupported-note')).toBeNull();
    expect(screen.queryByTestId('set-subtitle-trim-mic-checking')).toBeNull();
    expect(within(screen.getByTestId('set-subtitle-trim-mic')).getByRole('switch')).toBeInTheDocument();
  });

  it('三态：unprobed 显示「正在检测…」，不出开关也不说“不支持”', async () => {
    commands.probeTapCaps.mockResolvedValueOnce({ status: 'ok', data: { state: 'unprobed' } });
    mount(cfg());
    expect(await screen.findByTestId('set-subtitle-trim-mic-checking')).toBeInTheDocument();
    expect(within(screen.getByTestId('set-subtitle-trim-mic')).queryByRole('switch')).toBeNull();
    expect(screen.queryByTestId('set-subtitle-trim-mic-unsupported-note')).toBeNull();
  });

  it('三态：probe_failed 显示“当前设备不支持检测”，隐藏开关', async () => {
    commands.probeTapCaps.mockResolvedValueOnce({ status: 'ok', data: { state: 'probe_failed' } });
    mount(cfg());
    expect(await screen.findByTestId('set-subtitle-trim-mic-unsupported-note')).toBeInTheDocument();
    expect(within(screen.getByTestId('set-subtitle-trim-mic')).queryByRole('switch')).toBeNull();
    expect(screen.queryByTestId('set-subtitle-trim-mic-checking')).toBeNull();
  });

  it('三态：probed 显示裁剪开关', async () => {
    commands.probeTapCaps.mockResolvedValueOnce({
      status: 'ok',
      data: { state: 'probed', tap_channels: 4, mic_channels: 1 },
    });
    mount(cfg());
    await waitFor(() =>
      expect(within(screen.getByTestId('set-subtitle-trim-mic')).getByRole('switch')).toBeInTheDocument(),
    );
    expect(screen.queryByTestId('set-subtitle-trim-mic-checking')).toBeNull();
    expect(screen.queryByTestId('set-subtitle-trim-mic-unsupported-note')).toBeNull();
  });
});

describe('字幕标签：显示字幕总开关（subtitle.enabled）', () => {
  it('默认关（缺键读作关）；点开写 subtitle.enabled=true，并带本行 rowId', async () => {
    const { patch } = mount(cfg());
    const sw = await screen.findByTestId('subtitle-enabled');
    expect(sw.getAttribute('aria-checked')).toBe('false');
    await fireEvent.click(sw);
    expect(patch).toHaveBeenLastCalledWith('subtitle.enabled', true, 'set-subtitle-enabled');
  });

  it('配置为开时显示为开；点关写 false', async () => {
    const view = cfg();
    (view.subtitle as Record<string, unknown>).enabled = true;
    const { patch } = mount(view);
    const sw = await screen.findByTestId('subtitle-enabled');
    expect(sw.getAttribute('aria-checked')).toBe('true');
    await fireEvent.click(sw);
    expect(patch).toHaveBeenLastCalledWith('subtitle.enabled', false, 'set-subtitle-enabled');
  });
});

describe('字幕标签：页级重置删除与“已改”标记（P2-16）', () => {
  it('页面没有「恢复此页默认值」；改过的行仍带“已改”', () => {
    mount(cfg({ subtitle: { ...SETTING_DEFAULTS_SUBTITLE(), font_size: 26 } }));
    expect(screen.queryByTestId('set-subtitle-restore')).toBeNull();
    expect(screen.queryByRole('button', { name: /恢复此页默认值/ })).toBeNull();
    expect(screen.getByTestId('changed-set-subtitle-font-size')).toHaveTextContent('已改');
    expect(screen.queryByTestId('changed-set-subtitle-bg')).toBeNull();
  });

  it('键缺省（走默认）不算已改', () => {
    mount(cfg({ subtitle: {}, perf: {}, ui: {} }));
    expect(screen.queryByTestId('changed-set-subtitle-font-size')).toBeNull();
    expect(screen.queryByTestId('set-subtitle-restore')).toBeNull();
  });
});

/** 字幕里本页涉及的键全取默认值（测试用）。 */
function SETTING_DEFAULTS_SUBTITLE(): Record<string, unknown> {
  return {
    enabled: SETTING_DEFAULTS['subtitle.enabled'], show: 'both', font_size: 20, opacity: 0.82, bg_mode: 'dark_translucent',
    hide_when_sharing: false, speaker_style: 'color+letter',
  };
}
