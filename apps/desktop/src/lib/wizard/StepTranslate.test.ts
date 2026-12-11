// 引导第 3 步与设置页同源（2026-11-25）：在线 = OpenAI 兼容，本机 = Ollama / LM Studio，另有并列的「系统翻译」。
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import StepTranslate, { type RealtimeView } from './StepTranslate.svelte';
import { CLOUD_PROVIDERS, LOCAL_PROVIDERS, SELECTABLE_PROVIDER_IDS } from '$lib/settings/ai/providers';
import zh from '$lib/i18n/zh-CN.json';

afterEach(cleanup);

const base = {
  keyValue: '',
  keyVerified: null,
  keyBusy: false,
  keyFail: null,
  onChoose: vi.fn(),
  onKey: vi.fn(),
  onOpenSite: vi.fn(),
};

describe('引导第 3 步服务商（与设置页同一份清单）', () => {
  it('在线：只有「OpenAI 兼容」，地址与模型常显，Key 输入在', () => {
    render(StepTranslate, { ...base, choice: 'cloud' });
    const sel = screen.getByTestId('wizard-provider') as HTMLSelectElement;
    expect(Array.from(sel.options).map((o) => o.value)).toEqual(CLOUD_PROVIDERS.map((p) => p.id));
    expect(CLOUD_PROVIDERS.map((p) => p.id)).toEqual(['openai']);
    expect(screen.getByTestId('wizard-base-url')).toBeInTheDocument();
    expect(screen.getByTestId('wizard-model')).toBeInTheDocument();
    expect(screen.getByTestId('wizard-key-input')).toBeInTheDocument();
  });

  it('在线：地址/模型校验原因原样显示，不另起文案', () => {
    render(StepTranslate, { ...base, choice: 'cloud', fieldError: '请填写服务地址。' });
    expect(screen.getByTestId('wizard-field-error')).toHaveTextContent('请填写服务地址。');
  });

  it('本机：下拉正好 Ollama 与 LM Studio，不出现 Key / 地址 / 模型输入', () => {
    render(StepTranslate, { ...base, choice: 'local' });
    const sel = screen.getByTestId('wizard-local-provider') as HTMLSelectElement;
    expect(Array.from(sel.options).map((o) => o.value)).toEqual(LOCAL_PROVIDERS.map((p) => p.id));
    expect(LOCAL_PROVIDERS.map((p) => p.id)).toEqual(['ollama', 'lmstudio']);
    expect(screen.queryByTestId('wizard-key-input')).toBeNull();
    expect(screen.queryByTestId('wizard-base-url')).toBeNull();
    expect(screen.queryByTestId('wizard-model')).toBeNull();
  });

  it('两份下拉 + 并列的系统翻译 = 设置页那 4 项（同一常量，不各写一份）', () => {
    expect([...CLOUD_PROVIDERS, ...LOCAL_PROVIDERS].map((p) => p.id).concat('system_mt')).toEqual([...SELECTABLE_PROVIDER_IDS]);
  });

  it('切换本机服务商回调 id', async () => {
    const onLocalProvider = vi.fn();
    render(StepTranslate, { ...base, choice: 'local', onLocalProvider });
    await fireEvent.change(screen.getByTestId('wizard-local-provider'), { target: { value: 'lmstudio' } });
    expect(onLocalProvider).toHaveBeenCalledWith('lmstudio');
  });
});

describe('引导第 3 步 Key 失败重试（P2-2）', () => {
  it('验证失败 / 超时后显示「重试」，点击回调上层复用同一验证', async () => {
    const onKeyRetry = vi.fn();
    render(StepTranslate, {
      ...base,
      choice: 'cloud',
      keyValue: 'sk-wrong-0001',
      keyVerified: false,
      keyFail: 'connect',
      onKeyRetry,
    });
    expect(screen.getByTestId('wizard-key-status')).toHaveTextContent('连不上');
    const retry = screen.getByTestId('wizard-key-retry');
    expect(retry).toHaveTextContent('重试');
    await fireEvent.click(retry);
    expect(onKeyRetry).toHaveBeenCalledOnce();
  });
});

