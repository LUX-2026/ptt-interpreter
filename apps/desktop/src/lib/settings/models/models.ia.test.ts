import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import ModelsPage from './ModelsPage.svelte';
import type { DownloadProgressEvent, Leftovers, ModelRow, PackInfo } from './types';

afterEach(cleanup);

const MB = 1024 ** 2;
const GB = 1024 ** 3;

const row = (id: string, over: Partial<ModelRow> = {}): ModelRow => ({
  id,
  name: `模型${id}`,
  size_bytes: 100 * MB,
  status: 'ready',
  note: 'x',
  core: false,
  source: 'installed',
  job: null,
  in_plan: true,
  runnable: true,
  engine: null,
  languages: [],
  voice_slots: [],
  in_use_slots: [],
  ...over,
});

const pack = (over: Partial<PackInfo> = {}): PackInfo => ({
  pack: 'minimal',
  plan: 'minimal',
  diskFreeBytes: 42.1 * GB,
  ...over,
});

const noLeftovers: Leftovers = { totalBytes: 0, items: [] };

const ev = (model: string, done: number, total: number, state: DownloadProgressEvent['state'] = 'running'): DownloadProgressEvent => ({
  model,
  file: 'f.bin',
  done_bytes: done,
  total_bytes: total,
  mirror: '国内镜像 1',
  state,
});

