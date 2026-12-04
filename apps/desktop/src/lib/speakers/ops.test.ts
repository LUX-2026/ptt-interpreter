import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import type { BackfillReceipt, BackfillRecentOp, SpeakersView } from '$lib/bindings';
import SpeakersPanel from './SpeakersPanel.svelte';
import SpeakersSection from './SpeakersSection.svelte';
import { createSpeakerOps, toRecentOps, UndoUnavailable, type SpeakersApi } from './ops';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn() }));

afterEach(cleanup);

const ok = <T,>(data: T) => Promise.resolve({ status: 'ok' as const, data });
const rcpt = (op: string, op_id: number, n = 1): BackfillReceipt => ({ op, op_id, updated_count: n, session_id: 7 });
const view: SpeakersView = {
  speakers: [
    { id: 1, label: 'spk0', display_name: null, name_source: null, merged_into: null },
    { id: 2, label: 'spk1', display_name: null, name_source: null, merged_into: null },
  ],
  utterances: [
    { id: 11, speaker_id: 1, raw: 'hello' },
    { id: 12, speaker_id: 2, raw: 'hi' },
    { id: 13, speaker_id: 2, raw: 'ok' },
  ],
};

function api(over: Partial<SpeakersApi> = {}): SpeakersApi {
  return {
    speakersView: vi.fn(() => ok(view)),
    speakersRename: vi.fn(() => ok(rcpt('rename', 501))),
    speakersMerge: vi.fn(() => ok(rcpt('merge', 502, 2))),
    speakersReassign: vi.fn(() => ok(rcpt('reassign', 503))),
    speakersSplit: vi.fn(() => ok({ ...rcpt('split', 504, 1), new_speaker_id: 9, new_label: 'spk2' })),
    backfillUndo: vi.fn(() => ok(null)),
    backfillRecent: vi.fn(() => ok([])),
    ...over,
  };
}

describe('说话人回填：本地 opId 与后端 op_id 的映射', () => {
  it('撤销用的是回执里的后端 op_id，不是前端本地序号', async () => {
    const a = api();
    const ops = createSpeakerOps(a);
    await ops.rename(1, '王经理', 1); // 本地序号 1 → 后端 501
    await ops.merge(2, 1, 2); // 本地序号 2 → 后端 502
    await ops.undo(2);
    expect(a.backfillUndo).toHaveBeenCalledWith(502);
    await ops.undo(1);
    expect(a.backfillUndo).toHaveBeenLastCalledWith(501);
  });

  it('拆分：返回后端新建的说话人；撤销用回执号；后端没给新说话人就报错', async () => {
    const a = api();
    const ops = createSpeakerOps(a);
    expect(await ops.split([12], '小李', 3)).toEqual({ newId: 9, label: 'spk2' });
    expect(a.speakersSplit).toHaveBeenCalledWith([12], '小李');
    await ops.undo(3);
    expect(a.backfillUndo).toHaveBeenCalledWith(504);
    const bad = createSpeakerOps(api({ speakersSplit: vi.fn(() => ok(rcpt('split', 505))) }));
    await expect(bad.split([12], null, 1)).rejects.toThrow('split_no_speaker');
  });

  it('没有映射（重启过/不是本会话的操作）→ UndoUnavailable，不乱撤别的操作', async () => {
    const a = api();
    const ops = createSpeakerOps(a);
    await expect(ops.undo(9)).rejects.toBeInstanceOf(UndoUnavailable);
    expect(a.backfillUndo).not.toHaveBeenCalled();
  });

  it('恢复（重新发同一条命令）得到新的回执：之后再撤销用新的后端号', async () => {
    const a = api({
      speakersRename: vi.fn().mockImplementationOnce(() => ok(rcpt('rename', 10))).mockImplementationOnce(() => ok(rcpt('rename', 11))),
    });
    const ops = createSpeakerOps(a);
    await ops.rename(1, 'A', 1);
    await ops.undo(1);
    await ops.rename(1, 'A', 1); // redo：本地序号不变
    await ops.undo(1);
    expect(a.backfillUndo).toHaveBeenNthCalledWith(1, 10);
    expect(a.backfillUndo).toHaveBeenNthCalledWith(2, 11);
  });

  it('后端失败不记映射并向上抛', async () => {
    const a = api({
      speakersMerge: vi.fn(() => Promise.resolve({ status: 'error' as const, error: { code: 'E_INTERNAL', user_message: 'x', buttons: [], retryable: false, detail: 'invalid:merged' } })),
    });
    const ops = createSpeakerOps(a);
    await expect(ops.merge(2, 1, 1)).rejects.toBeTruthy();
    expect(ops.mapping().size).toBe(0);
  });
});