describe('引导第 3 步「现在用」事实（2026-11-22）', () => {
  it('在线：默认显示「OpenAI 兼容」，不要求测试通过', () => {
    render(StepTranslate, { ...base, choice: 'cloud' });
    expect(screen.getByTestId('wizard-current-translate')).toHaveTextContent('现在用：OpenAI 兼容');
  });

  it('本机：显示所选本机服务商（Ollama / LM Studio）', () => {
    render(StepTranslate, { ...base, choice: 'local', localProviderId: 'ollama' });
    expect(screen.getByTestId('wizard-current-translate')).toHaveTextContent('现在用：Ollama（本机）');
    cleanup();
    render(StepTranslate, { ...base, choice: 'local', localProviderId: 'lmstudio' });
    expect(screen.getByTestId('wizard-current-translate')).toHaveTextContent('现在用：LM Studio（本机）');
  });

  it('稍后再填 / 还没选：写「现在用：还没设置」', () => {
    render(StepTranslate, { ...base, choice: 'later' });
    expect(screen.getByTestId('wizard-current-translate')).toHaveTextContent('现在用：还没设置');
    cleanup();
    render(StepTranslate, { ...base, choice: null });
    expect(screen.getByTestId('wizard-current-translate')).toHaveTextContent('现在用：还没设置');
  });
});

describe('引导第 3 步「系统翻译」', () => {
  it('第三个并列单选选项；选中后没有 Key / 地址 / 模型 / 测试，显示语言包状态', () => {
    render(StepTranslate, { ...base, choice: 'system_mt', systemMtState: 'installed' });
    expect(screen.getByTestId('wizard-tr-system-mt')).toBeInTheDocument();
    expect(screen.getByTestId('wizard-tr-sysmt-box')).toBeInTheDocument();
    expect(screen.getByTestId('wizard-sysmt-state')).toHaveAttribute('data-state', 'installed');
    expect(screen.queryByTestId('wizard-key-input')).toBeNull();
    expect(screen.queryByTestId('wizard-base-url')).toBeNull();
    expect(screen.queryByTestId('wizard-model')).toBeNull();
    expect(screen.getByTestId('wizard-current-translate')).toHaveTextContent('现在用：系统翻译');
  });

  it('未下载：给下载动作与系统窗口说明；点它回调 prepare', async () => {
    const onSystemMtPrepare = vi.fn();
    render(StepTranslate, { ...base, choice: 'system_mt', systemMtState: 'supported', onSystemMtPrepare });
    await fireEvent.click(screen.getByTestId('wizard-sysmt-download'));
    expect(onSystemMtPrepare).toHaveBeenCalled();
    expect(screen.getByTestId('wizard-sysmt-note')).toHaveTextContent('系统窗口');
  });

  it('不支持：不给下载动作；两个方向不同时分别写发言/旁听', () => {
    render(StepTranslate, { ...base, choice: 'system_mt', systemMtState: 'unsupported' });
    expect(screen.queryByTestId('wizard-sysmt-download')).toBeNull();
    cleanup();
    const detail = zh['settings.ai.sysmt.direction_detail']
      .replace('{speak}', zh['settings.ai.sysmt.short.supported'])
      .replace('{listen}', zh['settings.ai.sysmt.short.installed']);
    render(StepTranslate, { ...base, choice: 'system_mt', systemMtState: 'supported', systemMtDetail: detail });
    expect(screen.getByTestId('wizard-sysmt-directions')).toHaveTextContent('发言方向');
    expect(screen.getByTestId('wizard-sysmt-directions')).toHaveTextContent('旁听方向');
  });
});