describe('模型页 IA：状态行与组合', () => {
  it('推荐包：推荐组合徽标、模型随应用提供只说一次、没有更改组合', () => {
    render(ModelsPage, {
      rows: [row('vad', { source: 'bundled' }), row('tts_fixed', { source: 'bundled', engine: 'kokoro', languages: ['zh', 'en'] })],
      pack: pack({ pack: 'recommended', plan: 'recommended' }),
      leftovers: noLeftovers,
    });
    expect(screen.getByTestId('md-plan-badge')).toHaveTextContent('推荐组合');
    expect(screen.getAllByText('模型随应用提供')).toHaveLength(1);
    expect(screen.queryByTestId('md-change-combo')).toBeNull();
    expect(screen.getByTestId('md-disk')).toHaveTextContent('磁盘可用 42.1 GB');
    expect(screen.queryByTestId('md-source-bundled-vad')).toBeNull();
  });

  it('最小包：最小组合徽标、还没有下载模型、有更改组合；应用推荐组合走 onSetPlan', async () => {
    const onSetPlan = vi.fn().mockResolvedValue(undefined);
    render(ModelsPage, {
      rows: [row('asr', { status: 'missing', source: 'download', in_plan: true })],
      pack: pack({ plan: 'minimal', diskFreeBytes: 10 * GB }),
      leftovers: noLeftovers,
      onSetPlan,
    });
    expect(screen.getByTestId('md-plan-badge')).toHaveTextContent('最小组合');
    expect(screen.getByTestId('md-summary')).toHaveTextContent('还没有下载模型');
    const trigger = screen.getByTestId('md-change-combo');
    await fireEvent.click(trigger);
    const dialog = screen.getByRole('dialog');
    expect(dialog).toBeInTheDocument();
    const recommended = screen.getByTestId('md-plan-option-recommended') as HTMLInputElement;
    expect(recommended.checked).toBe(false);
    await fireEvent.click(recommended);
    await fireEvent.click(screen.getByTestId('md-plan-apply'));
    await waitFor(() => expect(onSetPlan).toHaveBeenCalledWith('recommended'));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  });

  it('包损坏：横幅说明并只给重装引导，没有更改组合与下载', () => {
    render(ModelsPage, {
      rows: [row('vad', { status: 'missing', source: 'download', in_plan: true })],
      pack: pack({ pack: 'broken', plan: 'custom' }),
      leftovers: noLeftovers,
      onDownload: vi.fn(),
    });
    expect(screen.getByTestId('md-pack-broken')).toBeInTheDocument();
    expect(screen.queryByTestId('md-change-combo')).toBeNull();
    expect(screen.queryByTestId('md-download-vad')).toBeNull();
    expect(screen.getByTestId('md-pack-broken-vad')).toHaveTextContent('重新安装');
  });

  it('推荐包缺随包成员：按包不完整处理，只给重装引导，不给下载/修复', () => {
    render(ModelsPage, {
      rows: [row('vad', { status: 'missing', source: 'bundled', in_plan: true })],
      pack: pack({ pack: 'recommended', plan: 'recommended' }),
      leftovers: noLeftovers,
      onDownload: vi.fn(),
    });
    expect(screen.getByTestId('md-pack-broken')).toBeInTheDocument();
    expect(screen.queryByTestId('md-download-vad')).toBeNull();
    expect(screen.queryByTestId('md-repair-vad')).toBeNull();
    expect(screen.getByTestId('md-pack-broken-vad')).toHaveTextContent('重新安装');
  });

  it('包型读不到：徽标写「无法确认」，不冒充推荐/损坏，不给更改组合与下载结论', () => {
    render(ModelsPage, {
      rows: [row('asr', { status: 'missing', source: 'download', in_plan: true })],
      pack: pack({ pack: 'unknown', plan: 'unknown' }),
      leftovers: noLeftovers,
      onDownload: vi.fn(),
    });
    const badge = screen.getByTestId('md-plan-badge');
    expect(badge).toHaveTextContent('无法确认');
    expect(badge).not.toHaveTextContent('推荐组合');
    expect(badge).not.toHaveTextContent('最小组合');
    expect(screen.queryByTestId('md-change-combo')).toBeNull();
    expect(screen.queryByTestId('md-needs-download')).toBeNull();
    expect(screen.queryByTestId('md-pack-bundled-note')).toBeNull();
    expect(screen.queryByTestId('md-pack-broken')).toBeNull();
  });

  it('更改组合弹层：Esc 关闭并把焦点还给触发按钮', async () => {
    render(ModelsPage, {
      rows: [row('asr', { status: 'missing', source: 'download' })],
      pack: pack({ plan: 'minimal' }),
      leftovers: noLeftovers,
      onSetPlan: vi.fn(),
    });
    const trigger = screen.getByTestId('md-change-combo');
    trigger.focus();
    await fireEvent.click(trigger);
    await waitFor(() => expect(document.activeElement?.getAttribute('data-testid')).toBe('md-plan-option-minimal'));
    await fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' });
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(document.activeElement).toBe(trigger);
  });

  it('更改组合弹层：Tab 在弹层内循环，不逃逸到背后的页面', async () => {
    render(ModelsPage, {
      rows: [row('asr', { status: 'missing', source: 'download' })],
      pack: pack({ plan: 'minimal' }),
      leftovers: noLeftovers,
      onSetPlan: vi.fn(),
    });
    const trigger = screen.getByTestId('md-change-combo');
    trigger.focus();
    await fireEvent.click(trigger);
    const dialog = screen.getByRole('dialog');
    const recommended = screen.getByTestId('md-plan-option-recommended');
    const apply = screen.getByTestId('md-plan-apply');
    apply.focus();
    await fireEvent.keyDown(dialog, { key: 'Tab' });
    expect(document.activeElement).toBe(recommended);
    recommended.focus();
    await fireEvent.keyDown(dialog, { key: 'Tab', shiftKey: true });
    expect(document.activeElement).toBe(apply);
  });

  it('应用组合后触发按钮消失时，焦点回到页标题', async () => {
    let resolvePlan: () => void = () => {};
    const onSetPlan = vi.fn(() => new Promise<void>((resolve) => (resolvePlan = resolve)));
    const base = { rows: [row('asr', { status: 'missing', source: 'download' })], leftovers: noLeftovers };
    const { rerender } = render(ModelsPage, { ...base, pack: pack({ plan: 'minimal' }), onSetPlan });
    await fireEvent.click(screen.getByTestId('md-change-combo'));
    await fireEvent.click(screen.getByTestId('md-plan-apply'));
    await rerender({ ...base, pack: pack({ pack: 'recommended', plan: 'recommended' }), onSetPlan });
    resolvePlan();
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(document.getElementById('models-title')));
  });
});

