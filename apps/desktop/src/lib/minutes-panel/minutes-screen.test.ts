import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import type { MinutesDto, MinutesItemDto, SessionDetail } from '$lib/bindings';
import MinutesScreen from './MinutesScreen.svelte';
import { applyLocal, applySnapshot, emptyView, sortPinned } from './logic';
import { createMinutesServices, toSnapshot, type MinutesApi } from './services';
import type { MinutesItem } from './types';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn() }));

afterEach(cleanup);

const ok = <T,>(data: T) => Promise.resolve({ status: 'ok' as const, data });
const dto = (id: number, over: Partial<MinutesItemDto> = {}): MinutesItemDto => ({
  id,
  kind: 'todo',
  text: `条目${id}`,
  state: 'open',
  src_seg_ids: [11],
  at_ms: null,
  speaker_id: null,
  pinned: false,
  user_edited: false,
  ...over,
});
const minutes = (items: MinutesItemDto[], over: Partial<MinutesDto> = {}): MinutesDto => ({
  session_id: 7,
  round: 100,
  items,
  topics: [],
  enabled: true,
  live: false,
  fail_streak: 0,
  ...over,
});
const detail: SessionDetail = {
  session: { id: 7, started_at: 1_000_000, ended_at: 1_600_000, title: '周会', utt_count: 1, source: 'record', status: 'ended' },
  lines: [{ id: 11, ts: 1_005_000, chain: 'listen', speaker_id: 1, raw: 'send the weekly report', translated: '发周报', edited: false, cancelled: false }],
  speakers: [{ id: 1, label: 'spk0', display_name: '王经理', name_source: 'user', merged_into: null }],
};

function api(over: Partial<MinutesApi> = {}): MinutesApi {
  return {
    listSessions: vi.fn(() => ok([{ id: 7, started_at: 1_000_000, ended_at: 1_600_000, title: '周会', utt_count: 1, source: 'record', status: 'ended' }])),
    minutesGet: vi.fn(() => ok(minutes([dto(1), dto(2, { kind: 'decision', text: '下周上线' })]))),
    getSession: vi.fn(() => ok(detail)),
    minutesRefresh: vi.fn(() => ok(true)),
    minutesItemEdit: vi.fn(() => ok(null)),
    minutesItemPin: vi.fn(() => ok(null)),
    minutesItemDelete: vi.fn(() => ok(null)),
    minutesTopicRename: vi.fn(() => ok(null)),
    minutesTopicDelete: vi.fn(() => ok(null)),
    renameSession: vi.fn((id: number, title: string | null) =>
      ok({ id, started_at: 1_000_000, ended_at: 1_600_000, title, utt_count: 1, source: 'record', status: 'ended' }),
    ),
    minutesExport: vi.fn(() => ok('# 会议纪要\n')),
    dataFlow: vi.fn(() =>
      ok({
        audio_leaves_device: false,
        summary: {},
        realtime: {
          audio_leaves_device: false,
          listen: { scheme: 'local', active: false, provider: null, host: null, consent: false },
          speak: { scheme: 'local', active: false, provider: null, host: null, consent: false },
        },
        tasks: [
          {
            task: 'minutes',
            content: 'text',
            destinations: [{ backend: 'deepseek', kind: 'llm', host: 'api.deepseek.com', locality: 'cloud', remote_local_warning: false }],
            text_leaves_device: true,
            unresolved: false,
          },
        ],
        cloud_hosts: ['api.deepseek.com'],
        has_remote_local_warning: false,
      } as never),
    ),
    ...over,
  };
}

const li = (id: number, over: Partial<MinutesItem> = {}): MinutesItem => ({ id, kind: 'todo', text: `t${id}`, state: 'open', src_seg_ids: [], ...over });

