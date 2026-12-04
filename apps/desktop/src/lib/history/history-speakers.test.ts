// 历史详情页「说话人（N）」折叠区（票已核销，见 git 历史（2026-11-30 speakers-entry/01））：
// 真实 HistoryPage + 真实 SpeakersSection/ops/reducer，只在 IPC 边界用带内存状态的假实现；
// 断言生产界面确实挂载了说话人管理，且改名/合并跨「重开页面」仍能从 backfill_recent 重建撤销栈。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import type { BackfillRecentOp, BackfillReceipt, SpeakersView } from '$lib/bindings';
import type { HistoryApi } from '$lib/settings/history/services';
import type { SessionSummary } from '$lib/settings/history/types';
import type { SpeakersApi } from '$lib/speakers/ops';
import HistoryPage from './HistoryPage.svelte';

vi.mock('$lib/export/download', () => ({ saveAsFile: vi.fn(() => true), copyText: vi.fn(async () => true) }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn() }));

beforeEach(() => vi.clearAllMocks());
afterEach(cleanup);

const NOW = new Date(2026, 10, 30, 15, 0).getTime();
const ok = <T,>(data: T) => Promise.resolve({ status: 'ok' as const, data });

const SESSION: SessionSummary = {
  id: 7,
  started_at: NOW - 30 * 60_000,
  ended_at: NOW - 10 * 60_000,
  title: null,
  utt_count: 3,
  source: 'record',
  status: 'ended',
  has_summary: false,
};
const RUNNING_SESSION: SessionSummary = { ...SESSION, ended_at: null, status: 'running' };

function historyApi(session: SessionSummary = SESSION): HistoryApi {
  return {
    listSessions: vi.fn(() => ok([session])),
    getSession: vi.fn(() =>
      ok({
        session,
        lines: [
          { id: 71, ts: session.started_at + 5000, chain: 'listen' as const, speaker_id: 11, raw: 'hello', translated: '你好', edited: false, cancelled: false },
          { id: 72, ts: session.started_at + 9000, chain: 'listen' as const, speaker_id: 12, raw: 'hi', translated: '嗨', edited: false, cancelled: false },
          { id: 73, ts: session.started_at + 12000, chain: 'listen' as const, speaker_id: 12, raw: 'ok', translated: '好', edited: false, cancelled: false },
        ],
        speakers: [
          { id: 11, label: 'spk0', display_name: null, name_source: null, merged_into: null },
          { id: 12, label: 'spk1', display_name: null, name_source: null, merged_into: null },
        ],
        summary: null,
      }),
    ),
    searchHistory: vi.fn(() => ok([])),
    renameSession: vi.fn((id: number, title: string | null) => ok({ ...session, id, title })),
    deleteSession: vi.fn(() => ok(null)),
    clearHistory: vi.fn(() => ok(null)),
    historyDiskUsage: vi.fn(() => ok(0)),
    scrubHistory: vi.fn(() => ok(null)),
  };
}

interface SpeakerRow {
  id: number;
  label: string;
  display_name: string | null;
  merged_into: number | null;
}

interface UttRow {
  id: number;
  speaker_id: number | null;
  raw: string;
}

/**
 * 带持久化的说话人后端：改名/合并/拆分/改归属都写内存，`backfill_recent` 跨页面重开仍能读回；
 * `speakersView` 与真实后端同一口径过滤「空行」（没名字、没句子、没被并入的 spk 行不列出）。
 */