describe('引导第 3 步本机 AI 真实探测（2026-11-25）', () => {
  const localBase = { ...base, choice: 'local' as const, onLocalRecheck: vi.fn() };

  it('未安装：写「还没安装 Ollama」+「去安装」；点它就展开安装说明，且全程没有 Key', async () => {
    render(StepTranslate, {
      ...localBase,
      localProviderId: 'ollama',
      localProbe: { state: 'not_installed', ready: false, model: null, action: 'install' },
    });
    expect(screen.getByTestId('wizard-local-state')).toHaveTextContent('还没安装 Ollama');
    expect(screen.getByTestId('wizard-local-action')).toHaveTextContent('去安装');
    expect(screen.queryByTestId('wizard-key-input')).toBeNull();
    await fireEvent.click(screen.getByTestId('wizard-local-action'));
    expect(screen.getByTestId('wizard-local-guide')).toHaveTextContent('brew install ollama');
  });

  it('LM Studio 已装但没启动：「查看启动方法」展开 LM Studio 的启动说明', async () => {
    render(StepTranslate, {
      ...localBase,
      localProviderId: 'lmstudio',
      localProbe: { state: 'not_running', ready: false, model: null, action: 'start' },
    });
    expect(screen.getByTestId('wizard-local-state')).toHaveTextContent('已安装 LM Studio，但还没启动');
    expect(screen.getByTestId('wizard-local-action')).toHaveTextContent('查看启动方法');
    await fireEvent.click(screen.getByTestId('wizard-local-action'));
    expect(screen.getByTestId('wizard-local-guide')).toHaveTextContent('Developer');
  });

  it('已装但没模型：「去下载模型」展开下载说明', async () => {
    render(StepTranslate, {
      ...localBase,
      localProviderId: 'ollama',
      localProbe: { state: 'no_model', ready: false, model: null, action: 'download_model' },
    });
    expect(screen.getByTestId('wizard-local-state')).toHaveTextContent('还没有下载模型');
    expect(screen.getByTestId('wizard-local-action')).toHaveTextContent('去下载模型');
    await fireEvent.click(screen.getByTestId('wizard-local-action'));
    expect(screen.getByTestId('wizard-local-guide')).toHaveTextContent('ollama pull');
  });

  it('可用：写「可以用」并显示当前模型，不再给动作按钮', () => {
    render(StepTranslate, {
      ...localBase,
      localProviderId: 'ollama',
      localProbe: { state: 'ready', ready: true, model: 'qwen3:4b', action: null },
    });
    expect(screen.getByTestId('wizard-local-state')).toHaveTextContent('可以用');
    expect(screen.getByTestId('wizard-local-state')).toHaveTextContent('当前模型：qwen3:4b');
    expect(screen.queryByTestId('wizard-local-action')).toBeNull();
  });

  it('检测中 / 未知：检测中只写一行；未知给「重新检测」', async () => {
    render(StepTranslate, { ...localBase, localProbing: true });
    expect(screen.getByTestId('wizard-local-probing')).toHaveTextContent('正在检查本机 AI');
    cleanup();
    const onLocalRecheck = vi.fn();
    render(StepTranslate, {
      ...localBase,
      localProbe: { state: 'unknown', ready: false, model: null, action: 'recheck' },
      onLocalRecheck,
    });
    expect(screen.getByTestId('wizard-local-state')).toHaveTextContent('检测不到本机 AI 的状态');
    await fireEvent.click(screen.getByTestId('wizard-local-action'));
    expect(onLocalRecheck).toHaveBeenCalled();
  });
});

describe('引导第 3 步「云端同传」（票 03）', () => {
  const realtime = (over: Partial<RealtimeView> = {}): RealtimeView => ({
    provider: 'gemini',
    auth: 'adc',
    project: '',
    keys: { geminiKey: '', doubaoApiKey: '', doubaoAppKey: '', doubaoAccessKey: '' },
    saved: { gemini: false, doubaoApi: false, doubaoApp: false, doubaoAccess: false },
    adc: 'unknown',
    consent: true,
    clones: false,
    ...over,
  });

  it('第四个并列选项；展开后有服务商、登录方式与项目，不出现文字 Key 的输入', () => {
    render(StepTranslate, { ...base, choice: 'realtime', realtime: realtime() });
    expect(screen.getByTestId('wizard-tr-realtime')).toBeInTheDocument();
    expect(screen.getByTestId('wizard-tr-realtime-box')).toBeInTheDocument();
    const provider = screen.getByTestId('wizard-rt-provider') as HTMLSelectElement;
    expect(Array.from(provider.options).map((o) => o.value)).toEqual(['gemini', 'doubao']);
    const auth = screen.getByTestId('wizard-rt-auth') as HTMLSelectElement;
    expect(Array.from(auth.options).map((o) => o.value)).toEqual(['adc', 'api_key']);
    expect(screen.getByTestId('wizard-rt-project')).toBeInTheDocument();
    expect(screen.queryByTestId('wizard-key-input')).toBeNull();
    expect(screen.getByTestId('wizard-current-translate')).toHaveTextContent('现在用：Gemini 实时同传');
  });

  it('Gemini ADC 未登录：写原因、给重新检查与登录命令；已登录时不出现命令', async () => {
    const onRealtimeRetry = vi.fn();
    render(StepTranslate, { ...base, choice: 'realtime', realtime: realtime({ adc: 'logged_out' }), onRealtimeRetry });
    expect(screen.getByTestId('wizard-rt-adc')).toHaveTextContent('本机还没登录 Google');
    expect(screen.getByTestId('wizard-rt-adc-command')).toHaveTextContent('gcloud auth application-default login');
    await fireEvent.click(screen.getByTestId('wizard-rt-recheck'));
    expect(onRealtimeRetry).toHaveBeenCalled();
    cleanup();
    render(StepTranslate, { ...base, choice: 'realtime', realtime: realtime({ adc: 'logged_in' }) });
    expect(screen.queryByTestId('wizard-rt-adc-command')).toBeNull();
  });

  it('Gemini API Key 路径显示 Key 输入；已保存时只给「已保存，留空不改」占位', () => {
    render(
      StepTranslate,
      {
        ...base,
        choice: 'realtime',
        realtime: realtime({ auth: 'api_key', saved: { gemini: true, doubaoApi: false, doubaoApp: false, doubaoAccess: false } }),
      },
    );
    expect(screen.getByTestId('wizard-rt-gemini-key')).toHaveAttribute('placeholder', '已保存，留空不改');
    expect(screen.getByTestId('wizard-rt-gemini-key-saved')).toHaveTextContent('已保存');
  });

  it('豆包：三个凭据字段齐全，API Key 已保存有标记', () => {
    render(
      StepTranslate,
      {
        ...base,
        choice: 'realtime',
        realtime: realtime({
          provider: 'doubao',
          saved: { gemini: false, doubaoApi: true, doubaoApp: false, doubaoAccess: false },
        }),
      },
    );
    expect(screen.getByTestId('wizard-rt-doubao-key')).toBeInTheDocument();
    expect(screen.getByTestId('wizard-rt-doubao-appkey')).toBeInTheDocument();
    expect(screen.getByTestId('wizard-rt-doubao-accesskey')).toBeInTheDocument();
    expect(screen.getByTestId('wizard-rt-doubao-key-saved')).toHaveTextContent('已保存');
    expect(screen.getByTestId('wizard-current-translate')).toHaveTextContent('现在用：豆包 实时同传');
  });

  it('未确认告知：显示同一张首次告知卡；确认回调由上层记账', async () => {
    const onRealtimeConfirm = vi.fn();
    render(StepTranslate, { ...base, choice: 'realtime', realtime: realtime({ consent: false }), onRealtimeConfirm });
    expect(screen.getByTestId('wizard-rt-consent')).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('wizard-rt-consent-confirm'));
    expect(onRealtimeConfirm).toHaveBeenCalled();
  });

  it('凭据缺口就地说明：缺项目 / 缺 ADC', () => {
    render(StepTranslate, { ...base, choice: 'realtime', realtime: realtime({ adc: 'logged_in' }) });
    expect(screen.getByTestId('wizard-rt-hint')).toHaveTextContent('先填 Gemini 项目');
    cleanup();
    render(StepTranslate, { ...base, choice: 'realtime', realtime: realtime({ project: 'p', adc: 'logged_out' }) });
    expect(screen.getByTestId('wizard-rt-hint')).toHaveTextContent('先在本机登录 Google');
  });
});

