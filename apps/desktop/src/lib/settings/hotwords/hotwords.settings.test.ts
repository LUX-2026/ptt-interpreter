import zh from '$lib/i18n/zh-CN.json';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import HotwordsPage from './HotwordsPage.svelte';
import HotwordQuickAdd from './HotwordQuickAdd.svelte';
import {
  activeTerms,
  addHotword,
  filterHotwords,
  importSummary,
  mergeImported,
  normTerm,
  parseCsv,
  parsePasted,
  pinyinLine,
  quickAddEntry,
  quickAddMessage,
  removeHotword,
  toCsv,
  updateHotword,
  validateTerm,
} from './logic';
import { IMPORT_MAX_BYTES, IMPORT_MAX_ROWS, MAX_HOTWORDS_PER_SIDE, type Hotword } from './types';

afterEach(cleanup);

const hw = (term: string, target: string | null = null, on = true): Hotword => ({ term, target, note: '', on });
const many = (n: number): Hotword[] => Array.from({ length: n }, (_, i) => hw(`词${i}`));

describe('settings 热词校验与增删改', () => {
  it('空、过长、重复（忽略大小写与全角半角）、数量上限', () => {
    const list = [hw('OpenAI')];
    expect(validateTerm(list, '  ')).toBe('empty');
    expect(validateTerm(list, 'x'.repeat(41))).toBe('too_long');
    expect(validateTerm(list, 'ok', 'y'.repeat(41))).toBe('target_too_long');
    expect(validateTerm(list, 'openai')).toBe('duplicate');
    expect(validateTerm(list, 'ＯｐｅｎＡＩ')).toBe('duplicate');
    expect(validateTerm(list, '新词')).toBeNull();
    expect(validateTerm(many(MAX_HOTWORDS_PER_SIDE), '新词', null, { adding: true })).toBe('full');
    expect(validateTerm(many(MAX_HOTWORDS_PER_SIDE), '新词')).toBeNull(); // 编辑不受上限限制
    expect(normTerm(' A\tB ')).toBe('a b');
  });

  it('addHotword 规整空白与空译法；满了拒绝', () => {
    const r = addHotword([], { term: ' 科大\n讯飞 ', target: '  ', note: ' 公司 ' });
    expect(r.error).toBeNull();
    expect(r.list).toEqual([{ term: '科大 讯飞', target: null, note: '公司', on: true }]);
    expect(addHotword(many(MAX_HOTWORDS_PER_SIDE), hw('新词')).error).toBe('full');
  });

  it('updateHotword 改自己不算重复，改成别人的算重复；removeHotword', () => {
    const list = [hw('A词'), hw('B词')];
    expect(updateHotword(list, 0, { term: 'a词' }).error).toBeNull();
    expect(updateHotword(list, 0, { term: 'B词' }).error).toBe('duplicate');
    expect(updateHotword(list, 1, { on: false }).list[1]?.on).toBe(false);
    expect(removeHotword(list, 0).map((h) => h.term)).toEqual(['B词']);
  });

  it('搜索：空格分词全部命中，查原词/译法/备注；activeTerms 只含启用项', () => {
    const list = [hw('科大讯飞', 'iFlytek'), { ...hw('智能助手', 'Assistant'), note: '内部产品' }, hw('章总', null, false)];
    expect(filterHotwords(list, '').length).toBe(3);
    expect(filterHotwords(list, 'ifly 科大').map((x) => x.index)).toEqual([0]);
    expect(filterHotwords(list, '内部').map((x) => x.index)).toEqual([1]);
    expect(filterHotwords(list, '没有').length).toBe(0);
    expect(activeTerms(list)).toEqual(['科大讯飞', '智能助手']);
    expect(activeTerms(list, false)).toEqual([]);
  });
});

