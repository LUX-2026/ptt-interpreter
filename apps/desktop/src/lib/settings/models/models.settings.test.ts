import zh from '$lib/i18n/zh-CN.json';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import ModelsPage from './ModelsPage.svelte';
import { normPack } from './services';
import {
  diskHint,
  failureFromCode,
  failureView,
  formatBytes,
  formatEta,
  preflightDisk,
  progressPercent,
  progressText,
  progressValueText,
  repairBytes,
  SpeedTracker,
} from './logic';
import type { DownloadProgressEvent, ModelRow } from './types';

afterEach(cleanup);

const GB = 1024 ** 3;
const MB = 1024 ** 2;
const row = (id: string, status: ModelRow['status'], size: number | null = 1 * GB, name = `模型${id}`): ModelRow => ({ id, name, size_bytes: size, status });
const ev = (model: string, done: number, total: number, state: DownloadProgressEvent['state'] = 'running'): DownloadProgressEvent => ({
  model,
  file: 'f.bin',
  done_bytes: done,
  total_bytes: total,
  mirror: '国内镜像 1',
  state,
});

describe('settings 模型格式化与进度', () => {
  it('字节、剩余时间、百分比', () => {
    expect(formatBytes(1.5 * GB)).toBe('1.5 GB');
    expect(formatBytes(340 * MB)).toBe('340 MB');
    expect(formatBytes(2048)).toBe('2 KB');
    expect(formatBytes(null)).toBe('未知大小');
    expect(formatEta(30)).toBe('不到 1 分钟');
    expect(formatEta(240)).toBe('约 4 分钟');
    expect(formatEta(5400)).toBe('约 1.5 小时');
    expect(formatEta(null)).toBe('');
    expect(progressPercent(ev('a', 250, 1000))).toBe(25);
    expect(progressPercent(ev('a', 5, 0))).toBeNull();
    expect(progressPercent(ev('a', 2000, 1000))).toBe(100);
  });

  it('速度跟踪：平滑、进度回退时重置', () => {
    const tr = new SpeedTracker();
    expect(tr.push(0, 0)).toBe(0);
    expect(tr.push(1000, 1000)).toBe(1000);
    const s = tr.push(2000, 3000);
    expect(s).toBeGreaterThan(1000);
    expect(s).toBeLessThan(2000);
    expect(tr.push(3000, 10)).toBe(0);
  });

  it('进度文案：已下/总量 · 速度 · 剩余时间；速度未知时只显示前一段', () => {
    const p = ev('a', 100 * MB, 400 * MB);
    expect(progressText(p, 0)).toBe('已下 100 MB / 400 MB');
    expect(progressText(p, 10 * MB)).toBe('已下 100 MB / 400 MB · 10 MB/s · 不到 1 分钟');
    expect(progressText(p, 1 * MB)).toBe('已下 100 MB / 400 MB · 1 MB/s · 约 5 分钟');
    expect(progressValueText(p, 2 * MB)).toBe('25%，2 MB/s，来自 国内镜像 1');
    expect(progressValueText(p, 0)).toBe('25%，来自 国内镜像 1');
  });
});

describe('包型归一不猜', () => {
  it('读不到的包型/组合归一为 unknown，已知值原样保留', () => {
    const unknown = normPack({ pack: 'mystery', plan: 'mystery', core_ready: true });
    expect(unknown.pack).toBe('unknown');
    expect(unknown.plan).toBe('unknown');
    const known = normPack({ pack: 'recommended', plan: 'custom', core_ready: true });
    expect(known.pack).toBe('recommended');
    expect(known.plan).toBe('custom');
  });
});

