// 票 46 / N-1155 / 票 08：设备组两槽声音（中文声音 / 英文声音）的就地展开、试听、选中写配置与下载态。
// 候选与在用只认后端 `models_status` 的 `voice_slots` / `in_use_slots`，前端不再写死模型 id。
import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import zh from '$lib/i18n/zh-CN.json';

type Row = Record<string, unknown>;

const baseRows = (): Row[] => [
  {
    id: 'tts_melo',
    name: 'Melo TTS',
    status: 'ready',
    size_bytes: 100,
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
    size_bytes: 200,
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
    size_bytes: 300,
    engine: 'kokoro',
    languages: ['zh', 'en'],
    voice_slots: ['tts_zh', 'tts_en'],
    in_use_slots: [],
    runnable: true,
    job: null,
  },
];

const h = vi.hoisted(() => ({
  modelsStatus: vi.fn(async (): Promise<{ status: 'ok'; data: Row[] }> => ({ status: 'ok', data: baseRows() })),
  modelsDownload: vi.fn(
    async (): Promise<{ status: string; data?: Row[]; error?: { code?: string; user_message?: string } }> => ({
      status: 'ok',
      data: [],
    }),
  ),
  modelsCancel: vi.fn(async () => ({ status: 'ok' as const, data: null })),
  modelsSetPreference: vi.fn(
    async (): Promise<{ status: string; data?: Row[]; error?: { code?: string; user_message?: string } }> => ({
      status: 'ok',
      data: baseRows(),
    }),
  ),
  listen: vi.fn(async (cb: (e: unknown) => void) => {
    void cb;
    return () => {};
  }),
}));
const { modelsStatus, modelsDownload, modelsCancel, modelsSetPreference, listen } = h;

vi.mock('$lib/bindings', () => ({
  commands: {
    modelsStatus: h.modelsStatus,
    modelsDownload: h.modelsDownload,
    modelsCancel: h.modelsCancel,
    modelsSetPreference: h.modelsSetPreference,
  },
  events: { downloadProgress: { listen: h.listen } },
}));

import DeviceGroup from './DeviceGroup.svelte';