function speakersApi() {
  const speakers: SpeakerRow[] = [
    { id: 11, label: 'spk0', display_name: null, merged_into: null },
    { id: 12, label: 'spk1', display_name: null, merged_into: null },
  ];
  const utts: UttRow[] = [
    { id: 71, speaker_id: 11, raw: 'hello' },
    { id: 72, speaker_id: 12, raw: 'hi' },
    { id: 73, speaker_id: 12, raw: 'ok' },
  ];
  let log: BackfillRecentOp[] = [];
  let nextOp = 800;
  const receipt = (op: string, n = 1): BackfillReceipt => ({ op, op_id: ++nextOp, updated_count: n, session_id: SESSION.id });
  const setOwner = (uttId: number, speakerId: number | null) => {
    const u = utts.find((x) => x.id === uttId);
    if (u) u.speaker_id = speakerId;
  };
  const isGhost = (s: SpeakerRow) =>
    s.display_name === null &&
    s.merged_into === null &&
    s.label.startsWith('spk') &&
    !utts.some((u) => u.speaker_id === s.id) &&
    !speakers.some((o) => o.merged_into === s.id);
  const api: SpeakersApi = {
    speakersView: vi.fn((): Promise<{ status: 'ok'; data: SpeakersView }> =>
      ok({
        speakers: speakers.filter((s) => !isGhost(s)).map((s) => ({ ...s, name_source: null })),
        utterances: utts.map((u) => ({ id: u.id, speaker_id: u.speaker_id, raw: u.raw })),
      }),
    ),
    speakersRename: vi.fn((id: number, name: string | null) => {
      const sp = speakers.find((s) => s.id === id);
      const prev = sp?.display_name ?? null;
      if (sp) sp.display_name = name;
      const r = receipt('rename');
      log = [{ kind: 'rename', op_id: r.op_id, session_id: SESSION.id, speaker_id: id, prev }, ...log];
      return ok(r);
    }),
    speakersMerge: vi.fn((from: number, into: number) => {
      const sp = speakers.find((s) => s.id === from);
      if (sp) sp.merged_into = into;
      const r = receipt('merge');
      log = [{ kind: 'merge', op_id: r.op_id, session_id: SESSION.id, from }, ...log];
      return ok(r);
    }),
    speakersReassign: vi.fn((uttIds: number[], to: number) => {
      const moved = uttIds.map((uttId) => ({ utt_id: uttId, prev: utts.find((u) => u.id === uttId)?.speaker_id ?? null }));
      for (const m of moved) setOwner(m.utt_id, to);
      const r = receipt('reassign', moved.length);
      log = [{ kind: 'reassign', op_id: r.op_id, session_id: SESSION.id, moved }, ...log];
      return ok(r);
    }),
    speakersSplit: vi.fn((uttIds: number[], name: string | null) => {
      const id = 13;
      const label = 'spk2';
      speakers.push({ id, label, display_name: name, merged_into: null });
      const moved = uttIds.map((uttId) => ({ utt_id: uttId, prev: utts.find((u) => u.id === uttId)?.speaker_id ?? null }));
      for (const m of moved) setOwner(m.utt_id, id);
      const r = receipt('split', moved.length);
      log = [{ kind: 'split', op_id: r.op_id, session_id: SESSION.id, new_speaker_id: id, new_label: label, moved }, ...log];
      return ok({ ...r, new_speaker_id: id, new_label: label });
    }),
    backfillRecent: vi.fn((_sid: number | null, limit: number | null) => ok(log.slice(0, limit ?? 20))),
    backfillUndo: vi.fn((opId: number) => {
      const item = log.find((o) => o.op_id === opId);
      if (!item) {
        return Promise.resolve({
          status: 'error' as const,
          error: { code: 'E_INTERNAL', user_message: 'x', buttons: [], retryable: false, detail: 'not_found:backfill_op' },
        });
      }
      if (item.kind === 'rename') {
        const sp = speakers.find((s) => s.id === item.speaker_id);
        if (sp) sp.display_name = item.prev;
      } else if (item.kind === 'merge') {
        const sp = speakers.find((s) => s.id === item.from);
        if (sp) sp.merged_into = null;
      } else {
        for (const m of item.moved) setOwner(m.utt_id, m.prev);
        if (item.kind === 'split') {
          const sp = speakers.find((s) => s.id === item.new_speaker_id);
          if (sp) sp.display_name = null;
        }
      }
      log = log.filter((o) => o.op_id !== opId);
      return ok(null);
    }),
  };
  return { api, log: () => log, utts: () => utts };
}

