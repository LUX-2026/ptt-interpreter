// 重跑面板（#135，界面内容契约 v4.9）：七个状态、动作串、逐字异常句与关闭—重开口径。
// 组件只通过 ReplayApi 读命令返回；测试注入假后端，不读产物文件。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import type { AppErrorDto, ReplayLineDto, ReplayProbeDto, ReplayStatusDto } from '$lib/bindings';
import HistoryPage from '$lib/history/HistoryPage.svelte';
import type { HistoryApi } from '$lib/settings/history/services';
import type { SessionSummary } from '$lib/settings/history/types';
import ReplayPanel from './ReplayPanel.svelte';
import { ReplayController } from './controller.svelte';
import type { ReplayApi } from './services';

const { copyText, saveAsFile } = vi.hoisted(() => ({
  copyText: vi.fn(async () => true),
  saveAsFile: vi.fn(() => true),
}));
vi.mock('$lib/export/download', () => ({ copyText, saveAsFile }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn() }));

beforeEach(() => {
  vi.useFakeTimers();
  vi.clearAllMocks();
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

const ok = <T,>(data: T) => Promise.resolve({ status: 'ok' as const, data });
const fail = (detail: string): Promise<{ status: 'error'; error: AppErrorDto }> =>
  Promise.resolve({
    status: 'error' as const,
    error: { code: 'E_INTERNAL', user_message: '后端原文不应出现', buttons: [], retryable: false, detail },
  });

const PATH = '/tmp/talk.wav';
const OUT = `${PATH}.replay-r1.jsonl`;
// 完成态版式的长路径用例：目录足够长，才能看出中间省略、文件名尾部保留。
const LONG_OUT =
  '/Users/luxxiao/Library/Application Support/ptt/recordings/2026-12-11/meetings/2026-12-11-1134-0000.wav.replay-r1.jsonl';

const probe = (over: Partial<ReplayProbeDto> = {}): ReplayProbeDto => ({
  enabled: true,
  reason: null,
  duration_ms: 18_650,
  sample_rate: 16_000,
  channels: 1,
  latest_jsonl: null,
  latest_jsonl_ms: null,
  ...over,
});

const line = (index: number, speaker: string | null = null): ReplayLineDto => ({
  index,
  start_ms: index * 1000,
  end_ms: index * 1000 + 900,
  raw: `raw ${index}`,
  translated: `译 ${index}`,
  speaker,
});

const status = (state: string, over: Partial<ReplayStatusDto> = {}): ReplayStatusDto => ({
  run_id: 'r1',
  state,
  done: 0,
  next_index: 0,
  output_jsonl: null,
  output_meta: null,
  failure: null,
  diarization: 'off',
  lines: [],
  ...over,
});

function fakeApi(over: Partial<ReplayApi> = {}): ReplayApi {
  return {
    current: vi.fn(() => ok({ run_id: null, state: null, done: 0 })),
    pickWav: vi.fn(() => ok<string | null>(PATH)),
    probe: vi.fn(() => ok(probe())),
    start: vi.fn(() => ok({ run_id: 'r1', output_jsonl: OUT, output_meta: `${PATH}.meta.json` })),
    status: vi.fn(() => ok(status('running'))),
    cancel: vi.fn(() => ok(null)),
    resume: vi.fn(() => ok({ run_id: 'r1', output_jsonl: OUT, output_meta: `${PATH}.meta.json` })),
    abandon: vi.fn(() => ok(null)),
    discard: vi.fn(() => ok(null)),
    ...over,
  } as ReplayApi;
}

function mount(c: ReplayController) {
  return render(ReplayPanel, { props: { controller: c } });
}

async function selected(api: ReplayApi): Promise<ReplayController> {
  const c = new ReplayController(api);
  await c.openEntry();
  return c;
}

async function interrupted(
  api: ReplayApi,
  rows: ReplayLineDto[] = [line(0), line(1)],
  outputJsonl: string | null = OUT,
): Promise<{ c: ReplayController; api: ReplayApi }> {
  api.status = vi.fn(() =>
    ok(
      status('interrupted', {
        done: rows.length,
        lines: rows,
        output_jsonl: outputJsonl,
        next_index: rows.length,
      }),
    ),
  ) as ReplayApi['status'];
  const c = await selected(api);
  await c.start();
  await vi.advanceTimersByTimeAsync(500);
  return { c, api };
}

async function completed(api: ReplayApi, outputJsonl: string | null = OUT): Promise<ReplayController> {
  api.status = vi.fn(() =>
    ok(status('complete', { done: 5, output_jsonl: outputJsonl, lines: [line(0), line(1)] })),
  ) as ReplayApi['status'];
  const c = await selected(api);
  await c.start();
  await vi.advanceTimersByTimeAsync(500);
  return c;
}

async function failed(api: ReplayApi, outputJsonl: string | null = OUT): Promise<ReplayController> {
  api.status = vi.fn(() =>
    ok(status('failed', { done: 0, failure: 'replay_io', output_jsonl: outputJsonl })),
  ) as ReplayApi['status'];
  const c = await selected(api);
  await c.start();
  await vi.advanceTimersByTimeAsync(500);
  return c;
}

// RUI-22：路径行省略时恒可见的尾段（`.replay-<runId>.jsonl`）。
const TAIL = '.replay-r1.jsonl';
// RUI-23：实心 = 主操作（primary / speak / danger-solid）；其余都是描边或 ghost。
const SOLID_VARIANTS = new Set(['primary', 'speak', 'danger-solid']);
function solidButtons(): HTMLElement[] {
  return screen
    .queryAllByRole('button')
    .filter((b) => SOLID_VARIANTS.has(b.getAttribute('data-variant') ?? ''));
}

/**
 * RUI-22 的正面断言：标签 + 单行省略路径 + 右端 ghost [复制路径] 在同一行容器；
 * 长路径中间省略且保留文件名尾部；title / 聚焦浮层 / 复制都用完整值。
 * 只断结构与值，不断 class 字符串（换皮肤不应让断言变红）。
 */
function expectUnifiedPathRow(path: string): void {
  const row = screen.getByTestId('replay-output-row');
  const output = screen.getByTestId('replay-output');
  const copy = screen.getByTestId('replay-copy');

  // 同一行容器：标签、路径、复制都在里面；复制是路径行的直接子元素。
  expect(row.contains(output)).toBe(true);
  expect(row.contains(copy)).toBe(true);
  expect(copy.parentElement).toBe(row);

  // 阅读顺序：标签 → 路径 → [复制路径]。
  const text = row.textContent ?? '';
  expect(text).toContain('结果文件：');
  expect(text.indexOf('结果文件：')).toBeLessThan(text.indexOf((output.textContent ?? '').trim()));
  expect(text.indexOf((output.textContent ?? '').trim())).toBeLessThan(text.indexOf('复制路径'));

  // 长路径：`.replay-<runId>.jsonl` 尾段独立成段且恒可见，完整前缀留在头段交给容器按宽度省略。
  const head = screen.getByTestId('replay-output-head');
  const tail = screen.getByTestId('replay-output-tail');
  expect(head.parentElement).toBe(output);
  expect(tail.parentElement).toBe(output);
  expect(tail.textContent).toBe(TAIL);
  expect((output.textContent ?? '').endsWith(TAIL)).toBe(true);
  expect(head.textContent).toBe(path.slice(0, -TAIL.length));

  // 完整路径两种取法：title（悬停）与同源浮层（键盘聚焦）。
  expect(output).toHaveAttribute('title', path);
  expect(output).toHaveAttribute('tabindex', '0');
  expect(screen.getByTestId('replay-output-full')).toHaveTextContent(path);

  // RUI-23：[复制路径] 任何状态都是 ghost，不占实心名额。
  expect(copy).toHaveAttribute('data-variant', 'ghost');
}

describe('已选态（RUI-2 / RUI-5 / RUI-20）', () => {
  it('显示文件名、时长、采样率/声道、三档与「结果写到录音旁边」；只重翻无产物时禁用并点名另一档', async () => {
    const api = fakeApi();
    const c = await selected(api);
    mount(c);

    expect(screen.getByRole('heading', { name: '重跑录音' })).toBeTruthy();
    expect(screen.getByTestId('replay-file-name')).toHaveTextContent('talk.wav');
    expect(screen.getByTestId('replay-file-facts')).toHaveTextContent('00:18');
    expect(screen.getByTestId('replay-file-facts')).toHaveTextContent('16000 Hz');
    expect(screen.getByTestId('replay-file-facts')).toHaveTextContent('1 声道');
    expect(screen.getByText('结果写到录音旁边，原 WAV 和历史记录都不会变')).toBeTruthy();
    expect(screen.getByTestId('replay-mode-input-recognize_translate')).toBeEnabled();
    expect(screen.getByTestId('replay-mode-everything')).toHaveTextContent('全部重跑（加发言人标注）');
    expect(screen.getByTestId('replay-mode-input-translate_only')).toBeDisabled();
    expect(screen.getByText('先用「重新识别并翻译」跑一次，才能只重跑翻译')).toBeTruthy();
    // RUI-23：已选态唯一实心按钮是 [开始]；[换文件][关闭] 次级。
    expect(solidButtons().map((b) => b.textContent?.trim())).toEqual(['开始']);
    expect(screen.getByTestId('replay-start')).toHaveAttribute('data-variant', 'primary');
    expect(screen.getByTestId('replay-close')).toHaveAttribute('data-variant', 'secondary');
    // RUI-20：已选态有中性出口，不必先开始一次重跑。
    await fireEvent.click(screen.getByTestId('replay-close'));
    expect(c.phase).toBe('closed');
    expect(c.entry.key).toBe('replay.entry.idle');
  });

  it('有旧产物时可选「只重新翻译」，开始把上次 .jsonl 传给后端（不重新识别）', async () => {
    const api = fakeApi({
      probe: vi.fn(() => ok(probe({ latest_jsonl: '/tmp/talk.wav.replay-old.jsonl' }))) as unknown as ReplayApi['probe'],
    });
    const c = await selected(api);
    mount(c);
    await fireEvent.click(screen.getByTestId('replay-mode-input-translate_only'));
    await vi.advanceTimersByTimeAsync(0);
    await fireEvent.click(screen.getByTestId('replay-start'));
    await vi.advanceTimersByTimeAsync(0);
    expect(api.start).toHaveBeenCalledWith(PATH, 'translate_only', '/tmp/talk.wav.replay-old.jsonl');
  });

  it('选中卡片用 surface-2 填充 + line-strong 描边，accent-primary 只留主按钮（门 2 机械 4）', async () => {
    const api = fakeApi();
    const c = await selected(api);
    mount(c);

    const selectedCard = screen.getByTestId('replay-mode-recognize_translate');
    expect(selectedCard.className).toContain('bg-[var(--surface-2)]');
    expect(selectedCard.className).toContain('border-[var(--line-strong)]');
    expect(selectedCard.className).not.toContain('accent-primary');

    const unselectedCard = screen.getByTestId('replay-mode-everything');
    expect(unselectedCard.className).toContain('border-[var(--line)]');
    expect(unselectedCard.className).toContain('bg-transparent');
    expect(unselectedCard.className).not.toContain('opacity-');
  });

  it('模式卡片禁用未选中 .4、选中项满色（门 2 机械 3）', async () => {
    const api = fakeApi();
    const c = await selected(api);
    mount(c);

    // 默认探活没有旧产物：未选中的「只重新翻译」禁用，整块 .4。
    const disabledCard = screen.getByTestId('replay-mode-translate_only');
    expect(disabledCard.className).toContain('border-[var(--line)]');
    expect(disabledCard.className).toContain('bg-transparent');
    expect(disabledCard.className).toContain('opacity-40');
    expect(disabledCard.className).not.toContain('opacity-60');

    // 选中项满色：只有未选中的禁用卡片压暗。
    const selectedCard = screen.getByTestId('replay-mode-recognize_translate');
    expect(selectedCard.className).not.toContain('opacity-');
  });

  it('开始前文件被移走（RUI-14）：留在已选态，就地显示 missing 那句', async () => {
    const api = fakeApi({
      start: vi.fn(() => fail('invalid:missing')) as unknown as ReplayApi['start'],
    });
    const c = await selected(api);
    mount(c);
    await fireEvent.click(screen.getByTestId('replay-start'));
    await vi.advanceTimersByTimeAsync(0);
    expect(screen.getByText('找不到这个文件了，可能被移动或删除。换一个文件。')).toBeTruthy();
    expect(screen.getByTestId('replay-start')).toBeEnabled();
    expect(c.phase).toBe('selected');
  });

  it('文件不可回放（RUI-3 / RUI-12）：只给原因、禁用开始与换文件，不放档位开关', async () => {
    const api = fakeApi({
      probe: vi.fn(() =>
        ok(
          probe({
            enabled: false,
            reason: 'unsupported_format',
            duration_ms: 0,
            sample_rate: 0,
            channels: 0,
          }),
        ),
      ) as unknown as ReplayApi['probe'],
    });
    const c = await selected(api);
    mount(c);
    const reason = screen.getByTestId('replay-reason');
    expect(reason).toHaveTextContent('WAV');
    expect(reason).toHaveTextContent('16 kHz、单声道、16-bit PCM 或 32-bit float');
    expect(reason).not.toHaveTextContent('已转换');
    expect(screen.getByTestId('replay-start')).toBeDisabled();
    expect(screen.queryByTestId('replay-mode-input-recognize_translate')).toBeNull();
    expect(screen.getByTestId('replay-change')).toBeTruthy();
    // 界面不显示后端 message / detail 原文（夹具里的 user_message 是「后端原文不应出现」）。
    expect(screen.queryByText('后端原文不应出现')).toBeNull();
  });

  it('开始被拒两句逐字、不混用（RUI-18）', async () => {
    const api = fakeApi({
      start: vi.fn(() => fail('invalid:replay_running')) as unknown as ReplayApi['start'],
    });
    const c = await selected(api);
    mount(c);
    await fireEvent.click(screen.getByTestId('replay-start'));
    await vi.advanceTimersByTimeAsync(0);
    expect(
      screen.getByText('现在有一段录音正在重跑，一次只能跑一段。等它跑完，再点开始；这段的选择还留着。'),
    ).toBeTruthy();
    expect(screen.getByTestId('replay-mode-input-recognize_translate')).toBeEnabled();
    expect(c.phase).toBe('selected');

    api.start = vi.fn(() => fail('invalid:replay_unfinished')) as unknown as ReplayApi['start'];
    await fireEvent.click(screen.getByTestId('replay-start'));
    await vi.advanceTimersByTimeAsync(0);
    expect(
      screen.getByText('还有一段中断的重跑没结束，一次只能跑一段。先去继续或换文件处理那一段，再开始这一段。'),
    ).toBeTruthy();
  });
});

describe('运行中（RUI-6 / RUI-9 / RUI-19）', () => {
  it('显示已出句数与两句常驻说明；随 done 增长；不出现百分比或总句数', async () => {
    let done = 2;
    const api = fakeApi({
      status: vi.fn(() =>
        ok(
          status('running', {
            done: done,
            lines: [line(0, 'spk5'), line(1, 'spk9'), line(2, 'spk5'), line(3, '我')],
          }),
        ),
      ) as unknown as ReplayApi['status'],
    });
    const c = await selected(api);
    mount(c);
    await fireEvent.click(screen.getByTestId('replay-start'));
    await vi.advanceTimersByTimeAsync(500);
    expect(screen.getByTestId('replay-progress')).toHaveTextContent('已出 2 句');
    // 运行中的句数变化用 status 播报（不打断当前朗读）。
    expect(screen.getByTestId('replay-progress')).toHaveAttribute('role', 'status');
    expect(screen.getByText('句子会一句一句出现；长录音要几分钟，随时可以停。')).toBeTruthy();
    expect(screen.getByText('面板只显示最近 200 句，完整结果在文件里。')).toBeTruthy();
    expect(screen.queryByText(/%|共 \d+ 句/)).toBeNull();
    // RUI-19：spk5=1、spk9=2，同一个标签全程同号；「我」不显示也不占号。
    const speakers = screen.getAllByTestId('replay-line-speaker').map((n) => n.textContent?.trim());
    expect(speakers).toEqual(['发言人 1', '发言人 2', '发言人 1']);

    done = 3;
    await vi.advanceTimersByTimeAsync(500);
    expect(screen.getByTestId('replay-progress')).toHaveTextContent('已出 3 句');
  });

  it('停止走 replay_cancel，下一句边界变中断并保留已出句数', async () => {
    const api = fakeApi();
    const c = await selected(api);
    mount(c);
    await fireEvent.click(screen.getByTestId('replay-start'));
    await vi.advanceTimersByTimeAsync(500);
    api.status = vi.fn(() =>
      ok(status('interrupted', { done: 2, lines: [line(0), line(1)], output_jsonl: OUT })),
    ) as ReplayApi['status'];
    await fireEvent.click(screen.getByTestId('replay-stop'));
    await vi.advanceTimersByTimeAsync(200);
    expect(api.cancel).toHaveBeenCalledWith('r1');
    expect(screen.getByTestId('replay-progress')).toHaveTextContent('已出 2 句');
    expect(screen.getByTestId('replay-phase')).toHaveTextContent('中断');
  });

  it('停止 → 中断：路径文本、复制路径与「已复制」短提示；继续遇文件缺失留在中断态（RUI-7 / RUI-21）', async () => {
    const { c, api } = await interrupted(fakeApi());
    mount(c);
    expect(screen.getByTestId('replay-progress')).toHaveTextContent('已出 2 句');
    expect(screen.getByTestId('replay-output')).toHaveTextContent(OUT);
    expect(screen.queryByText('在访达中显示')).toBeNull();

    await fireEvent.click(screen.getByTestId('replay-copy'));
    await vi.advanceTimersByTimeAsync(0);
    expect(copyText).toHaveBeenCalledWith(OUT);
    expect(screen.getByTestId('replay-copied')).toHaveTextContent('已复制');
    await vi.advanceTimersByTimeAsync(2000);
    expect(screen.queryByTestId('replay-copied')).toBeNull();

    api.resume = vi.fn(() => fail('invalid:missing')) as unknown as ReplayApi['resume'];
    await fireEvent.click(screen.getByTestId('replay-continue'));
    await vi.advanceTimersByTimeAsync(0);
    expect(screen.getByText('找不到这个文件了，可能被移动或删除。换一个文件。')).toBeTruthy();
    expect(screen.getByTestId('replay-phase')).toHaveTextContent('中断');
    expect(screen.getByTestId('replay-continue')).toBeEnabled();
  });

  it('续跑发现内容变了 → 失败态，不给「继续」（#180 / RUI-10）', async () => {
    const api = fakeApi();
    api.status = vi.fn(() =>
      ok(status('interrupted', { done: 2, lines: [line(0), line(1)], output_jsonl: OUT })),
    ) as ReplayApi['status'];
    const c = await selected(api);
    await c.start();
    await vi.advanceTimersByTimeAsync(500);
    mount(c);
    api.resume = vi.fn(() => fail('invalid:source_changed')) as unknown as ReplayApi['resume'];
    api.status = vi.fn(() =>
      ok(status('failed', { done: 2, failure: 'replay_source_changed', output_jsonl: OUT })),
    ) as ReplayApi['status'];
    await fireEvent.click(screen.getByTestId('replay-continue'));
    await vi.advanceTimersByTimeAsync(0);
    expect(
      screen.getByText(
        '原录音（或上次的识别结果）在中断后变过了，已出的句子没法接着往下写。重新选这个文件（或换一个），从头跑一次；已出的句子仍在文件里。',
      ),
    ).toBeTruthy();
    expect(screen.queryByTestId('replay-continue')).toBeNull();
    expect(screen.getByTestId('replay-reselect')).toBeTruthy();
  });
});

describe('中断态出口（RUI-16 / RUI-17 / 丢弃）', () => {
  it('换文件先选后确认：确认句带已出句数；确认后结束旧断点、新文件进已选态', async () => {
    const { c, api } = await interrupted(fakeApi());
    mount(c);
    api.pickWav = vi.fn(() => ok<string | null>('/tmp/new.wav')) as unknown as ReplayApi['pickWav'];
    api.probe = vi.fn((p: string) =>
      ok(probe({ latest_jsonl: p === PATH ? null : '/tmp/new.wav.replay-old.jsonl' })),
    ) as unknown as ReplayApi['probe'];
    await fireEvent.click(screen.getByTestId('replay-change'));
    await vi.advanceTimersByTimeAsync(0);
    expect(
      screen.getByText('换文件会结束这段断点；已出的 2 句保留在文件里，但不能再继续。'),
    ).toBeTruthy();
    expect(api.abandon).not.toHaveBeenCalled();
    await fireEvent.click(screen.getByTestId('replay-change-confirm'));
    await vi.advanceTimersByTimeAsync(0);
    expect(api.abandon).toHaveBeenCalledWith('r1');
    expect(screen.getByTestId('replay-file-name')).toHaveTextContent('new.wav');
    expect(c_phase()).toBe('selected');
  });

  it('取消文件框不结束断点（RUI-17）', async () => {
    const { c, api } = await interrupted(fakeApi());
    mount(c);
    api.pickWav = vi.fn(() => ok<string | null>(null)) as unknown as ReplayApi['pickWav'];
    await fireEvent.click(screen.getByTestId('replay-change'));
    await vi.advanceTimersByTimeAsync(0);
    expect(screen.queryByTestId('replay-change-confirm')).toBeNull();
    expect(api.abandon).not.toHaveBeenCalled();
    expect(screen.getByTestId('replay-phase')).toHaveTextContent('中断');
  });

  it('丢弃需二次确认；失败停在中断态并写「丢弃没完成，再试一次。」', async () => {
    const { c, api } = await interrupted(fakeApi());
    mount(c);
    await fireEvent.click(screen.getByTestId('replay-discard'));
    expect(
      screen.getByText('丢弃这次重跑的结果？已出的句子会被删除；WAV 和历史记录不受影响。'),
    ).toBeTruthy();
    expect(api.discard).not.toHaveBeenCalled();
    api.discard = vi.fn(() => fail('replay_io')) as unknown as ReplayApi['discard'];
    await fireEvent.click(screen.getByTestId('replay-discard-confirm'));
    await vi.advanceTimersByTimeAsync(0);
    expect(api.discard).toHaveBeenCalledWith('r1');
    expect(screen.getByText('丢弃没完成，再试一次。')).toBeTruthy();
    expect(screen.getByTestId('replay-phase')).toHaveTextContent('中断');
  });

  it('两个确认框互斥：丢弃确认展开后触发换文件，只剩换文件确认（门 2 minor 1）', async () => {
    const { c } = await interrupted(fakeApi());
    mount(c);
    await fireEvent.click(screen.getByTestId('replay-discard'));
    expect(screen.getByTestId('replay-discard-confirm-box')).toBeTruthy();
    // 确认框展开时动作行已收起（门 3 去重），第二个入口直接驱动控制器，仍须互斥。
    await c.changeFile();
    await vi.advanceTimersByTimeAsync(0);
    expect(screen.getByTestId('replay-change-confirm-box')).toBeTruthy();
    expect(screen.queryByTestId('replay-discard-confirm-box')).toBeNull();
  });

  it('两个确认框互斥：换文件确认展开后触发丢弃，只剩丢弃确认（门 2 minor 1）', async () => {
    const { c } = await interrupted(fakeApi());
    mount(c);
    await fireEvent.click(screen.getByTestId('replay-change'));
    await vi.advanceTimersByTimeAsync(0);
    expect(screen.getByTestId('replay-change-confirm-box')).toBeTruthy();
    await c.discard();
    expect(screen.getByTestId('replay-discard-confirm-box')).toBeTruthy();
    expect(screen.queryByTestId('replay-change-confirm-box')).toBeNull();
  });

  it('确认框展开时动作行收起：同屏只有一个「换文件」/「丢弃」可点（门 3 去重）', async () => {
    const { c } = await interrupted(fakeApi());
    mount(c);
    expect(screen.getAllByRole('button', { name: '换文件' })).toHaveLength(1);
    expect(screen.getAllByRole('button', { name: '丢弃' })).toHaveLength(1);
    await fireEvent.click(screen.getByTestId('replay-change'));
    await vi.advanceTimersByTimeAsync(0);
    expect(screen.getByTestId('replay-change-confirm-box')).toBeTruthy();
    expect(screen.getAllByRole('button', { name: '换文件' })).toHaveLength(1);
    expect(screen.queryByTestId('replay-change')).toBeNull();
    await fireEvent.click(screen.getByTestId('replay-change-cancel'));
    await vi.advanceTimersByTimeAsync(0);
    await fireEvent.click(screen.getByTestId('replay-discard'));
    expect(screen.getByTestId('replay-discard-confirm-box')).toBeTruthy();
    expect(screen.getAllByRole('button', { name: '丢弃' })).toHaveLength(1);
    expect(screen.queryByTestId('replay-discard')).toBeNull();
  });

  it('Esc 关确认框：回到中断态，不结束断点（门 3 Esc）', async () => {
    const { c, api } = await interrupted(fakeApi());
    mount(c);
    await fireEvent.click(screen.getByTestId('replay-change'));
    await vi.advanceTimersByTimeAsync(0);
    expect(screen.getByTestId('replay-change-confirm-box')).toBeTruthy();
    await fireEvent.keyDown(window, { key: 'Escape' });
    await vi.advanceTimersByTimeAsync(0);
    expect(screen.queryByTestId('replay-change-confirm-box')).toBeNull();
    expect(screen.getByTestId('replay-phase')).toHaveTextContent('中断');
    expect(screen.getByTestId('replay-continue')).toBeTruthy();
    expect(api.abandon).not.toHaveBeenCalled();
    // 取消后焦点回到触发它的动作行按钮，不落到文档体。
    expect(document.activeElement).toBe(screen.getByTestId('replay-change'));
  });

  it('确认框展开接管焦点并带 alertdialog 语义（门 3 焦点/播报）', async () => {
    const { c } = await interrupted(fakeApi());
    mount(c);
    await fireEvent.click(screen.getByTestId('replay-change'));
    await vi.advanceTimersByTimeAsync(0);
    const box = screen.getByTestId('replay-change-confirm-box');
    const text = screen.getByTestId('replay-change-confirm-text');
    expect(box).toHaveAttribute('role', 'alertdialog');
    expect(text.id).toBeTruthy();
    expect(box.getAttribute('aria-labelledby')).toBe(text.id);
    expect(box.contains(document.activeElement)).toBe(true);
    expect(document.activeElement).toBe(screen.getByTestId('replay-change-confirm'));
  });

  it('丢弃确认框同样接管焦点并带 alertdialog 语义（门 3 焦点/播报）', async () => {
    const { c } = await interrupted(fakeApi());
    mount(c);
    await fireEvent.click(screen.getByTestId('replay-discard'));
    await vi.advanceTimersByTimeAsync(0);
    const box = screen.getByTestId('replay-discard-confirm-box');
    const text = screen.getByTestId('replay-discard-confirm-text');
    expect(box).toHaveAttribute('role', 'alertdialog');
    expect(text.id).toBeTruthy();
    expect(box.getAttribute('aria-labelledby')).toBe(text.id);
    expect(box.contains(document.activeElement)).toBe(true);
    expect(document.activeElement).toBe(screen.getByTestId('replay-discard-confirm'));
  });
});

describe('完成与失败（RUI-8 / RUI-10）', () => {
  it('完成态显示句子数、模式、路径、200 句说明与无标注器那句；不显示时间与语言对', async () => {
    const api = fakeApi();
    api.status = vi.fn(() =>
      ok(
        status('complete', {
          done: 5,
          output_jsonl: OUT,
          diarization: 'unavailable',
          lines: [line(0), line(1), line(2), line(3), line(4)],
        }),
      ),
    ) as ReplayApi['status'];
    const c = await selected(api);
    await c.start();
    await vi.advanceTimersByTimeAsync(500);
    mount(c);
    expect(screen.getByTestId('replay-progress')).toHaveTextContent('已出 5 句');
    expect(screen.getByTestId('replay-mode-used')).toHaveTextContent('重新识别并翻译');
    expect(screen.getByTestId('replay-output')).toHaveTextContent(OUT);
    expect(screen.getByText('面板只显示最近 200 句，完整结果在文件里。')).toBeTruthy();
    expect(screen.getByText('这次没有可用标注器，没有发言人信息。')).toBeTruthy();
    expect(screen.queryByText(/完成于|语言对/)).toBeNull();
    expect(screen.queryByText('在访达中显示')).toBeNull();
  });

  it('完成态动作串为 [复制路径][换文件][关闭]；换文件走已选态同一条应用探活，不产生运行、不动产物（RUI-8）', async () => {
    const api = fakeApi();
    api.status = vi.fn(() =>
      ok(
        status('complete', {
          done: 5,
          output_jsonl: OUT,
          lines: [line(0), line(1), line(2), line(3), line(4)],
        }),
      ),
    ) as unknown as ReplayApi['status'];
    const c = await selected(api);
    await c.start();
    await vi.advanceTimersByTimeAsync(500);
    mount(c);

    expect(screen.getAllByRole('button').map((b) => b.textContent?.trim())).toEqual([
      '复制路径',
      '换文件',
      '关闭',
    ]);

    api.pickWav = vi.fn(() => ok<string | null>('/tmp/next.wav')) as unknown as ReplayApi['pickWav'];
    api.probe = vi.fn((p: string) =>
      ok(probe({ latest_jsonl: p === '/tmp/next.wav' ? '/tmp/next.wav.replay-old.jsonl' : null })),
    ) as unknown as ReplayApi['probe'];
    await fireEvent.click(screen.getByTestId('replay-change'));
    await vi.advanceTimersByTimeAsync(0);

    // 与已选态同一条应用探活：新文件进已选态，档位按新探活结果重算。
    expect(api.probe).toHaveBeenCalledWith('/tmp/next.wav', 'recognize_translate', null);
    expect(c.phase).toBe('selected');
    expect(screen.getByTestId('replay-file-name')).toHaveTextContent('next.wav');
    expect(screen.getByTestId('replay-mode-input-translate_only')).toBeEnabled();
    expect(screen.queryByTestId('replay-output')).toBeNull();
    // 不产生运行，也不结束/删除刚跑完的那次运行。
    expect(api.start).toHaveBeenCalledTimes(1);
    expect(api.abandon).not.toHaveBeenCalled();
    expect(api.discard).not.toHaveBeenCalled();
  });

  it('失败态没有「继续」，路径为 null 时不渲染路径与复制；按码给逐字一句', async () => {
    const api = fakeApi({
      start: vi.fn(() =>
        ok({ run_id: 'r1', output_jsonl: OUT, output_meta: `${PATH}.meta.json` }),
      ) as unknown as ReplayApi['start'],
      status: vi.fn(() =>
        ok(status('failed', { done: 0, failure: 'replay_translate_failed', output_jsonl: null })),
      ) as unknown as ReplayApi['status'],
    });
    const c = await selected(api);
    await c.start();
    await vi.advanceTimersByTimeAsync(500);
    mount(c);
    expect(
      screen.getByText('翻译出错了：多半是翻译服务连不上。检查网络和翻译设置后再试。'),
    ).toBeTruthy();
    expect(screen.queryByTestId('replay-continue')).toBeNull();
    expect(screen.queryByTestId('replay-output')).toBeNull();
    expect(screen.queryByTestId('replay-copy')).toBeNull();
    expect(screen.getByTestId('replay-reselect')).toBeTruthy();
  });
});

describe('完成态版式（#135 返工：路径行 + 动作行）', () => {
  it('路径与 [复制路径] 在同一容器同一行；长路径中间省略、尾部保留，完整路径可悬停/聚焦取得，复制仍用原值', async () => {
    const api = fakeApi();
    const c = await completed(api, LONG_OUT);
    mount(c);

    const row = screen.getByTestId('replay-output-row');
    const output = screen.getByTestId('replay-output');
    const copy = screen.getByTestId('replay-copy');
    // 同一容器同一行：标签、路径、复制按钮在一行，不是两个相邻块。
    expect(row.contains(output)).toBe(true);
    expect(row.contains(copy)).toBe(true);
    expect(copy.parentElement).toBe(row);
    expect(row.textContent).toContain('结果文件：');
    // RUI-23：[复制路径] 是无边框 ghost 小按钮，从属于路径行；完成态唯一的实心按钮是 [换文件]。
    expect(copy).toHaveAttribute('data-variant', 'ghost');
    expect(screen.getByTestId('replay-change')).toHaveAttribute('data-variant', 'primary');
    expect(screen.getByTestId('replay-close')).toHaveAttribute('data-variant', 'secondary');
    expect(solidButtons().map((b) => b.textContent?.trim())).toEqual(['换文件']);

    // 长路径：`.replay-r1.jsonl` 尾段独立成段、恒可见；完整前缀留在头段，按容器宽度省略。
    const head = screen.getByTestId('replay-output-head');
    const tail = screen.getByTestId('replay-output-tail');
    expect(tail.parentElement).toBe(output);
    expect(tail.textContent).toBe('.replay-r1.jsonl');
    expect((output.textContent ?? '').endsWith('.replay-r1.jsonl')).toBe(true);
    expect(head.textContent).toBe(LONG_OUT.slice(0, -'.replay-r1.jsonl'.length));
    expect((head.textContent ?? '').startsWith('/Users/')).toBe(true);
    // 完整路径两种取法：title（悬停）与同源提示（键盘聚焦），且路径可聚焦。
    expect(output).toHaveAttribute('title', LONG_OUT);
    expect(output).toHaveAttribute('tabindex', '0');
    expect(screen.getByTestId('replay-output-full')).toHaveTextContent(LONG_OUT);

    // 复制来源是完整路径，不是渲染出来的省略串。
    await fireEvent.click(copy);
    await vi.advanceTimersByTimeAsync(0);
    expect(copyText).toHaveBeenCalledWith(LONG_OUT);
  });

  it('窄容器下尾部独立成段、不被头部裁掉：头段整段交给 CSS 省略，不按字符预算硬截（#205）', async () => {
    const api = fakeApi();
    const c = await completed(api, LONG_OUT);
    mount(c);

    const output = screen.getByTestId('replay-output');
    const head = screen.getByTestId('replay-output-head');
    const tail = screen.getByTestId('replay-output-tail');

    // 两段都是路径节点的直接子元素：尾段不在负责 overflow-hidden 的头部里，容器再窄也裁不到它。
    expect(head.parentElement).toBe(output);
    expect(tail.parentElement).toBe(output);
    expect(head.contains(tail)).toBe(false);
    expect(tail.closest('[data-testid="replay-output-head"]')).toBeNull();

    // 尾段就是 RUI-22 要求永远可见的 `.replay-<runId>.jsonl`，且是路径的结尾。
    expect(tail.textContent).toBe('.replay-r1.jsonl');
    expect((output.textContent ?? '').endsWith('.replay-r1.jsonl')).toBe(true);

    // 头段保留完整前缀（宽度无关），不是先按 64 字符预算截断再渲染。
    expect(head.textContent).toBe(LONG_OUT.slice(0, -'.replay-r1.jsonl'.length));
    expect((head.textContent ?? '').length).toBeGreaterThan(64);
  });

  it('短路径整条显示不省略；底部动作行只有 [换文件][关闭]，顺序与归属不变', async () => {
    const api = fakeApi();
    const c = await completed(api, OUT);
    mount(c);

    expect(screen.getByTestId('replay-output').textContent).toBe(OUT);
    expect(screen.getByTestId('replay-output-row').contains(screen.getByTestId('replay-copy'))).toBe(true);

    const actions = screen.getByTestId('replay-actions');
    expect(within(actions).getAllByRole('button').map((b) => b.textContent?.trim())).toEqual([
      '换文件',
      '关闭',
    ]);
    expect(within(actions).queryByTestId('replay-copy')).toBeNull();
  });

  it('完成态没有产物路径（RUI-8）：整行不渲染，也不给 [复制路径]', async () => {
    const api = fakeApi();
    const c = await completed(api, null);
    mount(c);

    expect(screen.queryByTestId('replay-output-row')).toBeNull();
    expect(screen.queryByTestId('replay-output')).toBeNull();
    expect(screen.queryByTestId('replay-copy')).toBeNull();
    expect(screen.getByTestId('replay-change')).toBeTruthy();
    expect(screen.getByTestId('replay-close')).toBeTruthy();
  });
});

describe('三态路径行统一（RUI-22 / RUI-23）', () => {
  it('失败态：有产物时与完成态同一结构；长路径省略、title 与复制用完整值', async () => {
    const api = fakeApi();
    const c = await failed(api, LONG_OUT);
    mount(c);

    expect(screen.getByTestId('replay-phase')).toHaveTextContent('失败');
    expectUnifiedPathRow(LONG_OUT);

    // RUI-23：失败态没有实心按钮（[重新选择文件][关闭] 都是次级）。
    expect(solidButtons()).toEqual([]);
    expect(screen.getByTestId('replay-reselect')).toHaveAttribute('data-variant', 'secondary');
    expect(screen.getByTestId('replay-close')).toHaveAttribute('data-variant', 'secondary');

    await fireEvent.click(screen.getByTestId('replay-copy'));
    await vi.advanceTimersByTimeAsync(0);
    expect(copyText).toHaveBeenCalledWith(LONG_OUT);
    const copied = screen.getByTestId('replay-copied');
    expect(copied).toHaveTextContent('已复制');
    expect(screen.getByTestId('replay-output-row').contains(copied)).toBe(true);
  });

  it('中断态：与完成态同一结构；长路径省略、title 与复制用完整值', async () => {
    const api = fakeApi();
    const { c } = await interrupted(api, [line(0), line(1)], LONG_OUT);
    mount(c);

    expectUnifiedPathRow(LONG_OUT);

    // RUI-23：中断态唯一实心按钮是 [继续]；[换文件][关闭] 次级，[丢弃] 描边危险色。
    expect(solidButtons().map((b) => b.textContent?.trim())).toEqual(['继续']);
    expect(screen.getByTestId('replay-change')).toHaveAttribute('data-variant', 'secondary');
    expect(screen.getByTestId('replay-close')).toHaveAttribute('data-variant', 'secondary');

    await fireEvent.click(screen.getByTestId('replay-copy'));
    await vi.advanceTimersByTimeAsync(0);
    expect(copyText).toHaveBeenCalledWith(LONG_OUT);
    const copied = screen.getByTestId('replay-copied');
    expect(copied).toHaveTextContent('已复制');
    expect(screen.getByTestId('replay-output-row').contains(copied)).toBe(true);
  });

  it('中断态没有产物：整行不出现，也不给 [复制路径]', async () => {
    const api = fakeApi();
    const { c } = await interrupted(api, [line(0)], null);
    mount(c);

    expect(screen.queryByTestId('replay-output-row')).toBeNull();
    expect(screen.queryByTestId('replay-output')).toBeNull();
    expect(screen.queryByTestId('replay-copy')).toBeNull();
    expect(screen.getByTestId('replay-continue')).toBeTruthy();
  });
});

describe('入口与关闭—重开（RUI-1 / RUI-16）', () => {
  it('入口按 replay_current 换字；关闭中断态后入口是「继续未完成的重跑」', async () => {
    const api = fakeApi({
      current: vi.fn(() => ok({ run_id: 'r1', state: 'interrupted', done: 3 })),
      status: vi.fn(() =>
        ok(status('interrupted', { done: 3, lines: [line(0), line(1), line(2)], output_jsonl: OUT })),
      ),
    });
    const c = new ReplayController(api);
    await c.init();
    expect(c.entry).toEqual({ key: 'replay.entry.interrupted', done: 3 });
    await c.openEntry();
    expect(c.phase).toBe('interrupted');
    c.close();
    expect(c.entry.key).toBe('replay.entry.interrupted');
    expect(c.phase).toBe('closed');
    expect(api.abandon).not.toHaveBeenCalled();
  });

  it('Esc 关面板回入口、运行不受影响（门 3 Esc）', async () => {
    const api = fakeApi();
    const c = await selected(api);
    mount(c);
    await fireEvent.click(screen.getByTestId('replay-start'));
    await vi.advanceTimersByTimeAsync(0);
    expect(screen.getByTestId('replay-phase')).toHaveTextContent('重跑中');
    // 关闭时控制器会重读 replay_current；真实后端在运行中返回 running，入口保持「重跑中」。
    api.current = vi.fn(() => ok({ run_id: 'r1', state: 'running', done: 0 })) as unknown as ReplayApi['current'];
    await fireEvent.keyDown(window, { key: 'Escape' });
    await vi.advanceTimersByTimeAsync(0);
    expect(screen.queryByTestId('replay-panel')).toBeNull();
    expect(api.cancel).not.toHaveBeenCalled();
    expect(c.entry.key).toBe('replay.entry.running');
  });

  it('replay_current 不可用（RUI-12）：点入口不弹文件框，只显示就绪提示与关闭', async () => {
    const api = fakeApi({
      current: vi.fn(() => fail('unavailable:replay')),
    });
    const c = new ReplayController(api);
    await c.init();
    expect(c.entry.key).toBe('replay.entry.idle');
    await c.openEntry();
    mount(c);
    expect(
      screen.getByText(
        '重跑功能没有就绪：退出同传箱后重新打开；还不行就双击安装包重新安装（设置与历史会保留）。',
      ),
    ).toBeTruthy();
    expect(api.pickWav).not.toHaveBeenCalled();
    expect(screen.getByTestId('replay-close')).toBeTruthy();
  });
});

function c_phase(): string {
  // 换文件确认后控制器是新的已选态；这里从 DOM 反推，避免测试读控制器私有状态。
  return screen.queryByTestId('replay-start') ? 'selected' : 'other';
}

// ───────────── HistoryPage 内的唯一入口（RUI-1） ─────────────

const SESSION: SessionSummary = {
  id: 1,
  started_at: new Date(2026, 11, 10, 10, 0).getTime(),
  ended_at: new Date(2026, 11, 10, 10, 30).getTime(),
  title: null,
  utt_count: 3,
  source: 'record',
  status: 'ended',
  has_summary: false,
};

function historyApi(): HistoryApi {
  return {
    listSessions: vi.fn(() => ok([SESSION])),
    getSession: vi.fn(() =>
      ok({ session: SESSION, lines: [], speakers: [], summary: null }),
    ),
    searchHistory: vi.fn(() => ok([])),
    renameSession: vi.fn(() => ok(SESSION)),
    deleteSession: vi.fn(() => ok(null)),
    clearHistory: vi.fn(() => ok(null)),
    historyDiskUsage: vi.fn(() => ok(0)),
    scrubHistory: vi.fn(() => ok(null)),
  } as unknown as HistoryApi;
}

describe('历史页入口（RUI-1 / RUI-12）', () => {
  it('唯一入口随 replay_current 换字；点开直接回运行视图，不弹文件框', async () => {
    const replayApi = fakeApi({
      current: vi.fn(() => ok({ run_id: 'r1', state: 'running', done: 4 })),
      status: vi.fn(() =>
        ok(status('running', { done: 4, lines: [line(0), line(1), line(2), line(3)] })),
      ),
    });
    render(HistoryPage, {
      props: {
        recording: false,
        onToggleRecord: vi.fn(),
        notify: vi.fn(),
        api: historyApi(),
        now: () => new Date(2026, 11, 10, 15, 0).getTime(),
        replayApi,
      } as never,
    });
    const entry = await screen.findByTestId('hp-replay');
    await waitFor(() => expect(entry).toHaveTextContent('重跑中 · 4 句'));
    await fireEvent.click(entry);
    await vi.advanceTimersByTimeAsync(500);
    expect(replayApi.pickWav).not.toHaveBeenCalled();
    expect(screen.getByTestId('replay-panel')).toBeTruthy();
  });

  it('关闭面板与 Esc 关面板后焦点回到入口按钮（门 3 焦点返回）', async () => {
    render(HistoryPage, {
      props: {
        recording: false,
        onToggleRecord: vi.fn(),
        notify: vi.fn(),
        api: historyApi(),
        now: () => new Date(2026, 11, 10, 15, 0).getTime(),
        replayApi: fakeApi(),
      } as never,
    });
    const entry = await screen.findByTestId('hp-replay');
    await fireEvent.click(entry);
    await vi.advanceTimersByTimeAsync(0);
    expect(screen.getByTestId('replay-panel')).toBeTruthy();
    await fireEvent.click(screen.getByTestId('replay-close'));
    await vi.advanceTimersByTimeAsync(0);
    expect(screen.queryByTestId('replay-panel')).toBeNull();
    expect(document.activeElement).toBe(entry);
    await fireEvent.click(entry);
    await vi.advanceTimersByTimeAsync(0);
    expect(screen.getByTestId('replay-panel')).toBeTruthy();
    await fireEvent.keyDown(window, { key: 'Escape' });
    await vi.advanceTimersByTimeAsync(0);
    expect(screen.queryByTestId('replay-panel')).toBeNull();
    expect(document.activeElement).toBe(entry);
  });

  it('空库也保留入口：没有历史记录仍能选 WAV，面板照常打开', async () => {
    const emptyHistory = {
      ...historyApi(),
      listSessions: vi.fn(() => ok([])),
    } as unknown as HistoryApi;
    render(HistoryPage, {
      props: {
        recording: false,
        onToggleRecord: vi.fn(),
        notify: vi.fn(),
        api: emptyHistory,
        now: () => new Date(2026, 11, 10, 15, 0).getTime(),
        replayApi: fakeApi(),
      } as never,
    });
    expect(await screen.findByTestId('hp-empty')).toBeTruthy();
    const entry = screen.getByTestId('hp-replay');
    expect(entry).toHaveTextContent('从 WAV 文件重跑…');
    expect(screen.queryByTestId('hp-query')).toBeNull();
    await fireEvent.click(entry);
    await vi.advanceTimersByTimeAsync(0);
    expect(screen.getByTestId('replay-panel')).toBeTruthy();
  });

  it('服务未就绪时入口不禁用；点开不弹文件框，只显示那句与关闭', async () => {
    const replayApi = fakeApi({ current: vi.fn(() => fail('unavailable:replay')) });
    render(HistoryPage, {
      props: {
        recording: false,
        onToggleRecord: vi.fn(),
        notify: vi.fn(),
        api: historyApi(),
        now: () => new Date(2026, 11, 10, 15, 0).getTime(),
        replayApi,
      } as never,
    });
    const entry = await screen.findByTestId('hp-replay');
    expect(entry).toBeEnabled();
    expect(entry).toHaveTextContent('从 WAV 文件重跑…');
    await fireEvent.click(entry);
    await vi.advanceTimersByTimeAsync(0);
    expect(replayApi.pickWav).not.toHaveBeenCalled();
    expect(
      screen.getByText(
        '重跑功能没有就绪：退出同传箱后重新打开；还不行就双击安装包重新安装（设置与历史会保留）。',
      ),
    ).toBeTruthy();
  });
});

describe('卸载（#135 门 2 minor 2）', () => {
  it('dispose 后让在途状态请求 resolve，不再排下一次轮询、不再调服务', async () => {
    let resolveStatus: ((v: unknown) => void) | null = null;
    const api = fakeApi();
    api.status = vi.fn(
      () =>
        new Promise((resolve) => {
          resolveStatus = resolve as (v: unknown) => void;
        }),
    ) as unknown as ReplayApi['status'];
    const c = await selected(api);
    await c.start();
    await vi.advanceTimersByTimeAsync(0);
    expect(api.status).toHaveBeenCalledTimes(1);
    c.dispose();
    resolveStatus!(await ok(status('running')));
    await vi.advanceTimersByTimeAsync(500);
    expect(api.status).toHaveBeenCalledTimes(1);
  });

  it('dispose 后让在途 replay_current resolve，不再排下一次轮询', async () => {
    let resolveCurrent: ((v: unknown) => void) | null = null;
    const api = fakeApi();
    api.current = vi.fn(
      () =>
        new Promise((resolve) => {
          resolveCurrent = resolve as (v: unknown) => void;
        }),
    ) as unknown as ReplayApi['current'];
    const c = new ReplayController(api);
    const initDone = c.init();
    await vi.advanceTimersByTimeAsync(0);
    expect(api.current).toHaveBeenCalledTimes(1);
    c.dispose();
    resolveCurrent!(await ok({ run_id: 'r1', state: 'running', done: 1 }));
    await initDone;
    await vi.advanceTimersByTimeAsync(1000);
    expect(api.current).toHaveBeenCalledTimes(1);
  });
});