describe('settings 热词导入导出', () => {
  it('粘贴“原词=译法”：多种分隔符、只有原词、空行', () => {
    expect(parsePasted('同传箱=Simul Box\n\n科大讯飞＝iFlytek\n章总\n张三→Zhang San')).toEqual([
      hw('同传箱', 'Simul Box'),
      hw('科大讯飞', 'iFlytek'),
      hw('章总'),
      hw('张三', 'Zhang San'),
    ]);
  });

  it('mergeImported 汇总：新增/重复/无效/已满', () => {
    const { list, report } = mergeImported([hw('已有')], [hw('新词'), hw('已有'), hw(' '), hw('另一个')]);
    expect(report).toEqual({ added: 2, duplicate: 1, invalid: 1, full: 0 });
    expect(list.map((h) => h.term)).toEqual(['已有', '新词', '另一个']);
    const full = mergeImported(many(MAX_HOTWORDS_PER_SIDE - 1), [hw('甲'), hw('乙')]);
    expect(full.report).toEqual({ added: 1, duplicate: 0, invalid: 0, full: 1 });
    expect(importSummary(full.report)).toContain('已满');
  });

  it('CSV 往返：引号、逗号、换行、启用列、公式前缀', () => {
    const list: Hotword[] = [
      { term: '科大讯飞', target: 'iFlytek, Inc.', note: '说"公司"', on: true },
      { term: '=SUM(A1)', target: null, note: '', on: false },
    ];
    const csv = toCsv(list);
    expect(csv.startsWith(String.fromCharCode(0xfeff) + '原词,译法,备注,启用')).toBe(true);
    expect(csv).toContain("'=SUM(A1)");
    const back = parseCsv(csv);
    expect(back[0]).toEqual({ term: '科大讯飞', target: 'iFlytek, Inc.', note: '说"公司"', on: true });
    expect(back[1]).toEqual({ term: '=SUM(A1)', target: null, note: '', on: false });
  });

  it('CSV 无表头、CRLF、引号内换行也能读', () => {
    const rows = parseCsv('甲,Jia\r\n"乙\n丙",Yi,备注,0\r\n');
    expect(rows[0]).toMatchObject({ term: '甲', target: 'Jia', on: true });
    expect(rows[1]).toMatchObject({ term: '乙 丙', target: 'Yi', note: '备注', on: false });
  });

  it('拼音预览文案：完整/含未知字/不可用', () => {
    expect(pinyinLine({ syllables: ['zhong', 'guo'], complete: true })).toBe('拼音：zhong guo');
    expect(pinyinLine({ syllables: ['?', 'a'], complete: false })).toContain('只按原样匹配');
    expect(pinyinLine(null)).toBe('');
    expect(pinyinLine({ syllables: [], complete: true })).toBe('');
  });

  it('会中一键加入的词条与提示', () => {
    expect(quickAddEntry('  课大\n训飞 ')).toEqual({ term: '课大 训飞', target: null, note: '', on: true });
    expect(quickAddMessage(null)).toBe('已加入热词，下一句起生效。');
    expect(quickAddMessage('duplicate')).toBe('已经在热词里了。');
  });
});

