// 票 46 / N-1155：设备组两槽声音（中文声音 / 英文声音）的就地展开、试听、选中写配置与 Kokoro 下载态。
import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const h = vi.hoisted(() => ({
  // 票 08：模型就绪只认真实行 ready；默认给 melo / vctk 真实 ready，Kokoro 未下载。
  modelsStatus: vi.fn(async (): Promise<{ status: 'ok'; data: unknown[] }> => ({
    status: 'ok',
    data: [
      { id: 'tts_melo', status: 'ready', job: null },
      { id: 'tts_vctk', status: 'ready', job: null },
      { id: 'tts_fixed', status: 'download', job: null },
    ],
  })),
  modelsDownload: vi.fn(async () => ({ status: 'ok' as const, data: [] })),
  modelsCancel: vi.fn(async () => ({ status: 'ok' as const, data: null })),
  listen: vi.fn(async (cb: (e: unknown) => void) => {
    void cb;
    return () => {};
  }),
}));
const { modelsStatus, modelsDownload, modelsCancel, listen } = h;

vi.mock('$lib/bindings', () => ({
  commands: { modelsStatus: h.modelsStatus, modelsDownload: h.modelsDownload, modelsCancel: h.modelsCancel },
  events: { downloadProgress: { listen: h.listen } },
}));

import DeviceGroup from './DeviceGroup.svelte';

afterEach(() => cleanup());
beforeEach(() => {
  modelsStatus.mockClear();
  modelsDownload.mockClear();
  modelsCancel.mockClear();
  listen.mockClear();
});

const baseConfig = {
  voice: { zh_engine: 'melo', en_engine: 'vctk', vctk_sid: 259 },
};

function props(over: Record<string, unknown> = {}) {
  return {
    runEnabled: true,
    inputName: 'MacBook Pro 麦克风',
    outputName: 'MacBook Pro 扬声器',
    inputs: [],
    outputs: [],
    config: baseConfig,
    onSetInput: vi.fn(),
    onSetOutput: vi.fn(),
    onSetConfig: vi.fn(),
    onPreviewVoice: vi.fn(),
    ...over,
  };
}

