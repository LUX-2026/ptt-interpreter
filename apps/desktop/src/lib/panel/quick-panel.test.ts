// 票 47：快捷面板 8 段结构（运行 → 设备 → 听 → 说 → 记 → 语言 → 术语表 → 出口）。
// 覆盖：固定顺序、运行关置灰（设备 / 出口例外）、七态、术语表展开与整表勾选、出口动作、
// 与首页同源同值、高度随内容；另守「按住说话不是开关」「在听不是第五个开关」。
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { deriveSharedState, type SharedDerivedInput } from '$lib/stores/shared-derived';
import { DEFAULT_LINK_CONFIG } from '$lib/link/scheme';
import zh from '$lib/i18n/zh-CN.json';
import type { VmicStatus } from '$lib/vmic/logic';
import PanelBody from './PanelBody.svelte';
import listenSourceSource from '../listen/ListenSource.svelte?raw';

import {
  PANEL_GROUP_ORDER,
  clampPanelHeight,
  glossarySummary,
  panelMaxHeight,
  sevenState,
  visibilityPatch,
} from './panel-model';

vi.mock('$lib/bindings', async (importOriginal) => {
  const actual = await importOriginal<typeof import('$lib/bindings')>();
  return {
    ...actual,
    commands: {
      ...actual.commands,
      modelsStatus: vi.fn(async () => ({
        status: 'ok',
        data: [
          {
            id: 'tts_melo',
            name: 'Melo TTS',
            status: 'ready',
            engine: 'melo',
            languages: ['zh', 'en'],
            voice_slots: ['tts_zh', 'tts_en'],
            in_use_slots: ['tts_zh'],
            runnable: true,
            job: null,
          },
          {
            id: 'tts_vctk',
            name: 'VCTK',
            status: 'ready',
            engine: 'vctk',
            languages: ['en'],
            voice_slots: ['tts_en'],
            in_use_slots: ['tts_en'],
            runnable: true,
            job: null,
          },
          {
            id: 'tts_fixed',
            name: '更自然的声音包',
            status: 'missing',
            engine: 'kokoro',
            languages: ['zh', 'en'],
            voice_slots: ['tts_zh', 'tts_en'],
            in_use_slots: [],
            runnable: true,
            job: null,
          },
        ],
      })),
      modelsSetPreference: vi.fn(async () => ({ status: 'ok', data: [] })),
      modelsDownload: vi.fn(async () => ({ status: 'ok', data: [] })),
      modelsCancel: vi.fn(async () => ({ status: 'ok', data: null })),
      // 出口「上次会议」行：面板挂载即读一次；固定一场，供顺序与直达测试。
      listSessions: vi.fn(async () => ({
        status: 'ok',
        data: [
          {
            id: 7,
            started_at: Date.now() - 30 * 60_000,
            ended_at: Date.now() - 5 * 60_000,
            utt_count: 12,
            source: 'record',
          },
        ],
      })),
    },
    events: { ...actual.events, downloadProgress: { listen: vi.fn(async () => () => {}) } },
  };
});

const baseInput = (over: Partial<SharedDerivedInput> = {}): SharedDerivedInput => ({
  runEnabled: true,
  consumers: {
    subtitle: { on: false, available: true },
    listen_voice: { on: false, available: true },
    record: { on: false, available: true },
    minutes: { on: false, available: true },
  },
  speakMode: 'hold',
  vmicMissing: false,
  problems: {
    sharing: false,
    restricted: false,
    permissionUnknown: false,
    translateDown: false,
    setupIncomplete: false,
  },
  ...over,
});

const w = (word: string) => ({ word, target: '', misheard: [], on: true });
const tables = [
  { id: 'g1', name: '产品术语', direction: 'mine', on: true, words: ['Zephyr', 'Kokoro', 'Kubernetes', 'Sonnet'].map(w) },
  { id: 'g2', name: '人名与缩写', direction: 'mine', on: true, words: ['Ada', '章总'].map(w) },
  { id: 'g3', name: '对方产品术语', direction: 'peer', on: false, words: ['Phoenix', 'Flywheel'].map(w) },
];

function props(over: Record<string, unknown> = {}) {
  return {
    derived: deriveSharedState(baseInput()),
    recording: false,
    minutesOn: false,
    translateOn: false,
    subtitleOn: false,
    listenVoiceOn: false,
    mic: null,
    ttsOut: null,
    config: { voice: { zh_engine: 'melo', en_engine: 'vctk' } },
    inputName: 'MacBook Pro 麦克风',
    outputName: 'MacBook Pro 扬声器',
    inputs: [{ name: 'MacBook Pro 麦克风', uid: 'm1' }, { name: 'AirPods Pro', uid: 'm2' }],
    outputs: [{ name: 'MacBook Pro 扬声器', uid: 'o1' }, { name: 'AirPods Pro', uid: 'o2' }],
    mine: 'zh',
    peer: 'auto',
    tables,
    hotkeys: { hold: '⌃⌥↩', toggle: '⌃⌥T' },
    onToggleRun: vi.fn(),
    onSetInput: vi.fn(),
    onSetOutput: vi.fn(),
    onSetConfig: vi.fn(),
    onPreviewVoice: vi.fn(),
    onToggleTranslate: vi.fn(),
    onToggleSubtitle: vi.fn(),
    onToggleListenVoice: vi.fn(),
    onSetSpeakMode: vi.fn(),
    onToggleRecord: vi.fn(),
    onToggleMinutes: vi.fn(),
    onSetLang: vi.fn(),
    onSwapLang: vi.fn(),
    onToggleGlossary: vi.fn(),
    onOpenGlossarySettings: vi.fn(),
    onOpenPhrases: vi.fn(),
    onOpenMain: vi.fn(),
    onOpenLast: vi.fn(),
    onQuit: vi.fn(),
    onInstallVmic: vi.fn(),
    warnings: [] as { code: string; action: string }[],
    onFixWarnings: vi.fn(),
    ...over,
  };
}

afterEach(cleanup);

// 票 13：配置读不到 = unknown，不按缺省值铺设备 / 方案 / 语言；出口仍保留。
describe('票 13：面板配置读不到', () => {
  it('显示「暂时读不到配置」+ 重试，配置区整段不渲染；重试回调可用', async () => {
    const onRetryConfig = vi.fn();
    render(PanelBody, props({ configState: 'failed', onRetryConfig }));
    expect(screen.getByTestId('panel-config-unknown')).toHaveTextContent('暂时读不到配置');
    expect(screen.queryByTestId('panel-fixed-top')).toBeNull();
    expect(screen.queryByTestId('panel-scroll-wrap')).toBeNull();
    expect(screen.getByTestId('panel-fixed-bottom')).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('panel-config-retry'));
    expect(onRetryConfig).toHaveBeenCalledTimes(1);
  });

  it('读取中：显示「加载中」，不冒充读取失败、不给重试（还没失败）', () => {
    render(PanelBody, props({ configState: 'loading' }));
    expect(screen.getByTestId('panel-config-unknown')).toHaveTextContent(zh['common.loading']);
    expect(screen.getByTestId('panel-config-unknown')).not.toHaveTextContent(zh['config.read_unknown']);
    expect(screen.queryByTestId('panel-config-retry')).toBeNull();
  });
});

