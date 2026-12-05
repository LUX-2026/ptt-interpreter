// 语音模型页接线层：读真数据（服务）、[一键备齐]、进度事件更新界面、动作失败显示白话。
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import ModelsPanel from './ModelsPanel.svelte';
import { normRow, type ModelRowWire, type ModelsServices } from './services';
import type { DownloadProgressEvent, LeftoverDelete, Leftovers, PackInfo } from './types';

afterEach(cleanup);

const MB = 1024 ** 2;
const wire = (id: string, over: Partial<ModelRowWire> = {}): ModelRowWire => ({
  id,
  name: `模型${id}`,
  size_bytes: 100 * MB,
  status: 'missing',
  note: '必需：x',
  delivery: 'required',
  source: 'download',
  job: null,
  ...over,
});

function services(rows: ModelRowWire[]) {
  let push: ((e: DownloadProgressEvent) => void) | null = null;
  let cur = rows.map(normRow);
  const s: ModelsServices & { emit(e: DownloadProgressEvent): void; set(r: ModelRowWire[]): void } = {
    status: vi.fn(async () => cur),
    verify: vi.fn(async () => cur),
    repair: vi.fn(async () => cur),
    download: vi.fn(async () => cur),
    cancel: vi.fn(async () => undefined),
    remove: vi.fn(async () => cur),
    setPlan: vi.fn(async () => undefined),
    setPreference: vi.fn(async () => []),
    pack: vi.fn(async (): Promise<PackInfo> => ({ pack: 'minimal', plan: 'minimal', diskFreeBytes: null, packChange: null, packDowngraded: false })),
    leftovers: vi.fn(async (): Promise<Leftovers> => ({ totalBytes: 0, items: [] })),
    deleteLeftover: vi.fn(async (): Promise<LeftoverDelete> => ({ freedBytes: 0, totalBytes: 0, items: [] })),
    onProgress: vi.fn(async (cb) => {
      push = cb;
      return () => {};
    }),
    emit: (e) => push?.(e),
    set: (r) => {
      cur = r.map(normRow);
    },
  };
  return s;
}

describe('ModelsPanel（语音模型页接线）', () => {
  it('读清单按组显示；[下载] → download([该 id])；进度事件让行显示进度条', async () => {
    const s = services([wire('a'), wire('o', { delivery: 'optional', note: '可选：y' })]);
    render(ModelsPanel, { services: s });
    expect(await screen.findByTestId('md-row-a')).toBeInTheDocument();
    expect(screen.getByTestId('md-download-o')).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('md-download-a'));
    await waitFor(() => expect(s.download).toHaveBeenCalledWith(['a'], false));
    s.emit({ model: 'a', file: 'f', done_bytes: 25 * MB, total_bytes: 100 * MB, mirror: 'GitHub', state: 'running' });
    expect(await screen.findByTestId('md-bar-a')).toHaveAttribute('aria-valuenow', '25');
    expect(screen.getByTestId('md-progress-a')).toHaveTextContent('GitHub');
  });

  it('可选模型 [下载] → download([该 id])；动作被拒（磁盘不够）显示后端白话', async () => {
    const s = services([wire('o', { delivery: 'optional', note: '可选：y' })]);
    s.download = vi.fn(async () => {
      throw { code: 'E_INTERNAL', user_message: '磁盘空间不够：还差约 300 MB。', buttons: [], retryable: false, detail: 'rejected:disk_insufficient' };
    });
    render(ModelsPanel, { services: s });
    await fireEvent.click(await screen.findByTestId('md-download-o'));
    await waitFor(() => expect(s.download).toHaveBeenCalledWith(['o'], false));
    expect(await screen.findByTestId('md-error')).toHaveTextContent('还差约 300 MB');
  });

  it('后端报告失败的行：显示白话与 [重试]/[换镜像]；[换镜像] → download([id], true)', async () => {
    const job = { state: 'failed', done_bytes: 0, total_bytes: 0, mirror: null, failure: { kind: 'download', short_bytes: null, message: '下载没成功，请检查网络。' } };
    const s = services([wire('a', { job })]);
    render(ModelsPanel, { services: s });
    expect(await screen.findByTestId('md-fail-a')).toHaveTextContent('下载没成功');
    await fireEvent.click(screen.getByTestId('md-fail-switch_mirror-a'));
    await waitFor(() => expect(s.download).toHaveBeenCalledWith(['a'], true));
  });

  it('完成事件后重读清单，行变已就绪', async () => {
    const s = services([wire('a')]);
    render(ModelsPanel, { services: s });
    await screen.findByTestId('md-row-a');
    s.set([wire('a', { status: 'ready', source: 'installed' })]);
    s.emit({ model: 'a', file: 'f', done_bytes: 1, total_bytes: 1, mirror: '', state: 'done' });
    await waitFor(() => expect(screen.getByTestId('md-status-a')).toHaveTextContent('就绪'));
  });

  it('损坏行显示后端原因与[修复]（重新备齐入口）', async () => {
    const s = services([
      wire('a', { status: 'corrupt', reason: '关键文件缺失、损坏或大小不对。点「修复」会重新下载。' }),
    ]);
    render(ModelsPanel, { services: s });
    expect(await screen.findByTestId('md-reason-a')).toHaveTextContent('关键文件缺失、损坏或大小不对');
    expect(screen.getByTestId('md-repair-a')).toHaveTextContent('修复');
  });

  it('票 08：声音行分开显示「在下载计划内」与「正在使用」，并可为其它槽设为首选', async () => {
    const s = services([
      wire('tts_fixed', {
        status: 'ready',
        source: 'installed',
        engine: 'kokoro',
        languages: ['zh', 'en'],
        in_plan: true,
        runnable: true,
        voice_slots: ['tts_zh', 'tts_en'],
        in_use_slots: ['tts_zh'],
      }),
    ]);
    render(ModelsPanel, { services: s });
    expect(await screen.findByTestId('md-in-plan-tts_fixed')).toHaveTextContent('组合内');
    expect(screen.getByTestId('md-in-use-tts_fixed')).toHaveTextContent('使用中');
    // 中文槽已在用：只给英文槽「设为首选」。
    expect(screen.queryByTestId('md-prefer-tts_zh-tts_fixed')).toBeNull();
    await fireEvent.click(screen.getByTestId('md-prefer-tts_en-tts_fixed'));
    await waitFor(() => expect(s.setPreference).toHaveBeenCalledWith('tts_en', 'tts_fixed'));
  });

  it('票 08：本机不可运行的模型不给下载/修复，只说明原因', async () => {
    const s = services([wire('tts_fixed', { engine: 'kokoro', runnable: false, status: 'missing' })]);
    render(ModelsPanel, { services: s });
    expect(await screen.findByTestId('md-not-runnable-tts_fixed')).toHaveTextContent('不支持');
    expect(screen.queryByTestId('md-repair-tts_fixed')).toBeNull();
    expect(screen.queryByTestId('md-download-tts_fixed')).toBeNull();
  });

  it('票 08：深链 focus=models-speak 定位「说出来」组并高亮', async () => {
    const s = services([wire('vad'), wire('tts_fixed', { engine: 'kokoro' })]);
    render(ModelsPanel, { services: s, focus: 'models-speak' });
    const group = await screen.findByTestId('models-group-speak');
    await waitFor(() => expect(group).toHaveClass('highlighted'));
    expect(screen.getByTestId('models-group-listen')).not.toHaveClass('highlighted');
  });
});