describe('纪要本地逻辑', () => {
  it('置顶排前且稳定；本地编辑不产生新增/更新标记也不动轮次', () => {
    expect(sortPinned([li(1), li(2, { pinned: true }), li(3)]).map((i) => i.id)).toEqual([2, 1, 3]);
    let v = applySnapshot(emptyView(), [li(1), li(2)], 5, { baseline: true });
    v = applyLocal(v, { type: 'pin', id: 2, pinned: true });
    expect(v.items.map((i) => i.id)).toEqual([2, 1]);
    v = applyLocal(v, { type: 'edit', id: 1, text: '新字' });
    expect(v.items.find((i) => i.id === 1)).toMatchObject({ text: '新字', user_edited: true });
    v = applyLocal(v, { type: 'delete', id: 2 });
    expect(v.items.map((i) => i.id)).toEqual([1]);
    expect(v.round).toBe(5);
    expect(v.marks).toEqual({});
  });

  it('toSnapshot 丢弃未知种类/状态，保留置顶与已修改标记', () => {
    const s = toSnapshot(minutes([dto(1, { pinned: true, user_edited: true }), dto(2, { kind: 'weird' }), dto(3, { state: 'odd' })], { live: true, fail_streak: 2 }));
    expect(s.items.map((i) => i.id)).toEqual([1]);
    expect(s.items[0]).toMatchObject({ pinned: true, user_edited: true });
    expect([s.live, s.failStreak]).toEqual([true, 2]);
  });

  it('toSnapshot 带上当前话题，丢弃未知状态；历史页拼的 dto 没有 topics 时为空', () => {
    const topic = { id: 1, title: '预算评审', status: 'current', summary: '', item_ids: [], started_at: 70_000, user_edited: false };
    const s = toSnapshot(minutes([], { topics: [topic, { ...topic, id: 2, status: 'weird' }] }));
    expect(s.topics).toEqual([topic]);
    const legacy = toSnapshot({ session_id: 7, round: 0, items: [], enabled: true, live: false, fail_streak: 0 });
    expect(legacy.topics).toEqual([]);
  });

  it('来源句带上说话人显示名', async () => {
    const lines = await createMinutesServices(api()).sourceLines(7);
    expect(lines).toEqual([{ id: 11, speaker: '王经理', raw: 'send the weekly report', translated: '发周报' }]);
  });
});