describe('听组两个可见性开关各写对键（票 05 / D4）', () => {
  it('「翻译字幕」写 listen.enabled，「打开/收起字幕」写 subtitle.enabled，两行各自读自己的值', async () => {
    const onToggleTranslate = vi.fn();
    const onToggleSubtitle = vi.fn();
    render(PanelBody, props({ translateOn: false, subtitleOn: true, onToggleTranslate, onToggleSubtitle }));

    const translateRow = screen.getByTestId('panel-translate-row');
    expect(translateRow).toHaveTextContent(zh['panel.translate.open']);
    const subtitleRow = screen.getByTestId('panel-subtitle-row');
    expect(subtitleRow).toHaveTextContent(zh['panel.subtitle.close']);

    await fireEvent.click(within(translateRow).getByRole('switch'));
    expect(onToggleTranslate).toHaveBeenCalledWith(true);
    expect(onToggleSubtitle).not.toHaveBeenCalled();

    await fireEvent.click(within(subtitleRow).getByRole('switch'));
    expect(onToggleSubtitle).toHaveBeenCalledWith(false);
    expect(onToggleTranslate).toHaveBeenCalledTimes(1);
  });

  it('关翻译字幕时听译文在跑：先就地确认「一起关」，确认后一并关闭依赖', async () => {
    const onToggleTranslate = vi.fn();
    const onToggleListenVoice = vi.fn();
    render(
      PanelBody,
      props({
        translateOn: true,
        listenVoiceOn: true,
        onToggleTranslate,
        onToggleListenVoice,
      }),
    );
    await fireEvent.click(within(screen.getByTestId('panel-translate-row')).getByRole('switch'));
    expect(onToggleTranslate).not.toHaveBeenCalled();
    expect(screen.getByTestId('panel-translate-confirm')).toBeTruthy();
    await fireEvent.click(screen.getByTestId('panel-translate-confirm-all'));
    expect(onToggleTranslate).toHaveBeenCalledWith(false);
    expect(onToggleListenVoice).toHaveBeenCalledWith(false);
  });

  it('打开及时总结不绑定「打开/收起字幕」：仍可点，只回调 subtitle.enabled（验收 17）', async () => {
    const onToggleSubtitle = vi.fn();
    render(PanelBody, props({ minutesOn: true, subtitleOn: true, onToggleSubtitle }));
    const sw = within(screen.getByTestId('panel-subtitle-row')).getByRole('switch');
    expect(sw).not.toBeDisabled();
    await fireEvent.click(sw);
    expect(onToggleSubtitle).toHaveBeenCalledWith(false);
  });

  it('写入补丁：翻译字幕只动 listen.enabled，字幕窗可见性只动 subtitle.enabled', () => {
    expect(visibilityPatch('translate', true)).toEqual({ listen: { enabled: true } });
    expect(visibilityPatch('translate', false)).toEqual({ listen: { enabled: false } });
    expect(visibilityPatch('subtitle', true)).toEqual({ subtitle: { enabled: true } });
    expect(visibilityPatch('subtitle', false)).toEqual({ subtitle: { enabled: false } });
  });
});

describe('8 段固定顺序', () => {
  it('DOM 顺序 = 运行 → 设备 → 听 → 说 → 记 → 语言 → 术语表 → 出口', () => {
    render(PanelBody, props());
    const groups = [...screen.getByTestId('panel-shell').querySelectorAll('[data-group]')].map(
      (el) => el.getAttribute('data-group'),
    );
    expect(groups).toEqual([...PANEL_GROUP_ORDER]);
  });
});

describe('运行关：其余可见但置灰，设备与出口例外', () => {
  it('听 / 说 / 记 / 语言 / 术语表套置灰层，设备与出口不套；设备仍可改', async () => {
    const onSetInput = vi.fn();
    render(
      PanelBody,
      props({ derived: deriveSharedState(baseInput({ runEnabled: false })), onSetInput }),
    );
    for (const id of ['listen', 'speak', 'record', 'language', 'glossary']) {
      const group = screen.getByTestId(`panel-${id}-group`);
      expect(group).toBeInTheDocument(); // 可见
      expect(group.parentElement?.classList.contains('muted')).toBe(true);
      // inert（DOM 属性）：不可点、不可聚焦、不进辅助技术（§8「禁用行不响应且不可聚焦」）。
      expect((group.parentElement as HTMLElement).inert).toBe(true);
    }
    expect(screen.getByTestId('panel-device-group').closest('.muted-wrap')).toBeNull();
    expect(screen.getByTestId('panel-exit-group').closest('.muted-wrap')).toBeNull();
    expect(screen.getByTestId('panel-device-group').closest('.muted')).toBeNull();
    expect(screen.getByTestId('panel-exit-group').closest('.muted')).toBeNull();

    const select = screen.getByTestId('panel-device-input') as HTMLSelectElement;
    await fireEvent.change(select, { target: { value: 'AirPods Pro' } });
    expect(onSetInput).toHaveBeenCalledWith('AirPods Pro');
  });

  it('运行开时中间各组不带 inert；运行关时正好 5 个 muted 层带 inert', () => {
    const first = render(PanelBody, props());
    for (const id of ['listen', 'speak', 'record', 'language', 'glossary']) {
      expect((screen.getByTestId(`panel-${id}-group`).parentElement as HTMLElement).inert).toBe(false);
    }
    first.unmount();

    render(PanelBody, props({ derived: deriveSharedState(baseInput({ runEnabled: false })) }));
    const wraps = [...screen.getByTestId('panel-shell').querySelectorAll<HTMLElement>('.muted-wrap')];
    expect(wraps).toHaveLength(5);
    expect(wraps.every((el) => el.inert)).toBe(true);
  });

  it('运行关：不常显七态（正常态折叠），在听「没在听」，设备组尾写「开运行后生效」', () => {
    render(
      PanelBody,
      props({
        derived: deriveSharedState(baseInput({ runEnabled: false })),
        deviceTouched: true,
      }),
    );
    expect(screen.queryByTestId('panel-run-status')).toBeNull();
    expect(screen.getByTestId('panel-run-listen')).toHaveTextContent('没在听');
    expect(screen.getByTestId('panel-device-after-run')).toHaveTextContent('开运行后生效');
  });
});

describe('七态（只读，与字幕顶栏同一套词）', () => {
  it.each([
    ['未运行', baseInput({ runEnabled: false })],
    ['待命', baseInput()],
    [
      '翻译中',
      baseInput({
        consumers: {
          subtitle: { on: true, available: true },
          listen_voice: { on: false, available: true },
          record: { on: false, available: true },
          minutes: { on: false, available: true },
        },
      }),
    ],
  ])('正常态「%s」不常显七态行（票 76 瘦身）', (text, input) => {
    expect(sevenState(deriveSharedState(input as SharedDerivedInput))).toBeDefined();
    render(PanelBody, props({ derived: deriveSharedState(input as SharedDerivedInput) }));
    expect(screen.queryByTestId('panel-run-status')).toBeNull();
  });

  it.each([
    [
      '原声 →',
      baseInput({
        speakMode: 'auto',
        problems: { ...baseInput().problems, translateDown: true },
      }),
    ],
    [
      '原声 ←',
      baseInput({
        consumers: {
          subtitle: { on: true, available: true },
          listen_voice: { on: false, available: true },
          record: { on: false, available: true },
          minutes: { on: false, available: true },
        },
        problems: { ...baseInput().problems, translateDown: true },
      }),
    ],
    [
      '原声 ↔',
      baseInput({
        speakMode: 'auto',
        consumers: {
          subtitle: { on: true, available: true },
          listen_voice: { on: false, available: true },
          record: { on: false, available: true },
          minutes: { on: false, available: true },
        },
        problems: { ...baseInput().problems, translateDown: true },
      }),
    ],
  ])('异常态「%s」常显且只有这一行', (text, input) => {
    expect(sevenState(deriveSharedState(input as SharedDerivedInput))).toBeDefined();
    render(PanelBody, props({ derived: deriveSharedState(input as SharedDerivedInput) }));
    expect(screen.getByTestId('panel-run-status').textContent).toBe(text);
    expect(screen.getAllByTestId('panel-run-status')).toHaveLength(1);
  });

  it('受限只由结论行说一次，不再重复七态行（票 21）', () => {
    render(
      PanelBody,
      props({
        derived: deriveSharedState(
          baseInput({ problems: { ...baseInput().problems, restricted: true } }),
        ),
      }),
    );
    expect(screen.queryByTestId('panel-run-status')).toBeNull();
    expect(screen.getByTestId('panel-run-conclusion')).toHaveTextContent('受限');
  });

  it('状态词不可点、没有按钮（信息不是控件）', () => {
    render(
      PanelBody,
      props({
        derived: deriveSharedState(
          baseInput({
            consumers: {
              subtitle: { on: true, available: true },
              listen_voice: { on: false, available: true },
              record: { on: false, available: true },
              minutes: { on: false, available: true },
            },
            problems: { ...baseInput().problems, translateDown: true },
          }),
        ),
      }),
    );
    const status = screen.getByTestId('panel-run-status');
    expect(status.querySelector('button')).toBeNull();
    expect(status.getAttribute('role')).toBeNull();
  });

  it('链路相位行只在有值时出现，且留在运行组内（不挤进开关行）', () => {
    render(PanelBody, props());
    expect(screen.queryByTestId('panel-run-phase')).toBeNull();
    cleanup();
    render(PanelBody, props({ phaseLine: '连接中' }));
    const line = screen.getByTestId('panel-run-phase');
    expect(line).toHaveTextContent('连接中');
    const runGroup = screen.getByTestId('panel-shell').querySelector('[data-group="run"]');
    expect(runGroup).toContainElement(line);
  });
});