function mount(api: HistoryApi, speakers: SpeakersApi) {
  return render(HistoryPage, {
    props: { recording: false, onToggleRecord: vi.fn(), notify: vi.fn(), api, speakersApi: speakers, now: () => NOW } as never,
  });
}

describe('历史详情·说话人管理（§3.6a）', () => {
  it('默认收起；展开改名后重开页面，撤销栈仍能撤销这次改名', async () => {
    const hist = historyApi();
    const sp = speakersApi();

    const first = mount(hist, sp.api);
    await screen.findAllByTestId('hp-session');
    const toggle = await screen.findByTestId('speakers-toggle');
    expect(toggle).toHaveAttribute('aria-expanded', 'false');
    expect(screen.queryByTestId('speakers-panel')).toBeNull();

    await fireEvent.click(toggle);
    await screen.findAllByTestId('spk-row');
    await fireEvent.click(screen.getAllByTestId('spk-name')[0] as HTMLElement);
    const input = screen.getByTestId('spk-rename-input');
    await fireEvent.input(input, { target: { value: '王经理' } });
    await fireEvent.keyDown(input, { key: 'Enter' });
    await waitFor(() => expect(sp.api.speakersRename).toHaveBeenCalledWith(11, '王经理'));
    expect(await screen.findByTestId('spk-toast')).toHaveTextContent('王经理');

    // 重开页面：新的 HistoryPage 实例 + 同一份后端内存（模拟应用重开/切走再回来）。
    first.unmount();
    mount(hist, sp.api);
    await screen.findAllByTestId('hp-session');
    await fireEvent.click(await screen.findByTestId('speakers-toggle'));
    await waitFor(() => expect(sp.api.backfillRecent).toHaveBeenCalledWith(SESSION.id, 20));

    const undo = (await screen.findByTestId('spk-undo')) as HTMLButtonElement;
    await waitFor(() => expect(undo).not.toBeDisabled());
    await fireEvent.click(undo);
    await waitFor(() => expect(sp.api.backfillUndo).toHaveBeenCalled());
    const opId = (sp.api.backfillUndo as ReturnType<typeof vi.fn>).mock.calls[0]![0] as number;
    await waitFor(() => expect(sp.api.backfillUndo).toHaveBeenCalledWith(opId));
    await waitFor(() => expect(screen.getAllByTestId('spk-name')[0]).toHaveTextContent('对方 A'));
    expect(sp.log()).toHaveLength(0);
  });

  it('展开后可合并；重开页面后撤销合并，两位说话人恢复', async () => {
    const hist = historyApi();
    const sp = speakersApi();

    const first = mount(hist, sp.api);
    await screen.findAllByTestId('hp-session');
    await fireEvent.click(await screen.findByTestId('speakers-toggle'));
    await screen.findAllByTestId('spk-row');
    await fireEvent.click(screen.getAllByTestId('spk-merge-open')[1] as HTMLElement);
    await fireEvent.click(screen.getByTestId('spk-merge-ok'));
    await waitFor(() => expect(sp.api.speakersMerge).toHaveBeenCalledWith(12, 11));
    await waitFor(() => expect(screen.getAllByTestId('spk-row')).toHaveLength(1));

    first.unmount();
    mount(hist, sp.api);
    await screen.findAllByTestId('hp-session');
    await fireEvent.click(await screen.findByTestId('speakers-toggle'));
    await waitFor(() => expect(sp.api.backfillRecent).toHaveBeenCalled());
    // 合并后只剩一位；重建出的撤销栈可恢复被并掉的那位。
    await waitFor(() => expect(screen.getAllByTestId('spk-row')).toHaveLength(1));
    const undo = (await screen.findByTestId('spk-undo')) as HTMLButtonElement;
    await waitFor(() => expect(undo).not.toBeDisabled());
    await fireEvent.click(undo);
    await waitFor(() => expect(sp.api.backfillUndo).toHaveBeenCalled());
    await waitFor(() => expect(screen.getAllByTestId('spk-row')).toHaveLength(2));
  });

  it('改名后收起再展开仍显示新名字：改完同批重读说话人真值，撤销栈也按最新名单重建', async () => {
    const hist = historyApi();
    const sp = speakersApi();

    mount(hist, sp.api);
    await screen.findAllByTestId('hp-session');
    await fireEvent.click(await screen.findByTestId('speakers-toggle'));
    await screen.findAllByTestId('spk-row');
    await fireEvent.click(screen.getAllByTestId('spk-name')[0] as HTMLElement);
    const input = screen.getByTestId('spk-rename-input');
    await fireEvent.input(input, { target: { value: '王经理' } });
    await fireEvent.keyDown(input, { key: 'Enter' });
    await waitFor(() => expect(sp.api.speakersRename).toHaveBeenCalledWith(11, '王经理'));
    // 关键：改完不只重读逐句，也重读说话人（视图里已是新名字）。
    await waitFor(() => expect(sp.api.speakersView).toHaveBeenCalledTimes(2));
    const backendOpId = (sp.log()[0] as BackfillRecentOp).op_id;

    // 收起再展开：面板按最新真值重建，不能回到改名前的称呼。
    const toggle = screen.getByTestId('speakers-toggle');
    await fireEvent.click(toggle);
    expect(screen.queryByTestId('speakers-panel')).toBeNull();
    await fireEvent.click(toggle);
    await waitFor(() => expect(screen.getAllByTestId('spk-name')[0]).toHaveTextContent('王经理'));

    // 展开时重新读回的撤销栈仍能撤销这次改名（用后端 op_id，不是本地序号）。
    const undo = (await screen.findByTestId('spk-undo')) as HTMLButtonElement;
    await waitFor(() => expect(undo).not.toBeDisabled());
    await fireEvent.click(undo);
    await waitFor(() => expect(sp.api.backfillUndo).toHaveBeenCalledWith(backendOpId));
    await waitFor(() => expect(screen.getAllByTestId('spk-name')[0]).toHaveTextContent('对方 A'));
    expect(sp.log()).toHaveLength(0);
  });

  it('拆分出的说话人只剩空行时撤销项也不丢：重开页面后可先撤改归属、再撤拆分', async () => {
    const hist = historyApi();
    const sp = speakersApi();

    const first = mount(hist, sp.api);
    await screen.findAllByTestId('hp-session');
    await fireEvent.click(await screen.findByTestId('speakers-toggle'));
    await screen.findAllByTestId('spk-row');

    // 把第 2 位（12）的「ok」一句拆给新说话人（不填名字）。
    await fireEvent.click(screen.getAllByTestId('spk-split-open')[1] as HTMLElement);
    const boxes = screen.getAllByTestId('spk-split-line');
    await fireEvent.click(boxes[1] as HTMLElement); // utt 73
    await fireEvent.click(screen.getByTestId('spk-split-ok'));
    await waitFor(() => expect(sp.api.speakersSplit).toHaveBeenCalledWith([73], null));
    await waitFor(() => expect(sp.utts().find((u) => u.id === 73)?.speaker_id).toBe(13));

    // 再把这一句改回第 1 位（11）：新说话人 13 成了没名字、没句子的空行，`speakers_view` 不再列出它。
    await fireEvent.click(screen.getAllByTestId('spk-lines-toggle')[2] as HTMLElement);
    const sel = screen.getByTestId('spk-reassign-select') as HTMLSelectElement;
    await fireEvent.change(sel, { target: { value: '11' } });
    await fireEvent.click(await screen.findByTestId('spk-reassign-one'));
    await waitFor(() => expect(sp.utts().find((u) => u.id === 73)?.speaker_id).toBe(11));
    await waitFor(() => expect(sp.api.speakersView).toHaveBeenCalledTimes(3));

    // 模拟应用重开：同一份后端内存，新的 HistoryPage 实例。
    first.unmount();
    mount(hist, sp.api);
    await screen.findAllByTestId('hp-session');
    await fireEvent.click(await screen.findByTestId('speakers-toggle'));
    await waitFor(() => expect(screen.getAllByTestId('spk-row')).toHaveLength(2));

    // 两条都在栈里：先撤「改归属」（那句回到 13），再撤「拆分」（那句回到 12）。
    const undo = (await screen.findByTestId('spk-undo')) as HTMLButtonElement;
    await waitFor(() => expect(undo).not.toBeDisabled());
    expect(sp.log().map((o) => o.kind)).toEqual(['reassign', 'split']);
    const [reassignOp, splitOp] = sp.log() as [BackfillRecentOp, BackfillRecentOp];

    await fireEvent.click(undo);
    await waitFor(() => expect(sp.api.backfillUndo).toHaveBeenCalledWith(reassignOp.op_id));
    await waitFor(() => expect(sp.utts().find((u) => u.id === 73)?.speaker_id).toBe(13));
    await waitFor(() => expect(undo).not.toBeDisabled());

    await fireEvent.click(undo);
    await waitFor(() => expect(sp.api.backfillUndo).toHaveBeenCalledWith(splitOp.op_id));
    await waitFor(() => expect(screen.getAllByTestId('spk-row')).toHaveLength(2));
    expect(screen.queryByTestId('spk-error')).toBeNull();
    expect(sp.log()).toHaveLength(0);
    expect(sp.utts().find((u) => u.id === 73)?.speaker_id).toBe(12);
  });

  it('记录中那场：四个改动入口置灰并逐字说明，停止记录后恢复可改', async () => {
    const sp = speakersApi();
    const first = mount(historyApi(RUNNING_SESSION), sp.api);
    await screen.findAllByTestId('hp-session');
    await fireEvent.click(await screen.findByTestId('speakers-toggle'));
    await screen.findAllByTestId('spk-row');

    expect(await screen.findByTestId('spk-running-note')).toHaveTextContent('这一场还在进行，会后再整理说话人。');
    const names = screen.getAllByTestId('spk-name') as HTMLButtonElement[];
    expect(names[0]).toBeDisabled();
    expect(screen.getAllByTestId('spk-merge-open')[0]).toBeDisabled();
    expect(screen.getAllByTestId('spk-split-open')[1]).toBeDisabled();
    // 点灰掉的改名入口不会进入编辑，也不会调后端。
    await fireEvent.click(names[0] as HTMLElement);
    expect(screen.queryByTestId('spk-rename-input')).toBeNull();
    expect(sp.api.speakersRename).not.toHaveBeenCalled();

    // 看逐句仍允许；但改归属下拉置灰。
    await fireEvent.click(screen.getAllByTestId('spk-lines-toggle')[0] as HTMLElement);
    expect(await screen.findByTestId('spk-reassign-select')).toBeDisabled();

    // 停止记录（会话已结束）后同一块界面恢复可改。
    first.unmount();
    mount(historyApi(), sp.api);
    await screen.findAllByTestId('hp-session');
    await fireEvent.click(await screen.findByTestId('speakers-toggle'));
    await screen.findAllByTestId('spk-row');
    expect(screen.queryByTestId('spk-running-note')).toBeNull();
    const after = screen.getAllByTestId('spk-name') as HTMLButtonElement[];
    expect(after[0]).not.toBeDisabled();
    await fireEvent.click(after[0] as HTMLElement);
    expect(await screen.findByTestId('spk-rename-input')).toBeInTheDocument();
  });
});