describe('模型页 IA：分组、排序与折叠', () => {
  it('组内按在用→就绪→组合内未就绪→可追加→其余；其余折叠且有 aria-expanded', async () => {
    const rows = [
      row('punct', { status: 'missing', source: 'download', in_plan: false, runnable: false, name: '断句' }),
      row('asr', { status: 'missing', source: 'download', in_plan: true, name: '语音识别' }),
      row('vad', { name: '语音活动检测' }),
      row('asr_stream', { name: '流式草稿' }),
      row('spk_embed', { status: 'missing', source: 'download', in_plan: false, name: '说话人' }),
    ];
    render(ModelsPage, { rows, pack: pack(), leftovers: noLeftovers });
    const list = screen.getByTestId('md-list-listen');
    const names = [...list.querySelectorAll('[data-testid^="md-name-"]')].map((n) => n.textContent?.trim());
    expect(names.slice(0, 4)).toEqual(['语音活动检测', '流式草稿', '语音识别', '说话人']);
    const fold = screen.getByTestId('md-fold-listen');
    expect(fold).toHaveAttribute('aria-expanded', 'false');
    expect(fold).toHaveTextContent('还有 1 个');
    await fireEvent.click(fold);
    expect(fold).toHaveAttribute('aria-expanded', 'true');
    expect(screen.getByTestId('md-name-punct')).toBeInTheDocument();
  });

  it('行徽标：组合内/使用中分开；可追加模型标可追加并可下载；推荐包不重复来源徽标', () => {
    render(ModelsPage, {
      rows: [
        row('tts_melo', { in_plan: true, in_use_slots: ['tts_zh'], engine: 'melo', languages: ['zh'], voice_slots: ['tts_zh'], source: 'bundled' }),
        row('tts_fixed', { in_plan: false, status: 'missing', source: 'download', engine: 'kokoro', languages: ['zh', 'en'], voice_slots: ['tts_zh', 'tts_en'] }),
      ],
      pack: pack({ pack: 'recommended', plan: 'recommended' }),
      leftovers: noLeftovers,
      onDownload: vi.fn(),
    });
    expect(screen.getByTestId('md-in-plan-tts_melo')).toHaveTextContent('组合内');
    expect(screen.getByTestId('md-in-use-tts_melo')).toHaveTextContent('使用中');
    expect(screen.getByTestId('md-optional-tts_fixed')).toHaveTextContent('可追加');
    expect(screen.getByTestId('md-download-tts_fixed')).toBeInTheDocument();
    expect(screen.queryByTestId('md-source-bundled-tts_melo')).toBeNull();
  });
});

