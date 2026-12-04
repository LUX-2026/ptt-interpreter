// 票 77：下拉统一为 SelectField（内部原生 select）。
// 1) 静态守卫：apps/desktop/src 下的裸 select 只允许出现在统一实现底座 native-select.svelte；
// 2) 表驱动锁定：逐处替换前后的选项集合、显示文字与默认值逐项一致。
// 首页 4 处 / 历史页 1 处因需要各自页面级 store 夹具，锁定断言放在 HomePage.test.ts 与 history.test.ts。
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { join, relative, resolve, sep } from 'node:path';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { CloudStatusDto } from '$lib/bindings';
import AutoOverrideField from './AutoOverrideField.svelte';
import DeviceGroup from '../panel/DeviceGroup.svelte';
import LanguageGroup from '../panel/LanguageGroup.svelte';
import StepLanguage from '../wizard/StepLanguage.svelte';
import SchemePicker from '../link/SchemePicker.svelte';

afterEach(cleanup);

// vitest 的工作目录是 apps/desktop（见 vite.config.ts 的 test.include）。
const SRC = resolve(process.cwd(), 'src');
const SELF = join(SRC, 'lib/components/select-unification.test.ts');

function walk(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((e) => {
    const p = join(dir, e.name);
    return e.isDirectory() ? walk(p) : [p];
  });
}

const rel = (f: string) => relative(SRC, f).split(sep).join('/');

describe('静态守卫：裸 select 只剩统一实现底座', () => {
  it('src 下所有 .svelte 里的裸 select 只允许 native-select.svelte', () => {
    const allowed = 'lib/components/ui/native-select/native-select.svelte';
    const offenders = walk(SRC)
      .filter((f) => f.endsWith('.svelte'))
      .filter((f) => readFileSync(f, 'utf8').includes('<select'))
      .map(rel)
      .filter((f) => f !== allowed);
    expect(offenders).toEqual([]);
  });

  it('废弃的第二套列表下拉（ui/select）已删除，且源码无残留引用', () => {
    expect(existsSync(join(SRC, 'lib/components/ui/select'))).toBe(false);
    const refs = walk(SRC)
      .filter((f) => f !== SELF && (f.endsWith('.svelte') || f.endsWith('.ts')))
      .filter((f) => readFileSync(f, 'utf8').includes('components/ui/select'))
      .map(rel);
    expect(refs).toEqual([]);
  });
});

type Expect = { values: string[]; labels: string[]; selected: string };

const status = (over: Partial<CloudStatusDto> = {}): CloudStatusDto => ({
  gemini: { available: true, reason: null },
  doubao: { available: false, reason: 'key_missing' },
  ...over,
});

