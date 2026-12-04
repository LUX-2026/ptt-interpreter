// 设置 → 常用语：配置读写纯函数 + 页面增删改（整体替换数组的 merge patch）、发送、重播、失败反馈（F3）。
import zh from '$lib/i18n/zh-CN.json';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import PhrasesPage from './PhrasesPage.svelte';
import { addPhrase, parseSpeakCfg, phrasesPatch, removePhrase, updatePhrase } from './config';

afterEach(cleanup);

const P = (id: string, label = '', text = id) => ({ id, label, text, lang: 'auto' });

describe('config 纯函数', () => {
  it('parseSpeakCfg：丢弃形状不对的项、最多 12 条', () => {
    expect(parseSpeakCfg(null)).toEqual({ phrases: [] });
    expect(parseSpeakCfg({ speak: { phrases: [P('a'), { id: '', text: 'x' }, { id: 'b' }, 7] } })).toEqual({
      phrases: [P('a')],
    });
    const many = Array.from({ length: 15 }, (_, i) => P(`p${i}`));
    expect(parseSpeakCfg({ speak: { phrases: many } }).phrases).toHaveLength(12);
  });

  it('增删改：整体数组；新增遵守 12 条与字数上限', () => {
    let l = addPhrase([], '问好', '你好', () => 'n1');
    expect(l).toEqual([P('n1', '问好', '你好')]);
    l = updatePhrase(l, 'n1', '新名', '新文');
    expect(l[0]).toMatchObject({ label: '新名', text: '新文' });
    expect(removePhrase(l, 'n1')).toEqual([]);
    const full = Array.from({ length: 12 }, (_, i) => P(`p${i}`));
    expect(addPhrase(full, '', 'x'.repeat(300), () => 'z')).toHaveLength(12);
    expect(addPhrase([], '', 'x'.repeat(300), () => 'z')[0]?.text).toHaveLength(200);
    expect(phrasesPatch([P('a')])).toEqual({ speak: { phrases: [P('a')] } });
  });
});

function api(initial: unknown[] = []) {
  let cfg: Record<string, unknown> = { speak: { phrases: initial } };
  return {
    getConfig: vi.fn(async () => cfg),
    setConfig: vi.fn(async (patch: Record<string, unknown>) => {
      cfg = { ...cfg, ...patch };
      return cfg;
    }),
    speakPhrase: vi.fn<(id: string) => Promise<{ direct: boolean }>>(async () => ({ direct: false })),
    replayLast: vi.fn(async () => {}),
  };
}