describe('settings 热词页面', () => {
  it('空态文案；添加一条 → onChange(side, list)，表单清空', async () => {
    const onChange = vi.fn().mockResolvedValue(undefined);
    render(HotwordsPage, { onChange });
    expect(screen.getByTestId('hw-empty')).toHaveTextContent('还没有热词');
    await fireEvent.input(screen.getByTestId('hw-new-term'), { target: { value: '科大讯飞' } });
    await fireEvent.input(screen.getByTestId('hw-new-target'), { target: { value: 'iFlytek' } });
    await fireEvent.click(screen.getByTestId('hw-add'));
    await waitFor(() => expect(onChange).toHaveBeenCalledWith('mine', [{ term: '科大讯飞', target: 'iFlytek', note: '', on: true }]));
    await waitFor(() => expect(screen.getAllByTestId('hw-row').length).toBe(1));
    expect(screen.getByTestId('hw-usage')).toHaveTextContent('已用 1 / 200 条');
    expect((screen.getByTestId('hw-new-term') as HTMLInputElement).value).toBe('');
  });

  it('两个标签页各自独立（我说 / 对方说）', async () => {
    const onChange = vi.fn().mockResolvedValue(undefined);
    render(HotwordsPage, { peer: [hw('对方词')], mine: [hw('我的词')], onChange });
    expect(screen.getByTestId('hw-row-term')).toHaveProperty('value', '我的词');
    await fireEvent.click(screen.getByTestId('hw-tab-peer'));
    expect(screen.getByTestId('hw-row-term')).toHaveProperty('value', '对方词');
    await fireEvent.input(screen.getByTestId('hw-new-term'), { target: { value: '新的' } });
    await fireEvent.click(screen.getByTestId('hw-add'));
    await waitFor(() => expect(onChange).toHaveBeenCalledWith('peer', [expect.objectContaining({ term: '对方词' }), expect.objectContaining({ term: '新的' })]));
  });

  it('重复原词 → 行内红字“已存在”，不保存', async () => {
    const onChange = vi.fn();
    render(HotwordsPage, { mine: [hw('科大讯飞')], onChange });
    await fireEvent.input(screen.getByTestId('hw-new-term'), { target: { value: '科大讯飞' } });
    await fireEvent.click(screen.getByTestId('hw-add'));
    expect(screen.getByTestId('hw-form-error')).toHaveTextContent('已存在');
    expect(onChange).not.toHaveBeenCalled();
  });

  it('改行里的原词成别人的 → 行内“已存在”；停用与删除走回调', async () => {
    const onChange = vi.fn().mockResolvedValue(undefined);
    render(HotwordsPage, { mine: [hw('甲词'), hw('乙词')], onChange });
    const terms = screen.getAllByTestId('hw-row-term');
    await fireEvent.change(terms[0] as HTMLElement, { target: { value: '乙词' } });
    expect(screen.getByTestId('hw-row-error')).toHaveTextContent('已存在');
    expect(onChange).not.toHaveBeenCalled();
    await fireEvent.click(screen.getAllByTestId('hw-row-on')[1] as HTMLElement);
    await waitFor(() => expect(onChange).toHaveBeenLastCalledWith('mine', [expect.objectContaining({ term: '甲词' }), expect.objectContaining({ term: '乙词', on: false })]));
    await fireEvent.click(screen.getAllByTestId('hw-row-remove')[0] as HTMLElement);
    await waitFor(() => expect(screen.getAllByTestId('hw-row').length).toBe(1));
  });

  it('达到 200 条上限：禁用添加并提示', () => {
    render(HotwordsPage, { mine: many(MAX_HOTWORDS_PER_SIDE) });
    expect(screen.getByTestId('hw-add')).toBeDisabled();
    expect(screen.getByTestId('hw-full')).toHaveTextContent('200');
    expect(screen.getByTestId('hw-usage')).toHaveTextContent('已用 200 / 200 条');
  });

  it('拼音预览：输入原词后显示；预览失败不影响添加', async () => {
    const getPinyin = vi.fn().mockResolvedValue({ syllables: ['zhong', 'guo'], complete: true });
    render(HotwordsPage, { getPinyin });
    await fireEvent.input(screen.getByTestId('hw-new-term'), { target: { value: '中国' } });
    await waitFor(() => expect(screen.getByTestId('hw-pinyin-preview')).toHaveTextContent('拼音：zhong guo'));
    expect(getPinyin).toHaveBeenCalledWith('中国');
    await fireEvent.input(screen.getByTestId('hw-new-term'), { target: { value: '' } });
    await waitFor(() => expect(screen.getByTestId('hw-pinyin-preview').textContent).toBe(''));
  });

  it('粘贴“原词=译法”批量加入并汇总', async () => {
    const onChange = vi.fn().mockResolvedValue(undefined);
    render(HotwordsPage, { mine: [hw('已有')], onChange });
    await fireEvent.input(screen.getByTestId('hw-paste'), { target: { value: '新词=New\n已有=Old' } });
    await fireEvent.click(screen.getByTestId('hw-paste-add'));
    await waitFor(() => expect(screen.getByTestId('hw-notice')).toHaveTextContent('已加入 1 条'));
    expect(screen.getByTestId('hw-notice')).toHaveTextContent('1 条已存在');
    expect(onChange).toHaveBeenCalledWith('mine', [expect.objectContaining({ term: '已有' }), expect.objectContaining({ term: '新词', target: 'New' })]);
  });

  it('总开关与拼音开关走 onToggle；未接线提示“还没准备好”', async () => {
    const onToggle = vi.fn().mockResolvedValue(undefined);
    const { unmount } = render(HotwordsPage, { onToggle, pinyinOn: true });
    await fireEvent.click(screen.getByTestId('hw-pinyin-on'));
    expect(onToggle).toHaveBeenCalledWith('pinyin', false, 'hw-row-pinyin');
    await fireEvent.click(screen.getByTestId('hw-enabled'));
    expect(onToggle).toHaveBeenCalledWith('enabled', false, 'hw-row-enabled');
    unmount();
    render(HotwordsPage, {});
    await fireEvent.input(screen.getByTestId('hw-new-term'), { target: { value: '词' } });
    await fireEvent.click(screen.getByTestId('hw-add'));
    await waitFor(() => expect(screen.getByTestId('hw-error')).toHaveTextContent(zh['common.not_ready']));
  });
});

