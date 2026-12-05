// 引导完成页（2026-11-22 定稿）：运行事实卡顶部只读事实「现在用：{服务商}」；稍后/未配置写「还没设置」。
// 这里只测完成页本身（真实 StepFinish），不 mock 组件，确认四个显示点之一真的渲染出标准句。
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import StepFinish from './StepFinish.svelte';
import type { CompletionView } from './flow';

afterEach(cleanup);

const base: CompletionView = {
  ready: true,
  rows: [],
  vmicHint: false,
  vmicSuggestion: false,
  reinstallModels: false,
  systemAudioRestart: false,
  translateProvider: null,
  localGap: null,
  localKind: null,
  localModel: null,
  trial: 'ready',
};

const actions = {
  modelDownloading: false,
  onAuthorize: vi.fn(),
  onGoTranslate: vi.fn(),
  onLocalRecheck: vi.fn(),
  onModelDownload: vi.fn(),
  onModelRetry: vi.fn(),
  onModelMirror: vi.fn(),
  onModelRecheck: vi.fn(),
  onModelsSettings: vi.fn(),
  onVmicInstall: vi.fn(),
  onOpenMain: vi.fn(),
  onRestartApp: vi.fn(),
};

describe('完成页「现在用」事实（2026-11-22）', () => {  it('已配置：运行事实卡显示服务商显示名', () => {
    render(StepFinish, { view: { ...base, translateProvider: 'DeepSeek' }, ...actions });
    expect(screen.getByTestId('wizard-current-translate')).toHaveTextContent('现在用：DeepSeek');
  });

  it('稍后再填 / 未配置：写「现在用：还没设置」，与缺失行并存', () => {
    render(StepFinish, { view: { ...base, ready: false, rows: ['translate'] }, ...actions });
    expect(screen.getByTestId('wizard-current-translate')).toHaveTextContent('现在用：还没设置');
    expect(screen.getByTestId('wizard-missing-translate')).toBeInTheDocument();
  });

  it('本机服务商按显示名展示（含「（本机）」后缀）', () => {
    render(StepFinish, { view: { ...base, translateProvider: 'LM Studio（本机）' }, ...actions });
    expect(screen.getByTestId('wizard-current-translate')).toHaveTextContent('现在用：LM Studio（本机）');
  });
});

describe('完成页本机 AI 缺口（2026-11-25）', () => {
  const gapView = (localGap: CompletionView['localGap'], localKind: CompletionView['localKind']) => ({
    ...base,
    ready: false,
    rows: ['translate' as const],
    localGap,
    localKind,
  });

  it('未安装：写清缺口，给「去安装」，点开展开安装说明，并保留「稍后完成」退路', async () => {
    render(StepFinish, { view: gapView('not_installed', 'ollama'), ...actions });
    expect(screen.getByTestId('wizard-verdict-todo')).toBeInTheDocument();
    expect(screen.getByTestId('wizard-missing-translate-local')).toHaveTextContent('本机 AI 还没装');
    expect(screen.getByTestId('wizard-fix-translate-local')).toHaveTextContent('去安装');
    expect(screen.getByTestId('wizard-local-later')).toHaveTextContent('也可以稍后再说，之后在设置里补上。');
    await fireEvent.click(screen.getByTestId('wizard-fix-translate-local'));
    expect(screen.getByTestId('wizard-local-guide')).toHaveTextContent('brew install ollama');
  });

  it('已装没启动：给「查看启动方法」与「重新检测」', async () => {
    render(StepFinish, { view: gapView('not_running', 'lmstudio'), ...actions });
    expect(screen.getByTestId('wizard-missing-translate-local')).toHaveTextContent('本机 AI 装了但没启动');
    expect(screen.getByTestId('wizard-fix-translate-local')).toHaveTextContent('查看启动方法');
    await fireEvent.click(screen.getByTestId('wizard-fix-translate-local'));
    expect(screen.getByTestId('wizard-local-guide')).toHaveTextContent('Start Server');
    await fireEvent.click(screen.getByTestId('wizard-fix-translate-local-recheck'));
    expect(actions.onLocalRecheck).toHaveBeenCalled();
  });

  it('没模型：给「去下载模型」；未知：只给「重新检测」，点它直接重探', async () => {
    render(StepFinish, { view: gapView('no_model', 'ollama'), ...actions });
    expect(screen.getByTestId('wizard-missing-translate-local')).toHaveTextContent('本机 AI 还没有可用模型');
    expect(screen.getByTestId('wizard-fix-translate-local')).toHaveTextContent('去下载模型');
    cleanup();
    const onLocalRecheck = vi.fn();
    render(StepFinish, {
      view: gapView('unknown', 'ollama'),
      ...actions,
      onLocalRecheck,
    });
    expect(screen.getByTestId('wizard-missing-translate-local')).toHaveTextContent('本机 AI 连不上');
    expect(screen.queryByTestId('wizard-fix-translate-local-recheck')).toBeNull();
    await fireEvent.click(screen.getByTestId('wizard-fix-translate-local'));
    expect(onLocalRecheck).toHaveBeenCalled();
  });
});