describe('PhrasesPage', () => {
  it('空列表有说明与添加区；添加一条 → set_config speak.phrases 整体数组，列表出现新行', async () => {
    const a = api();
    render(PhrasesPage, { api: a });
    expect(await screen.findByTestId('phrases-empty')).toBeTruthy();
    await fireEvent.input(screen.getByTestId('phrase-new-label'), { target: { value: '稍等' } });
    await fireEvent.input(screen.getByTestId('phrase-new-text'), { target: { value: '请稍等一下' } });
    await fireEvent.click(screen.getByTestId('phrase-add-btn'));
    await waitFor(() => expect(a.setConfig).toHaveBeenCalledTimes(1));
    const patch = a.setConfig.mock.calls[0]?.[0] as { speak: { phrases: Array<{ id: string; label: string; text: string }> } };
    expect(patch.speak.phrases).toHaveLength(1);
    expect(patch.speak.phrases[0]).toMatchObject({ label: '稍等', text: '请稍等一下' });
    expect(patch.speak.phrases[0]?.id).toMatch(/^p-/);
    await waitFor(() => expect(screen.getByTestId(`phrase-${patch.speak.phrases[0]!.id}`)).toBeTruthy());
  });

  it('编辑与删除各写回一次；说空文本被拦在本地（不发请求）', async () => {
    const a = api([P('a', '问好', '你好'), P('b', '', '再见')]);
    render(PhrasesPage, { api: a });
    await screen.findByTestId('phrase-a');
    await fireEvent.click(screen.getByTestId('phrase-edit-a'));
    await fireEvent.input(screen.getByTestId('phrase-edit-text-a'), { target: { value: '  ' } });
    await fireEvent.click(screen.getByTestId('phrase-save-a'));
    expect(a.setConfig).not.toHaveBeenCalled();
    expect(screen.getByTestId('phrases-error')).toHaveTextContent(zh['quick.phrases.text_empty']);
    await fireEvent.input(screen.getByTestId('phrase-edit-text-a'), { target: { value: '大家好' } });
    await fireEvent.click(screen.getByTestId('phrase-save-a'));
    await waitFor(() => expect(a.setConfig).toHaveBeenCalledTimes(1));
    expect((a.setConfig.mock.calls[0]?.[0] as { speak: { phrases: Array<{ text: string }> } }).speak.phrases[0]?.text).toBe('大家好');
    await fireEvent.click(screen.getByTestId('phrase-remove-b'));
    await waitFor(() => expect(screen.queryByTestId('phrase-b')).toBeNull());
    expect((a.setConfig.mock.calls[1]?.[0] as { speak: { phrases: unknown[] } }).speak.phrases).toHaveLength(1);
  });

  it('写盘失败：给白话、以盘上的为准重新读取，不留半截', async () => {
    const a = api([P('a', '问好', '你好')]);
    a.setConfig.mockRejectedValueOnce(new Error('disk'));
    render(PhrasesPage, { api: a });
    await screen.findByTestId('phrase-a');
    await fireEvent.click(screen.getByTestId('phrase-remove-a'));
    expect(await screen.findByTestId('phrases-error')).toHaveTextContent(zh['settings.phrases.save_failed']);
    expect(screen.getByTestId('phrase-a')).toBeTruthy(); // 重新读盘，仍在
  });

  it('[说] 走 speak_phrase；[重播上一句] 走 replay_last；失败显示后端白话', async () => {
    const a = api([P('a', '问好', '你好')]);
    render(PhrasesPage, { api: a });
    await screen.findByTestId('phrase-a');
    await fireEvent.click(screen.getByTestId('phrase-send-a'));
    expect(a.speakPhrase).toHaveBeenCalledWith('a');
    await fireEvent.click(screen.getByTestId('replay-last'));
    expect(a.replayLast).toHaveBeenCalledTimes(1);
    a.speakPhrase.mockRejectedValueOnce({ code: 'E_X', user_message: '上一句还在处理。', buttons: [], retryable: true, detail: null });
    await fireEvent.click(screen.getByTestId('phrase-send-a'));
    expect(await screen.findByTestId('phrases-error')).toHaveTextContent('上一句还在处理。');
  });

  it('读配置失败：显示“读取失败”+[重试]，编辑区不出现，绝不会用空数组覆盖盘上的；重试成功后恢复', async () => {
    const a = api([P('a', '问好', '你好')]);
    a.getConfig.mockRejectedValueOnce(new Error('x'));
    render(PhrasesPage, { api: a });
    expect(await screen.findByTestId('phrases-load-error')).toHaveTextContent(zh['settings.phrases.load_failed']);
    expect(screen.queryByTestId('phrase-add-btn')).toBeNull();
    expect(a.setConfig).not.toHaveBeenCalled();
    await fireEvent.click(screen.getByTestId('phrases-retry'));
    expect(await screen.findByTestId('phrase-a')).toBeTruthy();
    expect(screen.queryByTestId('phrases-load-error')).toBeNull();
    expect(a.setConfig).not.toHaveBeenCalled();
  });

  it('读到空配置（null）也算没读成功：不允许保存', async () => {
    const a = api();
    a.getConfig.mockResolvedValueOnce(null as never);
    render(PhrasesPage, { api: a });
    expect(await screen.findByTestId('phrases-load-error')).toBeTruthy();
    expect(screen.queryByTestId('phrase-new-text')).toBeNull();
    expect(a.setConfig).not.toHaveBeenCalled();
  });
});