describe('settings 模型失败白话与磁盘提示', () => {
  it('失败 → 一句白话 + 至多 2 个按钮，不含错误码', () => {
    const fails = [failureFromCode('E_DL_FAIL'), failureFromCode('E_MODEL_HASH'), failureFromCode('E_DISK_FULL', 2.3 * GB), failureFromCode(undefined)];
    for (const f of fails) {
      const v = failureView(f);
      expect(v.actions.length).toBeLessThanOrEqual(2);
      expect(v.text).not.toMatch(/E_[A-Z]/);
    }
    expect(failureView(failureFromCode('E_DL_FAIL')).actions).toEqual(['retry', 'switch_mirror']);
    expect(failureView(failureFromCode('E_MODEL_HASH')).actions).toEqual(['retry', 'switch_mirror']);
    const disk = failureView(failureFromCode('E_DISK_FULL', 2.3 * GB));
    expect(disk.text).toBe('磁盘空间不够，还差约 2.3 GB。');
    expect(disk.actions).toEqual(['retry', 'open_storage']);
    const reinstall = failureView({ kind: 'reinstall', message: '退出同传箱，再双击安装包重新安装；设置与历史会保留。' });
    expect(reinstall.text).toContain('重新安装');
    expect(reinstall.actions).toEqual([]);
  });

  it('剩余磁盘提示与修复前预检', () => {
    const rows = [row('a', 'missing', 2 * GB), row('b', 'corrupt', 1 * GB), row('c', 'ready', 5 * GB), row('d', 'missing', null)];
    expect(repairBytes(rows)).toBe(3 * GB);
    expect(diskHint(10 * GB, 3 * GB)).toBe('剩余磁盘空间 10.0 GB');
    expect(diskHint(1 * GB, 3 * GB)).toBe('磁盘空间不够，还差约 2.0 GB');
    expect(diskHint(null, 3 * GB)).toBe('');
    expect(preflightDisk(10 * GB, 3 * GB)).toBeNull();
    expect(preflightDisk(null, 3 * GB)).toBeNull();
    expect(preflightDisk(1 * GB, 3 * GB)).toEqual({ kind: 'disk_full', short_bytes: 2 * GB });
  });
});