const cases: { name: string; setup: () => void; testid: string; expected: Expect }[] = [
  {
    name: '面板 · 输入设备',
    setup: () =>
      render(DeviceGroup, {
        runEnabled: true,
        inputName: '',
        outputName: '',
        inputs: [{ name: 'AirPods 麦克风' }, { name: 'MacBook 麦克风' }],
        outputs: [{ name: 'AirPods' }, { name: 'MacBook 扬声器' }],
        mic: null,
        ttsOut: null,
        onSetInput: vi.fn(),
        onSetOutput: vi.fn(),
        onSetConfig: vi.fn(),
        onPreviewVoice: vi.fn(),
      }),
    testid: 'panel-device-input',
    expected: {
      values: ['', 'AirPods 麦克风', 'MacBook 麦克风'],
      labels: ['跟随系统输入', 'AirPods 麦克风', 'MacBook 麦克风'],
      selected: '',
    },
  },
  {
    name: '面板 · 输出设备',
    setup: () =>
      render(DeviceGroup, {
        runEnabled: true,
        inputName: '',
        outputName: '',
        inputs: [{ name: 'AirPods 麦克风' }, { name: 'MacBook 麦克风' }],
        outputs: [{ name: 'AirPods' }, { name: 'MacBook 扬声器' }],
        mic: null,
        ttsOut: null,
        onSetInput: vi.fn(),
        onSetOutput: vi.fn(),
        onSetConfig: vi.fn(),
        onPreviewVoice: vi.fn(),
      }),
    testid: 'panel-device-output',
    expected: {
      values: ['', 'AirPods', 'MacBook 扬声器'],
      labels: ['跟随系统输出', 'AirPods', 'MacBook 扬声器'],
      selected: '',
    },
  },
  {
    name: '面板 · 我说',
    setup: () => render(LanguageGroup, { mine: 'zh', peer: 'auto', onSetLang: vi.fn(), onSwap: vi.fn() }),
    testid: 'panel-language-mine',
    expected: { values: ['zh', 'en'], labels: ['中文', 'English'], selected: 'zh' },
  },
  {
    name: '面板 · 对方说',
    setup: () => render(LanguageGroup, { mine: 'zh', peer: 'auto', onSetLang: vi.fn(), onSwap: vi.fn() }),
    testid: 'panel-language-peer',
    expected: { values: ['auto', 'zh', 'en'], labels: ['自动识别', '中文', 'English'], selected: 'auto' },
  },
  {
    name: '引导 · 我说',
    setup: () => render(StepLanguage, { mine: 'zh', peer: 'auto', onPick: vi.fn() }),
    testid: 'wizard-lang-mine',
    expected: { values: ['zh', 'en'], labels: ['中文', 'English'], selected: 'zh' },
  },
  {
    name: '引导 · 对方说',
    setup: () => render(StepLanguage, { mine: 'zh', peer: 'auto', onPick: vi.fn() }),
    testid: 'wizard-lang-peer',
    expected: { values: ['auto', 'zh', 'en'], labels: ['自动识别', '中文', 'English'], selected: 'auto' },
  },
  {
    name: '自动决策覆盖 · 手动态',
    setup: () =>
      render(AutoOverrideField, {
        label: '档位',
        autoValue: 'B',
        options: [
          { value: 'A', label: 'A 档' },
          { value: 'B', label: 'B 档' },
        ],
        override: 'A',
        onChange: vi.fn(),
      }),
    testid: 'auto-field-select',
    expected: { values: ['__auto__', '0', '1'], labels: ['自动', 'A 档', 'B 档'], selected: '0' },
  },
  {
    name: '方案 · 服务商',
    setup: () =>
      render(SchemePicker, {
        direction: 'listen',
        scheme: 'local',
        provider: 'gemini',
        mode: 'translate',
        consented: { gemini: false, doubao: false },
        anyCloudActive: true,
        status: status(),
        onScheme: vi.fn(),
        onProvider: vi.fn(),
        onMode: vi.fn(),
        onConfirm: vi.fn(),
        onConfigure: vi.fn(),
      }),
    testid: 'scheme-listen-provider',
    expected: {
      values: ['gemini', 'doubao'],
      labels: ['Gemini', '豆包 · 还没填 Key'],
      selected: 'gemini',
    },
  },
];

describe('表驱动：替换后每处选项与默认值逐项一致', () => {
  it.each(cases)('$name', ({ setup, testid, expected }) => {
    setup();
    const sel = screen.getByTestId(testid) as HTMLSelectElement;
    expect(sel.tagName).toBe('SELECT');
    expect(Array.from(sel.options).map((o) => o.value)).toEqual(expected.values);
    expect(Array.from(sel.options).map((o) => o.textContent?.trim() ?? '')).toEqual(expected.labels);
    expect(sel.value).toBe(expected.selected);
    const named =
      Boolean(sel.getAttribute('aria-label') ?? sel.getAttribute('aria-labelledby')) ||
      (sel.id !== '' && document.querySelector(`label[for="${sel.id}"]`) !== null);
    expect(named).toBe(true);
  });

  it('改选仍触发同一 change 回调（选择行为未变）', async () => {
    const onSetInput = vi.fn();
    render(DeviceGroup, {
      runEnabled: true,
      inputName: '',
      outputName: '',
      inputs: [{ name: 'AirPods 麦克风' }],
      outputs: [],
      mic: null,
      ttsOut: null,
      onSetInput,
      onSetOutput: vi.fn(),
      onSetConfig: vi.fn(),
      onPreviewVoice: vi.fn(),
    });
    await fireEvent.change(screen.getByTestId('panel-device-input'), { target: { value: 'AirPods 麦克风' } });
    expect(onSetInput).toHaveBeenCalledWith('AirPods 麦克风');
  });
});