describe('settings 热词页面：评审补强', () => {
  const csvFile = (content: string, size?: number): File => {
    const f = new File([content], 'w.csv', { type: 'text/csv' });
    if (size !== undefined) Object.defineProperty(f, 'size', { value: size });
    Object.defineProperty(f, 'text', { value: async () => content });
    return f;
  };

  it('保存是异步的：等待期间切走标签，结果仍写回提交时的那个方向', async () => {
    let release: () => void = () => {};
    const onChange = vi.fn(() => new Promise<void>((r) => (release = r)));
    render(HotwordsPage, { mine: [], peer: [hw('对方词')], onChange });
    await fireEvent.input(screen.getByTestId('hw-new-term'), { target: { value: '我的新词' } });
    await fireEvent.click(screen.getByTestId('hw-add'));
    await fireEvent.click(screen.getByTestId('hw-tab-peer'));
    release();
    await waitFor(() => expect(onChange).toHaveBeenCalledWith('mine', [expect.objectContaining({ term: '我的新词' })]));
    // 对方说这页不受影响
    await waitFor(() => expect(screen.getByTestId('hw-row-term')).toHaveProperty('value', '对方词'));
    expect(screen.getAllByTestId('hw-row')).toHaveLength(1);
    await fireEvent.click(screen.getByTestId('hw-tab-mine'));
    expect(screen.getByTestId('hw-row-term')).toHaveProperty('value', '我的新词');
  });

  it('行内编辑被拒（重复/过长）后，输入框回到原值', async () => {
    const onChange = vi.fn().mockResolvedValue(undefined);
    render(HotwordsPage, { mine: [hw('甲词'), hw('乙词')], onChange });
    const terms = screen.getAllByTestId('hw-row-term') as HTMLInputElement[];
    await fireEvent.change(terms[0] as HTMLElement, { target: { value: '乙词' } });
    expect(screen.getByTestId('hw-row-error')).toHaveTextContent('已存在');
    expect(terms[0]!.value).toBe('甲词');
    await fireEvent.change(terms[0] as HTMLElement, { target: { value: 'x'.repeat(41) } });
    expect(screen.getByTestId('hw-row-error')).toHaveTextContent('最多 40');
    expect(terms[0]!.value).toBe('甲词');
    expect(onChange).not.toHaveBeenCalled();
  });

  it('保存失败时输入框也回到原值', async () => {
    const onChange = vi.fn().mockRejectedValue(new Error('boom'));
    render(HotwordsPage, { mine: [hw('甲词')], onChange });
    const term = screen.getByTestId('hw-row-term') as HTMLInputElement;
    await fireEvent.change(term, { target: { value: '新词' } });
    await waitFor(() => expect(term.value).toBe('甲词'));
    expect(screen.getByTestId('hw-error')).toBeInTheDocument();
  });

  it('CSV 太大或超过 2000 行：整体拒绝并给白话提示，不保存', async () => {
    const onChange = vi.fn().mockResolvedValue(undefined);
    render(HotwordsPage, { mine: [], onChange });
    const input = screen.getByTestId('hw-import');
    await fireEvent.change(input, { target: { files: [csvFile('词', IMPORT_MAX_BYTES + 1)] } });
    await waitFor(() => expect(screen.getByTestId('hw-error')).toHaveTextContent(zh['settings.hotwords.import.too_big']));
    const rows = Array.from({ length: IMPORT_MAX_ROWS + 1 }, (_, i) => `词${i}`).join('\n');
    await fireEvent.change(input, { target: { files: [csvFile(rows)] } });
    await waitFor(() => expect(screen.getByTestId('hw-error')).toHaveTextContent(zh['settings.hotwords.import.too_big']));
    expect(onChange).not.toHaveBeenCalled();
    // 没超限的正常导入仍可用
    await fireEvent.change(input, { target: { files: [csvFile('甲词\n乙词')] } });
    await waitFor(() => expect(onChange).toHaveBeenCalledOnce());
    expect(screen.queryByTestId('hw-error')).toBeNull();
  });

  it('粘贴超过 2000 行同样拒绝', async () => {
    const onChange = vi.fn().mockResolvedValue(undefined);
    render(HotwordsPage, { mine: [], onChange });
    const text = Array.from({ length: IMPORT_MAX_ROWS + 1 }, (_, i) => `词${i}`).join('\n');
    await fireEvent.input(screen.getByTestId('hw-paste'), { target: { value: text } });
    await fireEvent.click(screen.getByTestId('hw-paste-add'));
    expect(screen.getByTestId('hw-error')).toHaveTextContent(zh['settings.hotwords.import.too_big']);
    expect(onChange).not.toHaveBeenCalled();
  });

  it('上层传来新热词（配置/导入更新）后，不再被本地缓存盖住', async () => {
    const onChange = vi.fn().mockResolvedValue(undefined);
    const { rerender } = render(HotwordsPage, { mine: [hw('甲词')], onChange });
    await fireEvent.input(screen.getByTestId('hw-new-term'), { target: { value: '乙词' } });
    await fireEvent.click(screen.getByTestId('hw-add'));
    await waitFor(() => expect(screen.getAllByTestId('hw-row')).toHaveLength(2));
    await rerender({ mine: [hw('导入的词')], onChange });
    await waitFor(() => expect(screen.getAllByTestId('hw-row')).toHaveLength(1));
    expect(screen.getByTestId('hw-row-term')).toHaveProperty('value', '导入的词');
  });
});