describe('模型页 IA：暂停、删除与旧副本', () => {
  it('暂停行显示已下载字节，可继续或删除部分文件', async () => {
    const onDownload = vi.fn().mockResolvedValue(undefined);
    const onDelete = vi.fn().mockResolvedValue(undefined);
    const paused = row('tts_fixed', {
      status: 'missing',
      source: 'download',
      in_plan: false,
      engine: 'kokoro',
      job: { state: 'cancelled', done_bytes: 12 * MB, total_bytes: 100 * MB, mirror: null, failure: null },
    });
    render(ModelsPage, { rows: [paused], pack: pack(), leftovers: noLeftovers, onDownload, onDelete });
    expect(screen.getByTestId('md-status-tts_fixed')).toHaveTextContent('已暂停 · 已下载 12 MB');
    await fireEvent.click(screen.getByTestId('md-resume-tts_fixed'));
    await waitFor(() => expect(onDownload).toHaveBeenCalledWith('tts_fixed'));
    await waitFor(() => expect(document.activeElement).toBe(screen.getByTestId('md-name-tts_fixed')));
    await fireEvent.click(screen.getByTestId('md-delete-tts_fixed'));
    expect(screen.getByTestId('md-delete-tts_fixed')).toHaveTextContent('确认删除');
    expect(document.activeElement).toBe(screen.getByTestId('md-delete-tts_fixed'));
    await fireEvent.keyDown(screen.getByTestId('md-delete-tts_fixed'), { key: 'Escape' });
    expect(screen.getByTestId('md-delete-tts_fixed')).toHaveTextContent('删除部分文件');
  });

  it('下载/取消后焦点留在该行，不会掉到 body', async () => {
    const onDownload = vi.fn().mockResolvedValue(undefined);
    const onCancel = vi.fn().mockResolvedValue(undefined);
    const { unmount } = render(ModelsPage, {
      rows: [row('tts_fixed', { status: 'missing', source: 'download', in_plan: false, engine: 'kokoro' })],
      pack: pack(),
      leftovers: noLeftovers,
      onDownload,
    });
    await fireEvent.click(screen.getByTestId('md-download-tts_fixed'));
    await waitFor(() => expect(onDownload).toHaveBeenCalledWith('tts_fixed'));
    await waitFor(() => expect(document.activeElement).toBe(screen.getByTestId('md-name-tts_fixed')));
    unmount();
    render(ModelsPage, {
      rows: [row('tts_fixed', { status: 'downloading', source: 'download', in_plan: false, engine: 'kokoro', name: '中文声音' })],
      progress: { tts_fixed: ev('tts_fixed', 25 * MB, 100 * MB) },
      pack: pack(),
      leftovers: noLeftovers,
      onCancel,
    });
    await fireEvent.click(screen.getByTestId('md-cancel-tts_fixed'));
    // 后端 `models_cancel()` 暂停全部任务；只有一条任务时行内暂停等价，但不传行 id 假装只停这一行。
    await waitFor(() => expect(onCancel).toHaveBeenCalledTimes(1));
    expect(onCancel.mock.calls[0]).toEqual([]);
    await waitFor(() => expect(document.activeElement).toBe(screen.getByTestId('md-name-tts_fixed')));
  });

  it('删除确认接管焦点，Esc 取消并归还；核心与 bundled 无删除入口', async () => {
    const onDelete = vi.fn().mockResolvedValue(undefined);
    const { unmount } = render(ModelsPage, {
      rows: [row('tts_fixed', { source: 'installed', engine: 'kokoro', languages: ['zh'] })],
      pack: pack(),
      leftovers: noLeftovers,
      onDelete,
    });
    const del = screen.getByTestId('md-delete-tts_fixed');
    await fireEvent.click(del);
    expect(document.activeElement).toBe(del);
    await fireEvent.keyDown(del, { key: 'Escape' });
    expect(del).toHaveTextContent('删除');
    expect(document.activeElement).toBe(del);
    unmount();
    const { unmount: u2 } = render(ModelsPage, {
      rows: [row('a', { core: true, source: 'installed' }), row('b', { source: 'bundled' })],
      pack: pack(),
      leftovers: noLeftovers,
      onDelete,
    });
    expect(screen.queryByTestId('md-delete-a')).toBeNull();
    expect(screen.queryByTestId('md-delete-b')).toBeNull();
    u2();
  });

  it('旧副本组默认折叠、标题带总占用；删除副本二次确认并接管焦点', async () => {
    const onDeleteLeftover = vi.fn().mockResolvedValue(undefined);
    const leftovers: Leftovers = {
      totalBytes: 342 * MB,
      items: [{ id: 'vad', name: '语音活动检测', bytes: 342 * MB }],
    };
    render(ModelsPage, { rows: [row('vad')], pack: pack({ pack: 'recommended', plan: 'recommended' }), leftovers, onDeleteLeftover });
    const section = screen.getByTestId('models-group-leftovers');
    expect(section).toHaveTextContent('不再使用的文件 · 1 个 · 342 MB');
    const toggle = screen.getByTestId('md-leftovers-toggle');
    expect(toggle).toHaveAttribute('aria-expanded', 'false');
    expect(screen.getByTestId('md-leftover-vad')).not.toBeVisible();
    await fireEvent.click(toggle);
    expect(toggle).toHaveAttribute('aria-expanded', 'true');
    const del = screen.getByTestId('md-leftover-delete-vad');
    await fireEvent.click(del);
    expect(del).toHaveTextContent('确认删除副本');
    await fireEvent.keyDown(del, { key: 'Escape' });
    expect(del).toHaveTextContent('删除副本');
    await fireEvent.click(del);
    await fireEvent.click(del);
    await waitFor(() => expect(onDeleteLeftover).toHaveBeenCalledWith('vad'));
  });

  it('删除副本后焦点落到下一项；删完最后一项回到页标题', async () => {
    const items = [
      { id: 'vad', name: '语音活动检测', bytes: 100 * MB },
      { id: 'punct', name: '断句', bytes: 242 * MB },
    ];
    let resolveDelete: (freed: number) => void = () => {};
    const onDeleteLeftover = vi.fn(() => new Promise<number>((resolve) => (resolveDelete = resolve)));
    const base = { rows: [row('vad')], pack: pack({ pack: 'recommended', plan: 'recommended' }) };
    const { rerender } = render(ModelsPage, { ...base, leftovers: { totalBytes: 342 * MB, items }, onDeleteLeftover });
    await fireEvent.click(screen.getByTestId('md-leftovers-toggle'));
    await fireEvent.click(screen.getByTestId('md-leftover-delete-vad'));
    await fireEvent.click(screen.getByTestId('md-leftover-delete-vad'));
    await rerender({ ...base, leftovers: { totalBytes: 242 * MB, items: items.slice(1) }, onDeleteLeftover });
    resolveDelete(100 * MB);
    await waitFor(() => expect(document.activeElement).toBe(screen.getByTestId('md-leftover-delete-punct')));
    await fireEvent.click(screen.getByTestId('md-leftover-delete-punct'));
    await fireEvent.click(screen.getByTestId('md-leftover-delete-punct'));
    await rerender({ ...base, leftovers: noLeftovers, onDeleteLeftover });
    resolveDelete(242 * MB);
    await waitFor(() => expect(document.activeElement).toBe(document.getElementById('models-title')));
  });
});