describe('完成页缺口行自带动作（D5）', () => {
  it('麦克风缺失：行内直接给「去授权」，不把修复留给用户自己找', async () => {
    const onAuthorize = vi.fn();
    render(StepFinish, {
      view: { ...base, ready: false, rows: ['microphone'] },
      ...actions,
      onAuthorize,
    });
    expect(screen.getByTestId('wizard-missing-microphone')).toHaveTextContent('说话还要授权才能用');
    await fireEvent.click(screen.getByTestId('wizard-fix-microphone'));
    expect(onAuthorize).toHaveBeenCalledWith('microphone');
  });
});

describe('完成页模型清单不可识别（N-1175）', () => {
  it('保留重装说明，同时给「重新检测 / 去设置」两个可操作出口', async () => {
    const onModelRecheck = vi.fn();
    const onModelsSettings = vi.fn();
    render(StepFinish, {
      view: { ...base, ready: false, rows: ['models'], reinstallModels: true },
      ...actions,
      onModelRecheck,
      onModelsSettings,
    });
    expect(screen.getByTestId('wizard-fix-models-reinstall')).toHaveTextContent('说话还用不了 · 重新安装同传箱');
    expect(screen.queryByTestId('wizard-model-download')).toBeNull();
    await fireEvent.click(screen.getByTestId('wizard-model-recheck'));
    expect(onModelRecheck).toHaveBeenCalledTimes(1);
    await fireEvent.click(screen.getByTestId('wizard-model-settings'));
    expect(onModelsSettings).toHaveBeenCalledTimes(1);
  });
});

describe('完成页模型下载不串联（工单 07）', () => {
  it('后台仍在下时显示「还在下载」，不把完成页变成阻塞', () => {
    render(StepFinish, {
      view: { ...base, ready: false, rows: ['models'] },
      ...actions,
      modelDownloading: true,
    });
    expect(screen.getByTestId('wizard-model-still-downloading')).toHaveTextContent('还在下载');
  });
});

describe('完成页缺口动作是描边次级按钮（票 22）', () => {
  it('不再用「·」分隔或灰色文字动作；每个缺口动作都带 secondary 形态', () => {
    render(StepFinish, {
      view: { ...base, ready: false, rows: ['microphone', 'translate', 'models'] },
      ...actions,
    });
    const card = screen.getByTestId('wizard-missing');
    const buttons = within(card).getAllByRole('button');
    expect(buttons).toHaveLength(5);
    for (const b of buttons) expect(b).toHaveAttribute('data-variant', 'secondary');
    expect(card).not.toHaveTextContent('·');
  });
});

describe('完成页试一试（票 22 / 票 31 P2-4）', () => {
  it('可用：说明去主窗口「说」里试，动作「打开主窗口试一试」走主窗口', async () => {
    const onOpenMain = vi.fn();
    render(StepFinish, { view: { ...base, trial: 'ready' }, ...actions, onOpenMain });
    expect(screen.getByTestId('wizard-try-hint')).toHaveTextContent('点按钮会切到「按住说话」并打开主窗口');
    expect(screen.getByTestId('wizard-try-hint')).toHaveTextContent('按住提示的按键说一句试试');
    const action = screen.getByTestId('wizard-try-action');
    expect(action).toHaveTextContent('打开主窗口试一试');
    expect(action).toHaveAttribute('data-variant', 'secondary');
    await fireEvent.click(action);
    expect(onOpenMain).toHaveBeenCalledTimes(1);
  });

  it('麦克风缺口：试卡与缺口行重复，收起试卡，只留缺口行的「去授权」', () => {
    render(StepFinish, { view: { ...base, ready: false, rows: ['microphone'], trial: 'need_microphone' }, ...actions });
    expect(screen.queryByTestId('wizard-try')).toBeNull();
    expect(screen.getByTestId('wizard-fix-microphone')).toHaveTextContent('去授权');
  });

  it('翻译服务缺口：收起试卡，不重复「翻译服务还没接上」与「去设置」', () => {
    render(StepFinish, { view: { ...base, ready: false, rows: ['translate'], trial: 'need_translate' }, ...actions });
    expect(screen.queryByTestId('wizard-try')).toBeNull();
    expect(screen.getByTestId('wizard-fix-translate')).toHaveTextContent('去设置');
  });

  it('组件缺口：收起试卡，模型行自带下载 / 重试 / 换镜像', () => {
    render(StepFinish, { view: { ...base, ready: false, rows: ['models'], trial: 'need_models' }, ...actions });
    expect(screen.queryByTestId('wizard-try')).toBeNull();
    expect(screen.getByTestId('wizard-model-download')).toBeInTheDocument();
  });

  it('仅系统声音缺口：试说链路不受影响，保留试卡', async () => {
    const onOpenMain = vi.fn();
    render(StepFinish, { view: { ...base, ready: false, rows: ['system_audio'], trial: 'ready' }, ...actions, onOpenMain });
    expect(screen.getByTestId('wizard-try')).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('wizard-try-action'));
    expect(onOpenMain).toHaveBeenCalledTimes(1);
  });
});
