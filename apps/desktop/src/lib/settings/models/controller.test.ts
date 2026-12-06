// 模型供给的界面状态：控制器（订阅进度、读清单、动作）、计划成员备齐进度、失败提取、清单行归一化。
import { describe, expect, it, vi } from 'vitest';
import { ModelsController } from './controller.svelte';
import { failuresOf, requiredStatus } from './logic';
import { normRow, type ModelRowWire, type ModelsServices } from './services';
import type { DownloadProgressEvent, LeftoverDelete, Leftovers, ModelRow, PackInfo } from './types';

const MB = 1024 ** 2;

const wire = (id: string, over: Partial<ModelRowWire> = {}): ModelRowWire => ({
  id,
  name: `模型${id}`,
  size_bytes: 100 * MB,
  status: 'missing',
  note: 'x',
  in_plan: true,
  source: 'download',
  job: null,
  ...over,
});

const ev = (model: string, state: DownloadProgressEvent['state'], done = 0, total = 100 * MB): DownloadProgressEvent => ({
  model,
  file: 'f',
  done_bytes: done,
  total_bytes: total,
  mirror: '国内镜像（魔搭）',
  state,
});

interface Fake extends ModelsServices {
  emit(e: DownloadProgressEvent): void;
  rows: ModelRow[];
  calls: string[];
}

function fake(initial: ModelRowWire[]): Fake {
  let cb: ((e: DownloadProgressEvent) => void) | null = null;
  const f: Fake = {
    rows: initial.map(normRow),
    calls: [],
    emit: (e) => cb?.(e),
    status: vi.fn(async () => f.rows),
    verify: vi.fn(async () => f.rows),
    repair: vi.fn(async () => f.rows),
    download: vi.fn(async (ids: string[], sw?: boolean) => {
      f.calls.push(`download:${ids.join(',')}:${sw ? 'switch' : 'plain'}`);
      return f.rows;
    }),
    cancel: vi.fn(async () => undefined),
    setPlan: vi.fn(async () => undefined),
    setPreference: vi.fn(async () => []),
    remove: vi.fn(async () => f.rows),
    pack: vi.fn(async (): Promise<PackInfo> => ({ pack: 'minimal', plan: 'minimal', diskFreeBytes: null, packChange: null, packDowngraded: false })),
    leftovers: vi.fn(async (): Promise<Leftovers> => ({ totalBytes: 0, items: [] })),
    deleteLeftover: vi.fn(async (): Promise<LeftoverDelete> => ({ freedBytes: 0, totalBytes: 0, items: [] })),
    onProgress: vi.fn(async (c) => {
      f.calls.push('listen');
      cb = c;
      return () => {
        cb = null;
      };
    }),
  };
  const st = f.status;
  f.status = vi.fn(async () => {
    f.calls.push('status');
    return st();
  });
  return f;
}

describe('normRow：任务状态决定界面状态', () => {
  it('下载/复制/排队中 → downloading；校验中 → verifying；失败/取消仍按盘上状态；就绪不受任务影响', () => {
    const job = (state: string) => ({ state, done_bytes: 1, total_bytes: 2, mirror: null, failure: null });
    expect(normRow(wire('a', { job: job('running') })).status).toBe('downloading');
    expect(normRow(wire('a', { job: job('copying') })).status).toBe('downloading');
    expect(normRow(wire('a', { job: job('queued') })).status).toBe('downloading');
    expect(normRow(wire('a', { job: job('verifying') })).status).toBe('verifying');
    expect(normRow(wire('a', { job: job('failed') })).status).toBe('missing');
    expect(normRow(wire('a', { job: job('cancelled') })).status).toBe('missing');
    expect(normRow(wire('a', { status: 'ready', job: job('running') })).status).toBe('ready');
    expect(normRow(wire('a', { status: 'corrupt' })).status).toBe('corrupt');
  });

  it('不认识的任务状态/失败类型有安全回落', () => {
    const r = normRow(wire('a', { job: { state: '???', done_bytes: 0, total_bytes: 0, mirror: null, failure: { kind: '???', short_bytes: null, message: 'm' } } }));
    expect(r.job?.state).toBe('running');
    expect(r.job?.failure?.kind).toBe('download');
  });
});