describe('说话人面板：改名/合并/撤销可用，10 秒撤销反馈', () => {
  /** 历史页说话人区用的就是 SpeakersPanel；这里按真实装配把回调接到 createSpeakerOps（本地号 → 回执号）。 */
  async function mountUi(sp: SpeakersApi) {
    const ops = createSpeakerOps(sp);
    const data = await ops.load(7);
    render(SpeakersPanel, {
      props: {
        speakers: data.speakers,
        utterances: data.utterances,
        sourceId: 7,
        enabled: true,
        onRename: (id, n, l) => ops.rename(id, n, l),
        onMerge: (f, i, l) => ops.merge(f, i, l),
        onReassign: (u, to, sc, l) => ops.reassign(u, to, sc, l),
        onSplit: (u, n, l) => ops.split(u, n, l),
        onUndo: (e) => ops.undo(e.opId),
      },
    });
    return ops;
  }

  it('改名走后端，出现可撤销提示；点撤销调用后端 backfill_undo(回执号)', async () => {
    const sp = api();
    await mountUi(sp);
    const names = await screen.findAllByTestId('spk-name');
    await fireEvent.click(names[0] as HTMLElement);
    const input = screen.getByTestId('spk-rename-input');
    await fireEvent.input(input, { target: { value: '王经理' } });
    await fireEvent.keyDown(input, { key: 'Enter' });
    await waitFor(() => expect(sp.speakersRename).toHaveBeenCalledWith(1, '王经理'));
    expect(await screen.findByTestId('spk-toast')).toHaveTextContent('改名为「王经理」');
    await fireEvent.click(screen.getByTestId('spk-toast-undo'));
    await waitFor(() => expect(sp.backfillUndo).toHaveBeenCalledWith(501));
    await waitFor(() => expect(screen.getAllByTestId('spk-name')[0]).toHaveTextContent('对方 A'));
  });

  it('合并 → 撤销：后端收到回执号 502，界面恢复两位说话人', async () => {
    const sp = api();
    await mountUi(sp);
    await screen.findAllByTestId('spk-row');
    await fireEvent.click(screen.getAllByTestId('spk-merge-open')[1] as HTMLElement);
    await fireEvent.click(screen.getByTestId('spk-merge-ok'));
    await waitFor(() => expect(sp.speakersMerge).toHaveBeenCalledWith(2, 1));
    await waitFor(() => expect(screen.getAllByTestId('spk-row')).toHaveLength(1));
    await fireEvent.click(screen.getByTestId('spk-toast-undo'));
    await waitFor(() => expect(sp.backfillUndo).toHaveBeenCalledWith(502));
    await waitFor(() => expect(screen.getAllByTestId('spk-row')).toHaveLength(2));
  });

  it('撤销时后端说找不到这次操作：界面回滚并说“没法撤销了”', async () => {
    const sp = api({
      backfillUndo: vi.fn(() =>
        Promise.resolve({ status: 'error' as const, error: { code: 'E_INTERNAL', user_message: 'x', buttons: [], retryable: false, detail: 'not_found:backfill_op' } }),
      ),
    });
    await mountUi(sp);
    await screen.findAllByTestId('spk-row');
    await fireEvent.click(screen.getAllByTestId('spk-merge-open')[1] as HTMLElement);
    await fireEvent.click(screen.getByTestId('spk-merge-ok'));
    await waitFor(() => expect(screen.getAllByTestId('spk-row')).toHaveLength(1));
    await fireEvent.click(screen.getByTestId('spk-toast-undo'));
    expect(await screen.findByTestId('spk-error')).toHaveTextContent('已经没法撤销');
    expect(screen.getAllByTestId('spk-row')).toHaveLength(1);
  });
});

