// 历史记录页 · 票 53：左列分组、搜索命中与定位、行内重命名/删除、记录中行、清空全部、空库态。
// 组件用真实 HistoryPage/HistoryRow/HistoryLines，只注入后端 api。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { invoke } from '@tauri-apps/api/core';
import type { AppErrorDto, MinuteTopicDto, MinutesItemDto, SearchHitDto, SessionDetail, SessionSummaryDto } from '$lib/bindings';
import type { HistoryApi } from '$lib/settings/history/services';
import type { SessionSummary } from '$lib/settings/history/types';
import { transcriptToSrt } from '$lib/export/transcript';
import {
  copySuccessText,
  defaultExportName,
  displayTitle,
  durationText,
  editFailureText,
  formatBytes,
  groupSessions,
  hitSummary,
  interruptionKindLabel,
  isLiveRecord,
  lineMarks,
  lineSchemeText,
  monthKey,
  monthLabel,
  replaceFailureText,
  rowTime,
  schemeTagLabel,
  sessionFactDetail,
  sessionFactLabel,
  sessionFacts,
  sessionScheme,
  undoFailureText,
} from './logic';
import HistoryPage from './HistoryPage.svelte';
import HistoryView from './HistoryView.svelte';
import { setReadOnlyInfo } from '$lib/read-only';

const { saveAsFile } = vi.hoisted(() => ({ saveAsFile: vi.fn(() => true) }));
vi.mock('$lib/export/download', () => ({ saveAsFile, copyText: vi.fn(async () => true) }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn() }));

beforeEach(() => vi.clearAllMocks());
afterEach(() => {
  cleanup();
  setReadOnlyInfo(null);
  (invoke as unknown as ReturnType<typeof vi.fn>).mockImplementation(async () => null);
});

const NOW = new Date(2026, 10, 6, 15, 0).getTime();
const at = (dayOffset: number, h: number, m: number) => new Date(2026, 10, 6 + dayOffset, h, m).getTime();
const sess = (id: number, started: number, ended: number | null, n = 3): SessionSummary => ({ id, started_at: started, ended_at: ended, title: null, utt_count: n, source: 'record', status: ended === null ? 'running' : 'ended', has_summary: false });
const TODAY = sess(2, at(0, 10, 2), at(0, 10, 43), 38);
const YEST = sess(1, at(-1, 16, 40), at(-1, 17, 5), 12);
const SEP = sess(40, at(-40, 9, 0), at(-40, 9, 30), 5);
const AUG = sess(70, at(-70, 9, 0), at(-70, 9, 30), 7);
const LIVE = sess(9, at(0, 14, 5), null, 6);
const ALL = [TODAY, YEST, SEP, AUG];

const ok = <T,>(data: T) => Promise.resolve({ status: 'ok' as const, data });
const running = () =>
  Promise.resolve({
    status: 'error' as const,
    error: { code: 'E_INTERNAL', user_message: '还在记录', buttons: [], retryable: false, detail: 'session_running' } satisfies AppErrorDto,
  });

function hit(session: SessionSummary, uttId: number | null, over: Partial<SearchHitDto> = {}): SearchHitDto {
  return {
    session_id: session.id,
    kind: uttId === null ? 'summary' : 'utterance',
    utterance_id: uttId,
    ts: session.started_at + (uttId ?? 1),
    raw: '',
    translated: null,
    text: uttId === null ? '总结里的路线图' : null,
    session_title: session.title,
    session_started_at: session.started_at,
    ...over,
  };
}

function detail(id: number): SessionDetail {
  const s = ALL.find((x) => x.id === id) ?? TODAY;
  return {
    session: s,
    lines: [
      { id: id * 10 + 1, ts: s.started_at + 5000, chain: 'listen', speaker_id: 11, raw: 'Revenue is up twelve percent', translated: '收入增长了百分之十二', edited: false, cancelled: false },
      { id: id * 10 + 2, ts: s.started_at + 9000, chain: 'speak', speaker_id: null, raw: '好的', translated: 'OK', edited: true, cancelled: false },
      { id: id * 10 + 3, ts: s.started_at + 12000, chain: 'listen', speaker_id: 12, raw: 'Never mind', translated: '算了', edited: false, cancelled: true },
    ],
    speakers: [
      { id: 11, label: 'spk0', display_name: null, name_source: null, merged_into: null },
      { id: 12, label: 'spk1', display_name: null, name_source: null, merged_into: null },
    ],
    summary: null,
  };
}

function summary(entries: { text: string; src_utt_ids: number[] }[]): SessionSummaryDto {
  return {
    text: entries.map((e) => e.text).join('\n\n'),
    provider: 'deepseek',
    prompt: '',
    updated_at: NOW,
    entries,
  };
}

function fakeApi(sessions: SessionSummary[] = [TODAY, YEST, SEP, AUG], over: Partial<HistoryApi> = {}): HistoryApi {
  // 列表可被删除改变：票 82 起删除后回收完成会再刷新一次列表，不能让已删场次复活。
  const remaining = [...sessions];
  return {
    listSessions: vi.fn(() => ok(remaining)),
    getSession: vi.fn((id: number) => ok(detail(id))),
    searchHistory: vi.fn((query: string) => {
      if (!query.toLowerCase().includes('revenue')) return ok<SearchHitDto[]>([]);
      return ok<SearchHitDto[]>([
        hit(TODAY, 21, { ts: TODAY.started_at + 5000, raw: 'Revenue is up twelve percent', translated: '收入增长了百分之十二' }),
        hit(TODAY, 23, { ts: TODAY.started_at + 12000, raw: 'Revenue in Q3', translated: '三季度收入' }),
        hit(YEST, 11, { ts: YEST.started_at + 5000, raw: 'Revenue is up twelve percent', translated: '收入增长了百分之十二' }),
      ]);
    }),
    renameSession: vi.fn((id: number, title: string | null) => ok({ ...(ALL.find((s) => s.id === id) ?? TODAY), title })),
    deleteSession: vi.fn((id: number) => {
      const i = remaining.findIndex((s) => s.id === id);
      if (i >= 0) remaining.splice(i, 1);
      return ok(null);
    }),
    clearHistory: vi.fn(() => ok(null)),
    historyDiskUsage: vi.fn(() => ok(1536)),
    scrubHistory: vi.fn(() => ok(null)),
    uttEditTranslation: vi.fn(() => ok(null)),
    generateSummary: vi.fn(() => ok(summary([]))),
    getMinutes: vi.fn(() => ok({ items: [] as MinutesItemDto[] })),
    ...over,
  };
}

/** 可控的未决 Promise：用来把界面停在「正在回收…」这一态做断言。 */
function gate<T>() {
  let resolve!: (v: T) => void;
  const promise = new Promise<T>((r) => (resolve = r));
  return { promise, resolve };
}

function mount(props: Record<string, unknown> = {}) {
  const onToggleRecord = vi.fn();
  const notify = vi.fn();
  const api = (props.api as HistoryApi | undefined) ?? fakeApi();
  const rendered = render(HistoryPage, { props: { recording: false, onToggleRecord, notify, api, now: () => NOW, ...props } as never });
  return { onToggleRecord, notify, api, unmount: rendered.unmount, rerender: rendered.rerender };
}

describe('左列分组与行内容（§3.2–§3.3）', () => {
  it('今天 / 昨天 / 更早按月分组；组内新→旧；默认选中最新一场', async () => {
    const groups = groupSessions(ALL, NOW);
    expect(groups.today.map((s) => s.id)).toEqual([2]);
    expect(groups.yesterday.map((s) => s.id)).toEqual([1]);
    expect(groups.months.map((m) => m.key)).toEqual([monthKey(SEP.started_at), monthKey(AUG.started_at)]);
    expect(groups.months.map((m) => m.label)).toEqual([monthLabel(SEP.started_at), monthLabel(AUG.started_at)]);
    expect(monthLabel(SEP.started_at)).toBe('2026年9月');
    expect(rowTime(TODAY.started_at)).toBe('11月6日 10:02');
    expect(displayTitle(TODAY)).toBe('11月6日 10:02 的会议');
    expect(durationText(TODAY)).toBe('41 分钟');
    expect(durationText({ ...TODAY, ended_at: TODAY.started_at + 30_000 })).toBe('不足 1 分钟');
    expect(isLiveRecord(LIVE, LIVE.id, true)).toBe(true);

    const { api } = mount();
    await screen.findAllByTestId('hp-session');
    expect(api.getSession).toHaveBeenCalledWith(2);
    expect(screen.getByTestId('hp-group-today')).toHaveTextContent('今天');
    expect(screen.getByTestId('hp-group-yesterday')).toHaveTextContent('昨天');
    expect(screen.getByTestId('hp-group-earlier')).toHaveTextContent('更早');
    expect(screen.getAllByTestId('hp-session-time')[0]).toHaveTextContent('11月6日 10:02');
    expect(screen.getAllByTestId('hp-session-duration')[0]).toHaveTextContent('41 分钟');
    expect(screen.getAllByTestId('hp-session-name')[0]).toHaveTextContent('11月6日 10:02 的会议');
  });

  // 票 20：恢复列表行状态点——可用（已完成）绿、需处理（记录中）琥珀；状态文字始终在场。
  it('列表行状态点复用 dotColor：记录中琥珀、已结束绿，色不用于文字', async () => {
    mount({ api: fakeApi([TODAY, LIVE]), recording: true });
    await screen.findAllByTestId('hp-session');
    const liveRow = document.querySelector('[data-record-id="9"]') as HTMLElement;
    const liveDot = within(liveRow).getByTestId('hp-session-status-dot');
    expect(liveDot).toHaveAttribute('data-level', 'setup_incomplete');
    expect(liveDot.getAttribute('style')).toContain('var(--state-warn)');
    expect(within(liveRow).getByTestId('hp-live')).toHaveTextContent('正在记录');

    const endedRow = document.querySelector('[data-record-id="2"]') as HTMLElement;
    const endedDot = within(endedRow).getByTestId('hp-session-status-dot');
    expect(endedDot).toHaveAttribute('data-level', 'ready');
    expect(endedDot.getAttribute('style')).toContain('var(--state-ok)');
    expect(within(endedRow).getByTestId('hp-session-summary-status')).toHaveTextContent('未总结');
    // 状态点在文字旁，不是把状态色当文字色。
    expect(endedDot).toHaveAttribute('aria-hidden', 'true');
  });

  it('选中场次只有一种选择语义：勾选框负责批量选择，行选中用中性状态（票 09）', async () => {
    mount();
    await screen.findAllByTestId('hp-session');
    const rows = screen.getAllByTestId('hp-session');
    const current = rows.find((r) => r.getAttribute('aria-current') === 'true');
    expect(current).toBeTruthy();
    const record = current!.closest('[data-record-row]') as HTMLElement;
    expect(record).toHaveAttribute('data-selected', 'true');
    // 行内唯一的表单选择控件是批量勾选框；不存在第二套「当前选中」选择控件。
    const inputs = record.querySelectorAll('input');
    expect(inputs).toHaveLength(1);
    expect((inputs[0] as HTMLInputElement).type).toBe('checkbox');
    expect(screen.queryByTestId('hp-selected-dot')).toBeNull();
  });

  it('更早默认只展开最近一月，其余可折叠展开', async () => {
    mount();
    await screen.findAllByTestId('hp-session');
    expect(screen.getByTestId('hp-month-2026-09')).toHaveAttribute('aria-expanded', 'true');
    expect(screen.getByTestId('hp-month-2026-08')).toHaveAttribute('aria-expanded', 'false');
    expect(screen.queryByText('8月28日 09:00 的会议')).toBeNull();
    await fireEvent.click(screen.getByTestId('hp-month-2026-08'));
    expect(screen.getByTestId('hp-month-2026-08')).toHaveAttribute('aria-expanded', 'true');
    expect(screen.getByText('8月28日 09:00 的会议')).toBeTruthy();
    await fireEvent.click(screen.getByTestId('hp-month-2026-08'));
    expect(screen.queryByText('8月28日 09:00 的会议')).toBeNull();
  });
});