describe('纪要页：持久化后的查看/编辑/删除/置顶/导出', () => {
  it('按 minutes_get 的数据展示分组条目；来源可展开', async () => {
    const a = api();
    render(MinutesScreen, { props: { enabled: true, api: a } });
    expect(await screen.findAllByTestId('minutes-item')).toHaveLength(2);
    expect(a.minutesGet).toHaveBeenCalledWith(7);
    await fireEvent.click(screen.getAllByTestId('minutes-source')[0] as HTMLElement);
    await waitFor(() => expect(screen.getByTestId('minutes-source-line')).toHaveTextContent('王经理'));
  });

  it('置顶：先调后端，成功后条目排到最前并显示“已置顶”', async () => {
    const a = api();
    render(MinutesScreen, { props: { enabled: true, api: a } });
    await screen.findAllByTestId('minutes-item');
    await fireEvent.click(screen.getAllByTestId('minutes-pin')[1] as HTMLElement);
    // 分组顺序：决定（条目 2）在前，待办（条目 1）在后；第二个按钮属于条目 1
    await waitFor(() => expect(a.minutesItemPin).toHaveBeenCalledWith(1, true));
    await waitFor(() => expect(screen.getAllByTestId('minutes-pinned')).toHaveLength(1));
  });

  it('编辑：保存后文字更新并标“已修改”；后端失败时不改文字并提示', async () => {
    const a = api();
    render(MinutesScreen, { props: { enabled: true, api: a } });
    await screen.findAllByTestId('minutes-item');
    await fireEvent.click(screen.getAllByTestId('minutes-edit')[0] as HTMLElement);
    const input = screen.getByTestId('minutes-edit-input');
    await fireEvent.input(input, { target: { value: '周五前发周报' } });
    await fireEvent.click(screen.getByTestId('minutes-edit-save'));
    await waitFor(() => expect(a.minutesItemEdit).toHaveBeenCalled());
    expect((a.minutesItemEdit as ReturnType<typeof vi.fn>).mock.calls[0]).toEqual([2, '周五前发周报']);
    expect(await screen.findByText('周五前发周报')).toBeTruthy();
    cleanup();

    const bad = api({
      minutesItemEdit: vi.fn(() => Promise.resolve({ status: 'error' as const, error: { code: 'E_DB', user_message: 'x', buttons: [], retryable: false, detail: null } })),
    });
    render(MinutesScreen, { props: { enabled: true, api: bad } });
    await screen.findAllByTestId('minutes-item');
    await fireEvent.click(screen.getAllByTestId('minutes-edit')[0] as HTMLElement);
    await fireEvent.input(screen.getByTestId('minutes-edit-input'), { target: { value: '改坏了' } });
    await fireEvent.click(screen.getByTestId('minutes-edit-save'));
    expect(await screen.findByTestId('minutes-action-error')).toHaveTextContent('没改成功');
    expect(screen.queryByText('改坏了')).toBeNull();
  });

  it('删除需要二次确认；确认后条目消失', async () => {
    const a = api();
    render(MinutesScreen, { props: { enabled: true, api: a } });
    await screen.findAllByTestId('minutes-item');
    await fireEvent.click(screen.getAllByTestId('minutes-delete')[0] as HTMLElement);
    expect(screen.getByTestId('minutes-delete-text')).toHaveTextContent('不会再被重新提出');
    expect(a.minutesItemDelete).not.toHaveBeenCalled();
    await fireEvent.click(screen.getByTestId('minutes-delete-yes'));
    await waitFor(() => expect(a.minutesItemDelete).toHaveBeenCalledWith(2));
    await waitFor(() => expect(screen.getAllByTestId('minutes-item')).toHaveLength(1));
  });

  it('导出走后端文本（与 Rust 导出一致），复制与保存都用它', async () => {
    const a = api();
    const writeText = vi.fn(async () => {});
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
    render(MinutesScreen, { props: { enabled: true, api: a } });
    await screen.findAllByTestId('minutes-item');
    await fireEvent.click(screen.getByTestId('minutes-copy'));
    await waitFor(() => expect(a.minutesExport).toHaveBeenCalledWith(7, 'md'));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith('# 会议纪要\n'));
  });

  it('空态：已结束的会议说明可能没开/不保存；进行中说明会定时整理并可立即生成', async () => {
    render(MinutesScreen, { props: { enabled: true, api: api({ minutesGet: vi.fn(() => ok(minutes([]))) }) } });
    expect(await screen.findByTestId('minutes-empty')).toHaveTextContent('没有生成纪要');
    cleanup();
    const live = api({ minutesGet: vi.fn(() => ok(minutes([], { live: true }))), minutesRefresh: vi.fn(() => ok(false)) });
    render(MinutesScreen, { props: { enabled: true, api: live } });
    expect(await screen.findByTestId('minutes-empty')).toHaveTextContent('出第一版要点');
    await fireEvent.click(screen.getByTestId('minutes-refresh'));
    expect(await screen.findByTestId('minutes-refresh-note')).toHaveTextContent('没有进行中的会议');
  });

  it('纪要总开关关着：不显示“立即生成”，并说明原因', async () => {
    const a = api({ minutesGet: vi.fn(() => ok(minutes([], { live: true }))) });
    render(MinutesScreen, { props: { api: a, enabled: false } });
    expect(await screen.findByTestId('minutes-off')).toHaveTextContent('纪要关着');
    expect(screen.queryByTestId('minutes-refresh')).toBeNull();
    expect(a.minutesRefresh).not.toHaveBeenCalled();
  });

  it('生成连续失败：提示检查 AI 服务设置', async () => {
    const a = api({ minutesGet: vi.fn(() => ok(minutes([dto(1)], { live: true, fail_streak: 3 }))) });
    render(MinutesScreen, { props: { enabled: true, api: a } });
    expect(await screen.findByTestId('minutes-failing')).toHaveTextContent('上次整理失败');
  });

  it('读取失败：给重试；没有任何会议：给空态', async () => {
    const failing = api({ minutesGet: vi.fn().mockRejectedValueOnce(new Error('x')).mockImplementation(() => ok(minutes([dto(1)]))) });
    render(MinutesScreen, { props: { enabled: true, api: failing } });
    expect(await screen.findByTestId('minutes-load-failed')).toHaveTextContent('没能读取纪要');
    await fireEvent.click(screen.getByRole('button', { name: '重试' }));
    expect(await screen.findAllByTestId('minutes-item')).toHaveLength(1);
    cleanup();
    render(MinutesScreen, { props: { enabled: true, api: api({ listSessions: vi.fn(() => ok([])) }) } });
    expect(await screen.findByTestId('minutes-no-session')).toHaveTextContent('还没有会议');
  });

  it('会议进行中按间隔轮询，较新的 round 才会更新；已结束的不轮询', async () => {
    const get = vi
      .fn()
      .mockImplementationOnce(() => ok(minutes([dto(1)], { live: true, round: 10 })))
      .mockImplementation(() => ok(minutes([dto(1), dto(3, { text: '新增条目' })], { live: true, round: 20 })));
    render(MinutesScreen, { props: { enabled: true, api: api({ minutesGet: get }), pollMs: 40 } });
    expect(await screen.findAllByTestId('minutes-item')).toHaveLength(1);
    await waitFor(() => expect(screen.getAllByTestId('minutes-item')).toHaveLength(2));
    expect(screen.getByText('新增条目')).toBeTruthy();
    cleanup();
    const endedGet = vi.fn(() => ok(minutes([dto(1)])));
    render(MinutesScreen, { props: { enabled: true, api: api({ minutesGet: endedGet }), pollMs: 20 } });
    await screen.findAllByTestId('minutes-item');
    await new Promise((r) => setTimeout(r, 120));
    expect(endedGet).toHaveBeenCalledTimes(1);
  });

  it('会议刚结束：继续补轮询到最后一轮纪要（flush）落库，出现新一轮就停（P3-v2-07-3）', async () => {
    const get = vi
      .fn()
      .mockImplementationOnce(() => ok(minutes([dto(1)], { live: true, round: 10 })))
      // 会议结束了，但最后一轮纪要还没落库（round 没变）
      .mockImplementationOnce(() => ok(minutes([dto(1)], { live: false, round: 10 })))
      .mockImplementationOnce(() => ok(minutes([dto(1)], { live: false, round: 10 })))
      // flush 落库
      .mockImplementation(() => ok(minutes([dto(1), dto(4, { text: '收尾新增' })], { live: false, round: 11 })));
    render(MinutesScreen, { props: { enabled: true, api: api({ minutesGet: get }), pollMs: 30 } });
    await screen.findAllByTestId('minutes-item');
    await waitFor(() => expect(screen.getByText('收尾新增')).toBeTruthy());
    const calls = get.mock.calls.length;
    await new Promise((r) => setTimeout(r, 150));
    expect(get.mock.calls.length).toBe(calls); // 出现新一轮后停止轮询
  });
});

