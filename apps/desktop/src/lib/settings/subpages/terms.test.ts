import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import '@testing-library/jest-dom/vitest';
import TermsPage from './TermsPage.svelte';
import type { TermsServices } from './terms.services';
import type { GlossaryDirection, GlossaryTable, GlossaryWord } from './terms';

afterEach(cleanup);

function w(word: string, target = '', misheard: string[] = [], on = true): GlossaryWord {
  return { word, target, misheard, on };
}

function table(
  id: string,
  name: string,
  direction: GlossaryDirection,
  on: boolean,
  words: GlossaryWord[] = [],
): GlossaryTable {
  return { id, name, direction, on, words };
}

function cloneTable(t: GlossaryTable): GlossaryTable {
  return { ...t, words: t.words.map((x) => ({ ...x, misheard: [...x.misheard] })) };
}

function fakeServices(initial: GlossaryTable[]) {
  let seq = initial.length;
  const state = initial.map(cloneTable);
  const svc: TermsServices = {
    list: vi.fn(async () => state.map(cloneTable)),
    create: vi.fn(async (name: string, direction: GlossaryDirection) => {
      const t = table(`g${++seq}`, name, direction, true);
      state.push(t);
      return cloneTable(t);
    }),
    rename: vi.fn(async (id: string, name: string) => {
      const t = state.find((x) => x.id === id)!;
      t.name = name;
      return cloneTable(t);
    }),
    setEnabled: vi.fn(async (id: string, on: boolean) => {
      const t = state.find((x) => x.id === id)!;
      t.on = on;
      return cloneTable(t);
    }),
    addWord: vi.fn(async (id: string, word: string) => {
      const t = state.find((x) => x.id === id)!;
      if (!t.words.some((x) => x.word === word)) t.words = [...t.words, w(word)];
      return cloneTable(t);
    }),
    updateWord: vi.fn(async (id: string, oldWord: string, newWord: string) => {
      const t = state.find((x) => x.id === id)!;
      t.words = t.words.map((x) => (x.word === oldWord ? { ...x, word: newWord } : x));
      return cloneTable(t);
    }),
    setWord: vi.fn(async (id: string, word: string, target: string, misheard: string[], on: boolean) => {
      const t = state.find((x) => x.id === id)!;
      t.words = t.words.map((x) => (x.word === word ? { ...x, target, misheard: [...misheard], on } : x));
      return cloneTable(t);
    }),
    removeWord: vi.fn(async (id: string, word: string) => {
      const t = state.find((x) => x.id === id)!;
      t.words = t.words.filter((x) => x.word !== word);
      return cloneTable(t);
    }),
    remove: vi.fn(async (id: string) => {
      const i = state.findIndex((x) => x.id === id);
      if (i >= 0) state.splice(i, 1);
    }),
  };
  return { svc, state };
}

/** 等到写路径空闲（添加按钮在 busy 时禁用）；链式操作前必须等，否则 run() 会直接拒掉下一次写。 */
async function idle() {
  await waitFor(() => expect(screen.getByTestId('terms-add-word')).not.toBeDisabled());
}

const FIXTURE = [
  table('g1', '产品术语', 'mine', true, [w('Zephyr', '微风'), w('Kokoro', '心')]),
  table('g2', '人名与缩写', 'mine', true, [w('Ada')]),
  table('g3', '对方产品术语', 'peer', false, [w('Phoenix', '凤凰')]),
];