describe('settings 模型页面', () => {
  it('清单：状态胶囊、[检查]、缺失/损坏才有下载或修复；全部就绪提示', async () => {
    const onCheck = vi.fn();
    render(ModelsPage, { rows: [row('a', 'ready'), row('b', 'missing'), row('c', 'corrupt'), row('d', 'verifying')], onCheck });
    expect(screen.getByTestId('md-status-a')).toHaveTextContent('就绪');
    expect(screen.getByTestId('md-status-b')).toHaveTextContent('缺失');
    expect(screen.getByTestId('md-status-c')).toHaveTextContent('文件损坏');
    expect(screen.getByTestId('md-status-d')).toHaveTextContent('正在检查…');
    expect(screen.queryByTestId('md-repair-a')).toBeNull();
    expect(screen.getByTestId('md-download-b')).toBeInTheDocument();
    expect(screen.getByTestId('md-repair-c')).toBeInTheDocument();
    expect(screen.queryByTestId('md-check-d')).toBeNull();
    expect(screen.queryByTestId('md-all-ready')).toBeNull();
    await fireEvent.click(screen.getByTestId('md-check-a'));
    expect(onCheck).toHaveBeenCalledWith('a');
    await fireEvent.click(screen.getByTestId('md-check-all'));
    expect(onCheck).toHaveBeenLastCalledWith();
  });

  it('下载中：进度条、已下/总量、镜像名、[暂停]', async () => {
    const onCancel = vi.fn();
    render(ModelsPage, { rows: [row('a', 'downloading', 400 * MB)], progress: { a: ev('a', 100 * MB, 400 * MB) }, onCancel });
    const bar = screen.getByTestId('md-bar-a');
    expect(bar).toHaveAttribute('role', 'progressbar');
    expect(bar).toHaveAttribute('aria-valuenow', '25');
    expect(screen.getByTestId('md-progress-a')).toHaveTextContent('已下 100 MB / 400 MB');
    expect(screen.getByTestId('md-progress-a')).toHaveTextContent('国内镜像 1');
    await fireEvent.click(screen.getByTestId('md-cancel-a'));
    // `models_cancel()` 暂停全部：只有一条任务时行内按钮等价，回调不带行 id。
    expect(onCancel).toHaveBeenCalledTimes(1);
    expect(onCancel.mock.calls[0]).toEqual([]);
  });

  it('多条下载同时进行：页面级按钮叫「全部暂停」并带同名 aria-label', () => {
    render(ModelsPage, {
      rows: [row('a', 'downloading', 400 * MB), row('b', 'downloading', 400 * MB)],
      progress: { a: ev('a', 100 * MB, 400 * MB), b: ev('b', 200 * MB, 400 * MB) },
    });
    const all = screen.getByTestId('md-cancel-all');
    expect(all).toHaveTextContent('全部暂停');
    expect(all).toHaveAttribute('aria-label', '全部暂停');
  });

  it('后端报失败 → 白话 + 两个按钮；[重试] 走修复，[换镜像] 走回调', async () => {
    const onRepair = vi.fn().mockResolvedValue(undefined);
    const onSwitchMirror = vi.fn();
    render(ModelsPage, { rows: [row('a', 'missing')], failures: { a: { kind: 'download' } }, onRepair, onSwitchMirror });
    const box = screen.getByTestId('md-fail-a');
    expect(box).toHaveTextContent('下载失败');
    expect(box.querySelectorAll('button').length).toBe(2);
    await fireEvent.click(screen.getByTestId('md-fail-switch_mirror-a'));
    expect(onSwitchMirror).toHaveBeenCalledWith('a');
    await fireEvent.click(screen.getByTestId('md-fail-retry-a'));
    await waitFor(() => expect(onRepair).toHaveBeenCalledWith('a'));
  });

  it('磁盘不够：修复前预检拦住，提示还差多少并给“打开存储设置”', async () => {
    const onRepair = vi.fn();
    const onOpenStorage = vi.fn();
    render(ModelsPage, { rows: [row('a', 'missing', 3 * GB)], diskFreeBytes: 1 * GB, onRepair, onOpenStorage });
    expect(screen.getByTestId('md-disk')).toHaveTextContent('还差约 2.0 GB');
    await fireEvent.click(screen.getByTestId('md-download-a'));
    expect(onRepair).not.toHaveBeenCalled();
    expect(screen.getByTestId('md-fail-a')).toHaveTextContent('还差约 2.0 GB');
    await fireEvent.click(screen.getByTestId('md-fail-open_storage-a'));
    expect(onOpenStorage).toHaveBeenCalled();
  });

  it('打开存储设置失败：界面提示手动打开系统设置', async () => {
    const onOpenStorage = vi.fn().mockResolvedValue(false);
    render(ModelsPage, { rows: [row('a', 'missing', 3 * GB)], diskFreeBytes: 1 * GB, onRepair: vi.fn(), onOpenStorage });
    await fireEvent.click(screen.getByTestId('md-download-a'));
    await fireEvent.click(screen.getByTestId('md-fail-open_storage-a'));
    await waitFor(() => expect(screen.getByTestId('md-error')).toHaveTextContent('没能打开系统设置'));
  });

  it('空间够用时显示剩余空间并开始修复；未接线提示“还没准备好”', async () => {
    const onRepair = vi.fn().mockResolvedValue(undefined);
    const { unmount } = render(ModelsPage, { rows: [row('a', 'corrupt', 1 * GB)], diskFreeBytes: 20 * GB, onRepair });
    expect(screen.getByTestId('md-disk')).toHaveTextContent('剩余磁盘空间 20.0 GB');
    await fireEvent.click(screen.getByTestId('md-repair-a'));
    await waitFor(() => expect(onRepair).toHaveBeenCalledWith('a'));
    unmount();
    render(ModelsPage, { rows: [row('a', 'missing')] });
    await fireEvent.click(screen.getByTestId('md-download-a'));
    expect(screen.getByTestId('md-error')).toHaveTextContent(zh['common.not_ready']);
  });

  it('状态行：组合内缺失显示需下载字节；没有一键备齐；只缺组合外时不算需要下载', () => {
    const req = { ...row('a', 'missing'), note: 'x', in_plan: true };
    const { unmount } = render(ModelsPage, { rows: [req] });
    expect(screen.getByTestId('md-summary')).toHaveTextContent('还没有下载模型');
    expect(screen.getByTestId('md-needs-download')).toHaveTextContent('需要下载 1.0 GB');
    expect(screen.queryByTestId('md-fetch-required')).toBeNull();
    unmount();
    const opt = { ...row('o', 'missing'), note: 'y', in_plan: false };
    render(ModelsPage, { rows: [opt] });
    expect(screen.queryByTestId('md-needs-download')).toBeNull();
  });

  it('磁盘写满：行状态显示「空间不足 · 还差 X」，失败块给清理出口', () => {
    const job = { state: 'failed' as const, done_bytes: 5 * MB, total_bytes: 400 * MB, mirror: null, failure: { kind: 'disk_full' as const, short_bytes: 2 * GB, message: '磁盘空间不够，还差约 2.0 GB。' } };
    render(ModelsPage, {
      rows: [{ ...row('a', 'missing', 400 * MB), job }],
      failures: { a: { kind: 'disk_full', short_bytes: 2 * GB } },
    });
    expect(screen.getByTestId('md-status-a')).toHaveTextContent('空间不足 · 还差 2.0 GB');
    expect(screen.getByTestId('md-fail-a')).toHaveTextContent('还差约 2.0 GB');
    expect(screen.getByTestId('md-fail-open_storage-a')).toBeInTheDocument();
  });

  it('组合外模型：缺失显示 [下载]（走 onDownload，没有 [修复]）；已装显示 [删除]，点两次才执行，可取消', async () => {
    const onDownload = vi.fn().mockResolvedValue(undefined);
    const onDelete = vi.fn().mockResolvedValue(undefined);
    const o = (status: ModelRow['status']): ModelRow => ({ ...row('o', status), in_plan: false });
    const { unmount } = render(ModelsPage, { rows: [o('missing')], onDownload });
    expect(screen.queryByTestId('md-repair-o')).toBeNull();
    await fireEvent.click(screen.getByTestId('md-download-o'));
    await waitFor(() => expect(onDownload).toHaveBeenCalledWith('o'));
    unmount();
    render(ModelsPage, { rows: [o('ready')], onDelete });
    expect(screen.queryByTestId('md-download-o')).toBeNull();
    await fireEvent.click(screen.getByTestId('md-delete-o'));
    expect(onDelete).not.toHaveBeenCalled();
    expect(screen.getByTestId('md-delete-o')).toHaveTextContent('确认删除');
    await fireEvent.click(screen.getByTestId('md-delete-cancel-o'));
    expect(screen.getByTestId('md-delete-o')).toHaveTextContent('删除');
    await fireEvent.click(screen.getByTestId('md-delete-o'));
    await fireEvent.click(screen.getByTestId('md-delete-o'));
    await waitFor(() => expect(onDelete).toHaveBeenCalledWith('o'));
  });

  it('核心模型已就绪：没有 [删除]；必需但非核心仍可删；随包不可删', () => {
    const { unmount } = render(ModelsPage, { rows: [{ ...row('a', 'ready'), core: true }] });
    expect(screen.queryByTestId('md-delete-a')).toBeNull();
    unmount();
    const { unmount: u2 } = render(ModelsPage, { rows: [{ ...row('b', 'ready'), core: false }] });
    expect(screen.getByTestId('md-delete-b')).toBeInTheDocument();
    u2();
    const { unmount: u3 } = render(ModelsPage, { rows: [{ ...row('c', 'ready'), core: false, source: 'bundled' }] });
    expect(screen.queryByTestId('md-delete-c')).toBeNull();
    u3();
  });

  it('后端给的失败原因优先于通用文案；复制进度显示“已复制”；排队显示“排队中”；取消显示保留提示', async () => {
    const msg = '磁盘空间不够，还差约 2.0 GB。请清理磁盘后点“重试”。';
    const { unmount } = render(ModelsPage, { rows: [row('a', 'missing')], failures: { a: { kind: 'disk_full', short_bytes: 2 * GB, message: msg } } });
    expect(screen.getByTestId('md-fail-a')).toHaveTextContent(msg);
    unmount();
    const { unmount: u2 } = render(ModelsPage, { rows: [row('b', 'downloading', 400 * MB)], progress: { b: ev('b', 100 * MB, 400 * MB, 'copying') } });
    expect(screen.getByTestId('md-progress-b')).toHaveTextContent('已复制 100 MB / 400 MB');
    u2();
    const { unmount: u3 } = render(ModelsPage, { rows: [row('c', 'downloading', 400 * MB)], progress: { c: ev('c', 0, 400 * MB, 'queued') } });
    expect(screen.getByTestId('md-progress-c')).toHaveTextContent('排队中');
    u3();
    const cancelled: ModelRow = { ...row('d', 'missing'), job: { state: 'cancelled', done_bytes: 5 * MB, total_bytes: 400 * MB, mirror: null, failure: null } };
    const onDelete = vi.fn().mockResolvedValue(undefined);
    render(ModelsPage, { rows: [cancelled], onDelete });
    expect(screen.getByTestId('md-status-d')).toHaveTextContent('已暂停 · 已下载 5 MB');
    // 暂停/部分下载的行也要能删掉 `.part` 释放字节（唯一会丢已下载字节的动作）。
    expect(screen.getByTestId('md-delete-d')).toHaveTextContent('删除部分文件');
    await fireEvent.click(screen.getByTestId('md-delete-d'));
    await fireEvent.click(screen.getByTestId('md-delete-d'));
    await waitFor(() => expect(onDelete).toHaveBeenCalledWith('d'));
  });

  it('全部就绪时提示；文案无错误码与术语表外词', () => {
    const { container } = render(ModelsPage, { rows: [row('a', 'ready')] });
    expect(screen.getByTestId('md-all-ready')).toBeInTheDocument();
    expect(container.textContent).not.toMatch(/E_[A-Z]|穿透|ON AIR|档位|熔断|后端/);
    for (const [k, v] of Object.entries(zh as Record<string, string>).filter(([k]) => k.startsWith('settings.models.'))) {
      expect(v, k).not.toMatch(/E_[A-Z0-9_]+|穿透|ON AIR|档位|熔断|后端|token/i);
    }
  });
});