describe('跨重启重建撤销栈（N-1335）', () => {
  const recentRename = (op_id: number, speaker_id = 1, prev: string | null = null): BackfillRecentOp => ({
    kind: 'rename',
    op_id,
    session_id: 7,
    speaker_id,
    prev,
  });

  it('backfill_recent → RecentOp：去掉 session_id，moved 换成前端字段', () => {
    expect(
      toRecentOps([
        recentRename(701),
        { kind: 'merge', op_id: 702, session_id: 7, from: 2 },
        { kind: 'reassign', op_id: 703, session_id: 7, moved: [{ utt_id: 12, prev: 1 }] },
        { kind: 'split', op_id: 704, session_id: 7, new_speaker_id: 9, new_label: 'spk2', moved: [{ utt_id: 13, prev: 2 }] },
      ]),
    ).toEqual([
      { opId: 701, kind: 'rename', speakerId: 1, prev: null },
      { opId: 702, kind: 'merge', speakerId: 2 },
      { opId: 703, kind: 'reassign', moved: [{ uttId: 12, prev: 1 }] },
      { opId: 704, kind: 'split', newSpeakerId: 9, newLabel: 'spk2', moved: [{ uttId: 13, prev: 2 }] },
    ]);
  });

  it('restore 后撤销用的是重建出的后端 op_id', async () => {
    const a = api();
    const ops = createSpeakerOps(a);
    ops.restore([
      [1, 701],
      [2, 702],
    ]);
    await ops.undo(2);
    expect(a.backfillUndo).toHaveBeenLastCalledWith(702);
    await ops.undo(1);
    expect(a.backfillUndo).toHaveBeenLastCalledWith(701);
  });

  async function mountSection(sp: SpeakersApi, recent: BackfillRecentOp[]) {
    sp.backfillRecent = vi.fn(() => ok(recent));
    const ops = createSpeakerOps(sp);
    const data = await ops.load(7);
    const onChanged = vi.fn();
    render(SpeakersSection, {
      props: {
        data,
        ops,
        sessionId: 7,
        diarOn: true,
        recording: false,
        hasRecord: true,
        onToggleDiar: vi.fn(),
        onStartRecord: vi.fn(),
        onChanged,
        open: true,
      },
    });
    await waitFor(() => expect(sp.backfillRecent).toHaveBeenCalledWith(7, 20));
    return { ops, onChanged };
  }

  it('打开说话人管理即从后端重建栈，并可撤销一条改名（成功后从栈里移除）', async () => {
    const sp = api({
      backfillRecent: vi.fn(() => ok([recentRename(701)])),
    });
    const { onChanged } = await mountSection(sp, [recentRename(701)]);
    const undo = (await screen.findByTestId('spk-undo')) as HTMLButtonElement;
    await waitFor(() => expect(undo).not.toBeDisabled());
    await fireEvent.click(undo);
    await waitFor(() => expect(sp.backfillUndo).toHaveBeenCalledWith(701));
    await waitFor(() => expect(undo).toBeDisabled());
    expect(onChanged).toHaveBeenCalled();
  });

  it('重建出的 op 已被裁剪：撤销时给「已经没法撤销」并保留该项', async () => {
    const sp = api({
      backfillRecent: vi.fn(() => ok([recentRename(702)])),
      backfillUndo: vi.fn(() =>
        Promise.resolve({ status: 'error' as const, error: { code: 'E_INTERNAL', user_message: 'x', buttons: [], retryable: false, detail: 'not_found:backfill_op' } }),
      ),
    });
    await mountSection(sp, [recentRename(702)]);
    const undo = (await screen.findByTestId('spk-undo')) as HTMLButtonElement;
    await waitFor(() => expect(undo).not.toBeDisabled());
    await fireEvent.click(undo);
    expect(await screen.findByTestId('spk-error')).toHaveTextContent('已经没法撤销');
    expect(sp.backfillUndo).toHaveBeenCalledWith(702);
    expect(undo).not.toBeDisabled();
  });
});