describe('计划成员备齐进度', () => {
  const rows = (...r: ModelRowWire[]) => r.map(normRow);

  it('没有计划成员 → none；全部就绪 → ready；缺着没开始 → idle', () => {
    expect(requiredStatus([]).kind).toBe('none');
    expect(requiredStatus(rows(wire('o', { in_plan: false }))).kind).toBe('none');
    expect(requiredStatus(rows(wire('a', { status: 'ready' }), wire('b', { status: 'ready' }))).kind).toBe('ready');
    const idle = requiredStatus(rows(wire('a', { status: 'ready' }), wire('b')));
    expect(idle).toMatchObject({ kind: 'idle', total: 2, ready: 1, percent: 50 });
  });

  it('进行中：按大小加权，取最近一次进度事件；组合外模型不计入', () => {
    const r = rows(
      wire('a', { status: 'ready' }),
      wire('b', { job: { state: 'running', done_bytes: 0, total_bytes: 100 * MB, mirror: null, failure: null } }),
      wire('o', { in_plan: false }),
    );
    expect(requiredStatus(r, { b: ev('b', 'running', 50 * MB) })).toMatchObject({ kind: 'working', total: 2, ready: 1, percent: 75 });
    expect(requiredStatus(r).percent).toBe(50);
  });

  it('没在跑且有失败 → failed，并列出失败行', () => {
    const job = { state: 'failed', done_bytes: 0, total_bytes: 0, mirror: null, failure: { kind: 'hash', short_bytes: null, message: '没通过校验' } };
    const s = requiredStatus(rows(wire('a', { status: 'ready' }), wire('b', { job })));
    expect(s.kind).toBe('failed');
    expect(s.failed.map((x) => x.id)).toEqual(['b']);
    expect(failuresOf(rows(wire('b', { job })))).toEqual({ b: { kind: 'hash', short_bytes: undefined, message: '没通过校验' } });
    // 正在重试的行（任务又变成进行中）不再算失败。
    const retrying = { ...job, state: 'running', failure: null };
    expect(failuresOf(rows(wire('b', { job: retrying })))).toEqual({});
  });
});