afterEach(() => cleanup());
beforeEach(() => {
  modelsStatus.mockClear();
  modelsDownload.mockClear();
  modelsCancel.mockClear();
  modelsSetPreference.mockClear();
  listen.mockClear();
  modelsStatus.mockImplementation(async () => ({ status: 'ok', data: baseRows() }));
  modelsDownload.mockImplementation(async () => ({
    status: 'ok' as const,
    data: baseRows().map((r) =>
      r.id === 'tts_fixed'
        ? { ...r, status: 'downloading', job: { state: 'queued', done_bytes: 0, total_bytes: 300 } }
        : r,
    ),
  }));
  modelsSetPreference.mockImplementation(async () => ({ status: 'ok', data: baseRows() }));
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
    await vi.waitFor(() => expect(screen.getByTestId('voice-slot-zh-label')).toHaveTextContent('中文声音 · 女声 · 快'));
    expect(screen.getByTestId('voice-slot-en-label')).toHaveTextContent('英文声音 · 男声 · 中低音');
    expect(screen.getByTestId('voice-slot-zh-change')).toHaveTextContent('更换');
    expect(screen.getByTestId('voice-slot-en-change')).toHaveTextContent('更换');
    expect(screen.getByTestId('voice-slot-zh-change')).toHaveClass('panel-secondary');
    expect(screen.getByTestId('voice-slot-en-change')).toHaveClass('panel-secondary');
    // 读屏名带槽名，Tab 到两个「更换」时能区分换的是哪一个。
    expect(screen.getByTestId('voice-slot-zh-change')).toHaveAttribute('aria-label', '更换 中文声音');
    expect(screen.getByTestId('voice-slot-en-change')).toHaveAttribute('aria-label', '更换 英文声音');
    expect(screen.getByTestId('voice-slot-zh-change')).toHaveAttribute('aria-controls', 'voice-list-region-zh');
    expect(screen.getByTestId('voice-slot-en-change')).toHaveAttribute('aria-controls', 'voice-list-region-en');
    expect(screen.getByTestId('voice-slot-zh-change')).toHaveAttribute('aria-expanded', 'false');
  });

  it('中文列表只列当前候选内的中文声音（无 VCTK、无英文 Kokoro）', async () => {
    render(DeviceGroup, props());
    await vi.waitFor(() => expect(modelsStatus).toHaveBeenCalled());
    await fireEvent.click(screen.getByTestId('voice-slot-zh-change'));
    const list = screen.getByTestId('voice-list-zh');
    expect(within(list).getByTestId('voice-item-zh-tts_melo:melo')).toBeInTheDocument();
    expect(within(list).getByTestId('voice-item-zh-tts_fixed:kokoro-82')).toBeInTheDocument();
    expect(within(list).queryByTestId(/vctk/)).toBeNull();
    expect(within(list).queryByTestId('voice-item-zh-tts_fixed:kokoro-0')).toBeNull();
    expect(within(list).getByTestId('voice-expand-zh')).toHaveTextContent('展开全部中文音色');

    await fireEvent.click(within(list).getByTestId('voice-expand-zh'));
    const all = within(screen.getByTestId('voice-list-zh')).getAllByTestId(/^voice-item-zh-/);
    expect(all).toHaveLength(101);
    // 展开 = 默认项 + 其余项并集，推荐项仍在顶部。
    expect(all.slice(0, 4).map((el) => el.getAttribute('data-testid'))).toEqual([
      'voice-item-zh-tts_melo:melo',
      'voice-item-zh-tts_fixed:kokoro-82',
      'voice-item-zh-tts_fixed:kokoro-25',
      'voice-item-zh-tts_fixed:kokoro-46',
    ]);
  });

  it('英文列表含候选内的 VCTK 与 Kokoro 0，不含中文 Kokoro', async () => {
    render(DeviceGroup, props());
    await vi.waitFor(() => expect(modelsStatus).toHaveBeenCalled());
    await fireEvent.click(screen.getByTestId('voice-slot-en-change'));
    const list = screen.getByTestId('voice-list-en');
    expect(within(list).getByTestId('voice-item-en-tts_vctk:vctk-259')).toBeInTheDocument();
    expect(within(list).getByTestId('voice-item-en-tts_fixed:kokoro-0')).toBeInTheDocument();
    expect(within(list).queryByTestId('voice-item-en-tts_fixed:kokoro-82')).toBeNull();
    expect(within(list).getByTestId('voice-expand-en')).toHaveTextContent('展开全部英文音色');

    await fireEvent.click(within(list).getByTestId('voice-expand-en'));
    const all = within(screen.getByTestId('voice-list-en')).getAllByTestId(/^voice-item-en-/);
    expect(all).toHaveLength(16);
    expect(within(screen.getByTestId('voice-list-en')).getByTestId('voice-item-en-tts_melo:melo')).toBeInTheDocument();
  });

  it('候选外但本机可运行的模型：不出现在下拉，改为「启用本地声音」并说明下载量', async () => {
    modelsStatus.mockResolvedValueOnce({
      status: 'ok',
      data: [
        { ...baseRows()[0]!, voice_slots: ['tts_zh'] },
        { ...baseRows()[1]!, in_use_slots: ['tts_en'] },
        { ...baseRows()[2]!, voice_slots: [], status: 'missing' },
      ],
    });
    render(DeviceGroup, props());
    await vi.waitFor(() => expect(modelsStatus).toHaveBeenCalled());
    await fireEvent.click(screen.getByTestId('voice-slot-zh-change'));
    const list = screen.getByTestId('voice-list-zh');
    // Kokoro 不在候选：下拉里没有它的音色项。
    expect(within(list).queryByTestId(/kokoro/)).toBeNull();
    const enable = within(list).getByTestId('voice-enable-zh-tts_fixed');
    expect(enable).toHaveTextContent('启用本地声音');
    expect(within(enable).getByTestId('voice-enable-size-zh-tts_fixed')).toHaveTextContent(/\d/);
  });

  it('本机不可运行：只给原因，不给下载入口', async () => {
    modelsStatus.mockResolvedValueOnce({
      status: 'ok',
      data: [
        { ...baseRows()[0]!, voice_slots: [], in_use_slots: [] },
        { ...baseRows()[1]!, in_use_slots: ['tts_en'] },
        { ...baseRows()[2]!, runnable: false, voice_slots: [], status: 'missing' },
      ],
    });
    const onOpenModels = vi.fn();
    render(DeviceGroup, props({ onOpenModels }));
    await vi.waitFor(() =>
      expect(screen.getByTestId('voice-slot-zh-reason')).toHaveTextContent('这台电脑上不能运行'),
    );
    expect(screen.queryByTestId('voice-slot-zh-download')).toBeNull();
    expect(onOpenModels).not.toHaveBeenCalled();
  });

  it('试听只调 voice_preview 参数，不写配置', async () => {
    const onPreviewVoice = vi.fn();
    const onSetConfig = vi.fn();
    render(DeviceGroup, props({ onPreviewVoice, onSetConfig }));
    await vi.waitFor(() => expect(modelsStatus).toHaveBeenCalled());
    await fireEvent.click(screen.getByTestId('voice-slot-zh-change'));
    await fireEvent.click(screen.getByTestId('voice-preview-zh-tts_fixed:kokoro-46'));
    expect(onPreviewVoice).toHaveBeenCalledWith({ lang: 'zh', engine: 'kokoro', voice: '46' });
    expect(onSetConfig).not.toHaveBeenCalled();
    expect(modelsSetPreference).not.toHaveBeenCalled();
  });

  it('点「用这个声音」先写计划偏好，再写该槽音色并收起列表', async () => {
    const onSetConfig = vi.fn();
    render(DeviceGroup, props({ onSetConfig }));
    await vi.waitFor(() => expect(modelsStatus).toHaveBeenCalled());
    await fireEvent.click(screen.getByTestId('voice-slot-zh-change'));
    await fireEvent.click(screen.getByTestId('voice-use-zh-tts_fixed:kokoro-46'));

    expect(modelsSetPreference).toHaveBeenCalledWith('tts_zh', 'tts_fixed');
    expect(onSetConfig).toHaveBeenCalledWith({ voice: { zh_engine: 'kokoro', zh_kokoro_voice: '46' } });
    expect(screen.queryByTestId('voice-list-zh')).toBeNull();
  });

  it('英文槽写 vctk_sid，不碰中文槽', async () => {
    const onSetConfig = vi.fn();
    render(DeviceGroup, props({ onSetConfig }));
    await vi.waitFor(() => expect(modelsStatus).toHaveBeenCalled());
    await fireEvent.click(screen.getByTestId('voice-slot-en-change'));
    await fireEvent.click(screen.getByTestId('voice-use-en-tts_vctk:vctk-330'));
    expect(modelsSetPreference).toHaveBeenCalledWith('tts_en', 'tts_vctk');
    expect(onSetConfig).toHaveBeenCalledWith({ voice: { en_engine: 'vctk', vctk_sid: 330 } });
  });

  it('删除/缺失当前中文声音：系统声音 + 原因 + [去下载][改用系统声音]，不静默退回', async () => {
    modelsStatus.mockResolvedValueOnce({
      status: 'ok',
      data: [
        { ...baseRows()[0]!, status: 'missing', in_use_slots: ['tts_zh'] },
        { ...baseRows()[1]! },
        { ...baseRows()[2]!, voice_slots: [], in_use_slots: [] },
      ],
    });
    const onOpenModels = vi.fn();
    const onSetConfig = vi.fn();
    render(
      DeviceGroup,
      props({
        config: { voice: { zh_engine: 'melo', en_engine: 'vctk' } },
        onOpenModels,
        onSetConfig,
      }),
    );
    await vi.waitFor(() => expect(screen.getByTestId('voice-slot-zh-label')).toHaveTextContent('中文声音 · 系统声音'));
    expect(screen.getByTestId('voice-slot-zh-reason')).toHaveTextContent('还没下载');
    expect(screen.getByTestId('voice-slot-zh-download')).toHaveTextContent('去下载');
    expect(screen.getByTestId('voice-slot-zh-system')).toHaveTextContent('改用系统声音');
    expect(onSetConfig).not.toHaveBeenCalled();

    await fireEvent.click(screen.getByTestId('voice-slot-zh-download'));
    expect(onOpenModels).toHaveBeenCalledWith('models-speak');
    expect(modelsDownload).not.toHaveBeenCalled();

    await fireEvent.click(screen.getByTestId('voice-slot-zh-system'));
    expect(onSetConfig).toHaveBeenCalledWith({ voice: { zh_engine: 'system' } });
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
      payload: { data: { model: 'tts_fixed', file: 'model.onnx', done_bytes: 40, total_bytes: 100, mirror: '', state: 'running' } },
    });
    await vi.waitFor(() => expect(screen.getByTestId('voice-slot-zh-progress')).toHaveTextContent('正在下载 40%'));
    // 同一任务在两槽各显示一份，但只有第一槽是 live region，避免读屏重复播报。
    expect(screen.getByTestId('voice-slot-zh-progress')).toHaveAttribute('role', 'status');
    expect(screen.getByTestId('voice-slot-en-progress')).not.toHaveAttribute('role');
    await fireEvent.click(screen.getByTestId('voice-slot-zh-cancel'));
    expect(modelsCancel).toHaveBeenCalled();
    await vi.waitFor(() => expect(screen.getByTestId('voice-slot-zh-cancel-kept')).toHaveTextContent('已下载的部分会保留'));
    expect(screen.queryByTestId('voice-slot-en-cancel-kept')).toBeNull();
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
    await vi.waitFor(() =>
      expect(screen.getByTestId('voice-slot-zh-failed')).toHaveTextContent(zh['voice.slot.download_failed']),
    );
    await fireEvent.click(screen.getByTestId('voice-slot-zh-retry'));
    expect(modelsDownload).toHaveBeenLastCalledWith(['tts_fixed'], false);
    progress?.({ payload: { data: { model: 'tts_fixed', file: 'model.onnx', done_bytes: 0, total_bytes: 100, mirror: '', state: 'failed' } } });
    await vi.waitFor(() => expect(screen.getByTestId('voice-slot-zh-mirror')).toBeInTheDocument());
    await fireEvent.click(screen.getByTestId('voice-slot-zh-mirror'));
    expect(modelsDownload).toHaveBeenLastCalledWith(['tts_fixed'], true);
  });

  it('下载完成：原地「已就绪，可以返回会话使用」，行上恢复该音色本名', async () => {
    let progress: ((e: unknown) => void) | undefined;
    listen.mockImplementationOnce(async (cb?: (e: unknown) => void) => {
      progress = cb;
      return () => {};
    });
    modelsStatus.mockResolvedValueOnce({
      status: 'ok',
      data: [
        { ...baseRows()[0]!, in_use_slots: [] },
        { ...baseRows()[1]! },
        { ...baseRows()[2]!, status: 'missing', in_use_slots: ['tts_zh'] },
      ],
    });
    // 完成事件后的重读：模型已就绪、仍在用。
    modelsStatus.mockResolvedValueOnce({
      status: 'ok',
      data: [
        { ...baseRows()[0]!, status: 'ready', in_use_slots: [] },
        { ...baseRows()[1]! },
        { ...baseRows()[2]!, status: 'ready', in_use_slots: ['tts_zh'] },
      ],
    });
    render(
      DeviceGroup,
      props({ config: { voice: { zh_engine: 'kokoro', zh_kokoro_voice: '46', en_engine: 'vctk' } } }),
    );
    await vi.waitFor(() => expect(listen).toHaveBeenCalled());
    progress?.({
      payload: { data: { model: 'tts_fixed', file: '', done_bytes: 0, total_bytes: 0, mirror: '', state: 'done' } },
    });
    await vi.waitFor(() =>
      expect(screen.getByTestId('voice-slot-zh-ready')).toHaveTextContent('已就绪，可以返回会话使用'),
    );
    expect(screen.getByTestId('voice-slot-zh-label')).toHaveTextContent('中文声音 · 磁性女声');
  });

  it('切换声音失败（后端拒绝偏好）：不写音色，列表保持打开', async () => {
    modelsSetPreference.mockResolvedValueOnce({
      status: 'error' as const,
      error: { code: 'rejected', user_message: '这个模型现在不能当这个声音槽的首选' },
    });
    const onSetConfig = vi.fn();
    render(DeviceGroup, props({ onSetConfig }));
    await vi.waitFor(() => expect(modelsStatus).toHaveBeenCalled());
    await fireEvent.click(screen.getByTestId('voice-slot-zh-change'));
    await fireEvent.click(screen.getByTestId('voice-use-zh-tts_fixed:kokoro-46'));
    await vi.waitFor(() => expect(modelsSetPreference).toHaveBeenCalled());
    expect(onSetConfig).not.toHaveBeenCalled();
    expect(screen.getByTestId('voice-list-zh')).toBeInTheDocument();
  });

  it('试听失败的行内原因：后端 error 原样显示在这一行', async () => {
    const onPreviewVoice = vi.fn(async () => ({
      status: 'error' as const,
      error: { user_message: '这个声音现在还不能用，先下载声音包' },
    }));
    render(DeviceGroup, props({ onPreviewVoice }));
    await vi.waitFor(() => expect(modelsStatus).toHaveBeenCalled());
    await fireEvent.click(screen.getByTestId('voice-slot-zh-change'));
    await fireEvent.click(screen.getByTestId('voice-preview-zh-tts_fixed:kokoro-46'));
    await vi.waitFor(() =>
      expect(screen.getByTestId('voice-preview-error-tts_fixed:kokoro-46')).toHaveTextContent(
        '这个声音现在还不能用，先下载声音包',
      ),
    );
  });
});