describe('设备组 · 中文声音 / 英文声音两槽', () => {
  it('固定两行；各显示实际在用的声音 + 更换', async () => {
    render(DeviceGroup, props());
    // 票 08：模型状态未读到前显示「无法确认」，读到真实 ready 后才显示模型音色。
    await vi.waitFor(() => expect(screen.getByTestId('voice-slot-zh-label')).toHaveTextContent('中文声音 · 女声 · 快'));
    expect(screen.getByTestId('voice-slot-en-label')).toHaveTextContent('英文声音 · 男声 · 中低音');
    expect(screen.getByTestId('voice-slot-zh-change')).toHaveTextContent('更换');
    expect(screen.getByTestId('voice-slot-en-change')).toHaveTextContent('更换');
    // 票 21：面板里的「更换」是描边次级按钮，不再是裸文字动作。
    expect(screen.getByTestId('voice-slot-zh-change')).toHaveClass('panel-secondary');
    expect(screen.getByTestId('voice-slot-en-change')).toHaveClass('panel-secondary');
  });

  it('中文列表就地展开，只有中文声音（无 VCTK、无英文 Kokoro）', async () => {
    render(DeviceGroup, props());
    await fireEvent.click(screen.getByTestId('voice-slot-zh-change'));
    const list = screen.getByTestId('voice-list-zh');
    expect(within(list).getByTestId('voice-item-zh-melo')).toBeInTheDocument();
    expect(within(list).getByTestId('voice-item-zh-kokoro-82')).toBeInTheDocument();
    expect(within(list).queryByTestId('voice-item-zh-vctk-259')).toBeNull();
    expect(within(list).queryByTestId('voice-item-zh-kokoro-0')).toBeNull();
    expect(within(list).getByTestId('voice-expand-zh')).toHaveTextContent('展开全部中文音色');

    await fireEvent.click(within(list).getByTestId('voice-expand-zh'));
    const all = within(screen.getByTestId('voice-list-zh')).getAllByTestId(/^voice-item-zh-/);
    expect(all).toHaveLength(101);
    // 展开 = 默认项 + 其余项并集，推荐项仍在顶部。
    expect(all.slice(0, 4).map((el) => el.getAttribute('data-testid'))).toEqual([
      'voice-item-zh-melo',
      'voice-item-zh-kokoro-82',
      'voice-item-zh-kokoro-25',
      'voice-item-zh-kokoro-46',
    ]);
  });

  it('英文列表就地展开，含 VCTK 与 Kokoro 0，不含中文 Kokoro', async () => {
    render(DeviceGroup, props());
    await fireEvent.click(screen.getByTestId('voice-slot-en-change'));
    const list = screen.getByTestId('voice-list-en');
    expect(within(list).getByTestId('voice-item-en-vctk-259')).toBeInTheDocument();
    expect(within(list).getByTestId('voice-item-en-kokoro-0')).toBeInTheDocument();
    expect(within(list).queryByTestId('voice-item-en-kokoro-82')).toBeNull();
    expect(within(list).getByTestId('voice-expand-en')).toHaveTextContent('展开全部英文音色');

    await fireEvent.click(within(list).getByTestId('voice-expand-en'));
    const all = within(screen.getByTestId('voice-list-en')).getAllByTestId(/^voice-item-en-/);
    expect(all).toHaveLength(16);
    expect(within(screen.getByTestId('voice-list-en')).getByTestId('voice-item-en-melo')).toBeInTheDocument();
    expect(within(screen.getByTestId('voice-list-en')).getByTestId('voice-item-en-vctk-259')).toBeInTheDocument();
  });

  it('试听只调 voice_preview 参数，不写配置', async () => {
    const onPreviewVoice = vi.fn();
    const onSetConfig = vi.fn();
    render(DeviceGroup, props({ onPreviewVoice, onSetConfig }));
    await fireEvent.click(screen.getByTestId('voice-slot-zh-change'));
    await fireEvent.click(screen.getByTestId('voice-preview-zh-kokoro-46'));
    expect(onPreviewVoice).toHaveBeenCalledWith({ lang: 'zh', engine: 'kokoro', voice: '46' });
    expect(onSetConfig).not.toHaveBeenCalled();
  });

  it('点「用这个声音」才写配置，只写该槽并收起列表', async () => {
    const onSetConfig = vi.fn();
    render(DeviceGroup, props({ onSetConfig }));
    await fireEvent.click(screen.getByTestId('voice-slot-zh-change'));
    await fireEvent.click(screen.getByTestId('voice-use-zh-kokoro-46'));

    expect(onSetConfig).toHaveBeenCalledWith({ voice: { zh_engine: 'kokoro', zh_kokoro_voice: '46' } });
    expect(screen.queryByTestId('voice-list-zh')).toBeNull();
  });

  it('英文槽写 vctk_sid，不碰中文槽', async () => {
    const onSetConfig = vi.fn();
    render(DeviceGroup, props({ onSetConfig }));
    await fireEvent.click(screen.getByTestId('voice-slot-en-change'));
    await fireEvent.click(screen.getByTestId('voice-use-en-vctk-330'));
    expect(onSetConfig).toHaveBeenCalledWith({ voice: { en_engine: 'vctk', vctk_sid: 330 } });
  });

  it('选中的 Kokoro 未下载：行上显示系统声音 + 去下载；点去下载调 models_download', async () => {
    render(
      DeviceGroup,
      props({ config: { voice: { zh_engine: 'kokoro', zh_kokoro_voice: '46', en_engine: 'vctk' } } }),
    );
    const zhRow = screen.getByTestId('voice-slot-zh');
    expect(within(zhRow).getByTestId('voice-slot-zh-label')).toHaveTextContent('中文声音 · 系统声音');
    const go = within(zhRow).getByTestId('voice-slot-zh-download');
    expect(go).toHaveTextContent('去下载');

    await fireEvent.click(go);
    expect(modelsDownload).toHaveBeenCalledWith(['tts_fixed'], false);
  });

  it('Kokoro 未下载时「展开全部」禁用；下载就绪后可用', async () => {
    render(DeviceGroup, props());
    await fireEvent.click(screen.getByTestId('voice-slot-zh-change'));
    expect(screen.getByTestId('voice-expand-zh')).toBeDisabled();

    cleanup();
    modelsStatus.mockResolvedValueOnce({
      status: 'ok',
      data: [
        {
          id: 'tts_fixed',
          name: '更自然的声音包',
          size_bytes: 1,
          status: 'ready',
          note: '可选：',
          delivery: 'optional',
          source: 'download',
          job: null,
        },
      ],
    });
    render(DeviceGroup, props());
    await vi.waitFor(() => expect(modelsStatus).toHaveBeenCalled());
    await fireEvent.click(screen.getByTestId('voice-slot-zh-change'));
    await vi.waitFor(() => expect(screen.getByTestId('voice-expand-zh')).not.toBeDisabled());
  });

  it('Kokoro 列表行尾按状态显示下载态（未下载→去下载）', async () => {
    render(DeviceGroup, props());
    await fireEvent.click(screen.getByTestId('voice-slot-zh-change'));
    expect(screen.getByTestId('voice-download-kokoro-82')).toHaveTextContent('去下载');
    expect(screen.queryByTestId('voice-download-melo')).toBeNull();
  });

  it('下载中显示「正在下载 N%」，点击取消', async () => {
    let progress: ((e: unknown) => void) | undefined;
    listen.mockImplementationOnce(async (cb?: (e: unknown) => void) => {
      progress = cb;
      return () => {};
    });
    render(
      DeviceGroup,
      props({ config: { voice: { zh_engine: 'kokoro', zh_kokoro_voice: '46', en_engine: 'vctk' } } }),
    );
    await vi.waitFor(() => expect(listen).toHaveBeenCalled());
    progress?.({
      payload: { data: { model: 'tts_fixed', file: 'model.onnx', done_bytes: 40, total_bytes: 100, mirror: '', state: 'running' },
      },
    });
    await vi.waitFor(() => expect(screen.getByTestId('voice-slot-zh-progress')).toHaveTextContent('正在下载 40%'));
    await fireEvent.click(screen.getByTestId('voice-slot-zh-cancel'));
    expect(modelsCancel).toHaveBeenCalled();
    // 取消不是失败：行上说明已下载的部分会保留（N-1170）。
    await vi.waitFor(() => expect(screen.getByTestId('voice-slot-zh-cancel-kept')).toHaveTextContent('已下载的部分会保留'));
  });

  it('下载失败：行上给「重试」与「换镜像」，换镜像以 switchMirror=true 重新下载', async () => {
    let progress: ((e: unknown) => void) | undefined;
    listen.mockImplementationOnce(async (cb?: (e: unknown) => void) => {
      progress = cb;
      return () => {};
    });
    render(
      DeviceGroup,
      props({ config: { voice: { zh_engine: 'kokoro', zh_kokoro_voice: '46', en_engine: 'vctk' } } }),
    );
    await vi.waitFor(() => expect(listen).toHaveBeenCalled());
    progress?.({ payload: { data: { model: 'tts_fixed', file: 'model.onnx', done_bytes: 0, total_bytes: 100, mirror: '', state: 'failed' } } });
    await vi.waitFor(() => expect(screen.getByTestId('voice-slot-zh-failed')).toHaveTextContent('下载失败'));
    // 先「重试」：普通下载（不换镜像）。
    await fireEvent.click(screen.getByTestId('voice-slot-zh-retry'));
    expect(modelsDownload).toHaveBeenLastCalledWith(['tts_fixed'], false);
    // 再失败一次，点「换镜像」：switchMirror=true。
    progress?.({ payload: { data: { model: 'tts_fixed', file: 'model.onnx', done_bytes: 0, total_bytes: 100, mirror: '', state: 'failed' } } });
    await vi.waitFor(() => expect(screen.getByTestId('voice-slot-zh-mirror')).toBeInTheDocument());
    await fireEvent.click(screen.getByTestId('voice-slot-zh-mirror'));
    expect(modelsDownload).toHaveBeenLastCalledWith(['tts_fixed'], true);
  });

  it('下载完成：行尾「新声音已就绪」，行上恢复该音色本名', async () => {
    let progress: ((e: unknown) => void) | undefined;
    listen.mockImplementationOnce(async (cb?: (e: unknown) => void) => {
      progress = cb;
      return () => {};
    });
    render(
      DeviceGroup,
      props({ config: { voice: { zh_engine: 'kokoro', zh_kokoro_voice: '46', en_engine: 'vctk' } } }),
    );
    await vi.waitFor(() => expect(listen).toHaveBeenCalled());
    progress?.({
      payload: { data: { model: 'tts_fixed', file: '', done_bytes: 0, total_bytes: 0, mirror: '', state: 'done' },
      },
    });
    await vi.waitFor(() => expect(screen.getByTestId('voice-slot-zh-ready')).toHaveTextContent('新声音已就绪'));
    expect(screen.getByTestId('voice-slot-zh-label')).toHaveTextContent('中文声音 · 磁性女声');
  });

  it('必需模型缺失：行上显示系统声音 + 去下载（按模型 id 备齐），不改写用户选择', async () => {
    modelsStatus.mockResolvedValueOnce({
      status: 'ok',
      data: [
        { id: 'tts_melo', name: '中文声音', size_bytes: 1, status: 'missing', note: '必需：', delivery: 'required', source: 'download', job: null },
        { id: 'tts_vctk', name: '英文声音', size_bytes: 1, status: 'ready', note: '必需：', delivery: 'required', source: 'installed', job: null },
        { id: 'tts_fixed', name: '更自然的声音包', size_bytes: 1, status: 'missing', note: '可选：', delivery: 'optional', source: 'download', job: null },
      ],
    });
    const onSetConfig = vi.fn();
    render(DeviceGroup, props({ onSetConfig }));
    await vi.waitFor(() =>
      expect(screen.getByTestId('voice-slot-zh-label')).toHaveTextContent('中文声音 · 系统声音'),
    );
    // 英文槽的 vctk 已就绪，仍显示本名。
    expect(screen.getByTestId('voice-slot-en-label')).toHaveTextContent('英文声音 · 男声 · 中低音');
    const go = screen.getByTestId('voice-slot-zh-download');
    expect(go).toHaveTextContent('去下载');
    await fireEvent.click(go);
    expect(modelsDownload).toHaveBeenCalledWith(['tts_melo'], null);
    expect(onSetConfig).not.toHaveBeenCalled();
  });

  it('列表内 Kokoro「去下载」可点（不是纯文字），点击调 models_download', async () => {
    render(DeviceGroup, props());
    await fireEvent.click(screen.getByTestId('voice-slot-zh-change'));
    const btn = screen.getByTestId('voice-download-kokoro-82');
    expect(btn.tagName).toBe('BUTTON');
    await fireEvent.click(btn);
    expect(modelsDownload).toHaveBeenCalledWith(['tts_fixed'], false);
  });

  it('试听失败的行内原因：后端 error 原样显示在这一行', async () => {
    const onPreviewVoice = vi.fn(async () => ({
      status: 'error' as const,
      error: { user_message: '这个声音现在还不能用，先下载声音包' },
    }));
    render(DeviceGroup, props({ onPreviewVoice }));
    await fireEvent.click(screen.getByTestId('voice-slot-zh-change'));
    await fireEvent.click(screen.getByTestId('voice-preview-zh-kokoro-46'));
    await vi.waitFor(() =>
      expect(screen.getByTestId('voice-preview-error-kokoro-46')).toHaveTextContent(
        '这个声音现在还不能用，先下载声音包',
      ),
    );
  });
});