describe('模型页 IA：深链、进度与播报', () => {
  it('深链到说出来：焦点到组标题、高亮并播报组内模型数', async () => {
    render(ModelsPage, {
      rows: [row('vad'), row('tts_melo', { engine: 'melo', languages: ['zh'], voice_slots: ['tts_zh'] })],
      pack: pack(),
      leftovers: noLeftovers,
      focus: 'models-speak',
    });
    const heading = await screen.findByTestId('models-speak-title');
    await waitFor(() => expect(document.activeElement).toBe(heading));
    expect(screen.getByTestId('models-group-speak')).toHaveClass('highlighted');
    expect(screen.getByTestId('md-live')).toHaveTextContent('已定位到 说出来，1 个模型');
  });

  it('深链到组同时展开该组折叠区', async () => {
    render(ModelsPage, {
      rows: [row('vad'), row('tts_melo', { engine: 'melo' }), row('tts_fixed', { engine: 'kokoro', status: 'missing', source: 'download', in_plan: false, runnable: false })],
      pack: pack(),
      leftovers: noLeftovers,
      focus: 'models-speak',
    });
    const fold = await screen.findByTestId('md-fold-speak');
    await waitFor(() => expect(fold).toHaveAttribute('aria-expanded', 'true'));
    expect(screen.getByTestId('md-name-tts_fixed')).toBeVisible();
  });

  it('进度条有名称与 aria-valuetext；开始/完成/失败/暂停写 live region，不播报每次百分比', async () => {
    const { rerender } = render(ModelsPage, {
      rows: [row('tts_melo', { status: 'downloading', engine: 'melo', languages: ['zh'], voice_slots: ['tts_zh'], source: 'download' })],
      progress: { tts_melo: ev('tts_melo', 25 * MB, 100 * MB) },
      pack: pack(),
      leftovers: noLeftovers,
      announcement: { text: '开始下载 模型tts_melo，100 MB', assertive: false, seq: 1 },
    });
    const bar = screen.getByTestId('md-bar-tts_melo');
    expect(bar).toHaveAttribute('aria-label', '正在下载 模型tts_melo');
    expect(bar.getAttribute('aria-valuetext')).toContain('25%');
    expect(bar.getAttribute('aria-valuetext')).toContain('国内镜像 1');
    expect(screen.getByTestId('md-live')).toHaveTextContent('开始下载 模型tts_melo');
    await rerender({ progress: { tts_melo: ev('tts_melo', 100 * MB, 100 * MB, 'done') }, announcement: { text: '模型tts_melo下载完成', assertive: false, seq: 2 } });
    await waitFor(() => expect(screen.getByTestId('md-live')).toHaveTextContent('模型tts_melo下载完成'));
    await rerender({ progress: { tts_melo: ev('tts_melo', 50 * MB, 100 * MB) }, announcement: { text: '模型tts_melo下载完成', assertive: false, seq: 2 } });
    expect(screen.getByTestId('md-live')).not.toHaveTextContent('%');
  });

  it('页内没有搜索框；设置搜索只命中入口（搜索索引单独由 search.test 覆盖）', () => {
    const { container } = render(ModelsPage, { rows: [row('vad')], pack: pack(), leftovers: noLeftovers });
    expect(container.querySelector('input[type="search"]')).toBeNull();
    expect(screen.queryByTestId('settings-search-input')).toBeNull();
  });
});