describe('声音槽 · 加载 / 失败 / 焦点（2026-12-06 审查）', () => {
  it('读取中：槽名写「正在读取声音…」，打开列表显示空态说明而不是空白', async () => {
    modelsStatus.mockImplementationOnce(() => new Promise<{ status: 'ok'; data: Row[] }>(() => {}));
    render(DeviceGroup, props());
    expect(screen.getByTestId('voice-slot-zh-label')).toHaveTextContent(zh['voice.slot.loading']);
    expect(screen.getByTestId('voice-slot-en-label')).toHaveTextContent(zh['voice.slot.loading']);
    await fireEvent.click(screen.getByTestId('voice-slot-zh-change'));
    expect(screen.getByTestId('voice-list-zh')).toBeInTheDocument();
    expect(screen.getByTestId('voice-list-zh-empty')).toHaveTextContent(zh['voice.slot.open_empty']);
  });

  it('切换声音被后端拒绝：行上给保存失败，列表保持打开，焦点回到触发按钮', async () => {
    modelsSetPreference.mockResolvedValueOnce({
      status: 'error',
      error: { code: 'rejected', user_message: '这个模型现在不能当这个声音槽的首选' },
    });
    const onSetConfig = vi.fn();
    render(DeviceGroup, props({ onSetConfig }));
    await vi.waitFor(() =>
      expect(screen.getByTestId('voice-slot-zh-label')).toHaveTextContent('中文声音 · 女声 · 快'),
    );
    const trigger = screen.getByTestId('voice-slot-zh-change');
    await fireEvent.click(trigger);
    await fireEvent.click(screen.getByTestId('voice-use-zh-tts_fixed:kokoro-46'));
    await vi.waitFor(() =>
      expect(screen.getByTestId('voice-slot-zh-save-error')).toHaveTextContent(zh['voice.slot.save_failed']),
    );
    expect(screen.getByTestId('voice-list-zh')).toBeInTheDocument();
    expect(onSetConfig).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(trigger);
  });

  it('切换声音抛错：同一行内给保存失败，不写配置', async () => {
    modelsSetPreference.mockRejectedValueOnce(new Error('ipc down'));
    const onSetConfig = vi.fn();
    render(DeviceGroup, props({ onSetConfig }));
    await vi.waitFor(() =>
      expect(screen.getByTestId('voice-slot-zh-label')).toHaveTextContent('中文声音 · 女声 · 快'),
    );
    await fireEvent.click(screen.getByTestId('voice-slot-zh-change'));
    await fireEvent.click(screen.getByTestId('voice-use-zh-tts_fixed:kokoro-46'));
    await vi.waitFor(() =>
      expect(screen.getByTestId('voice-slot-zh-save-error')).toHaveTextContent(zh['voice.slot.save_failed']),
    );
    expect(onSetConfig).not.toHaveBeenCalled();
  });

  it('点重试但没能开始下载：行上说明，不静默', async () => {
    modelsStatus.mockResolvedValueOnce({
      status: 'ok',
      data: baseRows().map((r) =>
        r.id === 'tts_fixed' ? { ...r, job: { state: 'failed', done_bytes: 1, total_bytes: 2 } } : r,
      ),
    });
    modelsDownload.mockRejectedValueOnce(new Error('offline'));
    render(DeviceGroup, props());
    await vi.waitFor(() => expect(screen.getByTestId('voice-slot-zh-retry')).toBeInTheDocument());
    await fireEvent.click(screen.getByTestId('voice-slot-zh-retry'));
    await vi.waitFor(() =>
      expect(screen.getByTestId('voice-slot-zh-download-error')).toHaveTextContent(
        zh['voice.slot.download_failed'],
      ),
    );
  });

  it('modelsDownload 返回 error 也在行上说明', async () => {
    modelsStatus.mockResolvedValueOnce({
      status: 'ok',
      data: baseRows().map((r) =>
        r.id === 'tts_fixed' ? { ...r, job: { state: 'failed', done_bytes: 1, total_bytes: 2 } } : r,
      ),
    });
    modelsDownload.mockResolvedValueOnce({ status: 'error', error: { code: 'E_DOWNLOAD', user_message: 'x' } });
    render(DeviceGroup, props());
    await vi.waitFor(() => expect(screen.getByTestId('voice-slot-zh-retry')).toBeInTheDocument());
    await fireEvent.click(screen.getByTestId('voice-slot-zh-retry'));
    await vi.waitFor(() =>
      expect(screen.getByTestId('voice-slot-zh-download-error')).toHaveTextContent(
        zh['voice.slot.download_failed'],
      ),
    );
  });

  it('当前已经在用系统声音：不给「改用系统声音」，只留去下载', async () => {
    modelsStatus.mockResolvedValueOnce({
      status: 'ok',
      data: [
        { ...baseRows()[0]!, voice_slots: [], in_use_slots: [] },
        baseRows()[1]!,
        { ...baseRows()[2]!, voice_slots: [], in_use_slots: [], status: 'missing' },
      ],
    });
    render(
      DeviceGroup,
      props({ config: { voice: { zh_engine: 'system', en_engine: 'vctk', vctk_sid: 259 } } }),
    );
    await vi.waitFor(() =>
      expect(screen.getByTestId('voice-slot-zh-reason')).toHaveTextContent(zh['voice.slot.no_local']),
    );
    expect(screen.getByTestId('voice-slot-zh-download')).toBeInTheDocument();
    expect(screen.queryByTestId('voice-slot-zh-system')).toBeNull();
  });

  it('再次点「更换」收起列表，焦点回到触发按钮', async () => {
    render(DeviceGroup, props());
    await vi.waitFor(() => expect(modelsStatus).toHaveBeenCalled());
    const trigger = screen.getByTestId('voice-slot-zh-change');
    await fireEvent.click(trigger);
    expect(screen.getByTestId('voice-list-zh')).toBeInTheDocument();
    await fireEvent.click(trigger);
    expect(screen.queryByTestId('voice-list-zh')).toBeNull();
    expect(document.activeElement).toBe(trigger);
  });

  it('选中后收起列表，焦点回到触发按钮', async () => {
    const onSetConfig = vi.fn();
    render(DeviceGroup, props({ onSetConfig }));
    await vi.waitFor(() =>
      expect(screen.getByTestId('voice-slot-zh-label')).toHaveTextContent('中文声音 · 女声 · 快'),
    );
    const trigger = screen.getByTestId('voice-slot-zh-change');
    await fireEvent.click(trigger);
    await fireEvent.click(screen.getByTestId('voice-use-zh-tts_fixed:kokoro-46'));
    await vi.waitFor(() => expect(onSetConfig).toHaveBeenCalled());
    expect(screen.queryByTestId('voice-list-zh')).toBeNull();
    expect(document.activeElement).toBe(trigger);
  });
});