describe('settings 热词会中一键加入', () => {
  it('默认加到“对方说”；成功提示并通知收起', async () => {
    const onAdd = vi.fn().mockResolvedValue(undefined);
    const onDone = vi.fn();
    render(HotwordQuickAdd, { text: '课大训飞', onAdd, onDone });
    expect((screen.getByTestId('hwq-side') as HTMLSelectElement).value).toBe('peer');
    await fireEvent.click(screen.getByTestId('hwq-add'));
    await waitFor(() => expect(onAdd).toHaveBeenCalledWith('课大训飞', 'peer'));
    expect(screen.getByTestId('hwq-message')).toHaveTextContent('已加入热词，下一句起生效。');
    expect(onDone).toHaveBeenCalled();
  });

  it('加入时术语表已满：就地给容量说明与删除出口，不静默丢弃', async () => {
    const onAdd = vi.fn().mockRejectedValue({ dto: { detail: 'rejected:glossary_full' } });
    render(HotwordQuickAdd, { text: '第201个', onAdd });
    await fireEvent.click(screen.getByTestId('hwq-add'));
    await waitFor(() => expect(onAdd).toHaveBeenCalledWith('第201个', 'peer'));
    expect(screen.getByTestId('hwq-message')).toHaveTextContent(zh['settings.hotwords.error.full']);
    expect(onAdd).toHaveBeenCalledTimes(1);
  });

  it('已存在 → 不调用后端；可改加到“我说”；未接线提示；非模态（无 dialog）', async () => {
    const onAdd = vi.fn().mockResolvedValue(undefined);
    const { unmount } = render(HotwordQuickAdd, { text: '科大讯飞', list: [hw('科大讯飞')], onAdd });
    await fireEvent.click(screen.getByTestId('hwq-add'));
    expect(screen.getByTestId('hwq-message')).toHaveTextContent('已经在热词里了。');
    expect(onAdd).not.toHaveBeenCalled();
    expect(screen.queryByRole('dialog')).toBeNull();
    unmount();
    render(HotwordQuickAdd, { text: '新词' });
    await fireEvent.change(screen.getByTestId('hwq-side'), { target: { value: 'mine' } });
    await fireEvent.click(screen.getByTestId('hwq-add'));
    expect(screen.getByTestId('hwq-message')).toHaveTextContent(zh['common.not_ready']);
  });
});