describe('纪要标签（V2-12，02 §6.6）：顶卡/状态/出处/整理版', () => {
  it('关着：只写「纪要关着」；点顶卡开关 → 写 llm.tasks.minutes.enabled 并出现摘要「每 N 分钟整理一次」', async () => {
    const mod = await import('$lib/settings/services');
    const patch = vi.spyOn(mod.realSettingsServices, 'patch').mockResolvedValue({} as never);
    render(MinutesScreen, { props: { enabled: false, api: api() } });
    expect(await screen.findByTestId('minutes-off')).toHaveTextContent('纪要关着。需要时打开上面的开关。');
    await fireEvent.click(screen.getByTestId('minutes-enabled'));
    await waitFor(() => expect(patch).toHaveBeenCalledWith('llm.tasks.minutes.enabled', true));
    expect(await screen.findByTestId('minutes-summary')).toHaveTextContent('每 5 分钟整理一次');
    await waitFor(() => expect(screen.getByTestId('minutes-flow')).toHaveTextContent('声音不会上传'));
    vi.restoreAllMocks();
  });

  it('N-711：数据去向读 get_data_flow——纪要这一步在本机就不写“会上传”，读不到也不写死', async () => {
    const local = api({
      dataFlow: vi.fn(() =>
        ok({
          audio_leaves_device: false,
          summary: {},
          realtime: {
            audio_leaves_device: false,
            listen: { scheme: 'local', active: false, provider: null, host: null, consent: false },
            speak: { scheme: 'local', active: false, provider: null, host: null, consent: false },
          },
          tasks: [
            {
              task: 'minutes',
              content: 'text',
              destinations: [{ backend: 'ollama', kind: 'llm', host: null, locality: 'local', remote_local_warning: false }],
              text_leaves_device: false,
              unresolved: false,
            },
          ],
          cloud_hosts: [],
          has_remote_local_warning: false,
        } as never),
      ),
    });
    render(MinutesScreen, { props: { enabled: true, api: local } });
    await waitFor(() => expect(screen.getByTestId('minutes-flow')).toHaveTextContent('文字不出本机'));
    expect(local.dataFlow).toHaveBeenCalled();

    cleanup();
    const broken = api({ dataFlow: vi.fn(() => Promise.resolve({ status: 'err' as never, error: {} as never, data: undefined as never })) });
    render(MinutesScreen, { props: { enabled: true, api: broken } });
    await waitFor(() => expect(screen.getByTestId('minutes-flow')).toHaveTextContent('数据去向暂时读不到'));
  });

  it('条目：状态文字标签、已编辑冻结标记；失败静默灰条（不红）；「生成整理版…」置灰并说明（缺后端命令）', async () => {
    const a = api({ minutesGet: vi.fn(() => ok(minutes([dto(1, { user_edited: true }), dto(2, { state: 'closed' })], { fail_streak: 2 }))) });
    render(MinutesScreen, { props: { enabled: true, api: a } });
    await screen.findAllByTestId('minutes-item');
    expect(screen.getAllByTestId('minutes-state').map((s) => s.textContent)).toEqual(expect.arrayContaining(['· 进行中', '· 已完成']));
    expect(screen.getByTestId('minutes-edited')).toHaveTextContent('已编辑，不再被 AI 改写');
    const failing = screen.getByTestId('minutes-failing');
    expect(failing).toHaveTextContent('上次整理失败，稍后重试');
    expect(failing.getAttribute('role')).toBe('status'); // 不是 alert：静默
    expect(screen.getByTestId('minutes-polish')).toBeDisabled();
  });

  it('出处展开后可「在对话中查看」：带上记录 id 与句 id', async () => {
    const onViewInTalk = vi.fn();
    render(MinutesScreen, { props: { enabled: true, api: api(), onViewInTalk } });
    await screen.findAllByTestId('minutes-item');
    await fireEvent.click(screen.getAllByTestId('minutes-source')[0] as HTMLElement);
    await fireEvent.click(await screen.findByTestId('minutes-view-in-talk'));
    expect(onViewInTalk).toHaveBeenCalledWith(7, 11);
  });
});

