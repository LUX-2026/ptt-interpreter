// 票 09：三个配置弹框的草稿模式——打开预填、编辑只改草稿、取消/Esc 不写、保存只交一次草稿；
// Key 输入失焦不保存、掩码不回显；云端音到音未确认告知不能保存。
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import type { ConfigView } from '../types';
import type { CloudStatusDto } from '$lib/bindings';
import { cloudDraft, localDraft, textDraft } from '../page/translateSettings';
import { realAiServices } from '../ai/services';
import LocalConfigDialog from './LocalConfigDialog.svelte';
import CloudTextConfigDialog from './CloudTextConfigDialog.svelte';
import CloudS2SDialog from './CloudS2SDialog.svelte';

afterEach(cleanup);

const cfg = (over: Record<string, unknown> = {}): ConfigView => ({
  lang: { mine: 'zh', peer: 'en' },
  link: {
    listen: { scheme: 'local' },
    speak: { scheme: 'local' },
    cloud: {
      provider: 'gemini',
      consent: { gemini: true, doubao: false },
      gemini: { auth: 'adc', project: 'proj-a', location: 'global', model: 'gemini-2.5-flash', mode: 'translate' },
      doubao: { mode: 's2s', voice: '' },
    },
  },
  llm: {
    backends: {
      ollama: { kind: 'ollama', base_url: 'http://127.0.0.1:11434', model: 'qwen3:8b', api_key: '' },
      deepseek: { kind: 'deepseek', base_url: 'https://api.deepseek.com/v1/', model: 'deepseek-chat', api_key: '********' },
    },
    tasks: { translate: { mode: 'cloud', primary: 'deepseek', fallback: null } },
    // 已保存的纯本地主后端：弹框预填读 llm.local.primary（P2-5 起空值 = 系统翻译，不再猜 Ollama）。
    local: { primary: 'ollama', system_mt_fallback: true },
    fallback: { system_mt: true },
  },
  ...over,
});

const status: CloudStatusDto = {
  gemini: { available: true, reason: null },
  doubao: { available: false, reason: 'credentials_missing' },
} as CloudStatusDto;

function services(over: Partial<typeof realAiServices> = {}) {
  return {
    ...realAiServices,
    translateResponse: vi.fn(async () => ({ grade: null, firstTokenMs: null })),
    testBackend: vi.fn(async () => ({ ok: true, ms: 200, error: null })),
    ...over,
  } as typeof realAiServices;
}

describe('纯本地设置弹框', () => {
  it('打开即预填已保存来源 / 地址 / 模型；编辑只改草稿，取消不交草稿', async () => {
    const view = cfg();
    const onsave = vi.fn();
    const onclose = vi.fn();
    render(LocalConfigDialog, {
      props: { open: true, initial: localDraft(view), view, services: services(), onsave, onclose },
    });
    expect(screen.getByTestId('set-lang-dialog-local-title')).toHaveTextContent('纯本地设置');
    expect(screen.getByTestId('set-lang-provider-select')).toHaveValue('ollama');
    expect(screen.getByTestId('set-lang-base-url-input')).toHaveValue('http://127.0.0.1:11434');
    expect(screen.getByTestId('set-lang-model-input')).toHaveValue('qwen3:8b');
    await fireEvent.input(screen.getByTestId('set-lang-model-input'), { target: { value: 'qwen3:14b' } });
    expect(onsave).not.toHaveBeenCalled();
    await fireEvent.click(screen.getByTestId('set-lang-dialog-local-cancel'));
    await waitFor(() => expect(screen.queryByTestId('set-lang-dialog-local')).toBeNull());
    expect(onsave).not.toHaveBeenCalled();
  });

  it('保存只交一次完整草稿；缺模型就地红字、不交', async () => {
    const view = cfg();
    const onsave = vi.fn();
    const { rerender } = render(LocalConfigDialog, {
      props: { open: true, initial: localDraft(view), view, services: services(), onsave, onclose: vi.fn() },
    });
    await fireEvent.input(screen.getByTestId('set-lang-model-input'), { target: { value: 'qwen3:14b' } });
    await fireEvent.click(screen.getByTestId('set-lang-dialog-local-save'));
    expect(onsave).toHaveBeenCalledTimes(1);
    expect(onsave.mock.calls[0]![0]).toMatchObject({ providerId: 'ollama', model: 'qwen3:14b' });

    await rerender({ open: true, initial: localDraft(view), view, services: services(), onsave, onclose: vi.fn() });
    await fireEvent.input(screen.getByTestId('set-lang-model-input'), { target: { value: '' } });
    await fireEvent.click(screen.getByTestId('set-lang-dialog-local-save'));
    expect(screen.getByTestId('set-lang-dialog-local-error')).toHaveTextContent('模型名');
    expect(onsave).toHaveBeenCalledTimes(1);
  });
});