describe('settings 热词文案表', () => {
  it('无错误码与术语表外词，页面文字同样干净', () => {
    const entries = Object.entries(zh as Record<string, string>).filter(([k]) => k.startsWith('settings.hotwords.'));
    expect(entries.length).toBeGreaterThan(40);
    for (const [k, v] of entries) {
      expect(v, k).not.toMatch(/E_[A-Z0-9_]+/);
      expect(v, k).not.toMatch(/穿透|ON AIR|档位|熔断|后端|token/i);
    }
    const { container } = render(HotwordsPage, { mine: [hw('甲')] });
    expect(container.textContent).not.toMatch(/E_[A-Z]|穿透|ON AIR|档位|熔断|后端/);
  });
});

describe('settings 热词标签键盘（票 10）', () => {
  it('tablist：只有当前页 tabindex=0；←/→ 循环、Home/End 到首尾并切换内容', async () => {
    render(HotwordsPage, { mine: [hw('我的词')], peer: [hw('对方词')] });
    const mine = screen.getByTestId('hw-tab-mine');
    const peer = screen.getByTestId('hw-tab-peer');
    expect(mine).toHaveAttribute('tabindex', '0');
    expect(peer).toHaveAttribute('tabindex', '-1');
    expect(mine).toHaveAttribute('aria-selected', 'true');

    mine.focus();
    await fireEvent.keyDown(mine, { key: 'ArrowRight' });
    expect(peer).toHaveAttribute('aria-selected', 'true');
    expect(document.activeElement).toBe(peer);
    expect((screen.getByTestId('hw-row-term') as HTMLInputElement).value).toBe('对方词');

    await fireEvent.keyDown(peer, { key: 'ArrowRight' });
    expect(mine).toHaveAttribute('aria-selected', 'true'); // 首尾循环
    expect(document.activeElement).toBe(mine);

    await fireEvent.keyDown(mine, { key: 'End' });
    expect(peer).toHaveAttribute('aria-selected', 'true');
    expect(document.activeElement).toBe(peer);

    await fireEvent.keyDown(peer, { key: 'Home' });
    expect(mine).toHaveAttribute('aria-selected', 'true');
    expect(document.activeElement).toBe(mine);
  });
});