describe('搜索（§3.5）', () => {
  it('输入即筛左列；右列显示共 N 处、上一处/下一处并定位高亮', async () => {
    const { api } = mount();
    await screen.findAllByTestId('hp-session');
    await fireEvent.input(screen.getByTestId('hp-query'), { target: { value: 'revenue' } });
    await waitFor(() => expect(api.searchHistory).toHaveBeenCalledWith('revenue', 200));
    await waitFor(() => expect(screen.getByTestId('hp-hit-count')).toHaveTextContent('共 2 处'));
    // 左列只剩命中的两场（今天 + 昨天）；更早的月不再出现
    expect(screen.getAllByTestId('hp-session')).toHaveLength(2);
    expect(screen.queryByTestId('hp-group-earlier')).toBeNull();
    expect(screen.getAllByTestId('hist-row')[0]?.querySelector('mark')).not.toBeNull();

    await fireEvent.click(screen.getByTestId('hp-next'));
    await waitFor(() => expect(document.querySelector('[data-focus="true"]')?.id).toBe('hist-line-23'));
    await fireEvent.click(screen.getByTestId('hp-prev'));
    await waitFor(() => expect(document.querySelector('[data-focus="true"]')?.id).toBe('hist-line-21'));
  });

  it('无结果：左列「没找到」+「清除搜索」，右列提示换词；不出现空库文案；清除后恢复原列表与选中项', async () => {
    mount();
    await screen.findAllByTestId('hp-session');
    await fireEvent.input(screen.getByTestId('hp-query'), { target: { value: 'zzz' } });
    expect(await screen.findByTestId('hp-hits-empty')).toHaveTextContent('没找到');
    expect(screen.getByTestId('hp-detail-no-match')).toHaveTextContent('换一个词，或清除搜索');
    expect(screen.queryByText('还没有记录')).toBeNull();
    await fireEvent.click(screen.getByTestId('hp-search-clear'));
    await waitFor(() => expect((screen.getByTestId('hp-query') as HTMLInputElement).value).toBe(''));
    await waitFor(() => expect(screen.getAllByTestId('hp-session')).toHaveLength(4));
    const current = screen.getAllByTestId('hp-session').find((r) => r.getAttribute('aria-current') === 'true');
    expect(current).toHaveAttribute('data-record-id', '2');
  });

  it('命中只在折叠的原文里时自动展开原文', async () => {
    mount();
    await screen.findAllByTestId('hp-session');
    expect(screen.queryAllByTestId('hist-row')).toHaveLength(0);
    await fireEvent.input(screen.getByTestId('hp-query'), { target: { value: 'revenue' } });
    await waitFor(() => expect(screen.getByTestId('hp-hit-count')).toHaveTextContent('共 2 处'));
    await waitFor(() => expect(screen.getAllByTestId('hist-row').length).toBeGreaterThan(0));
    expect(screen.getByTestId('hp-transcript-toggle')).toHaveTextContent('收起原文');
  });

  it('记录中的场次已形成句子也能搜到', async () => {
    const api = fakeApi([LIVE], {
      searchHistory: vi.fn(() =>
        ok<SearchHitDto[]>([
          hit(LIVE, 91, { ts: LIVE.started_at + 5000, raw: 'Revenue is up twelve percent', translated: '收入增长了百分之十二' }),
          hit(LIVE, 93, { ts: LIVE.started_at + 12000, raw: 'Revenue in Q3', translated: '三季度收入' }),
        ]),
      ),
    });
    mount({ recording: true, api });
    await screen.findAllByTestId('hp-session');
    await fireEvent.input(screen.getByTestId('hp-query'), { target: { value: 'revenue' } });
    await waitFor(() => expect(screen.getByTestId('hp-hit-count')).toHaveTextContent('共 2 处'));
  });
});

describe('行内重命名与删除（§3.4、§3.10）', () => {
  it('重命名：Enter 保存；Esc 取消；空名不保存且恢复原名', async () => {
    const { api, notify } = mount();
    await screen.findAllByTestId('hp-session');
    await fireEvent.click(screen.getAllByTestId('hp-session-menu')[0] as HTMLElement);
    await fireEvent.click(screen.getByTestId('hp-menu-rename'));
    let input = screen.getByTestId('hp-rename-input') as HTMLInputElement;
    expect(input.placeholder).toBe('这一场叫什么？');
    await fireEvent.input(input, { target: { value: '' } });
    await fireEvent.keyDown(input, { key: 'Enter' });
    expect(api.renameSession).not.toHaveBeenCalled();
    expect(screen.getAllByTestId('hp-session-name')[0]).toHaveTextContent('11月6日 10:02 的会议');

    await fireEvent.click(screen.getAllByTestId('hp-session-menu')[0] as HTMLElement);
    await fireEvent.click(screen.getByTestId('hp-menu-rename'));
    input = screen.getByTestId('hp-rename-input') as HTMLInputElement;
    await fireEvent.input(input, { target: { value: '周会' } });
    await fireEvent.keyDown(input, { key: 'Enter' });
    await waitFor(() => expect(api.renameSession).toHaveBeenCalledWith(2, '周会'));
    expect(await screen.findByText('周会')).toBeTruthy();

    await fireEvent.click(screen.getAllByTestId('hp-session-menu')[0] as HTMLElement);
    await fireEvent.click(screen.getByTestId('hp-menu-rename'));
    input = screen.getByTestId('hp-rename-input') as HTMLInputElement;
    await fireEvent.input(input, { target: { value: '不要保存' } });
    await fireEvent.keyDown(input, { key: 'Escape' });
    expect(screen.queryByTestId('hp-rename-input')).toBeNull();
    expect(screen.getByText('周会')).toBeTruthy();
    expect(api.renameSession).toHaveBeenCalledTimes(1);
    expect(notify).not.toHaveBeenCalled();
  });

  it('删除：就地确认文案逐字；取消不删；确认后删除并改选下一场', async () => {
    const { api } = mount();
    await screen.findAllByTestId('hp-session');
    await fireEvent.click(screen.getAllByTestId('hp-session-menu')[0] as HTMLElement);
    await fireEvent.click(screen.getByTestId('hp-menu-delete'));
    expect(screen.getByTestId('hp-delete-confirm')).toHaveTextContent('删除这一场？原文、译文、总结都会删掉，不能恢复。');
    await fireEvent.click(screen.getByTestId('hp-delete-cancel'));
    expect(api.deleteSession).not.toHaveBeenCalled();
    expect(screen.queryByTestId('hp-delete-confirm')).toBeNull();

    await fireEvent.click(screen.getAllByTestId('hp-session-menu')[0] as HTMLElement);
    await fireEvent.click(screen.getByTestId('hp-menu-delete'));
    await fireEvent.click(screen.getByTestId('hp-delete-yes'));
    await waitFor(() => expect(api.deleteSession).toHaveBeenCalledWith(2));
    await waitFor(() => expect(screen.queryAllByTestId('hp-session')).toHaveLength(2));
    await waitFor(() => expect(api.getSession).toHaveBeenLastCalledWith(1));
  });

  it('后端以「还在记录」拒绝删除：行内提示「这场还在记录」并刷新列表与按钮态', async () => {
    const api = fakeApi([TODAY], { deleteSession: vi.fn(running) });
    mount({ api });
    await screen.findAllByTestId('hp-session');
    await fireEvent.click(screen.getAllByTestId('hp-session-menu')[0] as HTMLElement);
    await fireEvent.click(screen.getByTestId('hp-menu-delete'));
    await fireEvent.click(screen.getByTestId('hp-delete-yes'));
    expect(await screen.findByTestId('hp-row-notice')).toHaveTextContent('这场还在记录');
    await waitFor(() => expect(api.listSessions).toHaveBeenCalledTimes(2));
  });
});

describe('记录中那场（§3.7）', () => {
  it('左列写「正在记录」；行尾只留「停止记录」，删除置灰；右列显示已记分钟数并可停止', async () => {
    const { onToggleRecord } = mount({ recording: true, api: fakeApi([LIVE]) });
    await screen.findAllByTestId('hp-session');
    expect(screen.getByTestId('hp-live')).toHaveTextContent('正在记录');
    expect(screen.queryByTestId('hp-session-menu')).toBeNull();
    expect(screen.getByTestId('hp-stop')).toHaveTextContent('停止记录');
    const del = screen.getByTestId('hp-delete-disabled');
    expect(del).toBeDisabled();
    expect(del).toHaveAttribute('title', '先停止记录');
    expect(del).toHaveAttribute('aria-label', '先停止记录');
    // 行内只有一个可执行动作（停止记录），删除置灰；标题与时间行都不换行，防止窄宽下压成竖排。
    const row = screen.getByTestId('hp-session').closest('li') as HTMLElement;
    const enabled = [...row.querySelectorAll('button')].filter((b) => !b.hasAttribute('disabled') && b.dataset.testid !== 'hp-session');
    expect(enabled.map((b) => b.textContent?.trim())).toEqual(['停止记录']);
    expect(screen.getByTestId('hp-session-name')).toHaveClass('truncate');
    expect(screen.getByTestId('hp-session-time')).toHaveClass('whitespace-nowrap');
    expect(screen.getByTestId('hp-live')).toHaveClass('whitespace-nowrap');
    expect(await screen.findByTestId('hp-live-title')).toHaveTextContent(/正在记录 · 已记 \d+ 分钟/);
    expect(screen.queryByTestId('hp-export-open')).toBeNull();
    await fireEvent.click(screen.getByTestId('hp-stop'));
    expect(onToggleRecord).toHaveBeenCalledWith(false);
    await fireEvent.click(screen.getByTestId('hp-stop-detail'));
    expect(onToggleRecord).toHaveBeenCalledTimes(2);
  });

  it('记录中「清空全部记录」不可用并写「先停止记录」', async () => {
    mount({ recording: true, api: fakeApi([LIVE]) });
    await screen.findAllByTestId('hp-session');
    expect(screen.getByTestId('hp-clear-all')).toBeDisabled();
    expect(screen.getByTestId('hp-clear-all-live')).toHaveTextContent('先停止记录');
  });
});

