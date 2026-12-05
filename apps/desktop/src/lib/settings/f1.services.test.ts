// F1 纯逻辑：缺项汇总、模型行归一、热词读取与链路映射、卸载失败展示。
import { afterEach, describe, expect, it } from 'vitest';
import { cleanup, render, screen, waitFor } from '@testing-library/svelte';
import UninstallPanel from './uninstall/UninstallPanel.svelte';
import { missingSummary } from './models/logic';
import { normRow } from './models/services';
import type { ModelRow } from './models/types';
import { chainOf, readHotwords } from './hotwords/services';
import UninstallPage from './uninstall/UninstallPage.svelte';
import '@testing-library/jest-dom/vitest';

afterEach(cleanup);

const row = (id: string, status: ModelRow['status'], note = ''): ModelRow => ({ id, name: `名${id}`, size_bytes: 1, status, note });

describe('missingSummary', () => {
  it('全部就绪 → null', () => {
    expect(missingSummary([row('a', 'ready'), row('b', 'ready')])).toBeNull();
    expect(missingSummary([])).toBeNull();
  });
  it('缺/损坏都算；必需的单独点名；给出下一步', () => {
    const s = missingSummary([row('a', 'missing', '必需：识别'), row('b', 'corrupt', '可选：分人'), row('c', 'ready', '必需：x')]);
    expect(s?.text).toBe('缺 2 个模型：名a、名b。');
    expect(s?.required).toContain('名a');
    expect(s?.required).not.toContain('名b');
    expect(s?.next).toContain('一键备齐');
  });
  it('缺的都不是必需 → 不出现“必需”句', () => {
    expect(missingSummary([row('b', 'missing', '可选：分人')])?.required).toBeNull();
  });
});

describe('normRow', () => {
  it('后端行 → 界面行；未知状态按缺失处理', () => {
    const base = { delivery: 'required', source: 'installed', job: null } as const;
    expect(normRow({ id: 'x', name: 'n', size_bytes: null, status: 'ready', note: '必需：a', ...base })).toEqual({
      id: 'x',
      name: 'n',
      size_bytes: null,
      status: 'ready',
      note: '必需：a',
      core: false,
      reason: null,
      in_plan: false,
      runnable: true,
      engine: null,
      languages: [],
      voice_slots: [],
      in_use_slots: [],
      ...base,
    });
    expect(normRow({ id: 'x', name: 'n', size_bytes: 1, status: 'weird' as never, note: '', ...base }).status).toBe('missing');
  });
});

describe('热词服务', () => {
  it('方向对应链路：对方说=旁听(listen)，我说=发言(speak)', () => {
    expect(chainOf('peer')).toBe('listen');
    expect(chainOf('mine')).toBe('speak');
  });
  it('readHotwords 缺字段按默认；enabled/pinyin 只有显式 false 才关', () => {
    expect(readHotwords(null)).toEqual({ peer: [], mine: [], enabled: true, pinyin: true });
    expect(readHotwords({ hotwords: { peer: [{ term: 'a' }], enabled: false, pinyin: false } })).toEqual({
      peer: [{ term: 'a' }],
      mine: [],
      enabled: false,
      pinyin: false,
    });
    expect(readHotwords({ hotwords: { peer: 'bad' } }).peer).toEqual([]);
  });
});

describe('卸载容器：清除数据后重读 plan', () => {
  it('erase 成功后再次调用 plan，数字不过期', async () => {
    let calls = 0;
    const services = {
      plan: async () => {
        calls += 1;
        return [{ item: 'history' as const, path: '/d', size: calls === 1 ? 5e6 : 0, default_checked: false }];
      },
      run: async () => ({ cleared: [], failed: [] }),
      erase: async () => ({ cleared: ['audio_cache' as const], failed: [] }),
      dataFlow: async () => {
        throw new Error('x');
      },
    };
    render(UninstallPanel, { services });
    const details = (await screen.findByTestId('up-clear-data')) as HTMLDetailsElement;
    details.open = true;
    (await screen.findByTestId('erase-audio_cache')).click();
    (await screen.findByTestId('erase-run')).click();
    await waitFor(() => expect(calls).toBe(2));
  });
});

describe('卸载页：部分没做成', () => {
  it('result.failed 非空 → 显示“需要你手动处理”和每项手动步骤', async () => {
    const plan = [{ item: 'driver' as const, path: '', size: null, default_checked: true }];
    const onRun = async () => ({ cleared: [], failed: [{ item: 'driver' as const, hint: '需要管理员权限，请手动卸载。' }] });
    const { getByTestId } = render(UninstallPage, { plan, onRun });
    getByTestId('up-ask').click();
    await screen.findByTestId('up-run');
    getByTestId('up-run').click();
    expect(await screen.findByTestId('up-failed-driver')).toHaveTextContent('需要管理员权限');
  });
});