describe('模型页 IA：行状态与不可运行', () => {
  it('本机不可运行无下载按钮，只给原因；非 TTS 不显示语言标签', () => {
    render(ModelsPage, {
      rows: [row('tts_fixed', { status: 'missing', source: 'download', runnable: false, engine: 'kokoro', languages: ['zh', 'en'], voice_slots: ['tts_zh'] })],
      pack: pack(),
      leftovers: noLeftovers,
      onDownload: vi.fn(),
    });
    expect(screen.getByTestId('md-not-runnable-tts_fixed')).toHaveTextContent('不支持');
    expect(screen.queryByTestId('md-download-tts_fixed')).toBeNull();
    expect(screen.queryByTestId('md-repair-tts_fixed')).toBeNull();
  });

  it('本机不可运行但已下载、非核心的行：仍可删除释放磁盘', async () => {
    const onDelete = vi.fn().mockResolvedValue(undefined);
    render(ModelsPage, {
      rows: [row('tts_fixed', { status: 'ready', source: 'installed', runnable: false, engine: 'kokoro' })],
      pack: pack(),
      leftovers: noLeftovers,
      onDelete,
    });
    expect(screen.getByTestId('md-not-runnable-tts_fixed')).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('md-delete-tts_fixed'));
    expect(screen.getByTestId('md-delete-tts_fixed')).toHaveTextContent('确认删除');
    await fireEvent.click(screen.getByTestId('md-delete-tts_fixed'));
    await waitFor(() => expect(onDelete).toHaveBeenCalledWith('tts_fixed'));
  });

  it('本机不可运行且没有下载副本的行：没有删除入口', () => {
    render(ModelsPage, {
      rows: [row('tts_fixed', { status: 'missing', source: 'download', runnable: false, engine: 'kokoro' })],
      pack: pack(),
      leftovers: noLeftovers,
      onDelete: vi.fn(),
    });
    expect(screen.getByTestId('md-not-runnable-tts_fixed')).toBeInTheDocument();
    expect(screen.queryByTestId('md-delete-tts_fixed')).toBeNull();
  });

  it('声音行显示语言与影响槽', () => {
    render(ModelsPage, {
      rows: [row('tts_melo', { engine: 'melo', languages: ['zh'], voice_slots: ['tts_zh'], in_plan: true })],
      pack: pack(),
      leftovers: noLeftovers,
    });
    expect(screen.getByTestId('md-langs-tts_melo')).toHaveTextContent('中文');
    expect(screen.getByTestId('md-slots-tts_melo')).toHaveTextContent('中文声音');
  });

  it('失败提示同时说明模型名与下一步', () => {
    render(ModelsPage, {
      rows: [row('tts_fixed', { status: 'missing', source: 'download', engine: 'kokoro' })],
      failures: { tts_fixed: { kind: 'download' } },
      pack: pack(),
      leftovers: noLeftovers,
    });
    expect(screen.getByTestId('md-fail-tts_fixed')).toHaveTextContent('模型tts_fixed：下载失败');
    expect(screen.getByTestId('md-fail-retry-tts_fixed')).toBeInTheDocument();
  });
});