describe('ModelsController', () => {
  it('start：先订阅再读清单（读取期间的事件不丢）；读完 loading=false', async () => {
    const f = fake([wire('a')]);
    const c = new ModelsController(f);
    expect(c.loading).toBe(true);
    await c.start();
    expect(f.calls.slice(0, 2)).toEqual(['listen', 'status']);
    expect(c.loading).toBe(false);
    expect(c.rows.map((r) => r.id)).toEqual(['a']);
    c.stop();
  });

  it('读取失败给白话（用传入的 describe），不抛', async () => {
    const f = fake([]);
    f.status = vi.fn(async () => {
      throw new Error('boom');
    });
    const c = new ModelsController(f, () => '读不到模型清单');
    await c.start();
    expect(c.loadError).toBe('读不到模型清单');
    expect(c.loading).toBe(false);
  });

  it('进度事件：行变“下载中”并记进度；终态事件清进度并重读清单（成功后行变就绪）', async () => {
    const f = fake([wire('a'), wire('b', { status: 'ready' })]);
    const c = new ModelsController(f);
    await c.start();
    f.emit(ev('a', 'running', 10 * MB));
    expect(c.rows.find((r) => r.id === 'a')?.status).toBe('downloading');
    expect(c.progress.a?.done_bytes).toBe(10 * MB);
    f.emit(ev('a', 'verifying', 100 * MB));
    expect(c.rows.find((r) => r.id === 'a')?.status).toBe('verifying');
    expect(c.rows.find((r) => r.id === 'b')?.status).toBe('ready');
    f.rows = [wire('a', { status: 'ready' }), wire('b', { status: 'ready' })].map(normRow);
    f.emit(ev('a', 'done', 100 * MB));
    await vi.waitFor(() => expect(c.rows.find((r) => r.id === 'a')?.status).toBe('ready'));
    expect(c.progress.a).toBeUndefined();
    expect(c.required.kind).toBe('ready');
    c.stop();
    f.emit(ev('a', 'running'));
    expect(c.progress.a).toBeUndefined(); // 停止后不再响应
  });

  it('进度事件播报开始/完成/暂停/失败，失败用 assertive；停顿不播报中间百分比', async () => {
    const f = fake([wire('a')]);
    const c = new ModelsController(f);
    await c.start();
    f.emit(ev('a', 'running', 10 * MB));
    expect(c.announcement).toMatchObject({ text: '开始下载 模型a，100 MB', assertive: false });
    f.emit(ev('a', 'running', 50 * MB));
    expect(c.announcement.text).toBe('开始下载 模型a，100 MB'); // 不逐百分比播报
    f.emit(ev('a', 'cancelled', 50 * MB));
    expect(c.announcement.text).toContain('已暂停');
    f.rows = [wire('a', { job: { state: 'failed', done_bytes: 0, total_bytes: 100 * MB, mirror: null, failure: { kind: 'download', short_bytes: null, message: '网络断了' } } })].map(normRow);
    await c.refresh();
    f.emit(ev('a', 'failed', 50 * MB));
    expect(c.announcement).toMatchObject({ text: '模型a下载失败：网络断了', assertive: true });
    c.stop();
  });

  it('刚打开页面、任务已在跑：用清单里的任务快照补进度条', async () => {
    const job = { state: 'running', done_bytes: 40 * MB, total_bytes: 100 * MB, mirror: 'GitHub', failure: null };
    const c = new ModelsController(fake([wire('a', { job })]));
    await c.start();
    expect(c.progress.a).toMatchObject({ done_bytes: 40 * MB, mirror: 'GitHub', state: 'running' });
    expect(c.busy).toBe(true);
  });

  it('动作：一键备齐 = download([])；重试 = download([id])；换镜像 = download([id], true)；失败会抛给调用方', async () => {
    const f = fake([wire('a')]);
    const c = new ModelsController(f);
    await c.start();
    await c.downloadRequired();
    await c.retry('a');
    await c.switchMirror('a');
    expect(f.calls.filter((x) => x.startsWith('download'))).toEqual(['download::plain', 'download:a:plain', 'download:a:switch']);
    f.download = vi.fn(async () => {
      throw new Error('磁盘不够');
    });
    await expect(c.retry('a')).rejects.toThrow('磁盘不够');
  });

  it('删除计划成员后重读 pack：后端持久化 custom 时组合徽标不滞留（spec/ipc/04:19）', async () => {
    const f = fake([wire('a')]);
    const c = new ModelsController(f);
    await c.start();
    expect(c.pack?.plan).toBe('minimal');
    f.pack = vi.fn(async (): Promise<PackInfo> => ({ pack: 'minimal', plan: 'custom', diskFreeBytes: null, packChange: null, packDowngraded: false }));
    f.remove = vi.fn(async () => [wire('a', { in_plan: false, status: 'ready' })].map(normRow));
    await c.remove('a');
    expect(f.remove).toHaveBeenCalledWith('a');
    expect(c.pack?.plan).toBe('custom');
  });

  it('删除后包状态读不到：保留旧值，不把一次读取失败当成「没有组合」', async () => {
    const f = fake([wire('a')]);
    const c = new ModelsController(f);
    await c.start();
    const before = c.pack;
    f.remove = vi.fn(async () => [wire('a', { in_plan: false, status: 'ready' })].map(normRow));
    f.pack = vi.fn(async () => {
      throw new Error('pack read failed');
    });
    await c.remove('a');
    expect(c.rows[0]?.status).toBe('ready');
    expect(c.pack).toBe(before);
  });

  it('取消后重读清单；删除/修复/检查用返回的清单更新界面', async () => {
    const f = fake([wire('a', { in_plan: false, status: 'ready' })]);
    const c = new ModelsController(f);
    await c.start();
    await c.cancel();
    expect(f.cancel).toHaveBeenCalledTimes(1);
    f.remove = vi.fn(async () => [wire('a', { in_plan: false })].map(normRow));
    await c.remove('a');
    expect(c.rows[0]?.status).toBe('missing');
    await c.check('a');
    await c.repair('a');
    expect(f.verify).toHaveBeenCalledWith('a');
    expect(f.repair).toHaveBeenCalledWith('a');
  });
});