describe('结论行与在听行', () => {
  it('结论与管道状态分层：开关行独立，结论在管道之前，不再读成三条并列状态（票 06）', () => {
    const input = baseInput({
      consumers: {
        subtitle: { on: true, available: true },
        listen_voice: { on: false, available: true },
        record: { on: false, available: true },
        minutes: { on: false, available: true },
      },
    });
    render(PanelBody, props({ derived: deriveSharedState(input) }));

    const switchRow = screen.getByTestId('panel-run-switch-row');
    const readonly = screen.getByTestId('panel-run-readonly');
    const conclusion = screen.getByTestId('panel-run-conclusion');
    const listen = screen.getByTestId('panel-run-listen');

    // 开关是动作，只读事实在另一个容器；三者仍各自可见。
    expect(switchRow).toHaveTextContent('运行中');
    expect(switchRow).not.toContainElement(readonly);
    expect(readonly).toContainElement(conclusion);
    expect(readonly).toContainElement(listen);
    expect(conclusion).toHaveTextContent('可以开会了');
    expect(listen).toHaveTextContent('在听 · 翻译字幕');

    // 结论（能不能用）先于管道（有没有在跑）。
    expect(conclusion.closest('[data-role="conclusion"]')).not.toBeNull();
    expect(listen.closest('[data-role="pipeline"]')).not.toBeNull();
    expect(
      conclusion.compareDocumentPosition(listen) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  it('结论是运行组最大文字、独占一行；「运行中」回到开关行名（票 21）', () => {
    render(PanelBody, props());
    const conclusion = screen.getByTestId('panel-run-conclusion');
    const switchRow = screen.getByTestId('panel-run-switch-row');
    // 结论独占一行、不在开关行里；开关行名只说「运行中」。
    expect(switchRow).toContainElement(screen.getByTestId('panel-run-label'));
    expect(conclusion.closest('[data-testid="panel-run-switch-row"]')).toBeNull();
    expect(conclusion.closest('[data-role="conclusion"]')).not.toBeNull();
    // jsdom 不注入 Svelte 样式也不解析 var()，字号只能查源（同 SettingsSearch 焦点令牌测试口径）。
    const src = readFileSync(resolve(process.cwd(), 'src/lib/panel/RunGroup.svelte'), 'utf8');
    const conclusionBlock = /\.conclusion\s*\{([\s\S]*?)\}/.exec(src)?.[1] ?? '';
    const labelBlock = /\.label\s*\{([\s\S]*?)\}/.exec(src)?.[1] ?? '';
    expect(conclusionBlock).toContain('font-size: var(--fs-title-sm)');
    expect(labelBlock).toContain('font-size: var(--fs-body)');
  });

  it('受限块去重：「受限」与「重启同传箱」各只出现一次（票 21）', () => {
    render(
      PanelBody,
      props({
        derived: deriveSharedState(
          baseInput({ problems: { ...baseInput().problems, restricted: true } }),
        ),
        permissionDenied: true,
      }),
    );
    const run = screen.getByTestId('panel-run-group');
    const text = run.textContent ?? '';
    expect(text.match(/受限/g) ?? []).toHaveLength(1);
    expect(text.match(/重启同传箱/g) ?? []).toHaveLength(1);
    expect(screen.getByTestId('panel-run-restart')).toHaveTextContent(zh['perm.restart_action']);
    expect(screen.getByTestId('panel-run-restart-hint')).toHaveTextContent('授权后要');
  });

  it('结论前有状态点：就绪绿、受限红，点随结论级别走且不读屏（票 13）', () => {
    render(PanelBody, props());
    const dot = screen.getByTestId('panel-run-conclusion-dot');
    expect(dot).toHaveAttribute('data-level', 'ready');
    expect(dot).toHaveAttribute('aria-hidden', 'true');

    cleanup();
    render(
      PanelBody,
      props({
        derived: deriveSharedState(
          baseInput({ problems: { ...baseInput().problems, restricted: true } }),
        ),
      }),
    );
    expect(screen.getByTestId('panel-run-conclusion-dot')).toHaveAttribute('data-level', 'restricted');
  });

  it('只显示最严重一条，其余折成「还有 N 项」；在听按固定顺序列出原因', () => {
    const input = baseInput({
      consumers: {
        subtitle: { on: true, available: true },
        listen_voice: { on: true, available: true },
        record: { on: true, available: true },
        minutes: { on: false, available: true },
      },
      problems: {
        sharing: false,
        restricted: true,
        permissionUnknown: true,
        translateDown: true,
        setupIncomplete: true,
      },
    });
    render(PanelBody, props({ derived: deriveSharedState(input) }));
    expect(screen.getByTestId('panel-run-conclusion')).toHaveTextContent('受限');
    expect(screen.getByTestId('panel-run-extra')).toHaveTextContent('还有 3 项');
    expect(screen.getByTestId('panel-run-listen')).toHaveTextContent('在听 · 翻译字幕、听译文、记录');
  });

  it('在听行不是第五个开关：没有 switch / button', () => {
    render(PanelBody, props());
    const line = screen.getByTestId('panel-run-listen');
    expect(within(line).queryByRole('switch')).toBeNull();
    expect(within(line).queryByRole('button')).toBeNull();
    // 运行组只有运行总开关一个开关。
    expect(within(screen.getByTestId('panel-run-group')).getAllByRole('switch')).toHaveLength(1);
  });
});

describe('设备组', () => {
  it('输入 / 输出 / 两槽声音与首页同源同值', async () => {
    render(PanelBody, props({ mic: 'AirPods Pro', ttsOut: 'AirPods Pro' }));
    expect((screen.getByTestId('panel-device-input') as HTMLSelectElement).value).toBe('AirPods Pro');
    expect((screen.getByTestId('panel-device-output') as HTMLSelectElement).value).toBe('AirPods Pro');
    // 票 08：模型状态读到真实 ready 后才显示模型音色（之前为「无法确认」）。
    await vi.waitFor(() => expect(screen.getByTestId('voice-slot-zh-label')).toHaveTextContent('中文声音 · 女声 · 快'));
    expect(screen.getByTestId('voice-slot-en-label')).toHaveTextContent('英文声音 · 男声 · 中低音');
  });

  it('中文声音「更换」就地展开该语言列表，底部「展开全部中文音色」', async () => {
    render(PanelBody, props());
    expect(screen.queryByTestId('voice-list-zh')).toBeNull();
    await fireEvent.click(screen.getByTestId('voice-slot-zh-change'));
    expect(screen.getByTestId('voice-list-zh')).toBeInTheDocument();
    expect(screen.getByTestId('voice-expand-zh')).toHaveTextContent('展开全部中文音色');
    await fireEvent.click(screen.getByTestId('voice-expand-zh'));
    expect(screen.queryByTestId('voice-expand-zh')).toBeNull();
    expect(screen.getByTestId('voice-item-zh-tts_fixed:kokoro-102')).toBeInTheDocument();
  });

  it('「用这个声音」回调该槽 patch，选完收起列表', async () => {
    const onSetConfig = vi.fn();
    render(PanelBody, props({ onSetConfig }));
    await fireEvent.click(screen.getByTestId('voice-slot-en-change'));
    await fireEvent.click(screen.getByTestId('voice-use-en-tts_fixed:kokoro-0'));
    expect(onSetConfig).toHaveBeenCalledWith({ voice: { en_engine: 'kokoro', en_kokoro_voice: '0' } });
    expect(screen.queryByTestId('voice-list-en')).toBeNull();
  });
});

describe('听、说、记', () => {
  it('听组行名随状态切换，开关只通知自己的回调', async () => {
    const onToggleSubtitle = vi.fn();
    const onToggleListenVoice = vi.fn();
    render(PanelBody, props({ onToggleSubtitle, onToggleListenVoice }));
    expect(screen.getByTestId('panel-subtitle-row')).toHaveTextContent('打开字幕');
    expect(screen.getByTestId('panel-listen-row')).toHaveTextContent('打开听译文');
    await fireEvent.click(screen.getByRole('switch', { name: zh['panel.subtitle.switch_aria'] }));
    expect(onToggleSubtitle).toHaveBeenCalledWith(true);
    await fireEvent.click(screen.getByRole('switch', { name: '听译文开关' }));
    expect(onToggleListenVoice).toHaveBeenCalledWith(true);
  });

  it('发言方式是三态分段控件，选中态互斥；按住说话键位只读提示', async () => {
    const onSetSpeakMode = vi.fn();
    render(PanelBody, props({ speakMode: 'hold', onSetSpeakMode }));
    const group = screen.getByTestId('panel-speak-mode');
    expect(group).toHaveAttribute('role', 'radiogroup');
    expect(screen.getByTestId('panel-speak-hold')).toHaveAttribute('aria-checked', 'true');
    for (const id of ['off', 'auto']) expect(screen.getByTestId(`panel-speak-${id}`)).toHaveAttribute('aria-checked', 'false');
    expect(screen.getByTestId('panel-speak-hold')).toHaveTextContent('按住说话');
    expect(screen.getByTestId('panel-speak-group')).toHaveTextContent('⌃⌥↩'); // 选中「按住说话」时键位只读提示在组尾
    await fireEvent.click(screen.getByTestId('panel-speak-auto'));
    expect(onSetSpeakMode).toHaveBeenCalledWith('auto');
  });

  it('说组有「常用语」入口，点开进入常用语列表（⌃⌥1–6 与托盘子菜单不变）', async () => {
    const onOpenPhrases = vi.fn();
    render(
      PanelBody,
      props({
        onOpenPhrases,
        config: { speak: { phrases: [{ id: 'p1', label: '稍等', text: '请稍等一下' }] } },
      }),
    );
    const entry = within(screen.getByTestId('panel-speak-group')).getByTestId('panel-speak-phrases');
    expect(entry).toHaveTextContent('常用语');
    await fireEvent.click(entry);
    expect(onOpenPhrases).toHaveBeenCalledTimes(1);
  });

  it('还没有常用语时给一行空状态：说明 + 去设置添加，不铺卡片', async () => {
    const onOpenPhrases = vi.fn();
    render(PanelBody, props({ onOpenPhrases }));
    const group = within(screen.getByTestId('panel-speak-group'));
    // 空列表不渲染入口链接，改渲染一行说明 + 文字链。
    expect(group.queryByTestId('panel-speak-phrases')).toBeNull();
    const empty = group.getByTestId('panel-speak-phrases-empty');
    expect(empty).toHaveTextContent('还没有常用语');
    const add = group.getByTestId('panel-speak-phrases-add');
    expect(add).toHaveTextContent('去设置添加');
    await fireEvent.click(add);
    expect(onOpenPhrases).toHaveBeenCalledTimes(1);
  });

  it('记组：记录中写「停止记录 / 正在记录」，及时总结独立开关', async () => {
    const onToggleRecord = vi.fn();
    const onToggleMinutes = vi.fn();
    render(PanelBody, props({ recording: true, minutesOn: true, onToggleRecord, onToggleMinutes }));
    expect(screen.getByTestId('panel-record-row')).toHaveTextContent('停止记录');
    expect(screen.getByTestId('panel-record-status')).toHaveTextContent('正在记录');
    expect(screen.getByTestId('panel-minutes-row')).toHaveTextContent('关闭及时总结');
    await fireEvent.click(screen.getByRole('switch', { name: '记录开关' }));
    expect(onToggleRecord).toHaveBeenCalledWith(false);
    await fireEvent.click(screen.getByRole('switch', { name: '及时总结开关' }));
    expect(onToggleMinutes).toHaveBeenCalledWith(false);
  });
});

describe('语言与术语表', () => {
  it('我说 / 对方说显示同源值，对调是一个独立动作', async () => {
    const onSwapLang = vi.fn();
    const onSetLang = vi.fn();
    render(PanelBody, props({ mine: 'zh', peer: 'auto', onSwapLang, onSetLang }));
    expect((screen.getByTestId('panel-language-mine') as HTMLSelectElement).value).toBe('zh');
    expect((screen.getByTestId('panel-language-peer') as HTMLSelectElement).value).toBe('auto');
    expect(screen.getByTestId('panel-language-peer')).toHaveTextContent('自动识别');
    await fireEvent.click(screen.getByTestId('panel-language-swap'));
    expect(onSwapLang).toHaveBeenCalledTimes(1);
    await fireEvent.change(screen.getByTestId('panel-language-mine'), { target: { value: 'en' } });
    expect(onSetLang).toHaveBeenCalledWith('mine', 'en');
  });

  it('折叠摘要只写在用词条总数；一张都没勾时只写状态，不重复组标题', () => {
    // 产品设计定稿：#170 起摘要不再带「术语表 ·」前缀（标题已经写了「术语表」）。
    expect(glossarySummary(tables)).toBe('6 个词在用');
    expect(glossarySummary(tables.map((t) => ({ ...t, on: false })))).toBe('没有在用的词');
    // PNL-1 / PNL-2：摘要与组标题不能同名、也不能包含标题。
    expect(zh['panel.glossary.summary_none']).not.toBe(zh['panel.glossary.title']);
    expect(zh['panel.glossary.summary']).not.toContain(zh['panel.glossary.title']);
    // 整组可见文字里「术语表」只出现一次（组标题），摘要行只报状态。
    const countTitle = (el: HTMLElement): number => (el.textContent?.match(/术语表/g) ?? []).length;
    render(PanelBody, props({ tables: tables.map((t) => ({ ...t, on: false })) }));
    expect(countTitle(screen.getByTestId('panel-glossary-group'))).toBe(1);
    expect(screen.getByTestId('panel-glossary-toggle')).toHaveTextContent('没有在用的词');
    cleanup();
    render(PanelBody, props());
    expect(countTitle(screen.getByTestId('panel-glossary-group'))).toBe(1);
    expect(screen.getByTestId('panel-glossary-toggle')).toHaveTextContent('6 个词在用');
  });

  it('默认折叠行带「管理」入口：点它去设置，且不展开列表', async () => {
    const onOpenGlossarySettings = vi.fn();
    render(PanelBody, props({ onOpenGlossarySettings }));
    const manage = screen.getByTestId('panel-glossary-manage');
    expect(manage).toHaveTextContent('管理');
    await fireEvent.click(manage);
    expect(onOpenGlossarySettings).toHaveBeenCalledTimes(1);
    // 「管理」不是展开动作：列表仍折叠。
    expect(screen.queryByTestId('panel-glossary-mine')).toBeNull();
  });

  it('展开后列全部术语表，不设条数上限、不组内滚动', async () => {
    const many = Array.from({ length: 30 }, (_, i) => ({
      id: `t${i}`,
      name: `表${i}`,
      direction: 'mine',
      on: true,
      words: [],
    }));
    render(PanelBody, props({ tables: many }));
    await fireEvent.click(screen.getByTestId('panel-glossary-toggle'));
    expect(screen.getAllByTestId(/^panel-glossary-table-/)).toHaveLength(30);
  });

  it('展开后按我说 / 对方说两栏列已有表，勾整表即回调', async () => {
    const onToggleGlossary = vi.fn();
    render(PanelBody, props({ onToggleGlossary }));
    expect(screen.queryByTestId('panel-glossary-mine')).toBeNull();
    await fireEvent.click(screen.getByTestId('panel-glossary-toggle'));
    expect(screen.getByTestId('panel-glossary-mine')).toHaveTextContent('产品术语');
    expect(screen.getByTestId('panel-glossary-mine')).toHaveTextContent('人名与缩写');
    expect(screen.getByTestId('panel-glossary-peer')).toHaveTextContent('对方产品术语');
    const table = screen.getByTestId('panel-glossary-table-g3') as HTMLInputElement;
    expect(table.checked).toBe(false);
    await fireEvent.click(table);
    expect(onToggleGlossary).toHaveBeenCalledWith('g3', true);
  });

  it('展开后把术语表第一行带入视野（票 21）', async () => {
    const scroll = vi.fn();
    const orig = Element.prototype.scrollIntoView;
    Element.prototype.scrollIntoView = scroll;
    try {
      render(PanelBody, props());
      await fireEvent.click(screen.getByTestId('panel-glossary-toggle'));
      await tick();
      expect(scroll).toHaveBeenCalledTimes(1);
      expect(scroll).toHaveBeenCalledWith({ block: 'nearest' });
    } finally {
      Element.prototype.scrollIntoView = orig;
    }
  });

  it('还没有术语表：给一条去设置的路，不置灰、不写成故障', async () => {
    const onOpenGlossarySettings = vi.fn();
    render(PanelBody, props({ tables: [], onOpenGlossarySettings }));
    await fireEvent.click(screen.getByTestId('panel-glossary-toggle'));
    expect(screen.getByTestId('panel-glossary-empty')).toHaveTextContent('还没有术语表');
    await fireEvent.click(screen.getByTestId('panel-glossary-settings'));
    expect(onOpenGlossarySettings).toHaveBeenCalledTimes(1);
  });
});

describe('出口', () => {
  it('打开主窗口与退出分别回调；运行关着也可用', async () => {
    const onOpenMain = vi.fn();
    const onQuit = vi.fn();
    render(
      PanelBody,
      props({
        derived: deriveSharedState(baseInput({ runEnabled: false })),
        onOpenMain,
        onQuit,
      }),
    );
    await fireEvent.click(screen.getByTestId('panel-open-main'));
    expect(onOpenMain).toHaveBeenCalledTimes(1);
    await fireEvent.click(screen.getByTestId('panel-exit'));
    expect(onQuit).toHaveBeenCalledTimes(1);
  });

  it('上次会议在打开主窗口之上；退出隔开并降权，点上次会议带 session id 回调（票 06）', async () => {
    const onOpenLast = vi.fn();
    render(PanelBody, props({ onOpenLast }));

    const last = await screen.findByTestId('panel-last-meeting');
    const openMain = screen.getByTestId('panel-open-main');
    const separator = screen.getByTestId('panel-exit-separator');
    const exit = screen.getByTestId('panel-exit');

    const follows = (a: HTMLElement, b: HTMLElement) =>
      (a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING) !== 0;
    expect(follows(last, openMain)).toBe(true);
    expect(follows(openMain, separator)).toBe(true);
    expect(follows(separator, exit)).toBe(true);
    expect(separator.tagName).toBe('HR');
    expect(screen.getByRole('separator')).toBe(separator);
    expect(openMain.getAttribute('data-variant')).not.toBe('quiet');
    expect(exit.getAttribute('data-variant')).toBe('quiet');
    // 票 21：退出恢复描边次级按钮，仍低于「打开主窗口」的主按钮权重。
    expect(exit).toHaveClass('panel-secondary');

    await fireEvent.click(last);
    expect(onOpenLast).toHaveBeenCalledWith(7);
  });
});

describe('滚动区淡出与记录定位（票 21）', () => {
  it('底部淡出遮罩：还有内容在下方时出现，滚到底消失', async () => {
    render(PanelBody, props());
    const sc = screen.getByTestId('panel-scroll');
    Object.defineProperty(sc, 'clientHeight', { configurable: true, value: 100 });
    Object.defineProperty(sc, 'scrollHeight', { configurable: true, value: 300 });
    await fireEvent.scroll(sc);
    expect(screen.getByTestId('panel-scroll-fade')).toBeInTheDocument();
    Object.defineProperty(sc, 'scrollTop', { configurable: true, value: 200 });
    await fireEvent.scroll(sc);
    expect(screen.queryByTestId('panel-scroll-fade')).toBeNull();
  });

  it('记录中打开面板：把记录组带入视野，保证「停止记录」首屏可见', async () => {
    const scroll = vi.fn();
    const orig = Element.prototype.scrollIntoView;
    Element.prototype.scrollIntoView = scroll;
    try {
      render(PanelBody, props({ recording: true }));
      await tick();
      await tick();
      const group = screen.getByTestId('panel-record-group');
      expect(screen.getByTestId('panel-record-row')).toHaveTextContent('停止记录');
      expect(scroll.mock.contexts[0]).toBe(group);
      expect(scroll).toHaveBeenCalledWith({ block: 'start' });
    } finally {
      Element.prototype.scrollIntoView = orig;
    }
  });

  it('记录中面板每次重新显示都重新定位记录组（票 29）', async () => {
    const scroll = vi.fn();
    const orig = Element.prototype.scrollIntoView;
    Element.prototype.scrollIntoView = scroll;
    try {
      const r = render(PanelBody, props({ recording: true, displaySeq: 0 }));
      await tick();
      await tick();
      expect(scroll).toHaveBeenCalledTimes(1);
      // 面板 hide 不销毁；重新显示时宿主递增 displaySeq，内容区必须再次滚到记录组顶部。
      await r.rerender(props({ recording: true, displaySeq: 1 }));
      await tick();
      await tick();
      expect(scroll).toHaveBeenCalledTimes(2);
      expect(scroll.mock.contexts[1]).toBe(screen.getByTestId('panel-record-group'));
    } finally {
      Element.prototype.scrollIntoView = orig;
    }
  });
});

describe('听组方案行（票 06）', () => {
  const sourceProps = {
    listenSource: { source: 'system' as const, roomMic: null },
    onSetListenSource: vi.fn(),
    onSetRoomMic: vi.fn(),
  };

  it('方案在听源与翻译字幕之前，并就地说明当前方案的后果', () => {
    render(PanelBody, props({ link: { ...DEFAULT_LINK_CONFIG }, ...sourceProps }));

    const group = screen.getByTestId('panel-listen-group');
    const scheme = within(group).getByTestId('scheme-listen');
    const consequence = within(group).getByTestId('scheme-listen-consequence');
    const source = within(group).getByTestId('listen-source');
    const translate = within(group).getByTestId('panel-translate-row');

    expect(consequence).toHaveTextContent(zh['scheme.consequence.local']);
    expect(
      scheme.compareDocumentPosition(source) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      scheme.compareDocumentPosition(translate) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  it('方案是云端时后果行写「需要网络」', () => {
    render(
      PanelBody,
      props({
        link: { ...DEFAULT_LINK_CONFIG, listenScheme: 'cloud' },
        linkConsent: { gemini: true, doubao: true },
        ...sourceProps,
      }),
    );
    expect(screen.getByTestId('scheme-listen-consequence')).toHaveTextContent(
      zh['scheme.consequence.cloud'],
    );
  });

  it('票 14：纯本地不因文字路由配了云端而写「文字上云」', () => {
    render(
      PanelBody,
      props({
        link: { ...DEFAULT_LINK_CONFIG },
        config: {
          llm: {
            tasks: { translate: { mode: 'cloud', primary: 'openai' } },
            backends: { openai: { kind: 'openai_compat' } },
          },
        },
        ...sourceProps,
      }),
    );
    expect(screen.getByTestId('scheme-listen-consequence')).toHaveTextContent(
      zh['scheme.consequence.local'],
    );
  });
});

describe('运行组：停止运行立即生效（2026-11-18 用户反馈）', () => {
  it('点停止立即回调 false；面板没有确认块，也不出现「关运行」字样', async () => {
    const onToggleRun = vi.fn();
    render(PanelBody, props({ onToggleRun }));
    const run = screen.getByRole('switch', { name: '停止运行' });
    await fireEvent.click(run);
    expect(onToggleRun).toHaveBeenCalledWith(false);
    expect(screen.queryByText('关运行')).toBeNull();
    expect(screen.queryByText('取消')).toBeNull();
    expect(screen.getByTestId('panel-run-group')).not.toHaveTextContent('关运行');
  });

  it('停完给可撤销行；字幕有内容且记录关着时追加「这次的字幕不会保存」', async () => {
    const onToggleRun = vi.fn();
    render(
      PanelBody,
      props({
        derived: deriveSharedState(baseInput({ runEnabled: false })),
        undoVisible: true,
        undoNotice: true,
        onToggleRun,
      }),
    );
    const undo = screen.getByTestId('panel-run-undo');
    expect(undo).toHaveTextContent('运行已停止 · 撤销');
    expect(undo).toHaveTextContent('这次的字幕不会保存');
    await fireEvent.click(undo);
    expect(onToggleRun).toHaveBeenCalledWith(true);
  });

  it('没有字幕内容时撤销行不追加告知', () => {
    render(
      PanelBody,
      props({
        derived: deriveSharedState(baseInput({ runEnabled: false })),
        undoVisible: true,
        undoNotice: false,
      }),
    );
    expect(screen.getByTestId('panel-run-undo')).toHaveTextContent('运行已停止 · 撤销');
    expect(screen.getByTestId('panel-run-undo')).not.toHaveTextContent('这次的字幕不会保存');
  });
});

describe('窗口高度随内容，上限 = 屏幕可用高 − 48', () => {
  it('屏幕可用高度 800 / 1200 → 面板上限 752 / 1152', () => {
    expect(panelMaxHeight(800)).toBe(752);
    expect(panelMaxHeight(1200)).toBe(1152);
    // 向下取整到整数像素；可用高不足 48 时仍给至少 1。
    expect(panelMaxHeight(801)).toBe(753);
    expect(panelMaxHeight(1)).toBe(1);
    // 拿不到可用高度（0 / NaN / Infinity）＝不限高，退化为随内容。
    expect(panelMaxHeight(0)).toBe(Number.POSITIVE_INFINITY);
    expect(panelMaxHeight(Number.NaN)).toBe(Number.POSITIVE_INFINITY);
    expect(panelMaxHeight(Number.POSITIVE_INFINITY)).toBe(Number.POSITIVE_INFINITY);
  });

  it('clampPanelHeight 向上取整、最小 1、不超过可用高 − 48', () => {
    expect(clampPanelHeight(537.2, 800)).toBe(538);
    expect(clampPanelHeight(900, 800)).toBe(752);
    // 900 未超过 1200 − 48 = 1152，按内容走。
    expect(clampPanelHeight(900, 1200)).toBe(900);
    // 内容不足时按内容收缩，不留空滚动区。
    expect(clampPanelHeight(400, 800)).toBe(400);
    expect(clampPanelHeight(0, 800)).toBe(1);
    // 默认（浏览器演示 / 测试）不限高，不写死 480 / 600。
    expect(clampPanelHeight(537.2)).toBe(538);
    expect(clampPanelHeight(900)).toBe(900);
    // 非有限内容高度按 0 处理，仍能落到最小 1。
    expect(clampPanelHeight(Number.NaN, 800)).toBe(1);
  });

  it('运行 + 设备固定在滚动区外，听…术语表在滚动区内，出口固定在底部（U-25）', () => {
    render(PanelBody, props({ maxHeight: 560 }));
    const shell = screen.getByTestId('panel-shell');
    const top = screen.getByTestId('panel-fixed-top');
    const scroll = screen.getByTestId('panel-scroll');
    const bottom = screen.getByTestId('panel-fixed-bottom');

    // 面板的直接子层顺序 = 固定上 / 滚动 / 固定下（滚动区外套一层用于底部淡出定位，票 21）。
    expect([...shell.children].map((el) => el.getAttribute('data-testid'))).toEqual([
      'panel-fixed-top',
      'panel-scroll-wrap',
      'panel-fixed-bottom',
    ]);
    expect(screen.getByTestId('panel-scroll-wrap')).toContainElement(scroll);

    expect(top.querySelector('[data-group="run"]')).not.toBeNull();
    expect(top.querySelector('[data-group="device"]')).not.toBeNull();
    for (const id of ['listen', 'speak', 'record', 'language', 'glossary']) {
      expect(scroll.querySelector(`[data-group="${id}"]`)).not.toBeNull();
      expect(top.querySelector(`[data-group="${id}"]`)).toBeNull();
    }
    expect(bottom.querySelector('[data-group="exit"]')).not.toBeNull();
    expect(scroll.querySelector('[data-group="exit"]')).toBeNull();
    // 固定组不在滚动容器里：滚动只带走中间 5 段。
    for (const id of ['run', 'device', 'exit']) {
      expect(scroll.querySelector(`[data-group="${id}"]`)).toBeNull();
    }
  });

  it('高度上限落到面板元素；不传 maxHeight 时以 100vh 兜底（不超出窗口）', () => {
    const first = render(PanelBody, props({ maxHeight: 752 }));
    // min(可用高 − 48, 100vh)：即使 setSize 失败、窗口停在默认高度，也不会把出口切在窗口外。
    expect(screen.getByTestId('panel-shell').style.maxHeight).toBe('min(752px, 100vh)');
    first.unmount();

    render(PanelBody, props());
    expect(screen.getByTestId('panel-shell').style.maxHeight).toBe('100vh');
  });

  it('滚动容器只负责中间 5 段，自成一个滚动层（class = scroller）', () => {
    render(PanelBody, props({ maxHeight: 560 }));
    const scroll = screen.getByTestId('panel-scroll');
    expect(scroll.classList.contains('scroller')).toBe(true);
    expect(scroll.querySelectorAll('[data-group]')).toHaveLength(5);
  });

  it('内容高度报告给宿主（窗口据此 setSize）', async () => {
    const onHeight = vi.fn();
    const rect = (height: number) =>
      ({ height, width: 360, top: 0, left: 0, right: 360, bottom: height, x: 0, y: 0, toJSON: () => ({}) }) as DOMRect;
    // item 194：报的是三块之和（固定区上 + 滚动区内容 + 固定区下），不是 `<main>` 的盒子。
    const spy = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (
      this: HTMLElement,
    ) {
      if (this.dataset.testid === 'panel-fixed-top') return rect(200);
      if (this.dataset.testid === 'panel-fixed-bottom') return rect(100);
      return rect(640);
    });
    render(PanelBody, props({ onHeight }));
    const scroll = screen.getByTestId('panel-scroll');
    Object.defineProperty(scroll, 'scrollHeight', { value: 237.4, configurable: true });
    scroll.append(document.createElement('div'));
    await new Promise((r) => setTimeout(r, 0));
    expect(onHeight).toHaveBeenCalled();
    expect(onHeight.mock.calls.at(-1)?.[0]).toBe(537.4);
    spy.mockRestore();
  });

  // item 194：占位阶段报高度会把窗口钉死在占位矮值上（真机 360×193，内容约 700）。
  it('加载占位阶段不上报高度（窗口保留建窗高度，等真实内容出现）', async () => {
    const onHeight = vi.fn();
    render(PanelBody, props({ onHeight, configState: 'loading' }));
    await new Promise((r) => setTimeout(r, 0));
    expect(onHeight).not.toHaveBeenCalled();
  });

  it('就绪后按「固定区上 + 滚动区内容 + 固定区下」上报，不按被 100vh 夹住的主元素高度', async () => {
    const onHeight = vi.fn();
    // 每块给不同的高度：主元素 386 = 100 + 193(滚动区视口) + 93，内容 404 比视口高。
    // 这样「主元素盒子 + scrollHeight」会算成 790，只有三块口径才是 597。
    const rect = (height: number) =>
      ({ height, width: 360, top: 0, left: 0, right: 360, bottom: height, x: 0, y: 0, toJSON: () => ({}) }) as DOMRect;
    const spy = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (
      this: HTMLElement,
    ) {
      if (this.dataset.testid === 'panel-fixed-top') return rect(100);
      if (this.dataset.testid === 'panel-fixed-bottom') return rect(93);
      return rect(386);
    });
    render(PanelBody, props({ onHeight }));
    const scroll = screen.getByTestId('panel-scroll');
    Object.defineProperty(scroll, 'clientHeight', { value: 193, configurable: true });
    Object.defineProperty(scroll, 'scrollHeight', { value: 404, configurable: true });
    // 内容变化 → MutationObserver 重新量一次
    scroll.append(document.createElement('div'));
    await new Promise((r) => setTimeout(r, 0));
    const last = onHeight.mock.calls.at(-1)?.[0];
    expect(last).toBe(100 + 404 + 93);
    expect(last).not.toBe(386 + 404);
    spy.mockRestore();
  });

  // item 194：`.panel` 的上下内边距与边框（本面板 12+12+1+1）不在三块内容里，也要装进窗口。
  it('就绪后把面板自身的竖向内边距与边框加进窗口高度', async () => {
    const onHeight = vi.fn();
    const rect = (height: number) =>
      ({ height, width: 360, top: 0, left: 0, right: 360, bottom: height, x: 0, y: 0, toJSON: () => ({}) }) as DOMRect;
    const rectSpy = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (
      this: HTMLElement,
    ) {
      if (this.dataset.testid === 'panel-fixed-top') return rect(100);
      if (this.dataset.testid === 'panel-fixed-bottom') return rect(93);
      return rect(386);
    });
    // jsdom 不计算 Svelte scoped CSS：给 `<main class="panel">` 一份真实的计算样式，其余元素走原实现。
    const original = window.getComputedStyle.bind(window);
    const styleSpy = vi
      .spyOn(window, 'getComputedStyle')
      .mockImplementation((el: Element, pseudo?: string | null) => {
        if (el instanceof HTMLElement && el.classList.contains('panel')) {
          return {
            paddingTop: '12px',
            paddingBottom: '12px',
            borderTopWidth: '1px',
            borderBottomWidth: '1px',
          } as CSSStyleDeclaration;
        }
        return original(el, pseudo ?? undefined);
      });
    render(PanelBody, props({ onHeight }));
    const scroll = screen.getByTestId('panel-scroll');
    Object.defineProperty(scroll, 'scrollHeight', { value: 404, configurable: true });
    scroll.append(document.createElement('div'));
    await new Promise((r) => setTimeout(r, 0));
    expect(onHeight.mock.calls.at(-1)?.[0]).toBe(100 + 404 + 93 + 26);
    styleSpy.mockRestore();
    rectSpy.mockRestore();
  });
});

describe('会话进行中的方案控件（票 22）', () => {
  const link = {
    listenScheme: 'local',
    speakScheme: 'local',
    provider: 'gemini',
    geminiMode: 'translate',
    doubaoMode: 's2s',
  } as const;

  it('记录进行中：听 / 说方案控件就地切换，说明下一句生效', () => {
    const input = baseInput();
    const derived = deriveSharedState({
      ...input,
      consumers: { ...input.consumers, record: { on: true, available: true } },
    });
    render(PanelBody, props({ derived, link }));
    expect(screen.getByTestId('scheme-listen-session-lock')).toHaveTextContent('会话进行中，切换在下一句生效');
    expect(screen.getByTestId('scheme-speak-session-lock')).toHaveTextContent('会话进行中，切换在下一句生效');
  });

  it('没有会话时不写锁定说明', () => {
    render(PanelBody, props({ link }));
    expect(screen.queryByTestId('scheme-listen-session-lock')).toBeNull();
  });
});

describe('听源（ADR-0023 / 票 A4）：面板与首页同一控件、同一份 `link.listen.*`', () => {
  /// #170 PNL-3: at 280px the listen-source label stays on one line and keeps the select readable.
  it('标签固定不换行，下拉框收缩以放下最长选项', () => {
    render(PanelBody, props({ listenSource: { source: 'both', roomMic: 'm1' }, onSetListenSource: vi.fn(), onSetRoomMic: vi.fn() }));
    const label = screen.getByTestId('listen-source').querySelector('.label') as HTMLElement;
    expect(label).toHaveTextContent('听源');
    // The select must shrink (min-w-0) and take the rest (flex-1), capped so the home page row
    // does not stretch across the whole window, instead of overflowing at the longest option.
    const select = screen.getByTestId('listen-source-select');
    // SelectField puts `class` on the flex box around the native select, not on the select itself.
    const box = select.parentElement as HTMLElement;
    expect(box).toHaveClass('min-w-0', 'flex-1', 'max-w-64');
    expect(box).not.toHaveClass('max-w-56');
    expect(select).toHaveTextContent('系统声音＋房间麦克风');
    // jsdom does not compute Svelte scoped CSS, so assert the declaration: fixed label, no wrapping.
    const css = listenSourceSource;
    const labelRule = /\.label\s*\{([^}]*)\}/.exec(css)?.[1] ?? '';
    expect(labelRule).toMatch(/white-space:\s*nowrap/);
    expect(labelRule).toMatch(/flex:\s*none/);
  });

  it('独立测试壳（不传 listenSource）不渲染听源；传入后听组顶部出现同一控件', () => {
    const { unmount } = render(PanelBody, props());
    expect(screen.queryByTestId('listen-source')).toBeNull();
    unmount();
    render(PanelBody, props({ listenSource: { source: 'room', roomMic: 'm1' }, onSetListenSource: vi.fn(), onSetRoomMic: vi.fn() }));
    const src = screen.getByTestId('listen-source-select') as HTMLSelectElement;
    expect(src.value).toBe('room');
    const mic = screen.getByTestId('listen-room-mic-select') as HTMLSelectElement;
    expect(mic.value).toBe('m1');
    expect(mic.selectedOptions[0]?.textContent).toBe('MacBook Pro 麦克风');
  });

  it('切换听源 / 房间麦只回调宿主（写配置由宿主完成，面板不存镜像）', async () => {
    const onSetListenSource = vi.fn();
    const onSetRoomMic = vi.fn();
    render(PanelBody, props({ listenSource: { source: 'room', roomMic: 'm1' }, onSetListenSource, onSetRoomMic }));
    await fireEvent.change(screen.getByTestId('listen-source-select'), { target: { value: 'both' } });
    expect(onSetListenSource).toHaveBeenCalledWith('both');
    await fireEvent.change(screen.getByTestId('listen-room-mic-select'), { target: { value: 'm2' } });
    expect(onSetRoomMic).toHaveBeenCalledWith('m2');
  });

  it('N-1293：both + 房间麦仍在但 shared 派生 roomLegFailed：面板听源行同样写「只听电脑声音」', () => {
    render(
      PanelBody,
      props({
        derived: deriveSharedState(baseInput({ roomLegFailed: true })),
        listenSource: { source: 'both', roomMic: 'm1' },
        onSetListenSource: vi.fn(),
        onSetRoomMic: vi.fn(),
      }),
    );
    expect(screen.getByTestId('listen-source-only-system')).toHaveTextContent('只听电脑声音');
  });

  it('room / both：说组逐项禁用 + inert，不再整组压暗，只读事实与出路逐字来自契约', () => {
    render(PanelBody, props({ listenSource: { source: 'both', roomMic: 'm1' }, onSetListenSource: vi.fn(), onSetRoomMic: vi.fn() }));
    const note = screen.getByTestId('panel-speak-room-blocked');
    expect(note).toHaveTextContent('同室收音中');
    expect(note).toHaveTextContent('要说话先把听源切回系统声音');
    const controls = screen.getByTestId('panel-speak-mode').closest('.controls') as HTMLElement;
    expect(controls.classList.contains('muted')).toBe(false);
    expect(controls.inert).toBe(true);
    for (const mode of ['off', 'hold', 'auto']) {
      expect(screen.getByTestId(`panel-speak-${mode}`)).toBeDisabled();
    }
  });

  // PERM-3：麦克风被拒后说组降级，旁听不受影响。
  it('麦克风权限被拒：说组逐项禁用 + inert，不再整组压暗，写明「发言需要麦克风权限，旁听和字幕照常」', async () => {
    const onSetMode = vi.fn();
    render(PanelBody, props({ micDenied: true, onSetSpeakMode: onSetMode }));
    expect(screen.getByTestId('panel-speak-mic-denied')).toHaveTextContent('发言需要麦克风权限，旁听和字幕照常');
    const controls = screen.getByTestId('panel-speak-mode').closest('.controls') as HTMLElement;
    expect(controls.classList.contains('muted')).toBe(false);
    expect(controls.inert).toBe(true);
    for (const mode of ['off', 'hold', 'auto']) {
      expect(screen.getByTestId(`panel-speak-${mode}`)).toBeDisabled();
    }
    await fireEvent.click(screen.getByTestId('panel-speak-auto'));
    expect(onSetMode).not.toHaveBeenCalled();
  });
});

describe('设备设反提醒（票 07）', () => {
  it('会中打开面板也能看到系统默认输出设成虚拟设备的提醒，并可一键打开声音设置', async () => {
    const onFixWarnings = vi.fn();
    render(
      PanelBody,
      props({
        warnings: [{ code: 'system_output_is_virtual', action: 'open_settings:sound_output' }],
        onFixWarnings,
      }),
    );
    const warning = screen.getByTestId('panel-device-warning-system_output_is_virtual');
    expect(warning).toHaveTextContent('系统的声音输出被设成了虚拟设备');
    const fix = screen.getByTestId('panel-device-warning-fix-system_output_is_virtual');
    expect(fix).toHaveTextContent('打开声音设置');
    await fireEvent.click(fix);
    expect(onFixWarnings).toHaveBeenCalledWith('open_settings:sound_output');
  });

  it('输入被设成虚拟设备同样提示；未知 code 不显示，没有提醒时整块不出现', async () => {
    const onFixWarnings = vi.fn();
    render(
      PanelBody,
      props({
        warnings: [{ code: 'system_input_is_virtual', action: 'open_settings:sound_input' }],
        onFixWarnings,
      }),
    );
    expect(screen.getByTestId('panel-device-warning-system_input_is_virtual')).toHaveTextContent(
      '系统的麦克风被设成了同传箱麦克风',
    );
    const fix = screen.getByTestId('panel-device-warning-fix-system_input_is_virtual');
    await fireEvent.click(fix);
    expect(onFixWarnings).toHaveBeenCalledWith('open_settings:sound_input');
    cleanup();
    render(
      PanelBody,
      props({ warnings: [{ code: 'unknown_future_code', action: 'open_settings:sound_output' }] }),
    );
    expect(screen.queryByTestId('panel-device-warnings')).toBeNull();
  });
});

const vmicReady = (over: Partial<VmicStatus> = {}): VmicStatus => ({
  state: 'ready',
  display_name: 'BlackHole 2ch',
  device_id: 'bh',
  device_name: 'BlackHole 2ch',
  target_uid: 'bh-uid',
  target_name: 'BlackHole 2ch',
  acknowledged: false,
  confirmation_pending: true,
  selected_target_missing: false,
  read_only: false,
  devices: [],
  suggestions: [],
  steps: [],
  needs_admin: false,
  official_url: null,
  restarts: [],
  ...over,
});

describe('说组 · 确认卡只在真正发言后出现（spec/ipc/04a:14）', () => {
  it('面板打开但还没发言：不出确认卡，不能提前写 ack', () => {
    const onVmicAcknowledge = vi.fn();
    render(PanelBody, props({ speakMode: 'hold', vmicStatus: vmicReady(), onVmicAcknowledge }));
    expect(screen.queryByTestId('vmic-confirm-card')).toBeNull();
    expect(onVmicAcknowledge).not.toHaveBeenCalled();
  });

  it('首次发言后才出确认卡', () => {
    render(PanelBody, props({ speakMode: 'hold', vmicStatus: vmicReady(), speakAttempted: true }));
    expect(screen.getByTestId('vmic-confirm-card')).toHaveTextContent('会议软件用上「BlackHole 2ch」了吗？');
  });

  it('「还没选，以后再说」在面板重新显示后重置提醒', async () => {
    const { rerender } = render(
      PanelBody,
      props({ speakMode: 'hold', vmicStatus: vmicReady(), speakAttempted: true, displaySeq: 0 }),
    );
    await fireEvent.click(screen.getByTestId('vmic-confirm-later'));
    expect(screen.queryByTestId('vmic-confirm-card')).toBeNull();
    await rerender(
      props({ speakMode: 'hold', vmicStatus: vmicReady(), speakAttempted: true, displaySeq: 1 }),
    );
    expect(screen.getByTestId('vmic-confirm-card')).toBeInTheDocument();
  });

  it('目标设备变了也重置「以后再说」', async () => {
    const { rerender } = render(
      PanelBody,
      props({ speakMode: 'hold', vmicStatus: vmicReady(), speakAttempted: true, displaySeq: 0 }),
    );
    await fireEvent.click(screen.getByTestId('vmic-confirm-later'));
    expect(screen.queryByTestId('vmic-confirm-card')).toBeNull();
    await rerender(
      props({
        speakMode: 'hold',
        speakAttempted: true,
        displaySeq: 0,
        vmicStatus: vmicReady({
          display_name: 'Loopback Audio',
          target_uid: 'lb-uid',
          target_name: 'Loopback Audio',
        }),
      }),
    );
    expect(screen.getByTestId('vmic-confirm-card')).toHaveTextContent('Loopback Audio');
  });
});

describe('说组 · 切「一直说」被虚拟麦拦下（任务 5）', () => {
  it('点「一直说」后端没切成：不静默，就地给原因与安装入口', async () => {
    const onSetSpeakMode = vi.fn();
    const onInstallVmic = vi.fn();
    render(
      PanelBody,
      props({
        speakMode: 'hold',
        derived: deriveSharedState(baseInput({ vmicMissing: true })),
        onSetSpeakMode,
        onInstallVmic,
      }),
    );
    expect(screen.queryByTestId('panel-speak-guide-install')).toBeNull();
    await fireEvent.click(screen.getByTestId('panel-speak-auto'));
    expect(onSetSpeakMode).toHaveBeenCalledWith('auto');
    const guide = screen.getByTestId('panel-speak-guide-install');
    expect(guide).toHaveTextContent(zh['panel.speak.install_step']);
    await fireEvent.click(screen.getByTestId('panel-speak-install'));
    expect(onInstallVmic).toHaveBeenCalledTimes(1);
  });
});