describe('纪要页：话题与会议标题（SPEC-MT-02）', () => {
  const withTopics = () =>
    api({
      minutesGet: vi.fn(() =>
        ok(
          minutes([dto(1, { kind: 'decision', text: '预算先过' }), dto(2, { text: '周五发版' })], {
            topics: [
              { id: 2, title: '发布计划', status: 'current', summary: '', item_ids: [2], started_at: 20, user_edited: false },
              { id: 1, title: '预算评审', status: 'closed', summary: '', item_ids: [1], started_at: 10, user_edited: false },
            ],
          }),
        ),
      ),
    });

  it('topics 从 minutes_get 传到面板：按话题分组、未归类不出现；会议标题取 sessions.title', async () => {
    render(MinutesScreen, { props: { enabled: true, api: withTopics() } });
    await screen.findAllByTestId('minutes-topic');
    const sections = screen.getAllByTestId('minutes-topic');
    expect(sections.map((s) => s.getAttribute('data-topic-id'))).toEqual(['2', '1']);
    expect(sections[0]).toHaveTextContent('发布计划');
    expect(sections[0]).toHaveTextContent('周五发版');
    expect(sections[1]).toHaveTextContent('预算评审');
    expect(screen.getByTestId('minutes-title-text')).toHaveTextContent('周会');
  });

  it('改会议标题走同一条 rename_session 命令，成功后列表里的标题随之更新', async () => {
    const a = withTopics();
    render(MinutesScreen, { props: { enabled: true, api: a } });
    await screen.findAllByTestId('minutes-topic');
    await fireEvent.click(screen.getByTestId('minutes-title-edit'));
    await fireEvent.input(screen.getByTestId('minutes-title-input'), { target: { value: '客户周会' } });
    await fireEvent.click(screen.getByTestId('minutes-title-save'));
    await waitFor(() => expect(a.renameSession).toHaveBeenCalledWith(7, '客户周会'));
    await waitFor(() => expect(screen.getByTestId('minutes-title-text')).toHaveTextContent('客户周会'));
  });

  it('改话题名：先写库再刷新快照（rename 命令带会话 id 与话题 id）', async () => {
    const a = withTopics();
    render(MinutesScreen, { props: { enabled: true, api: a } });
    await screen.findAllByTestId('minutes-topic');
    await fireEvent.click(screen.getAllByTestId('minutes-topic-edit')[0] as HTMLElement);
    await fireEvent.input(screen.getByTestId('minutes-topic-input'), { target: { value: '发布节奏' } });
    await fireEvent.click(screen.getByTestId('minutes-topic-save'));
    await waitFor(() => expect(a.minutesTopicRename).toHaveBeenCalledWith(7, 2, '发布节奏'));
    await waitFor(() => expect(a.minutesGet).toHaveBeenCalledTimes(2), { timeout: 2000 });
  });

  it('删话题：二次确认后调用命令并刷新；条目保留', async () => {
    const a = withTopics();
    render(MinutesScreen, { props: { enabled: true, api: a } });
    await screen.findAllByTestId('minutes-topic');
    await fireEvent.click(screen.getAllByTestId('minutes-topic-delete')[0] as HTMLElement);
    await fireEvent.click(screen.getAllByTestId('minutes-topic-delete-yes')[0] as HTMLElement);
    await waitFor(() => expect(a.minutesTopicDelete).toHaveBeenCalledWith(7, 2));
    expect(screen.getAllByTestId('minutes-item')).toHaveLength(2);
  });
});