describe('模型页 IA：包不完整、读失败与标题', () => {
  it('包不完整时不再说「模型随应用提供」，避免与「包不完整」横幅自相矛盾', () => {
    render(ModelsPage, {
      rows: [row('vad', { status: 'missing', source: 'bundled' })],
      pack: pack({ pack: 'recommended', plan: 'recommended' }),
      leftovers: noLeftovers,
    });
    expect(screen.getByTestId('md-pack-broken')).toBeInTheDocument();
    expect(screen.queryByTestId('md-pack-bundled-note')).toBeNull();
  });

  it('包不完整：只在真正缺失/损坏的行写重装引导，就绪行不背锅', () => {
    render(ModelsPage, {
      rows: [
        row('vad', { source: 'bundled', status: 'ready' }),
        row('asr', { source: 'download', status: 'missing', in_plan: true }),
        row('tts_fixed', { source: 'bundled', status: 'missing', engine: 'kokoro' }),
      ],
      pack: pack({ pack: 'recommended', plan: 'recommended' }),
      leftovers: noLeftovers,
    });
    expect(screen.getByTestId('md-pack-broken-asr')).toBeInTheDocument();
    expect(screen.getByTestId('md-pack-broken-tts_fixed')).toBeInTheDocument();
    expect(screen.queryByTestId('md-pack-broken-vad')).toBeNull();
  });

  it('刷新失败且有旧清单：错误与重试显示在列表之上，旧行仍可看', () => {
    render(ModelsPage, {
      rows: [row('vad')],
      pack: pack(),
      leftovers: noLeftovers,
      loadError: '读不到模型清单',
      onReload: vi.fn(),
    });
    const failed = screen.getByTestId('md-load-failed');
    expect(failed).toHaveTextContent('读不到模型清单');
    expect(screen.getByTestId('md-reload')).toBeInTheDocument();
    const list = screen.getByTestId('md-list-listen');
    expect(list).toBeInTheDocument();
    expect(failed.compareDocumentPosition(list) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it('磁盘提示与红色警告用同一份「待修复字节」：两处文字逐字相同', () => {
    render(ModelsPage, {
      rows: [row('asr', { status: 'missing', source: 'download', size_bytes: 100 * MB })],
      pack: null,
      diskFreeBytes: 50 * MB,
      leftovers: noLeftovers,
    });
    const disk = screen.getByTestId('md-disk');
    const short = screen.getByTestId('md-disk-short');
    expect(short).toHaveTextContent('磁盘空间不够');
    expect(short.textContent).toBe(disk.textContent);
  });

  it('二级页不重复页面头的「本机模型」标题：section 只用 aria-label 标注', () => {
    render(ModelsPage, { rows: [row('vad')], pack: pack(), leftovers: noLeftovers });
    expect(screen.queryByRole('heading', { name: '本机模型' })).toBeNull();
    expect(screen.getByTestId('models-page')).toHaveAttribute('aria-label', '本机模型');
  });

  it('删除确认按钮带可访问的影响说明，不再只有旁边一段孤立文字', async () => {
    render(ModelsPage, {
      rows: [row('tts_fixed', { source: 'installed', engine: 'kokoro', languages: ['zh'] })],
      pack: pack(),
      leftovers: noLeftovers,
      onDelete: vi.fn(),
    });
    const del = screen.getByTestId('md-delete-tts_fixed');
    expect(del).not.toHaveAttribute('aria-describedby');
    await fireEvent.click(del);
    expect(del).toHaveAttribute('aria-describedby', 'md-delete-impact-tts_fixed');
    const impact = document.getElementById('md-delete-impact-tts_fixed');
    expect(impact).toHaveTextContent('删除');
    expect(del).toHaveAccessibleDescription(impact?.textContent?.trim() ?? '');
  });
});

describe('模型页 IA：暂停全部与重复深链', () => {
  it('多于一条任务时只在页面级给暂停，不把「暂停全部」挂在单行', async () => {
    const onCancel = vi.fn().mockResolvedValue(undefined);
    render(ModelsPage, {
      rows: [
        row('a', { status: 'downloading', source: 'download' }),
        row('b', { status: 'downloading', source: 'download' }),
      ],
      progress: { a: ev('a', 10 * MB, 100 * MB), b: ev('b', 20 * MB, 100 * MB) },
      pack: pack(),
      leftovers: noLeftovers,
      onCancel,
    });
    expect(screen.queryByTestId('md-cancel-a')).toBeNull();
    expect(screen.queryByTestId('md-cancel-b')).toBeNull();
    const all = screen.getByTestId('md-cancel-all');
    await fireEvent.click(all);
    await waitFor(() => expect(onCancel).toHaveBeenCalledTimes(1));
    expect(onCancel.mock.calls[0]).toEqual([]);
  });

  it('同一目标清空 focus 后再次深链会重新聚焦（第二次「去下载」仍有效）', async () => {
    const base = {
      rows: [row('vad'), row('tts_melo', { engine: 'melo', languages: ['zh'], voice_slots: ['tts_zh'] })],
      pack: pack(),
      leftovers: noLeftovers,
    };
    const { rerender } = render(ModelsPage, { ...base, focus: 'models-speak' });
    const heading = await screen.findByTestId('models-speak-title');
    await waitFor(() => expect(document.activeElement).toBe(heading));
    heading.blur();
    await rerender({ ...base, focus: null });
    expect(document.activeElement).not.toBe(heading);
    await rerender({ ...base, focus: 'models-speak' });
    await waitFor(() => expect(document.activeElement).toBe(heading));
  });
});