describe('引导第 3 步键盘（票 10）', () => {
  it('垂直 radiogroup：只有选中项 tabindex=0；↑/↓ 循环选中并移动焦点，Home/End 到首尾', async () => {
    const onChoose = vi.fn();
    render(StepTranslate, { ...base, choice: 'cloud', onChoose });
    const cloud = screen.getByTestId('wizard-tr-cloud');
    const local = screen.getByTestId('wizard-tr-local');
    const sysmt = screen.getByTestId('wizard-tr-system-mt');
    expect(cloud).toHaveAttribute('tabindex', '0');
    expect(local).toHaveAttribute('tabindex', '-1');
    expect(sysmt).toHaveAttribute('tabindex', '-1');

    cloud.focus();
    await fireEvent.keyDown(cloud, { key: 'ArrowDown' });
    expect(onChoose).toHaveBeenLastCalledWith('local');
    expect(document.activeElement).toBe(local);

    await fireEvent.keyDown(local, { key: 'End' });
    expect(onChoose).toHaveBeenLastCalledWith('realtime');
    expect(document.activeElement).toBe(screen.getByTestId('wizard-tr-realtime'));

    await fireEvent.keyDown(screen.getByTestId('wizard-tr-realtime'), { key: 'ArrowDown' });
    expect(onChoose).toHaveBeenLastCalledWith('cloud'); // 首尾循环
    expect(document.activeElement).toBe(cloud);

    await fireEvent.keyDown(cloud, { key: 'Home' });
    expect(onChoose).toHaveBeenLastCalledWith('cloud');
    expect(document.activeElement).toBe(cloud);

    // 垂直组不响应 ←/→：焦点与选中都不动。
    await fireEvent.keyDown(cloud, { key: 'ArrowRight' });
    expect(onChoose).toHaveBeenCalledTimes(4);
    expect(document.activeElement).toBe(cloud);
  });

  it('选中项变化后 roving tabindex 跟着走（单选卡片只剩一张在 Tab 序列）', async () => {
    const { rerender } = render(StepTranslate, { ...base, choice: 'cloud' });
    expect(screen.getByTestId('wizard-tr-cloud')).toHaveAttribute('tabindex', '0');
    await rerender({ choice: 'system_mt' });
    expect(screen.getByTestId('wizard-tr-cloud')).toHaveAttribute('tabindex', '-1');
    expect(screen.getByTestId('wizard-tr-system-mt')).toHaveAttribute('tabindex', '0');
  });
});