describe('设置二级页·术语表（§4.6.1）', () => {
  it('两栏「我说 / 对方说」；每张表显示表名、激活状态、词条数；两表可同时激活；both 两侧都出现', async () => {
    const { svc } = fakeServices([...FIXTURE, table('g4', '共享表', 'both', true)]);
    render(TermsPage, { services: svc });
    await screen.findByTestId('terms-columns');

    const mine = screen.getByTestId('terms-column-mine');
    const peer = screen.getByTestId('terms-column-peer');
    expect(within(mine).getByText('我说')).toBeInTheDocument();
    expect(within(peer).getByText('对方说')).toBeInTheDocument();

    expect(within(mine).getByTestId('terms-table-g1')).toHaveTextContent('产品术语');
    expect(within(mine).getByTestId('terms-table-g1')).toHaveTextContent('2 个词');
    expect(within(mine).getByTestId('terms-table-g1')).toHaveTextContent('已启用');
    expect(within(mine).getByTestId('terms-table-g2')).toHaveTextContent('已启用');
    expect(within(peer).queryByTestId('terms-table-g1')).not.toBeInTheDocument();
    expect(within(peer).getByTestId('terms-table-g3')).toHaveTextContent('未启用');
    // “两边”的表在两栏都显示
    expect(screen.getAllByTestId('terms-table-g4')).toHaveLength(2);
  });

  it('整表开关即改即存：关掉一张表不影响另一张，界面回写后端状态', async () => {
    const { svc } = fakeServices(FIXTURE);
    render(TermsPage, { services: svc });
    await screen.findByTestId('terms-columns');

    await fireEvent.click(screen.getByTestId('terms-switch-g1'));
    await waitFor(() => expect(svc.setEnabled).toHaveBeenCalledWith('g1', false));
    await waitFor(() => expect(screen.getByTestId('terms-table-g1')).toHaveTextContent('未启用'));
    expect(screen.getByTestId('terms-table-g2')).toHaveTextContent('已启用');
    expect(screen.getByTestId('terms-saved')).toHaveTextContent('已保存 ✓');
  });

  it('进入表四列行内编辑：词 / 目标译名 / 常被听成 / 启用；增词 / 改词 / 删词（删词就地确认）', async () => {
    const { svc } = fakeServices(FIXTURE);
    render(TermsPage, { services: svc });
    await screen.findByTestId('terms-columns');

    await fireEvent.click(screen.getByTestId('terms-open-g1'));
    expect(screen.getByTestId('terms-table-title')).toHaveTextContent('产品术语');
    expect(screen.getByTestId('terms-table-count')).toHaveTextContent('2 个词');
    expect(screen.getByTestId('terms-word-Zephyr')).toBeInTheDocument();
    expect(screen.getByTestId('terms-word-Kokoro')).toBeInTheDocument();
    expect(screen.getByTestId('terms-word-table')).toHaveTextContent('目标译名');
    expect(screen.getByTestId('terms-word-table')).toHaveTextContent('常被听成');
    expect(screen.getByTestId('terms-word-table')).toHaveTextContent('启用');

    const input = screen.getByTestId('terms-add-word-input');
    await fireEvent.input(input, { target: { value: ' Sonnet ' } });
    await fireEvent.submit(screen.getByTestId('terms-add-word-form'));
    await waitFor(() => expect(svc.addWord).toHaveBeenCalledWith('g1', 'Sonnet'));
    await waitFor(() => expect(screen.getByTestId('terms-word-Sonnet')).toBeInTheDocument());
    expect(screen.getByTestId('terms-table-count')).toHaveTextContent('3 个词');
    await idle();

    const zephyr = screen.getByTestId('terms-word-Zephyr');
    const rename = within(zephyr).getByTestId('terms-word-input');
    await fireEvent.change(rename, { target: { value: 'Zephyr Pro' } });
    await waitFor(() => expect(svc.updateWord).toHaveBeenCalledWith('g1', 'Zephyr', 'Zephyr Pro'));
    expect(svc.addWord).not.toHaveBeenCalledWith('g1', 'Zephyr Pro');
    expect(svc.removeWord).not.toHaveBeenCalledWith('g1', 'Zephyr');
    await waitFor(() => expect(screen.getByTestId('terms-word-Zephyr Pro')).toBeInTheDocument());
    await idle();

    await fireEvent.click(screen.getByTestId('terms-word-delete-Kokoro'));
    expect(screen.getByText('删除这个词？')).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('inline-confirm-ok'));
    await waitFor(() => expect(svc.removeWord).toHaveBeenCalledWith('g1', 'Kokoro'));
    await waitFor(() => expect(screen.queryByTestId('terms-word-Kokoro')).not.toBeInTheDocument());
  });

  it('目标译名行内编辑：写入后缺译名提示消失；清空后该行明说「不会发送」', async () => {
    const { svc } = fakeServices(FIXTURE);
    render(TermsPage, { services: svc });
    await screen.findByTestId('terms-columns');
    await fireEvent.click(screen.getByTestId('terms-open-g2'));

    let row = screen.getByTestId('terms-word-Ada');
    expect(within(row).getByTestId('terms-word-target-hint')).toHaveTextContent('不会发送');
    await fireEvent.change(within(row).getByTestId('terms-word-target'), {
      target: { value: ' 艾达 ' },
    });
    await waitFor(() => expect(svc.setWord).toHaveBeenCalledWith('g2', 'Ada', '艾达', [], true));
    row = screen.getByTestId('terms-word-Ada');
    await waitFor(() => expect(within(row).queryByTestId('terms-word-target-hint')).not.toBeInTheDocument());
    await idle();

    await fireEvent.change(within(row).getByTestId('terms-word-target'), { target: { value: '' } });
    await waitFor(() => expect(svc.setWord).toHaveBeenLastCalledWith('g2', 'Ada', '', [], true));
    await waitFor(() =>
      expect(within(screen.getByTestId('terms-word-Ada')).getByTestId('terms-word-target-hint')).toHaveTextContent(
        '不会发送',
      ),
    );
  });

  it('常被听成与逐词启用行内编辑即存', async () => {
    const { svc } = fakeServices(FIXTURE);
    render(TermsPage, { services: svc });
    await screen.findByTestId('terms-columns');
    await fireEvent.click(screen.getByTestId('terms-open-g1'));

    const row = screen.getByTestId('terms-word-Zephyr');
    await fireEvent.change(within(row).getByTestId('terms-word-misheard'), {
      target: { value: '微风，Zefir、 Wei Feng ' },
    });
    await waitFor(() =>
      expect(svc.setWord).toHaveBeenCalledWith('g1', 'Zephyr', '微风', ['微风', 'Zefir', 'Wei Feng'], true),
    );
    await idle();

    await fireEvent.click(within(screen.getByTestId('terms-word-Zephyr')).getByTestId('terms-word-on'));
    await waitFor(() =>
      expect(svc.setWord).toHaveBeenLastCalledWith('g1', 'Zephyr', '微风', ['微风', 'Zefir', 'Wei Feng'], false),
    );
  });

  it('两个方向合计超过 200：编辑时就提示（不等预览）', async () => {
    const many = (n: number, p: string) => Array.from({ length: n }, (_, i) => w(`${p}${i}`, `译${i}`));
    const { svc } = fakeServices([
      table('g1', '对方表', 'peer', true, many(150, 'p')),
      table('g2', '我的表', 'mine', true, many(60, 'm')),
    ]);
    render(TermsPage, { services: svc });
    await screen.findByTestId('terms-columns');
    await fireEvent.click(screen.getByTestId('terms-open-g1'));
    expect(screen.getByTestId('terms-combined-hint')).toHaveTextContent('两个方向合计 210 条');
    expect(screen.getByTestId('terms-combined-hint')).toHaveTextContent('超过 200 条');
    expect(screen.getByTestId('terms-combined-hint')).toHaveTextContent('预览只发送前 200 条');
  });

  it('210 条全缺译名：实际一条都不发送，不提示「超过 200」（显示 = 真值）', async () => {
    const many = (n: number, p: string) => Array.from({ length: n }, (_, i) => w(`${p}${i}`));
    const { svc } = fakeServices([
      table('g1', '对方表', 'peer', true, many(150, 'p')),
      table('g2', '我的表', 'mine', true, many(60, 'm')),
    ]);
    render(TermsPage, { services: svc });
    await screen.findByTestId('terms-columns');
    await fireEvent.click(screen.getByTestId('terms-open-g1'));
    // 缺译名的行不会投递（同 lib/link/glossary.ts 的 project）：合计 0 条，不该吓唬用户「超过 200」。
    expect(screen.queryByTestId('terms-combined-hint')).not.toBeInTheDocument();
  });

  it('缺译名与关掉的词都不计入合计：只有真会发送的词才累加', async () => {
    const withTargets = (n: number, p: string) =>
      Array.from({ length: n }, (_, i) => w(`${p}${i}`, `译${i}`));
    const noTarget = (n: number, p: string) => Array.from({ length: n }, (_, i) => w(`${p}${i}`));
    const off = (n: number, p: string) =>
      Array.from({ length: n }, (_, i) => w(`${p}${i}`, `译${i}`, [], false));
    const { svc } = fakeServices([
      // 190 条有译名 + 10 条缺译名 + 10 条关掉 → 实际 190（加我的表 1 条）不超上限。
      table('g1', '对方表', 'peer', true, [
        ...withTargets(190, 'p'),
        ...noTarget(10, 'x'),
        ...off(10, 'o'),
      ]),
      table('g2', '我的表', 'mine', true, [w('m0', '译0')]),
    ]);
    render(TermsPage, { services: svc });
    await screen.findByTestId('terms-columns');
    await fireEvent.click(screen.getByTestId('terms-open-g1'));
    expect(screen.queryByTestId('terms-combined-hint')).not.toBeInTheDocument();
  });

  it('两个方向合计未超 200：不出现上限提示', async () => {
    const { svc } = fakeServices(FIXTURE);
    render(TermsPage, { services: svc });
    await screen.findByTestId('terms-columns');
    await fireEvent.click(screen.getByTestId('terms-open-g1'));
    expect(screen.queryByTestId('terms-combined-hint')).not.toBeInTheDocument();
  });

  it('删词确认可取消：不调用后端', async () => {
    const { svc } = fakeServices(FIXTURE);
    render(TermsPage, { services: svc });
    await screen.findByTestId('terms-columns');
    await fireEvent.click(screen.getByTestId('terms-open-g1'));
    await fireEvent.click(screen.getByTestId('terms-word-delete-Kokoro'));
    await fireEvent.click(screen.getByTestId('inline-confirm-cancel'));
    expect(svc.removeWord).not.toHaveBeenCalled();
    expect(screen.getByTestId('terms-word-Kokoro')).toBeInTheDocument();
  });

  it('新建术语表：默认激活、可选方向、建完直接进表，表内空态给「添加词」', async () => {
    const { svc } = fakeServices(FIXTURE);
    render(TermsPage, { services: svc });
    await screen.findByTestId('terms-columns');

    await fireEvent.click(screen.getByTestId('terms-new'));
    await fireEvent.input(screen.getByTestId('terms-create-name'), {
      target: { value: '新表' },
    });
    await fireEvent.click(screen.getByTestId('terms-create-dir-peer'));
    await fireEvent.submit(screen.getByTestId('terms-create-form'));

    await waitFor(() => expect(svc.create).toHaveBeenCalledWith('新表', 'peer'));
    await waitFor(() => expect(screen.getByTestId('terms-table-title')).toHaveTextContent('新表'));
    expect(screen.getByTestId('terms-words-empty')).toHaveTextContent('还没有词');
    expect(screen.getByTestId('terms-words-empty-add')).toHaveTextContent('添加词');
    expect(screen.getByTestId('terms-add-word-input')).toBeInTheDocument();
  });

  it('删除整表：先就地确认；取消不删、确认后表消失（不弹模态）', async () => {
    const { svc } = fakeServices(FIXTURE);
    render(TermsPage, { services: svc });
    await screen.findByTestId('terms-columns');

    await fireEvent.click(screen.getByTestId('terms-delete-g2'));
    expect(screen.getByText('删除这张表？')).toBeInTheDocument();
    expect(screen.getByTestId('inline-confirm')).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('inline-confirm-cancel'));
    expect(svc.remove).not.toHaveBeenCalled();
    expect(screen.getByTestId('terms-table-g2')).toBeInTheDocument();

    await fireEvent.click(screen.getByTestId('terms-delete-g2'));
    await fireEvent.click(screen.getByTestId('inline-confirm-ok'));
    await waitFor(() => expect(svc.remove).toHaveBeenCalledWith('g2'));
    await waitFor(() => expect(screen.queryByTestId('terms-table-g2')).not.toBeInTheDocument());
    expect(screen.getByTestId('terms-table-g1')).toBeInTheDocument();
  });

  it('表名行内编辑即存', async () => {
    const { svc } = fakeServices(FIXTURE);
    render(TermsPage, { services: svc });
    await screen.findByTestId('terms-columns');

    await fireEvent.click(screen.getByTestId('terms-edit-g2'));
    await fireEvent.input(screen.getByLabelText('表名'), { target: { value: '人名与缩写 2' } });
    await fireEvent.click(screen.getByTestId('terms-rename-save'));
    await waitFor(() => expect(svc.rename).toHaveBeenCalledWith('g2', '人名与缩写 2'));
    await waitFor(() =>
      expect(screen.getByTestId('terms-table-g2')).toHaveTextContent('人名与缩写 2'),
    );
  });

  it('表名保存失败：回滚到改前表名 + 原因，输入不合法不给误导性「重试」', async () => {
    const { svc } = fakeServices(FIXTURE);
    const rename = svc.rename as ReturnType<typeof vi.fn>;
    rename.mockRejectedValueOnce({ dto: { detail: 'rejected:glossary_name' } });
    render(TermsPage, { services: svc });
    await screen.findByTestId('terms-columns');

    await fireEvent.click(screen.getByTestId('terms-edit-g2'));
    const input = screen.getByLabelText('表名');
    await fireEvent.input(input, { target: { value: '' } });
    await fireEvent.click(screen.getByTestId('terms-rename-save'));

    await waitFor(() => expect(rename).toHaveBeenCalledWith('g2', ''));
    expect(await screen.findByTestId('terms-error')).toHaveTextContent('表名要在 1–20 个字之间');
    // 回滚到改前的值，编辑器不把失败值留在框里
    await waitFor(() => expect(screen.getByLabelText('表名')).toHaveValue('人名与缩写'));
    expect(screen.queryByTestId('terms-retry')).not.toBeInTheDocument();
  });

  it('改即存：写操作进行中显示「保存中」，成功后显示「已保存 ✓」', async () => {
    let release: (() => void) | null = null;
    const gate = new Promise<void>((r) => (release = r));
    const { svc } = fakeServices(FIXTURE);
    const addWord = svc.addWord as ReturnType<typeof vi.fn>;
    addWord.mockImplementationOnce(async (id: string, word: string) => {
      await gate;
      void id;
      return table('g1', '产品术语', 'mine', true, [w('Zephyr', '微风'), w('Kokoro', '心'), w(word)]);
    });
    render(TermsPage, { services: svc });
    await screen.findByTestId('terms-columns');
    await fireEvent.click(screen.getByTestId('terms-open-g1'));
    await fireEvent.input(screen.getByTestId('terms-add-word-input'), {
      target: { value: 'Gate' },
    });
    await fireEvent.submit(screen.getByTestId('terms-add-word-form'));
    expect(screen.getByTestId('terms-saving')).toHaveTextContent('保存中');
    release!();
    await waitFor(() => expect(screen.getByTestId('terms-saved')).toHaveTextContent('已保存 ✓'));
  });

  it('满 200 条：行尾显示「已满 200 条」；添加被拒绝就地说明并给删除出口；删一个后可立即再加', async () => {
    const words = Array.from({ length: 200 }, (_, i) => w(`词${i}`));
    const { svc } = fakeServices([
      table('g1', '产品术语', 'mine', true, words),
      table('g2', '另一张表', 'peer', true, [w('P')]),
    ]);
    const addWord = svc.addWord as ReturnType<typeof vi.fn>;
    addWord.mockRejectedValueOnce({ dto: { detail: 'rejected:glossary_full' } });
    render(TermsPage, { services: svc });
    await screen.findByTestId('terms-columns');

    // 行尾容量事实；其他表计数照常
    expect(screen.getByTestId('terms-count-g1')).toHaveTextContent('已满 200 条');
    expect(screen.getByTestId('terms-count-g2')).toHaveTextContent('1 个词');

    await fireEvent.click(screen.getByTestId('terms-open-g1'));
    expect(screen.getByTestId('terms-full-hint')).toHaveTextContent('已满 200 条，删一个词再加。');
    const input = screen.getByTestId('terms-add-word-input');
    await fireEvent.input(input, { target: { value: '第201个' } });
    await fireEvent.submit(screen.getByTestId('terms-add-word-form'));
    await waitFor(() => expect(addWord).toHaveBeenCalledWith('g1', '第201个'));
    // 不静默丢弃：说明还在，词没有写进去
    expect(screen.getByTestId('terms-full-hint')).toHaveTextContent('已满 200 条');
    expect(screen.queryByTestId('terms-word-第201个')).not.toBeInTheDocument();

    // 可执行出口：删一个词（焦点落到行尾删除）
    await fireEvent.click(screen.getByTestId('terms-full-delete'));
    expect(document.activeElement).toHaveAttribute('data-testid', 'terms-word-delete-词0');
    await fireEvent.click(screen.getByTestId('terms-word-delete-词0'));
    await fireEvent.click(screen.getByTestId('inline-confirm-ok'));
    await waitFor(() => expect(svc.removeWord).toHaveBeenCalledWith('g1', '词0'));
    await waitFor(() => expect(screen.getByTestId('terms-table-count')).toHaveTextContent('199 个词'));
    expect(screen.queryByTestId('terms-full-hint')).not.toBeInTheDocument();
    await idle();

    // 删掉一个后同一个词能加进去，计数回到 200
    await fireEvent.input(input, { target: { value: '第201个' } });
    await fireEvent.submit(screen.getByTestId('terms-add-word-form'));
    await waitFor(() => expect(screen.getByTestId('terms-table-count')).toHaveTextContent('已满 200 条'));
    expect(screen.getByTestId('terms-word-第201个')).toBeInTheDocument();
  });

  it('满 200 条时编辑词原地更新：不被上限拒绝，计数不变（N-1108）', async () => {
    const words = Array.from({ length: 200 }, (_, i) => w(`词${i}`));
    const { svc } = fakeServices([table('g1', '产品术语', 'mine', true, words)]);
    render(TermsPage, { services: svc });
    await screen.findByTestId('terms-columns');
    await fireEvent.click(screen.getByTestId('terms-open-g1'));

    const input = within(screen.getByTestId('terms-word-词5')).getByTestId('terms-word-input');
    await fireEvent.change(input, { target: { value: '词5改' } });
    await waitFor(() => expect(svc.updateWord).toHaveBeenCalledWith('g1', '词5', '词5改'));
    await waitFor(() => expect(screen.getByTestId('terms-table-count')).toHaveTextContent('已满 200 条'));
    expect(screen.getByTestId('terms-word-词5改')).toBeInTheDocument();
    expect(screen.queryByTestId('terms-word-词5')).not.toBeInTheDocument();
    // 表仍然是满的：容量事实与删词出口继续显示（编辑没有占新槽，也不该假装有空间）
    expect(screen.getByTestId('terms-full-hint')).toHaveTextContent('已满 200 条');
  });

  it('编辑词撞上同表已有词：原因就地显示，输入不合法不给误导性「重试」', async () => {
    const { svc } = fakeServices(FIXTURE);
    const updateWord = svc.updateWord as ReturnType<typeof vi.fn>;
    updateWord.mockRejectedValueOnce({ dto: { detail: 'rejected:glossary_word' } });
    render(TermsPage, { services: svc });
    await screen.findByTestId('terms-columns');
    await fireEvent.click(screen.getByTestId('terms-open-g1'));

    const input = within(screen.getByTestId('terms-word-Zephyr')).getByTestId('terms-word-input');
    await fireEvent.change(input, { target: { value: 'Kokoro' } });
    await waitFor(() => expect(updateWord).toHaveBeenCalledWith('g1', 'Zephyr', 'Kokoro'));
    expect(await screen.findByTestId('terms-error')).toHaveTextContent('词要在 1–40 个字之间');
    expect(screen.queryByTestId('terms-retry')).not.toBeInTheDocument();
    // 回滚：以后端为准
    await waitFor(() => expect(screen.getByTestId('terms-word-Zephyr')).toBeInTheDocument());
  });

  it('保存失败（非满额）：回滚（重读后端）+ 原因 + 重试', async () => {
    const { svc } = fakeServices(FIXTURE);
    const addWord = svc.addWord as ReturnType<typeof vi.fn>;
    addWord.mockRejectedValueOnce({ dto: { detail: 'rejected:glossary_write_failed' } });
    render(TermsPage, { services: svc });
    await screen.findByTestId('terms-columns');
    await fireEvent.click(screen.getByTestId('terms-open-g1'));
    await fireEvent.input(screen.getByTestId('terms-add-word-input'), {
      target: { value: 'TooMany' },
    });
    await fireEvent.submit(screen.getByTestId('terms-add-word-form'));

    await waitFor(() => expect(screen.getByTestId('terms-error')).toHaveTextContent('没能保存'));
    expect(screen.getByTestId('terms-retry')).toBeInTheDocument();
    // 回滚：重读后端，界面不留下没保存上的词
    expect(svc.list).toHaveBeenCalledTimes(2);
    expect(screen.queryByTestId('terms-word-TooMany')).not.toBeInTheDocument();
  });

  it('一张表都没有：两栏空态都指向「新建术语表」，新建是唯一动作', async () => {
    const { svc } = fakeServices([]);
    render(TermsPage, { services: svc });
    await screen.findByTestId('terms-columns');
    expect(screen.getByTestId('terms-empty-mine')).toHaveTextContent('还没有术语表');
    expect(screen.getByTestId('terms-empty-peer')).toHaveTextContent('还没有术语表');
    expect(screen.getByTestId('terms-new')).toHaveTextContent('新建术语表');
  });
});