describe('云端文字设置弹框', () => {
  it('已存 Key 只显示 8 个掩码点；改 Key 失焦不保存，点保存才交一次', async () => {
    const view = cfg();
    const onsave = vi.fn();
    render(CloudTextConfigDialog, {
      props: { open: true, initial: textDraft(view), view, services: services(), onsave, onclose: vi.fn() },
    });
    const mask = screen.getByTestId('set-lang-key-mask');
    expect(mask).toHaveTextContent('••••••••');
    expect(mask.textContent?.trim()).toHaveLength(8);
    expect(screen.getByTestId('set-lang-dialog-text')).not.toHaveTextContent('********');

    await fireEvent.click(screen.getByTestId('set-lang-key-edit'));
    const input = screen.getByTestId('set-lang-key-input');
    await fireEvent.input(input, { target: { value: 'sk-new-secret' } });
    await fireEvent.blur(input);
    expect(onsave).not.toHaveBeenCalled();

    await fireEvent.click(screen.getByTestId('set-lang-dialog-text-save'));
    expect(onsave).toHaveBeenCalledTimes(1);
    expect(onsave.mock.calls[0]![0]).toMatchObject({ providerId: 'deepseek', apiKey: 'sk-new-secret' });
  });

  it('没填 Key 时保存就地报错、不关框、不交草稿', async () => {
    const view = cfg({
      llm: {
        backends: { openai: { kind: 'openai_compat', base_url: 'https://api.openai.com/v1/', model: 'gpt-4o-mini', api_key: '' } },
        tasks: { translate: { mode: 'cloud', primary: 'openai', fallback: null } },
      },
    });
    const onsave = vi.fn();
    render(CloudTextConfigDialog, {
      props: { open: true, initial: textDraft(view), view, services: services(), onsave, onclose: vi.fn() },
    });
    await fireEvent.click(screen.getByTestId('set-lang-dialog-text-save'));
    expect(screen.getByTestId('set-lang-dialog-text-error')).toHaveTextContent('还没填 Key');
    expect(onsave).not.toHaveBeenCalled();
    expect(screen.getByTestId('set-lang-dialog-text')).toBeInTheDocument();
  });

  it('有未保存改动时测试连接禁用，并写明先保存再测试', async () => {
    const view = cfg();
    render(CloudTextConfigDialog, {
      props: { open: true, initial: textDraft(view), view, services: services(), onsave: vi.fn(), onclose: vi.fn() },
    });
    const button = screen.getByTestId('set-lang-test-btn');
    expect(button).not.toBeDisabled();
    await fireEvent.input(screen.getByTestId('set-lang-model-input'), { target: { value: 'deepseek-reasoner' } });
    expect(button).toBeDisabled();
    expect(screen.getByTestId('set-lang-test-dirty')).toHaveTextContent('先保存再测试');
  });
});

describe('配置弹框窄宽布局（评审 P1-6 / P1-7）', () => {
  const view = cfg();
  const base = { open: true, view, onsave: vi.fn(), onclose: vi.fn() };

  it('三个弹框带 sm 断点的 min(520px,92vw)，不被默认 sm:max-w-sm 压回 384', () => {
    render(LocalConfigDialog, { props: { ...base, initial: localDraft(view), services: services() } });
    expect(screen.getByTestId('set-lang-dialog-local').className).toContain('sm:max-w-[min(520px,92vw)]');
    cleanup();
    render(CloudTextConfigDialog, { props: { ...base, initial: textDraft(view), services: services() } });
    expect(screen.getByTestId('set-lang-dialog-text').className).toContain('sm:max-w-[min(520px,92vw)]');
    cleanup();
    render(CloudS2SDialog, { props: { ...base, initial: cloudDraft(view), status } });
    expect(screen.getByTestId('set-lang-dialog-cloud').className).toContain('sm:max-w-[min(520px,92vw)]');
  });

  it('p-0 弹框壳内，底部按钮区不再用负横向外边距溢出正文', () => {
    render(LocalConfigDialog, { props: { ...base, initial: localDraft(view), services: services() } });
    const footer = document.querySelector('[data-slot="dialog-footer"]');
    expect(footer).not.toBeNull();
    expect(footer?.className).toContain('mx-0');
    expect(footer?.className).toContain('mb-0');
  });
});

describe('云端音到音设置弹框', () => {
  it('未确认告知：保存就地拦住；确认后才交草稿，且只交一次', async () => {
    const view = cfg();
    const initial = cloudDraft(view);
    initial.consented.gemini = false;
    const onsave = vi.fn();
    render(CloudS2SDialog, {
      props: { open: true, initial, view, status, onsave, onclose: vi.fn() },
    });
    expect(screen.getByTestId('set-lang-dialog-cloud-title')).toHaveTextContent('云端音到音设置');
    expect(screen.getByTestId('set-s2s-consent')).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('set-lang-dialog-cloud-save'));
    expect(screen.getByTestId('set-lang-dialog-cloud-error')).toHaveTextContent('先确认音频发送告知');
    expect(onsave).not.toHaveBeenCalled();

    await fireEvent.click(screen.getByTestId('set-s2s-consent-confirm'));
    expect(screen.queryByTestId('set-s2s-consent')).toBeNull();
    await fireEvent.click(screen.getByTestId('set-lang-dialog-cloud-save'));
    expect(onsave).toHaveBeenCalledTimes(1);
    expect(onsave.mock.calls[0]![0]).toMatchObject({ provider: 'gemini', consented: { gemini: true } });
  });

  it('Gemini 预填项目 / 区域 / 模型；切豆包显示三项凭据且不提前写配置', async () => {
    const view = cfg();
    const initial = cloudDraft(view);
    const onsave = vi.fn();
    render(CloudS2SDialog, {
      props: { open: true, initial, view, status, onsave, onclose: vi.fn() },
    });
    expect(screen.getByTestId('set-s2s-project-input')).toHaveValue('proj-a');
    expect(screen.getByTestId('set-s2s-location-select')).toHaveValue('global');
    expect(screen.getByTestId('set-s2s-model-input')).toHaveValue('gemini-2.5-flash');

    await fireEvent.change(screen.getByTestId('set-s2s-provider-select'), { target: { value: 'doubao' } });
    expect(screen.getByTestId('set-s2s-consent')).toBeInTheDocument();
    expect(screen.getByTestId('set-s2s-doubao-key-input')).toBeInTheDocument();
    expect(screen.getByTestId('set-s2s-appkey-input')).toBeInTheDocument();
    expect(screen.getByTestId('set-s2s-accesskey-input')).toBeInTheDocument();
    expect(onsave).not.toHaveBeenCalled();
  });
});
