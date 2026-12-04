// 测试替身（只给 *.test.ts 用）：可观察调用、可手动推送 selftest_progress/selftest_done 的 SelfTestApi + SelfTestActions。
import { vi } from 'vitest';
import type { CheckItem, SelfTestResult, SelftestExplain, SelftestDoneData, SelftestProgressData, SelftestStartResult, TranslateTestResult } from '$lib/bindings';
import type { SelfTestActions } from './actions';
import type { SelfTestApi } from './store.svelte';

export const result = (over: Partial<SelfTestResult> = {}): SelfTestResult => ({
  run_id: 'r0',
  verdict: 'ok',
  fixes: [],
  issues: [],
  unverified: [],
  at: Date.now(),
  total_ms: 4200,
  trigger: 'manual',
  ...over,
});

export const checkItem = (id: string, over: Partial<CheckItem> = {}): CheckItem => ({
  id,
  category: id.split('.')[0] === 'auth' ? 'auth' : id.split('.')[0] === 'setup' ? 'setup' : 'env',
  state: 'pass',
  reason: 'ok',
  proof: 'status',
  title: `I-${id}`,
  message: `M-${id}`,
  fix: null,
  ...over,
});

export const issue = (id: string, stage: string, action = 'none') => ({ id, stage, title: `T-${id}`, where: null, primary: { label: `L-${id}`, action } });

export function fakeSelfTest(opts: { last?: SelfTestResult | null; start?: () => Promise<SelftestStartResult> } = {}) {
  type Cb<T> = (d: T) => void;
  const prog: Cb<SelftestProgressData>[] = [];
  const done: Cb<SelftestDoneData>[] = [];
  let n = 0;
  const api = {
    start: vi.fn(opts.start ?? (async (): Promise<SelftestStartResult> => ({ run_id: `run-${++n}`, joined: null, rejected: null }))),
    cancel: vi.fn(async () => {}),
    lastGet: vi.fn(async () => opts.last ?? null),
    progress: async (cb: Cb<SelftestProgressData>) => (prog.push(cb), () => {}),
    done: async (cb: Cb<SelftestDoneData>) => (done.push(cb), () => {}),
  } satisfies SelfTestApi;
  const emit = {
    progress: (run_id: string, stage: string, state: string, extra: Partial<SelftestProgressData> = {}) =>
      prog.forEach((f) => f({ run_id, stage, state, level_dbfs: null, elapsed_ms: null, detail: null, ...extra })),
    done: (d: Partial<SelftestDoneData> & { run_id: string }) =>
      done.forEach((f) => f({ verdict: 'ok', fixes: [], issues: [], unverified: [], at: Date.now(), ...d })),
  };
  const actions = {
    run: vi.fn(async () => {}),
    panicResume: vi.fn(async () => {}),
    exportDiagnostics: vi.fn(async () => ({
      path: '/Users/x/Downloads/同传箱诊断包-v0.1.0-20261106-100000.zip',
      location: '“下载”文件夹',
      revealed: true,
      overall: 'warn',
      summary_md: '# 同传箱 诊断摘要',
    })),
    revealDiagnostics: vi.fn(async () => true),
    explain: vi.fn(async (): Promise<SelftestExplain | null> => null),
    probeTranslate: vi.fn(async (): Promise<TranslateTestResult> => ({ ok: true, ms: 120, sample: '你好', error: null })),
  } satisfies SelfTestActions;
  return { api, emit, actions };
}