describe('清空全部记录（§3.10）', () => {
  it('有场次即固定显示；确认含场次数与三个按钮；取消不删', async () => {
    mount();
    await screen.findAllByTestId('hp-session');
    await fireEvent.click(screen.getByTestId('hp-clear-all'));
    expect(screen.getByTestId('hp-clear-text')).toHaveTextContent('清空全部记录？共 4 场，原文、译文、总结都会删掉，不能恢复。');
    expect(screen.getByTestId('hp-clear-export')).toHaveTextContent('先导出再清空');
    expect(screen.getByTestId('hp-clear-yes')).toHaveTextContent('清空');
    expect(screen.getByTestId('hp-clear-cancel')).toHaveTextContent('取消');
    await fireEvent.click(screen.getByTestId('hp-clear-cancel'));
    expect(screen.queryByTestId('hp-clear-confirm')).toBeNull();
  });

  it('先导出再清空：写出全部文字后回到确认，不自动清空', async () => {
    const { api } = mount();
    await screen.findAllByTestId('hp-session');
    await fireEvent.click(screen.getByTestId('hp-clear-all'));
    (api.getSession as ReturnType<typeof vi.fn>).mockClear();
    await fireEvent.click(screen.getByTestId('hp-clear-export'));
    await waitFor(() => expect(saveAsFile).toHaveBeenCalledTimes(1));
    expect((api.getSession as ReturnType<typeof vi.fn>).mock.calls.map((c) => c[0])).toEqual([2, 1, 40, 70]);
    expect(api.clearHistory).not.toHaveBeenCalled();
    expect(screen.getByTestId('hp-clear-confirm')).toBeTruthy();
  });

  it('先导出再清空：每场总结并入 Markdown；无总结的场次不出现空总结段（N-1101）', async () => {
    saveAsFile.mockImplementation(() => true);
    const api = fakeApi([TODAY, YEST], {
      getSession: vi.fn((id: number) =>
        ok<SessionDetail>({
          ...detail(id),
          summary:
            id === TODAY.id
              ? summary([{ text: '今天这场敲定了路线图', src_utt_ids: [id * 10 + 1] }])
              : null,
        }),
      ),
    });
    mount({ api });
    await screen.findAllByTestId('hp-session');
    await fireEvent.click(screen.getByTestId('hp-clear-all'));
    await fireEvent.click(screen.getByTestId('hp-clear-export'));
    await waitFor(() => expect(saveAsFile).toHaveBeenCalledTimes(1));
    const [, content] = saveAsFile.mock.calls[0] as unknown as [string, string];
    expect(content).toContain('今天这场敲定了路线图');
    // 只有有总结的那场出现总结段；另一场不出现空标题
    expect(content.match(/## 会后总结/g)).toHaveLength(1);
    expect(api.clearHistory).not.toHaveBeenCalled();
  });

  it('确认清空后进入空库态；后端拒绝时提示并刷新计数与按钮态', async () => {
    const { api } = mount();
    await screen.findAllByTestId('hp-session');
    await fireEvent.click(screen.getByTestId('hp-clear-all'));
    await fireEvent.click(screen.getByTestId('hp-clear-yes'));
    await waitFor(() => expect(api.clearHistory).toHaveBeenCalled());
    expect(await screen.findByTestId('hp-empty')).toHaveTextContent('还没有记录');
    expect(screen.queryByTestId('hp-query')).toBeNull();
  });

  it('后端以「还在记录」拒绝清空：就地提示并刷新场次计数', async () => {
    const api = fakeApi([TODAY, YEST], { clearHistory: vi.fn(running) });
    mount({ api });
    await screen.findAllByTestId('hp-session');
    await fireEvent.click(screen.getByTestId('hp-clear-all'));
    await fireEvent.click(screen.getByTestId('hp-clear-yes'));
    expect(await screen.findByTestId('hp-clear-notice')).toHaveTextContent('这场还在记录');
    await waitFor(() => expect(api.listSessions).toHaveBeenCalledTimes(2));
  });
});

describe('占用空间与批量删除（票 78）', () => {
  it('字节格式化：0 B 与一位小数都来自真实字节，不粗估量级', () => {
    expect(formatBytes(0)).toBe('0 B');
    expect(formatBytes(999)).toBe('999 B');
    expect(formatBytes(1024)).toBe('1 KB');
    expect(formatBytes(1536)).toBe('1.5 KB');
    expect(formatBytes(10 * 1024 * 1024 + 300 * 1024)).toBe('10.3 MB');
    expect(formatBytes(1024 ** 3)).toBe('1 GB');
    expect(formatBytes(Number.NaN)).toBe('0 B');
  });

  it('页顶显示占用与口径；占用来自 history_disk_usage', async () => {
    const api = fakeApi(ALL, { historyDiskUsage: vi.fn(() => ok(1536)) });
    mount({ api });
    await screen.findAllByTestId('hp-session');
    await waitFor(() => expect(screen.getByTestId('hp-usage')).toHaveTextContent('占用 1.5 KB · 只算记录文字，不含音频'));
    expect(api.historyDiskUsage).toHaveBeenCalled();
  });

  it('空历史显示「占用 0 B」，不是错误或空白', async () => {
    mount({ api: fakeApi([], { historyDiskUsage: vi.fn(() => ok(4096)) }) });
    expect(await screen.findByTestId('hp-empty-usage')).toHaveTextContent('占用 0 B · 只算记录文字，不含音频');
  });

  // N-1284：占用查询失败不能显示 0 B（违反「显示=真值」）。首次失败时没有旧值可说，只提示读不到。
  it('占用查询首次就失败：显示「占用暂时读不到」，不是 0 B', async () => {
    const api = fakeApi(ALL, { historyDiskUsage: vi.fn(() => Promise.reject(new Error('ipc'))) });
    mount({ api });
    await screen.findAllByTestId('hp-session');
    await waitFor(() => expect(screen.getByTestId('hp-usage')).toHaveTextContent('占用暂时读不到'));
    expect(screen.getByTestId('hp-usage')).not.toHaveTextContent('0 B');
  });

  it('占用查询中途失败：保留上一次真值并标注读不到最新，不显示 0 B；下一次刷新恢复真值', async () => {
    const usageMock = vi
      .fn()
      .mockResolvedValueOnce(ok(1536))
      .mockRejectedValueOnce(new Error('ipc'))
      .mockResolvedValueOnce(ok(2048));
    const api = fakeApi(ALL, { historyDiskUsage: usageMock });
    const onToggleRecord = vi.fn();
    const props = { recording: false, onToggleRecord, notify: vi.fn(), api, now: () => NOW };
    const r = render(HistoryPage, { props: props as never });
    await screen.findAllByTestId('hp-session');
    await waitFor(() => expect(screen.getByTestId('hp-usage')).toHaveTextContent('占用 1.5 KB · 只算记录文字，不含音频'));

    // 记录开关变化会触发一次真实刷新；这次 IPC 拒绝。
    await r.rerender({ ...props, recording: true } as never);
    await waitFor(() => expect(screen.getByTestId('hp-usage')).toHaveTextContent('占用 1.5 KB · 暂时读不到最新'));
    expect(screen.getByTestId('hp-usage')).not.toHaveTextContent('0 B');

    // 再刷一次成功：回到新的真值，失败提示消失。
    await r.rerender({ ...props, recording: false } as never);
    await waitFor(() => expect(screen.getByTestId('hp-usage')).toHaveTextContent('占用 2 KB · 只算记录文字，不含音频'));
    expect(usageMock).toHaveBeenCalledTimes(3);
  });

  it('批量删除：勾选 → 确认含场次数与不可恢复 → 删除后列表与占用同时刷新', async () => {
    const deleted = new Set<number>();
    const api = fakeApi(ALL, {
      listSessions: vi.fn(() => ok(ALL.filter((s) => !deleted.has(s.id)))),
      deleteSession: vi.fn((id: number) => {
        deleted.add(id);
        return ok(null);
      }),
    });
    mount({ api });
    await screen.findAllByTestId('hp-session');
    const boxes = screen.getAllByTestId('hp-select');
    expect(boxes).toHaveLength(3); // 「更早」默认只展开最近一月
    await fireEvent.click(boxes[0] as HTMLElement);
    await fireEvent.click(boxes[1] as HTMLElement);
    expect(screen.getByTestId('hp-batch-count')).toHaveTextContent('已选 2 场');

    await fireEvent.click(screen.getByTestId('hp-batch-delete'));
    expect(screen.getByTestId('hp-batch-text')).toHaveTextContent('删除 2 场？原文、译文、总结都会删掉，不能恢复。');
    await fireEvent.click(screen.getByTestId('hp-batch-cancel'));
    expect(api.deleteSession).not.toHaveBeenCalled();

    const usageCalls = (api.historyDiskUsage as ReturnType<typeof vi.fn>).mock.calls.length;
    const listCalls = (api.listSessions as ReturnType<typeof vi.fn>).mock.calls.length;
    await fireEvent.click(screen.getByTestId('hp-batch-delete'));
    await fireEvent.click(screen.getByTestId('hp-batch-yes'));
    await waitFor(() => expect(api.deleteSession).toHaveBeenCalledTimes(2));
    expect((api.deleteSession as ReturnType<typeof vi.fn>).mock.calls.map((c) => c[0])).toEqual([2, 1]);
    await waitFor(() => expect((api.listSessions as ReturnType<typeof vi.fn>).mock.calls.length).toBeGreaterThan(listCalls));
    await waitFor(() =>
      expect((api.historyDiskUsage as ReturnType<typeof vi.fn>).mock.calls.length).toBeGreaterThan(usageCalls),
    );
    await waitFor(() => expect(screen.queryAllByTestId('hp-session')).toHaveLength(1));
    expect(screen.queryByTestId('hp-batch-bar')).toBeNull();
  });

  it('记录中的场次没有勾选框（变异：给它勾选框必须变红）', async () => {
    mount({ recording: true, api: fakeApi([TODAY, LIVE]) });
    await screen.findAllByTestId('hp-session');
    const liveRow = screen.getByTestId('hp-live').closest('li') as HTMLElement;
    expect(liveRow.querySelector('[data-testid="hp-select"]')).toBeNull();
    expect(screen.getAllByTestId('hp-select')).toHaveLength(1);
  });

  it('批量删除中途被「还在记录」拒绝：停止并提示，已删的保持删除', async () => {
    const api = fakeApi(ALL, {
      deleteSession: vi.fn((id: number) => (id === 2 ? ok(null) : running())),
    });
    mount({ api });
    await screen.findAllByTestId('hp-session');
    const boxes = screen.getAllByTestId('hp-select');
    await fireEvent.click(boxes[0] as HTMLElement);
    await fireEvent.click(boxes[1] as HTMLElement);
    await fireEvent.click(screen.getByTestId('hp-batch-delete'));
    await fireEvent.click(screen.getByTestId('hp-batch-yes'));
    expect(await screen.findByTestId('hp-batch-notice')).toHaveTextContent('这场还在记录');
    expect((api.deleteSession as ReturnType<typeof vi.fn>).mock.calls.map((c) => c[0])).toEqual([2, 1]);
  });
});

describe('删除后回收（票 82）', () => {
  const deleteFirst = async () => {
    await fireEvent.click(screen.getAllByTestId('hp-session-menu')[0] as HTMLElement);
    await fireEvent.click(screen.getByTestId('hp-menu-delete'));
    await fireEvent.click(screen.getByTestId('hp-delete-yes'));
  };

  it('单场删除：回收期间显示「正在回收…」（不是旧数字/0），完成后显示新占用', async () => {
    const g = gate<Awaited<ReturnType<HistoryApi['scrubHistory']>>>();
    let usageCalls = 0;
    const api = fakeApi(ALL, {
      scrubHistory: vi.fn(() => g.promise),
      historyDiskUsage: vi.fn(() => ok(++usageCalls === 1 ? 1536 : 800)),
    });
    mount({ api });
    await screen.findAllByTestId('hp-session');
    await waitFor(() => expect(screen.getByTestId('hp-usage')).toHaveTextContent('占用 1.5 KB · 只算记录文字，不含音频'));
    await deleteFirst();
    await waitFor(() => expect(api.scrubHistory).toHaveBeenCalledTimes(1));
    const line = screen.getByTestId('hp-usage');
    expect(line).toHaveTextContent('正在回收…');
    expect(line).not.toHaveTextContent('1.5 KB');
    expect(line).not.toHaveTextContent('0 B');
    g.resolve({ status: 'ok', data: null });
    await waitFor(() => expect(screen.getByTestId('hp-usage')).toHaveTextContent('占用 800 B · 只算记录文字，不含音频'));
    expect(api.scrubHistory).toHaveBeenCalledTimes(1);
  });

  it('回收失败：就地提示且占用回到真实值，不卡在「正在回收…」', async () => {
    const api = fakeApi(ALL, { scrubHistory: vi.fn(running) });
    mount({ api });
    await screen.findAllByTestId('hp-session');
    await deleteFirst();
    expect(await screen.findByTestId('hp-usage-notice')).toHaveTextContent('回收没成功，占用暂时没有变小；删除已经生效。');
    expect(screen.getByTestId('hp-usage')).toHaveTextContent('占用 1.5 KB · 只算记录文字，不含音频');
    expect(screen.getByTestId('hp-usage')).not.toHaveTextContent('正在回收…');
  });

  it('批量删除触发同一回收出口', async () => {
    const deleted = new Set<number>();
    const api = fakeApi(ALL, {
      listSessions: vi.fn(() => ok(ALL.filter((s) => !deleted.has(s.id)))),
      deleteSession: vi.fn((id: number) => {
        deleted.add(id);
        return ok(null);
      }),
    });
    mount({ api });
    await screen.findAllByTestId('hp-session');
    const boxes = screen.getAllByTestId('hp-select');
    await fireEvent.click(boxes[0] as HTMLElement);
    await fireEvent.click(boxes[1] as HTMLElement);
    await fireEvent.click(screen.getByTestId('hp-batch-delete'));
    await fireEvent.click(screen.getByTestId('hp-batch-yes'));
    await waitFor(() => expect(api.scrubHistory).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(screen.getByTestId('hp-usage')).toHaveTextContent('占用 1.5 KB · 只算记录文字，不含音频'));
  });

  it('删掉最后一场后回收期间仍显示「占用 0 B」，不出现「正在回收…」卡死', async () => {
    const g = gate<Awaited<ReturnType<HistoryApi['scrubHistory']>>>();
    const api = fakeApi([TODAY], { scrubHistory: vi.fn(() => g.promise) });
    mount({ api });
    await screen.findAllByTestId('hp-session');
    await deleteFirst();
    await waitFor(() => expect(api.scrubHistory).toHaveBeenCalledTimes(1));
    expect(screen.getByTestId('hp-empty-usage')).toHaveTextContent('占用 0 B · 只算记录文字，不含音频');
    expect(screen.queryByText('正在回收…')).toBeNull();
    g.resolve({ status: 'ok', data: null });
    await waitFor(() => expect(screen.queryByTestId('hp-empty')).toBeTruthy());
  });
});

describe('空库态（§3.11）', () => {
  it('「还没有记录」+「开始记录」+ 隐私句；不显示搜索与清空', async () => {
    const { onToggleRecord } = mount({ api: fakeApi([]) });
    const empty = await screen.findByTestId('hp-empty');
    expect(empty).toHaveTextContent('还没有记录');
    expect(screen.getByTestId('hp-empty-privacy')).toHaveTextContent('录音和声音默认不上云，生成总结时只发文字');
    expect(screen.queryByTestId('hp-query')).toBeNull();
    expect(screen.queryByTestId('hp-clear-all')).toBeNull();
    await fireEvent.click(screen.getByTestId('hp-start'));
    expect(onToggleRecord).toHaveBeenCalledWith(true);
  });

  // 票 20：空库态恢复纵向堆叠（图标 → 标题 → 说明 → 独立按钮），不挤成一行。
  it('说明与开始按钮在纵向栈里，不再横排成一行', async () => {
    mount({ api: fakeApi([]) });
    const stack = await screen.findByTestId('hp-empty-stack');
    expect(stack.className).toContain('flex-col');
    expect(stack).toContainElement(screen.getByTestId('hp-empty-privacy'));
    expect(stack).toContainElement(screen.getByTestId('hp-empty-usage'));
    expect(stack).toContainElement(screen.getByTestId('hp-start'));
  });
});

describe('会后总结（§3.6 / §3.8）', () => {
  const withSummary = (id: number) =>
    ok<SessionDetail>({
      ...detail(id),
      summary: summary([
        { text: '先确认了季度目标', src_utt_ids: [id * 10 + 1] },
        { text: '收入与确认口径都已敲定', src_utt_ids: [id * 10 + 2, id * 10 + 1] },
      ]),
    });

  it('默认展示整篇总结（不是原文）：出处「HH:MM · 发言人 N / 我」，多句跨发言人加「等 N 句」，点击跳原文', async () => {
    const api = fakeApi([{ ...TODAY, has_summary: true }], { getSession: vi.fn((id: number) => withSummary(id)) });
    mount({ api });
    await screen.findAllByTestId('hp-session');
    expect(await screen.findByTestId('hp-summary-title')).toHaveTextContent('会后总结');
    expect(screen.getByTestId('hp-summary-body')).toHaveTextContent('先确认了季度目标');
    expect(screen.getByTestId('hp-summary-body')).toHaveTextContent('收入与确认口径都已敲定');
    // 默认不展开原文
    expect(screen.queryAllByTestId('hist-row')).toHaveLength(0);
    const origins = screen.getAllByTestId('hp-origin');
    expect(origins[0]).toHaveTextContent('10:02 · 发言人 1');
    // 第二段引用了 21（旁听）与 22（发言）：取最早一句 21，跨发言人加「等 2 句」
    expect(origins[1]).toHaveTextContent('发言人 1 等 2 句');
    await fireEvent.click(origins[1] as HTMLElement);
    await waitFor(() => expect(document.querySelector('[data-focus="true"]')?.id).toBe('hist-line-21'));
    expect(screen.getByTestId('hp-transcript-toggle')).toHaveTextContent('收起原文');
    expect(screen.getByTestId('hp-session-summary-status')).toHaveTextContent('已总结');
  });

  it('没有会后总结但有及时总结条目：先只读展示条目（带出处、可跳原文）并给「生成一整篇」', async () => {
    const items: MinutesItemDto[] = [
      { id: 1, kind: 'point', text: '及时条目：路线图下月定', state: 'open', src_seg_ids: [21], at_ms: TODAY.started_at + 5000, speaker_id: 11, pinned: false, user_edited: false },
    ];
    const api = fakeApi([TODAY], { getMinutes: vi.fn(() => ok({ items })) });
    mount({ api });
    await screen.findAllByTestId('hp-session');
    expect(await screen.findByTestId('hp-timely')).toHaveTextContent('及时条目：路线图下月定');
    expect(screen.getByTestId('hp-timely').querySelector('[data-testid="hp-origin"]')).toHaveTextContent('10:02 · 发言人 1');
    expect(screen.getByTestId('hp-summary-generate-one')).toHaveTextContent('生成一整篇');
    expect(screen.queryByTestId('hp-summary-empty')).toBeNull();
    await fireEvent.click(screen.getByTestId('hp-origin'));
    await waitFor(() => expect(document.querySelector('[data-focus="true"]')?.id).toBe('hist-line-21'));
  });

  it('完全没有总结：「还没有总结」+「生成总结」+ 隐私句，不是空库文案', async () => {
    mount();
    await screen.findAllByTestId('hp-session');
    expect(await screen.findByTestId('hp-summary-empty')).toHaveTextContent('还没有总结');
    expect(screen.getByTestId('hp-summary-generate')).toHaveTextContent('生成总结');
    expect(screen.getByTestId('hp-summary-privacy')).toHaveTextContent('录音和声音默认不上云，生成总结时只发文字');
    expect(screen.queryByText('还没有记录')).toBeNull();
  });

  it('生成面板就地展开：告知句、占位、提交按钮；没有总结不出现「重新生成会替换」', async () => {
    mount();
    await screen.findAllByTestId('hp-session');
    await fireEvent.click(await screen.findByTestId('hp-summary-generate'));
    expect(screen.getByTestId('hp-generate-notice')).toHaveTextContent('这场文字将发给 OpenAI 兼容');
    expect(screen.getByTestId('hp-generate-prompt')).toHaveAttribute('placeholder', '想让总结侧重什么？');
    expect(screen.getByTestId('hp-generate-submit')).toHaveTextContent('发给 OpenAI 兼容 生成');
    expect(screen.queryByTestId('hp-generate-replace')).toBeNull();
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('重新生成：有旧总结时多一行替换提示；生成中按钮「生成中」不可点，旧总结保持；成功后静默替换', async () => {
    let resolve!: (v: { status: 'ok'; data: SessionSummaryDto }) => void;
    const pending = new Promise<{ status: 'ok'; data: SessionSummaryDto }>((r) => (resolve = r));
    const api = fakeApi([{ ...TODAY, has_summary: true }], {
      getSession: vi.fn((id: number) => withSummary(id)),
      generateSummary: vi.fn(() => pending),
    });
    mount({ api });
    await screen.findAllByTestId('hp-session');
    const regen = await screen.findByTestId('hp-summary-regenerate');
    expect(regen.className).toContain('border-[var(--line-strong)]');
    await fireEvent.click(regen);
    expect(screen.getByTestId('hp-generate-replace')).toHaveTextContent('重新生成会替换现在的总结');
    await fireEvent.input(screen.getByTestId('hp-generate-prompt'), { target: { value: '侧重风险' } });
    await fireEvent.click(screen.getByTestId('hp-generate-submit'));
    expect(screen.getByTestId('hp-generate-submit')).toHaveTextContent('生成中');
    expect(screen.getByTestId('hp-generate-submit')).toBeDisabled();
    expect(screen.getByTestId('hp-summary-body')).toHaveTextContent('先确认了季度目标');
    resolve({ status: 'ok', data: summary([{ text: '新的总结正文', src_utt_ids: [21] }]) });
    await waitFor(() => expect(screen.getByTestId('hp-summary-body')).toHaveTextContent('新的总结正文'));
    expect(api.generateSummary).toHaveBeenCalledWith(2, '侧重风险');
    expect(screen.queryByTestId('hp-generate-panel')).toBeNull();
  });

  it('生成失败：保留旧总结，卡内就地给「总结没生成出来 · 重试」，重试用同一提示词', async () => {
    const failing = vi.fn(() => Promise.resolve({ status: 'error' as const, error: { code: 'E_INTERNAL', user_message: '失败', buttons: [], retryable: true, detail: 'summary_failed' } satisfies AppErrorDto }));
    const api = fakeApi([{ ...TODAY, has_summary: true }], {
      getSession: vi.fn((id: number) => withSummary(id)),
      generateSummary: failing,
    });
    mount({ api });
    await screen.findAllByTestId('hp-session');
    await fireEvent.click(await screen.findByTestId('hp-summary-regenerate'));
    await fireEvent.input(screen.getByTestId('hp-generate-prompt'), { target: { value: '侧重待办' } });
    await fireEvent.click(screen.getByTestId('hp-generate-submit'));
    expect(await screen.findByTestId('hp-generate-failed')).toHaveTextContent('总结没生成出来');
    expect(screen.getByTestId('hp-summary-body')).toHaveTextContent('先确认了季度目标');
    const retry = screen.getByTestId('hp-generate-retry');
    expect(retry.className).toContain('border-[var(--line-strong)]');
    await fireEvent.click(retry);
    await waitFor(() => expect(failing).toHaveBeenCalledTimes(2));
    expect(failing).toHaveBeenLastCalledWith(2, '侧重待办');
  });
});

describe('复制及时总结（§3.6 / 票 15）', () => {
  const items: MinutesItemDto[] = [
    { id: 1, kind: 'point', text: '及时条目：路线图下月定', state: 'open', src_seg_ids: [21], at_ms: TODAY.started_at + 5000, speaker_id: 11, pinned: false, user_edited: false },
    { id: 2, kind: 'todo', text: '补发会议材料', state: 'done', src_seg_ids: [23], at_ms: TODAY.started_at + 9000, speaker_id: 12, pinned: false, user_edited: false },
  ];
  const copyError = (detail: string) =>
    Promise.resolve({
      status: 'error' as const,
      error: { code: 'E_INTERNAL', user_message: '失败', buttons: [], retryable: true, detail } satisfies AppErrorDto,
    });

  it('成功文案按实际写入的表示选择：有富文本与纯文本 / 只有纯文本 / 只有富文本', () => {
    expect(copySuccessText({ html: true, rtfd: true, text: true })).toBe('已复制（富文本与 Markdown）');
    expect(copySuccessText({ html: false, rtfd: true, text: true })).toBe('已复制（富文本与 Markdown）');
    expect(copySuccessText({ html: false, rtfd: false, text: true })).toBe('已复制（Markdown）');
    expect(copySuccessText({ html: true, rtfd: false, text: false })).toBe('已复制（富文本）');
  });

  it('只有右列在展示及时条目时给「复制及时总结」；没有条目、或已有会后总结时不给', async () => {
    mount();
    await screen.findAllByTestId('hp-session');
    expect(await screen.findByTestId('hp-summary-empty')).toBeTruthy();
    expect(screen.queryByTestId('hp-summary-copy')).toBeNull();

    cleanup();
    const api = fakeApi([TODAY], { getMinutes: vi.fn(() => ok({ items })) });
    mount({ api });
    await screen.findAllByTestId('hp-session');
    expect(await screen.findByTestId('hp-timely')).toHaveTextContent('及时条目：路线图下月定');
    expect(screen.getByTestId('hp-summary-copy')).toHaveTextContent('复制及时总结');

    cleanup();
    const withSummary = fakeApi([{ ...TODAY, has_summary: true }], {
      getSession: vi.fn((id: number) => ok<SessionDetail>({ ...detail(id), summary: summary([{ text: '会后总结正文', src_utt_ids: [21] }]) })),
    });
    mount({ api: withSummary });
    await screen.findAllByTestId('hp-session');
    expect(await screen.findByTestId('hp-summary-body')).toHaveTextContent('会后总结正文');
    expect(screen.queryByTestId('hp-summary-copy')).toBeNull();
  });

  it('点击后按钮「复制中…」且禁用；成功后按钮旁就地给成功提示，按钮恢复', async () => {
    const g = gate<{ status: 'ok'; data: { html: boolean; rtfd: boolean; text: boolean } }>();
    const api = fakeApi([TODAY], {
      getMinutes: vi.fn(() => ok({ items })),
      minutesCopy: vi.fn(() => g.promise),
    });
    mount({ api });
    await screen.findAllByTestId('hp-session');
    await fireEvent.click(await screen.findByTestId('hp-summary-copy'));
    expect(api.minutesCopy).toHaveBeenCalledWith(2);
    expect(screen.getByTestId('hp-summary-copy')).toHaveTextContent('复制中…');
    expect(screen.getByTestId('hp-summary-copy')).toBeDisabled();
    g.resolve({ status: 'ok', data: { html: true, rtfd: true, text: true } });
    expect(await screen.findByTestId('hp-copy-notice')).toHaveTextContent('已复制（富文本与 Markdown）');
    expect(screen.getByTestId('hp-copy-notice')).toHaveAttribute('data-failed', 'false');
    expect(screen.getByTestId('hp-summary-copy')).not.toBeDisabled();
    expect(screen.getByTestId('hp-summary-copy')).toHaveTextContent('复制及时总结');
  });

  it('成功提示 10 秒后自动收起；收起前离开页面不报错', async () => {
    const api = fakeApi([TODAY], {
      getMinutes: vi.fn(() => ok({ items })),
      minutesCopy: vi.fn(() => ok({ html: true, rtfd: true, text: true })),
    });
    const { unmount } = mount({ api });
    await screen.findAllByTestId('hp-session');
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      await fireEvent.click(await screen.findByTestId('hp-summary-copy'));
      expect(await screen.findByTestId('hp-copy-notice')).toHaveTextContent('已复制（富文本与 Markdown）');
      vi.advanceTimersByTime(9_000);
      expect(screen.getByTestId('hp-copy-notice')).toBeTruthy();
      vi.advanceTimersByTime(1_000);
      await waitFor(() => expect(screen.queryByTestId('hp-copy-notice')).toBeNull());
    } finally {
      vi.useRealTimers();
    }

    // 再复制一次后立刻卸载：onDestroy 清计时器，之后推进时间不应触碰已销毁组件。
    await fireEvent.click(screen.getByTestId('hp-summary-copy'));
    expect(await screen.findByTestId('hp-copy-notice')).toBeTruthy();
    unmount();
    vi.useFakeTimers();
    try {
      vi.advanceTimersByTime(10_000);
    } finally {
      vi.useRealTimers();
    }
  });

  it('条目已空：就地写「没有及时总结可复制」，不给重试', async () => {
    const api = fakeApi([TODAY], {
      getMinutes: vi.fn(() => ok({ items })),
      minutesCopy: vi.fn(() => copyError('invalid:no_minutes')),
    });
    mount({ api });
    await screen.findAllByTestId('hp-session');
    await fireEvent.click(await screen.findByTestId('hp-summary-copy'));
    expect(await screen.findByTestId('hp-copy-notice')).toHaveTextContent('没有及时总结可复制');
    expect(screen.getByTestId('hp-copy-notice')).toHaveAttribute('data-failed', 'false');
    expect(screen.queryByTestId('hp-copy-retry')).toBeNull();
  });

  it('一个表示都没写进去：就地写「没复制出来，再试一次」+「重试」；重试成功换成成功提示；切场收起', async () => {
    const copy = vi
      .fn()
      .mockImplementationOnce(() => copyError('copy_failed'))
      .mockImplementationOnce(() => ok({ html: true, rtfd: false, text: true }));
    const api = fakeApi([TODAY, YEST], { getMinutes: vi.fn(() => ok({ items })), minutesCopy: copy });
    mount({ api });
    await screen.findAllByTestId('hp-session');
    await fireEvent.click(await screen.findByTestId('hp-summary-copy'));
    expect(await screen.findByTestId('hp-copy-notice')).toHaveTextContent('没复制出来，再试一次');
    expect(screen.getByTestId('hp-copy-notice')).toHaveAttribute('data-failed', 'true');
    await fireEvent.click(screen.getByTestId('hp-copy-retry'));
    await waitFor(() => expect(screen.getByTestId('hp-copy-notice')).toHaveTextContent('已复制（富文本与 Markdown）'));
    expect(copy).toHaveBeenCalledTimes(2);
    expect(screen.queryByTestId('hp-copy-retry')).toBeNull();

    const other = screen.getAllByTestId('hp-session').find((r) => r.getAttribute('data-record-id') === '1');
    expect(other).toBeTruthy();
    await fireEvent.click(other as HTMLElement);
    await waitFor(() => expect(screen.queryByTestId('hp-copy-notice')).toBeNull());
  });
});

describe('查看原文只读（§3.6）', () => {
  it('展开后是只读逐句：说话人、原文、译文；失败句写「这句没翻成」；没有编辑/改归属/单句删除', async () => {
    const base = detail(2);
    const api = fakeApi([TODAY], {
      getSession: vi.fn(() =>
        ok<SessionDetail>({
          ...base,
          lines: [
            { ...base.lines[0]!, translated: null, raw: 'Revenue is up twelve percent' },
            base.lines[1]!,
          ],
        }),
      ),
    });
    mount({ api });
    await screen.findAllByTestId('hp-session');
    await fireEvent.click(await screen.findByTestId('hp-transcript-toggle'));
    expect(screen.getByTestId('hist-failed')).toHaveTextContent('这句没翻成');
    expect(screen.getAllByTestId('hist-raw')[0]).toHaveTextContent('Revenue is up twelve percent');
    expect(screen.queryByTestId('hist-edit-input')).toBeNull();
    expect(screen.queryByTestId('hist-speaker-btn')).toBeNull();
    expect(screen.queryByTestId('hp-export-copy')).toBeNull();
    expect(screen.queryByText('复制')).toBeNull();
  });
});

describe('导出（§3.9）', () => {
  const withSummary = (id: number) => ok<SessionDetail>({ ...detail(id), summary: summary([{ text: '本场结论', src_utt_ids: [id * 10 + 1] }]) });

  async function openMenu() {
    await screen.findAllByTestId('hp-session');
    await fireEvent.click(await screen.findByTestId('hp-export-open'));
    return screen.getByTestId('export-menu');
  }

  it('默认层只有「这场 · Markdown · 含总结」（标「默认」）与「更多」；更多里是 TXT / SRT / 当天全部，SRT 附说明', async () => {
    mount({ api: fakeApi([{ ...TODAY, has_summary: true }], { getSession: vi.fn((id: number) => withSummary(id)) }) });
    await openMenu();
    expect(screen.getByTestId('export-default')).toHaveTextContent('这场 · Markdown · 含总结');
    expect(screen.getByTestId('export-default-badge')).toHaveTextContent('默认');
    expect(screen.getByTestId('export-more')).toHaveTextContent('更多');
    expect(screen.queryByTestId('export-txt')).toBeNull();
    expect(screen.queryByTestId('export-srt')).toBeNull();
    expect(screen.queryByTestId('export-day')).toBeNull();
    await fireEvent.click(screen.getByTestId('export-more'));
    expect(screen.getByTestId('export-txt')).toHaveTextContent('这场 · TXT');
    expect(screen.getByTestId('export-srt')).toHaveTextContent('这场 · 字幕（SRT）');
    expect(screen.getByTestId('export-srt-note')).toHaveTextContent('只含译文和时间');
    expect(screen.getByTestId('export-day')).toHaveTextContent('当天全部 · Markdown');
  });

  it('默认项导出 Markdown 含总结；SRT 只含译文和时间；文件名按数据.md', async () => {
    saveAsFile.mockImplementation(() => true);
    mount({ api: fakeApi([{ ...TODAY, has_summary: true }], { getSession: vi.fn((id: number) => withSummary(id)) }) });
    await openMenu();
    await fireEvent.click(screen.getByTestId('export-default'));
    await waitFor(() => expect(saveAsFile).toHaveBeenCalledTimes(1));
    const [name, content] = saveAsFile.mock.calls[0] as unknown as [string, string];
    expect(name).toBe('同传箱_2026-11-06_11月6日 10 02 的会议.md');
    expect(content).toContain('本场结论');
    expect(content).toContain('收入增长了百分之十二');

    await fireEvent.click(screen.getByTestId('hp-export-open'));
    await fireEvent.click(screen.getByTestId('export-more'));
    await fireEvent.click(screen.getByTestId('export-srt'));
    await waitFor(() => expect(saveAsFile).toHaveBeenCalledTimes(2));
    const [srtName, srt] = saveAsFile.mock.calls[1] as unknown as [string, string];
    expect(srtName).toMatch(/\.srt$/);
    expect(srt).toContain('收入增长了百分之十二');
    expect(srt).not.toContain('Revenue is up twelve percent');
    expect(srt).not.toContain('发言人');
  });

  it('当天全部 Markdown 合并当天各场；导出中就地显示「导出中」；失败给「没导出来，再试一次」与「重试」', async () => {
    saveAsFile.mockImplementation(() => false);
    const api = fakeApi([{ ...TODAY, has_summary: true }, YEST, SEP, AUG], { getSession: vi.fn((id: number) => withSummary(id)) });
    mount({ api });
    await openMenu();
    await fireEvent.click(screen.getByTestId('export-more'));
    await fireEvent.click(screen.getByTestId('export-day'));
    expect(await screen.findByTestId('export-failed')).toHaveTextContent('没导出来，再试一次');
    expect(screen.getByTestId('export-retry')).toHaveTextContent('重试');
    const [name, content] = saveAsFile.mock.calls[0] as unknown as [string, string];
    expect(name).toBe('同传箱_2026-11-06_当天全部.md');
    // 当天只有 TODAY（YEST 是昨天、SEP/AUG 更早）
    expect(content).toContain('本场结论');
    expect(api.getSession).not.toHaveBeenCalledWith(1);
    expect(api.getSession).not.toHaveBeenCalledWith(40);

    saveAsFile.mockImplementation(() => true);
    await fireEvent.click(screen.getByTestId('export-retry'));
    await waitFor(() => expect(saveAsFile).toHaveBeenCalledTimes(2));
    expect(screen.queryByTestId('export-failed')).toBeNull();
  });

  it('导出进行中就地显示「导出中」，导出完就收起（不弹窗、不弹成功提示）', async () => {
    let release!: () => void;
    const gate = new Promise<void>((r) => {
      release = r;
    });
    let calls = 0;
    const api = fakeApi([{ ...TODAY, has_summary: true }, YEST, SEP, AUG], {
      getSession: vi.fn(async (id: number) => {
        calls += 1;
        if (calls > 1) await gate;
        return ok<SessionDetail>({ ...detail(id), summary: summary([{ text: '本场结论', src_utt_ids: [id * 10 + 1] }]) });
      }),
    });
    mount({ api });
    await openMenu();
    await fireEvent.click(screen.getByTestId('export-more'));
    await fireEvent.click(screen.getByTestId('export-day'));
    expect(await screen.findByTestId('export-busy')).toHaveTextContent('导出中');
    expect(saveAsFile).not.toHaveBeenCalled();
    release();
    await waitFor(() => expect(screen.queryByTestId('export-busy')).toBeNull());
    await waitFor(() => expect(saveAsFile).toHaveBeenCalledTimes(1));
    expect(screen.queryByTestId('export-failed')).toBeNull();
  });
});

describe('记录中那场右列（§3.7 / 票 54 验收 5）', () => {
  it('只有「正在记录 · 已记 N 分钟」与实时逐句；没有总结与导出；停止后（普通场次）恢复总结与导出', async () => {
    mount({ recording: true, api: fakeApi([LIVE]) });
    await screen.findAllByTestId('hp-session');
    expect(await screen.findByTestId('hp-live-title')).toHaveTextContent(/正在记录 · 已记 \d+ 分钟/);
    expect(screen.queryByTestId('hp-summary')).toBeNull();
    expect(screen.queryByTestId('hp-summary-title')).toBeNull();
    expect(screen.queryByTestId('hp-export-open')).toBeNull();
    await waitFor(() => expect(screen.getAllByTestId('hist-row').length).toBeGreaterThan(0));
  });
});

describe('纯函数回归', () => {
  it('默认导出名、标记与命中统计', () => {
    expect(defaultExportName(at(0, 10, 2), 'md')).toBe('同传箱-2026-11-06-10-02.md');
    const lines = [
      { id: 1, ts: 1, chain: 'listen' as const, speaker: 'a', raw: 'x', translated: 'x', edited: true },
      { id: 2, ts: 2, chain: 'listen' as const, speaker: 'a', raw: 'y', translated: 'y', cancelled: true },
      { id: 3, ts: 3, chain: 'listen' as const, speaker: 'a', raw: 'z', translated: 'z', cancelled: true, undone: true },
      { id: 4, ts: 4, chain: 'speak' as const, speaker: '我', raw: 'w', translated: 'w', send_failed: true },
    ];
    expect(lines.map((l) => lineMarks(l))).toEqual([['edited'], ['cancelled'], ['undone'], ['send_failed']]);
    expect(hitSummary([{ session_id: 1 }, { session_id: 1 }, { session_id: 2 }])).toEqual({ sessions: 2, lines: 3 });
  });

  it('SRT：取消的发言不进字幕', () => {
    const srt = transcriptToSrt(
      [
        { id: 1, ts: 1000, chain: 'listen', speaker: '对方 A', raw: 'hi', translated: '你好' },
        { id: 2, ts: 5000, chain: 'listen', speaker: '对方 A', raw: 'bye', translated: '再见', cancelled: true },
      ],
      { includeRaw: false, sessionStartMs: 0 },
    );
    expect(srt).toContain('你好');
    expect(srt).not.toContain('再见');
  });

  it('历史页不再有「对话｜纪要」标签；路由 focus 按 id 选中那一场', async () => {
    cleanup();
    const api = fakeApi();
    render(HistoryView, { props: { recording: false, onToggleRecord: vi.fn(), api, now: () => NOW, focus: { session: 1, utt: 0 } } });
    expect(screen.queryByTestId('segmented-minutes')).toBeNull();
    await waitFor(() => expect(api.getSession).toHaveBeenCalledWith(1));
    const rows = await screen.findAllByTestId('hp-session');
    const picked = rows.find((r) => r.getAttribute('data-record-id') === '1');
    expect(picked).toHaveAttribute('aria-current', 'true');
  });
});

describe('说话人配色受配置约束（subtitle.speaker_colors）', () => {
  it('配置 off 时说话人色块不出彩色，只留字母', async () => {
    (invoke as unknown as ReturnType<typeof vi.fn>).mockImplementation(async (cmd: string) =>
      cmd === 'get_config' ? { subtitle: { speaker_colors: 'off' } } : null,
    );
    mount();
    await screen.findAllByTestId('hp-session');
    await fireEvent.click(await screen.findByTestId('hp-transcript-toggle'));
    const badges = await screen.findAllByTestId('speaker-badge');
    expect(badges.length).toBeGreaterThan(0);
    await waitFor(() => {
      for (const b of badges) {
        expect((b as HTMLElement).style.backgroundColor).toBe('');
        expect((b as HTMLElement).style.border).toContain('1px solid');
      }
    });
    for (const b of badges) expect((b as HTMLElement).textContent?.trim()).not.toBe('');
  });
});

describe('方案标注（票 17：混源逐句各标各的）', () => {
  const mixed: SessionSummary = { ...TODAY, local_count: 2, cloud_count: 1 };

  it('列表短标：全本地/全云端/混源各自可辨，旧记录缺计数按本地', () => {
    expect(sessionScheme(mixed)).toBe('mixed');
    expect(schemeTagLabel('mixed')).toBe('本地+云端');
    expect(sessionScheme({ ...TODAY, local_count: 5, cloud_count: 0 })).toBe('local');
    expect(sessionScheme({ ...TODAY, local_count: 0, cloud_count: 4 })).toBe('cloud');
    expect(sessionScheme({ ...TODAY, utt_count: 3 })).toBe('local');
  });

  it('逐句完整标注：同一场先云后本地，每句按自己的 scheme 显示', () => {
    const mk = (id: number, scheme: 'local' | 'cloud', provider: string | null = null, mode: string | null = null) => ({
      id,
      ts: id,
      chain: 'listen' as const,
      speaker: '发言人 1',
      raw: '',
      translated: '',
      scheme,
      provider,
      mode,
    });
    expect(lineSchemeText(mk(1, 'local'))).toBe('本地');
    expect(lineSchemeText(mk(2, 'cloud', 'gemini', 'translate'))).toBe('云端 · Gemini · 翻译');
    expect(lineSchemeText(mk(3, 'local'))).toBe('本地');
    expect(lineSchemeText(mk(4, 'cloud', 'doubao', 's2s'))).toBe('云端 · 豆包 · 译音');
    // 旧行（无 scheme 字段）按本地
    expect(lineSchemeText({ ...mk(5, 'local'), scheme: undefined })).toBe('本地');
  });
});

describe('中断事实（票 72：休眠与异常中断只写后端记下的事实）', () => {
  const ALIVE = at(0, 10, 40);
  const sleep: SessionSummary = { ...TODAY, status: 'ended', ended_reason: 'sleep' };
  const broken: SessionSummary = { ...TODAY, ended_at: null, status: 'interrupted', last_alive_at: ALIVE };

  it('休眠自动停：行内「休眠中断」+ 右栏一句说明', async () => {
    mount({ api: fakeApi([sleep]) });
    await screen.findAllByTestId('hp-session');
    const badge = screen.getByTestId('hp-session-fact');
    expect(badge).toHaveTextContent('休眠中断');
    expect(badge).toHaveAttribute('data-fact', 'sleep');
    expect(await screen.findByTestId('hp-session-notice')).toHaveTextContent('电脑休眠时记录中断，已保存 38 句');
  });

  it('异常中断：标签写最后记录时刻，不推断恢复时刻', async () => {
    mount({ api: fakeApi([broken]) });
    await screen.findAllByTestId('hp-session');
    expect(screen.getByTestId('hp-session-fact')).toHaveTextContent('异常中断 · 最后记录 10:40');
    expect(screen.queryByTestId('hp-live')).toBeNull();
    expect(await screen.findByTestId('hp-session-notice')).toHaveTextContent('上次记录异常中断，已保存 38 句 · 最后记录 10:40');
  });

  it('正常结束与记录中都不写事实', async () => {
    expect(sessionFacts(TODAY)).toEqual([]);
    expect(sessionFacts({ ...LIVE, status: 'running' }, true)).toEqual([]);
    expect(sessionFactLabel({ kind: 'abnormal', aliveAt: null, range: null })).toBe('异常中断');
    mount({ api: fakeApi([TODAY]) });
    await screen.findAllByTestId('hp-session');
    expect(screen.queryByTestId('hp-session-fact')).toBeNull();
    expect(screen.queryByTestId('hp-session-notice')).toBeNull();
  });
});

describe('N-701：异常区间与发送失败标记', () => {
  const FROM = at(0, 10, 40);
  const TO = at(0, 10, 45);

  it('后端给出异常区间时，摘要写明起止；没有区间退回最后记录', () => {
    const withRange: SessionSummary = { ...TODAY, ended_at: null, status: 'interrupted', last_alive_at: FROM, abnormal: { from: FROM, to: TO } };
    const fact = sessionFacts(withRange)[0]!;
    expect(sessionFactLabel(fact)).toBe('异常中断 · 10:40–10:45');
    expect(sessionFactDetail(fact, 38)).toBe('上次记录异常中断，已保存 38 句 · 10:40–10:45');
  });

  it('旧库升级来的区间只有起点：不编造终点', () => {
    const partial: SessionSummary = { ...TODAY, ended_at: null, status: 'interrupted', abnormal: { from: FROM, to: null } };
    const fact = sessionFacts(partial)[0]!;
    expect(sessionFactLabel(fact)).toBe('异常中断 · 10:40 起');
  });

  it('三类中断片段各有界面文案', () => {
    expect(interruptionKindLabel('sleep')).toBe('休眠中断');
    expect(interruptionKindLabel('send_failed')).toBe('发送失败');
    expect(interruptionKindLabel('abnormal')).toBe('异常中断');
    expect(interruptionKindLabel('other')).toBe('中断');
  });
});

describe('下拉统一（票 77）：方案筛选选项与默认值逐项锁定', () => {
  it('hp-scheme-select 仍是原生 select；四项固定、默认全部', async () => {
    mount();
    const sel = (await screen.findByTestId('hp-scheme-select')) as HTMLSelectElement;
    expect(sel.tagName).toBe('SELECT');
    expect(Array.from(sel.options).map((o) => o.value)).toEqual(['all', 'local', 'cloud', 'mixed']);
    expect(Array.from(sel.options).map((o) => o.textContent?.trim() ?? '')).toEqual([
      '全部',
      '本地方案',
      '云端方案',
      '本地+云端',
    ]);
    expect(sel.value).toBe('all');
  });
});

describe('逐句改译文与撤销（ADR-0021，票 12）', () => {
  const receipt = (id: number, translated: string, original: string | null, opId: number) => ({
    op_id: opId,
    utterance_id: id,
    translated,
    original_translated: original,
    edited_at: NOW,
  });
  const fail = (detail: string) =>
    Promise.resolve({
      status: 'error' as const,
      error: { code: 'E_INTERNAL', user_message: '内部错误', buttons: [], retryable: false, detail } satisfies AppErrorDto,
    });

  async function openTranscript() {
    await screen.findAllByTestId('hp-session');
    await waitFor(() => expect(screen.queryByTestId('hp-loading')).toBeNull());
    await fireEvent.click(screen.getByTestId('hp-transcript-toggle'));
    return await screen.findAllByTestId('hist-row');
  }

  it('双击进入、回车保存；已编辑小标、展开原译文、10 秒内撤销', async () => {
    const edit = vi.fn(() => ok(receipt(21, '收入涨了 12%', '收入增长了百分之十二', 7)));
    const undo = vi.fn(() => ok(null));
    mount({ api: fakeApi(undefined, { editHistoryTranslation: edit, historyUndo: undo }) });
    const row = (await openTranscript())[0]!;

    await fireEvent.dblClick(within(row).getByTestId('hist-translation'));
    const input = within(row).getByTestId('hist-edit-input') as HTMLInputElement;
    await fireEvent.input(input, { target: { value: '收入涨了 12%' } });
    await fireEvent.keyDown(input, { key: 'Enter' });

    await waitFor(() => expect(edit).toHaveBeenCalledWith(21, '收入涨了 12%'));
    expect(within(row).getByTestId('hist-translation')).toHaveTextContent('收入涨了 12%');
    const badge = await within(row).findByTestId('hist-edited-badge');
    expect(within(row).getByTestId('hist-edit-offer')).toHaveTextContent('已保存');
    expect(within(row).getByTestId('hist-edit-offer')).toHaveTextContent('撤销');
    // P2-3：与替换 toast 同一分隔形态「已保存 · 撤销」（装饰点不进读屏）。
    expect(within(row).getByTestId('hist-edit-offer').querySelector('span[aria-hidden="true"]')?.textContent).toBe('·');

    // 中性小标展开/收起首次编辑前的机器译文。
    await fireEvent.click(badge);
    expect(within(row).getByTestId('hist-original')).toHaveTextContent('收入增长了百分之十二');
    await fireEvent.click(within(row).getByTestId('hist-original-toggle'));
    expect(within(row).queryByTestId('hist-original')).toBeNull();

    // 撤销：调用回执里的 op_id，本行回到操作前译文，并给「已撤销」。
    await fireEvent.click(within(row).getByTestId('hist-edit-undo'));
    await waitFor(() => expect(undo).toHaveBeenCalledWith(7));
    await waitFor(() => expect(within(row).getByTestId('hist-translation')).toHaveTextContent('收入增长了百分之十二'));
    await waitFor(() => expect(within(row).getByTestId('hist-edit-flash')).toHaveTextContent('已撤销'));
    expect(within(row).queryByTestId('hist-edit-offer')).toBeNull();
  });

  it('行尾铅笔是同一编辑器入口；Esc 取消不写库；空值不发请求', async () => {
    const edit = vi.fn(() => ok(receipt(21, '改过', '收入增长了百分之十二', 8)));
    mount({ api: fakeApi(undefined, { editHistoryTranslation: edit, historyUndo: vi.fn(() => ok(null)) }) });
    const row = (await openTranscript())[0]!;

    await fireEvent.click(within(row).getByTestId('hist-edit-start'));
    const input = within(row).getByTestId('hist-edit-input') as HTMLInputElement;
    await fireEvent.input(input, { target: { value: '   ' } });
    await fireEvent.keyDown(input, { key: 'Enter' });
    expect(within(row).getByTestId('hist-edit-error')).toHaveTextContent('译文不能为空');
    // P2-4：错误文字用 danger-ink 令牌（--bad），不用状态色 --warn，也不写裸色值。
    expect((within(row).getByTestId('hist-edit-error') as HTMLElement).style.color).toBe('var(--bad)');
    expect(edit).not.toHaveBeenCalled();

    await fireEvent.input(input, { target: { value: '改过' } });
    await fireEvent.keyDown(input, { key: 'Escape' });
    expect(within(row).queryByTestId('hist-edit-input')).toBeNull();
    expect(edit).not.toHaveBeenCalled();
    expect(within(row).getByTestId('hist-translation')).toHaveTextContent('收入增长了百分之十二');
  });

  it('保存失败逐条透出、输入保留；记录中那场没有编辑入口', async () => {
    const edit = vi.fn(() => fail('invalid:not_final'));
    mount({ api: fakeApi(undefined, { editHistoryTranslation: edit, historyUndo: vi.fn(() => ok(null)) }) });
    const row = (await openTranscript())[0]!;
    await fireEvent.click(within(row).getByTestId('hist-edit-start'));
    const input = within(row).getByTestId('hist-edit-input') as HTMLInputElement;
    await fireEvent.input(input, { target: { value: '改过' } });
    await fireEvent.keyDown(input, { key: 'Enter' });
    await waitFor(() => expect(within(row).getByTestId('hist-edit-error')).toHaveTextContent('这句还没定稿，等它出来再改'));
    expect(within(row).getByTestId('hist-edit-input')).toBeTruthy();
    expect((within(row).getByTestId('hist-edit-input') as HTMLInputElement).value).toBe('改过');

    cleanup();
    mount({ recording: true, api: fakeApi([LIVE]) });
    await screen.findByTestId('hp-live-title');
    const liveRow = (await screen.findAllByTestId('hist-row'))[0]!;
    expect(within(liveRow).queryByTestId('hist-edit-start')).toBeNull();
    await fireEvent.dblClick(within(liveRow).getByTestId('hist-translation'));
    expect(within(liveRow).queryByTestId('hist-edit-input')).toBeNull();
  });

  it('撤销被拒（操作已失效）行内说明，译文保持新值', async () => {
    const edit = vi.fn(() => ok(receipt(21, '新译文', '旧译文', 9)));
    const undo = vi.fn(() => fail('not_found:history_op'));
    mount({ api: fakeApi(undefined, { editHistoryTranslation: edit, historyUndo: undo }) });
    const row = (await openTranscript())[0]!;
    await fireEvent.dblClick(within(row).getByTestId('hist-translation'));
    const input = within(row).getByTestId('hist-edit-input');
    await fireEvent.input(input, { target: { value: '新译文' } });
    await fireEvent.keyDown(input, { key: 'Enter' });
    await within(row).findByTestId('hist-edit-undo');
    await fireEvent.click(within(row).getByTestId('hist-edit-undo'));
    await waitFor(() => expect(within(row).getByTestId('hist-edit-flash')).toHaveTextContent('这次修改已经不能撤销了'));
    expect(within(row).getByTestId('hist-translation')).toHaveTextContent('新译文');
  });

  it('原译文缺失时说“原来没有译文”；错误码各自一句，不合并', async () => {
    const api = fakeApi(undefined, {
      getSession: vi.fn((id: number) =>
        ok({
          ...detail(id),
          lines: detail(id).lines.map((l) => (l.id === id * 10 + 1 ? { ...l, edited: true, original_translated: null } : l)),
        }),
      ),
    });
    mount({ api });
    const row = (await openTranscript())[0]!;
    await fireEvent.click(within(row).getByTestId('hist-edited-badge'));
    expect(within(row).getByTestId('hist-original-none')).toHaveTextContent('原来没有译文');

    expect(editFailureText('invalid:running')).toBe('这场还在记录，结束后再改');
    expect(editFailureText('invalid:not_final')).toBe('这句还没定稿，等它出来再改');
    expect(editFailureText('invalid:cancelled')).toBe('这句已取消，不能改译文');
    expect(editFailureText('invalid:empty_text')).toBe('译文不能为空');
    expect(editFailureText('invalid:too_long')).toBe('译文最多 2000 字');
    expect(editFailureText('not_found:utterance')).toBe('这句已经不在记录里了');
    expect(editFailureText('E_DB')).toBe('没保存上，再试一次');
    expect(editFailureText(undefined)).toBe('没保存上，再试一次');
    expect(undoFailureText('not_found:history_op')).toBe('这次修改已经不能撤销了');
    expect(undoFailureText('invalid:running')).toBe('这场还在记录，结束后再改');
    // 只读库写入被拒（migration-truth/03）：与顶部横幅同一条原因，不合并成「出错了」。
    setReadOnlyInfo({ reason: 'migration_failed' });
    expect(editFailureText('store_read_only')).toBe('数据未能升级，已保留原文件与备份；当前只能查看');
    setReadOnlyInfo({ reason: 'newer_version' });
    expect(editFailureText('store_read_only')).toBe('这份数据由更新版本的应用写入，当前只能查看；请使用更新版本');
    setReadOnlyInfo(null);
    expect(editFailureText('store_read_only')).toBe('当前只读，改不了；原因见顶部提示');
  });

  it('只读库拒绝改译文：行内就地给与顶部横幅同一条原因，不静默', async () => {
    setReadOnlyInfo({ reason: 'newer_version' });
    const edit = vi.fn(() =>
      Promise.resolve({
        status: 'error' as const,
        error: { code: 'E_DB', user_message: '数据库错误', buttons: [], retryable: true, detail: 'store_read_only' } satisfies AppErrorDto,
      }),
    );
    mount({ api: fakeApi(undefined, { editHistoryTranslation: edit, historyUndo: vi.fn(() => ok(null)) }) });
    const row = (await openTranscript())[0]!;
    await fireEvent.click(within(row).getByTestId('hist-edit-start'));
    const input = within(row).getByTestId('hist-edit-input') as HTMLInputElement;
    await fireEvent.input(input, { target: { value: '改过' } });
    await fireEvent.keyDown(input, { key: 'Enter' });
    await waitFor(() =>
      expect(within(row).getByTestId('hist-edit-error')).toHaveTextContent('这份数据由更新版本的应用写入，当前只能查看；请使用更新版本'),
    );
    expect(within(row).getByTestId('hist-edit-input')).toBeTruthy();
  });
});

describe('同词全篇替换（ADR-0021，票 13）', () => {
  const fail = (detail: string) =>
    Promise.resolve({
      status: 'error' as const,
      error: { code: 'E_INTERNAL', user_message: '内部错误', buttons: [], retryable: false, detail } satisfies AppErrorDto,
    });

  /** 替换后的真实库回读：第一句译文换成「营收…」，并带「已编辑」与原译文。 */
  function replacedDetail(id: number): SessionDetail {
    const d = detail(id);
    return {
      ...d,
      lines: d.lines.map((l) =>
        l.id === id * 10 + 1
          ? { ...l, translated: '营收增长了百分之十二', edited: true, original_translated: '收入增长了百分之十二', edited_at: NOW }
          : l,
      ),
    };
  }

  async function openReplacePanel() {
    await screen.findAllByTestId('hp-session');
    await waitFor(() => expect(screen.queryByTestId('hp-loading')).toBeNull());
    await fireEvent.click(screen.getAllByTestId('hp-session-menu')[0] as HTMLElement);
    await fireEvent.click(screen.getByTestId('hp-menu-replace'));
    return screen.getByTestId('hp-replace-panel');
  }

  it('命中数 → 确认写入 → 右列与导出读新值 → 10 秒撤销恢复', async () => {
    let replaced = false;
    const preview = vi.fn(() => ok(2));
    const replace = vi.fn(() => {
      replaced = true;
      return ok({ op_id: 41, hits: 2, session_id: 2 });
    });
    const undo = vi.fn(() => {
      replaced = false;
      return ok(null);
    });
    const api = fakeApi(undefined, {
      getSession: vi.fn((id: number) => ok(replaced ? replacedDetail(id) : detail(id))),
      replacePreview: preview,
      replaceTranslations: replace,
      historyUndo: undo,
    });
    mount({ api });
    await screen.findAllByTestId('hp-session');
    await waitFor(() => expect(screen.queryByTestId('hp-loading')).toBeNull());
    await fireEvent.click(screen.getByTestId('hp-transcript-toggle'));
    const line = (await screen.findAllByTestId('hist-row'))[0]!;
    expect(within(line).getByTestId('hist-translation')).toHaveTextContent('收入增长了百分之十二');

    await openReplacePanel();
    const from = screen.getByTestId('hp-replace-from') as HTMLInputElement;
    const to = screen.getByTestId('hp-replace-to') as HTMLInputElement;
    await fireEvent.input(from, { target: { value: '收入' } });
    await fireEvent.input(to, { target: { value: '营收' } });
    await waitFor(() => expect(preview).toHaveBeenCalledWith(2, '收入', '营收'));
    expect(await screen.findByTestId('hp-replace-count')).toHaveTextContent('本场有 2 句译文含「收入」');

    await fireEvent.click(screen.getByTestId('hp-replace-run'));
    await waitFor(() => expect(replace).toHaveBeenCalledWith(2, '收入', '营收'));
    await waitFor(() => expect(screen.queryByTestId('hp-replace-panel')).toBeNull());
    expect(await screen.findByTestId('hp-replace-offer')).toHaveTextContent('已替换 2 句');
    expect(screen.getByTestId('hp-replace-offer')).toHaveTextContent('撤销');

    // 右列与导出读同一份 lines（数据库真值回读）。
    await waitFor(() => {
      const rows = screen.getAllByTestId('hist-row');
      expect(within(rows[0]!).getByTestId('hist-translation')).toHaveTextContent('营收增长了百分之十二');
    });
    await fireEvent.click(screen.getByTestId('hp-export-open'));
    await fireEvent.click(screen.getByTestId('export-default'));
    await waitFor(() => expect(saveAsFile).toHaveBeenCalled());
    const exportCalls = saveAsFile.mock.calls as unknown as [string, string, string?][];
    expect(String(exportCalls.at(-1)?.[1])).toContain('营收增长了百分之十二');

    // 撤销：与逐句编辑共用 history_undo；右列恢复，行内「已撤销」。
    await fireEvent.click(screen.getByTestId('hp-replace-undo'));
    await waitFor(() => expect(undo).toHaveBeenCalledWith(41));
    await waitFor(() => expect(within(line).getByTestId('hist-translation')).toHaveTextContent('收入增长了百分之十二'));
    expect(await screen.findByTestId('hp-replace-flash')).toHaveTextContent('已撤销');
    expect(screen.queryByTestId('hp-replace-offer')).toBeNull();
  });

  it('0 命中显示无命中且不可替换；原词=新词不查预览、不可替换', async () => {
    const preview = vi.fn(() => ok(0));
    const replace = vi.fn(() => ok({ op_id: 42, hits: 0, session_id: 2 }));
    mount({ api: fakeApi(undefined, { replacePreview: preview, replaceTranslations: replace }) });
    await openReplacePanel();
    const from = screen.getByTestId('hp-replace-from') as HTMLInputElement;
    const to = screen.getByTestId('hp-replace-to') as HTMLInputElement;
    await fireEvent.input(from, { target: { value: '伽马' } });
    await fireEvent.input(to, { target: { value: 'Gamma' } });
    await waitFor(() => expect(preview).toHaveBeenCalledWith(2, '伽马', 'Gamma'));
    expect(await screen.findByTestId('hp-replace-count')).toHaveTextContent('本场没有含「伽马」的译文');
    const run = screen.getByTestId('hp-replace-run') as HTMLButtonElement;
    expect(run.disabled).toBe(true);
    await fireEvent.click(run);
    expect(replace).not.toHaveBeenCalled();

    // 原词=新词：不查预览（计数清空），替换仍不可点。
    await fireEvent.input(to, { target: { value: '伽马' } });
    await new Promise((r) => setTimeout(r, 260));
    expect(preview).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId('hp-replace-count')).toBeNull();
    expect(run.disabled).toBe(true);
    expect(replace).not.toHaveBeenCalled();
    // 取消：面板收起、不写库。
    await fireEvent.click(screen.getByTestId('hp-replace-cancel'));
    expect(screen.queryByTestId('hp-replace-panel')).toBeNull();
    expect(replace).not.toHaveBeenCalled();
  });

  it('预览/写入被拒就地说明并保留输入：记录中、结果太长、撤销失效', async () => {
    const preview = vi.fn(() => fail('invalid:running'));
    mount({ api: fakeApi(undefined, { replacePreview: preview, replaceTranslations: vi.fn(() => fail('invalid:too_long')) }) });
    await openReplacePanel();
    const from = screen.getByTestId('hp-replace-from') as HTMLInputElement;
    const to = screen.getByTestId('hp-replace-to') as HTMLInputElement;
    await fireEvent.input(from, { target: { value: '收入' } });
    await fireEvent.input(to, { target: { value: '营收' } });
    expect(await screen.findByTestId('hp-replace-error')).toHaveTextContent('这场还在记录，结束后再改');
    expect(from.value).toBe('收入');
    expect(screen.getByTestId('hp-replace-panel')).toBeTruthy();

    cleanup();
    const previewOk = vi.fn(() => ok(3));
    const replace = vi.fn(() => fail('invalid:too_long'));
    mount({ api: fakeApi(undefined, { replacePreview: previewOk, replaceTranslations: replace }) });
    await openReplacePanel();
    await fireEvent.input(screen.getByTestId('hp-replace-from'), { target: { value: '收入' } });
    await fireEvent.input(screen.getByTestId('hp-replace-to'), { target: { value: '营收' } });
    await waitFor(() => expect(screen.getByTestId('hp-replace-count')).toHaveTextContent('本场有 3 句译文含「收入」'));
    await fireEvent.click(screen.getByTestId('hp-replace-run'));
    expect(await screen.findByTestId('hp-replace-error')).toHaveTextContent('替换后有些句子超过 2000 字，换短一点的新词再试');
    expect(screen.getByTestId('hp-replace-panel')).toBeTruthy();

    expect(replaceFailureText('invalid:too_long')).toBe('替换后有些句子超过 2000 字，换短一点的新词再试');
    expect(replaceFailureText('invalid:no_hits', '木娜')).toBe('本场没有含「木娜」的译文');
    expect(replaceFailureText('not_found:session')).toBe('这场已经不在记录里了');
    expect(replaceFailureText('invalid:running')).toBe('这场还在记录，结束后再改');
    expect(replaceFailureText(undefined)).toBe('没保存上，再试一次');
  });
});

describe('历史页「纪要」入口（bl-10）', () => {
  const items: MinutesItemDto[] = [
    { id: 7, kind: 'decision', text: '下月定路线图', state: 'open', src_seg_ids: [21], at_ms: TODAY.started_at + 5000, speaker_id: 11, pinned: false, user_edited: false },
  ];

  it('这一场有纪要条目时右列给「纪要（N）」；点开就地展开，无需先开总开关', async () => {
    const api = fakeApi([TODAY], { getMinutes: vi.fn(() => ok({ items, round: 3, enabled: false, live: false, fail_streak: 0 })) });
    mount({ api });
    await screen.findAllByTestId('hp-session');
    const toggle = await screen.findByTestId('hp-minutes-toggle');
    expect(toggle).toHaveTextContent('纪要（1）');
    expect(toggle).toHaveAttribute('aria-expanded', 'false');
    expect(screen.queryByTestId('minutes-panel')).toBeNull();

    await fireEvent.click(toggle);
    expect(await screen.findByTestId('minutes-panel')).toHaveTextContent('下月定路线图');
    // 总开关关着：旧纪要照常可看，条上方写说明，不出现「立即生成」。
    expect(screen.getByTestId('minutes-off-note')).toHaveTextContent('纪要总开关现在是关闭的');
    expect(screen.queryByTestId('minutes-refresh')).toBeNull();
    // 入口与总结互不影响：总结仍在。
    expect(screen.getByTestId('hp-summary-title')).toBeTruthy();

    await fireEvent.click(screen.getByTestId('hp-minutes-toggle'));
    expect(screen.queryByTestId('minutes-panel')).toBeNull();
  });

  it('有会后总结时入口照样出现（不只在「没有总结」时才列及时条目）', async () => {
    const withSummary = (id: number) => ok<SessionDetail>({ ...detail(id), summary: summary([{ text: '会后总结正文', src_utt_ids: [21] }]) });
    const api = fakeApi([{ ...TODAY, has_summary: true }], {
      getSession: vi.fn((id: number) => withSummary(id)),
      getMinutes: vi.fn(() => ok({ items })),
    });
    mount({ api });
    await screen.findAllByTestId('hp-session');
    expect(await screen.findByTestId('hp-summary-body')).toHaveTextContent('会后总结正文');
    expect(await screen.findByTestId('hp-minutes-toggle')).toHaveTextContent('纪要（1）');
  });

  it('没有纪要条目时不显示入口', async () => {
    mount();
    await screen.findAllByTestId('hp-session');
    await screen.findByTestId('hp-summary-empty');
    expect(screen.queryByTestId('hp-minutes-toggle')).toBeNull();
  });

  it('话题结构进入纪要面板：按话题分组，改名与删除走新命令', async () => {
    const loose = { ...items[0]!, id: 8, text: '会后确认参会名单' };
    const topics: MinuteTopicDto[] = [
      { id: 2, title: '发布计划', status: 'current', summary: '', item_ids: [7], started_at: NOW, user_edited: false },
      { id: 1, title: '预算评审', status: 'closed', summary: '', item_ids: [], started_at: NOW - 60_000, user_edited: false },
    ];
    const rename = vi.fn(() => ok(null));
    const remove = vi.fn(() => ok(null));
    const api = fakeApi([TODAY], {
      getMinutes: vi.fn(() => ok({ items: [...items, loose], topics, round: 3, enabled: true, live: false, fail_streak: 0 })),
      minutesTopicRename: rename,
      minutesTopicDelete: remove,
    });
    mount({ api });
    await screen.findAllByTestId('hp-session');
    await fireEvent.click(await screen.findByTestId('hp-minutes-toggle'));
    await screen.findByTestId('minutes-panel');

    const cards = screen.getAllByTestId('minutes-topic');
    expect(cards.map((c) => within(c).getByTestId('minutes-topic-title').textContent)).toEqual(['发布计划', '预算评审']);
    expect(within(cards[1]!).getByTestId('minutes-topic-status')).toHaveTextContent('已结束');
    expect(within(cards[0]!).getAllByTestId('minutes-item')).toHaveLength(1);
    expect(screen.getByTestId('minutes-topic-untagged')).toHaveTextContent('会后确认参会名单');

    await fireEvent.click(within(cards[0]!).getByTestId('minutes-topic-edit'));
    await fireEvent.input(screen.getByTestId('minutes-topic-input'), { target: { value: '发布节奏' } });
    await fireEvent.click(screen.getByTestId('minutes-topic-save'));
    await waitFor(() => expect(rename).toHaveBeenCalledWith(2, 2, '发布节奏'));
    await waitFor(() => expect(screen.queryByTestId('minutes-topic-input')).toBeNull());

    await fireEvent.click(within(screen.getAllByTestId('minutes-topic')[0]!).getByTestId('minutes-topic-delete'));
    await fireEvent.click(screen.getByTestId('minutes-topic-delete-yes'));
    await waitFor(() => expect(remove).toHaveBeenCalledWith(2, 2));
  });

  it('迟到的 tray_state：只读到达后纪要维护入口立刻隐藏（spec/testing.md §177）', async () => {
    const topics: MinuteTopicDto[] = [{ id: 2, title: '发布计划', status: 'current', summary: '', item_ids: [7], started_at: NOW, user_edited: false }];
    const api = fakeApi([TODAY], { getMinutes: vi.fn(() => ok({ items, topics, round: 3, enabled: true, live: false, fail_streak: 0 })) });
    const m = mount({ api, readOnly: false });
    await screen.findAllByTestId('hp-session');
    await fireEvent.click(await screen.findByTestId('hp-minutes-toggle'));
    await screen.findByTestId('minutes-panel');
    expect(screen.getByTestId('minutes-topic-edit')).toBeInTheDocument();
    expect(screen.getByTestId('minutes-title-edit')).toBeInTheDocument();

    // 主窗的 tray_state 往往晚于首屏到达：同一个已挂载页面要被改成只读。
    await m.rerender({ recording: false, onToggleRecord: m.onToggleRecord, notify: m.notify, api, now: () => NOW, readOnly: true });
    await waitFor(() => expect(screen.queryByTestId('minutes-topic-edit')).toBeNull());
    expect(screen.queryByTestId('minutes-topic-delete')).toBeNull();
    expect(screen.queryByTestId('minutes-title-edit')).toBeNull();
    expect(screen.queryByTestId('minutes-edit')).toBeNull();
    expect(screen.queryByTestId('minutes-delete')).toBeNull();
    // 内容照常可看。
    expect(screen.getByTestId('minutes-panel')).toHaveTextContent('下月定路线图');
  });
});
