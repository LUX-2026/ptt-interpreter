// 票 74 / 票 16 / 票 24：设置搜索覆盖默认单页 + 高级设置六分区；命中先切页，再定位并高亮目标；⌘F 聚焦搜索框。
// 票 10：命中项的键盘焦点必须用焦点环令牌（≥3:1），不能用 accent-soft 淡底冒充焦点。
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import '@testing-library/jest-dom/vitest';
import SettingsSearch from './SettingsSearch.svelte';
import { SEARCH_INDEX } from '../search';

afterEach(cleanup);

describe('设置搜索组件（票 74）', () => {
  it('高级设置分区的项可搜到，命中回调切到高级页', async () => {
    const onTab = vi.fn();
    render(SettingsSearch, { props: { tab: 'simple', onTab, provider: 'gemini' } });
    const input = screen.getByTestId('settings-search-input') as HTMLInputElement;
    const entry = SEARCH_INDEX.find((e) => e.tab === 'adv' && e.target === 'set-cloud-provider');
    expect(entry).toBeDefined();
    input.value = entry!.label;
    await fireEvent.input(input);
    await fireEvent.click(await screen.findByTestId(`settings-search-hit-${entry!.target}`));
    expect(onTab).toHaveBeenLastCalledWith('adv');
  });

  it('简单页复用同一组件：简单页项不切标签', async () => {
    const onTab = vi.fn();
    const onSimple = vi.fn();
    render(SettingsSearch, { props: { tab: 'simple', onTab, onSimple, provider: 'gemini' } });
    const input = screen.getByTestId('settings-search-input') as HTMLInputElement;
    const entry = SEARCH_INDEX.find((e) => e.tab === 'simple' && e.target === 'set-lang-mine')!;
    input.value = entry.label;
    await fireEvent.input(input);
    await fireEvent.click(await screen.findByTestId('settings-search-hit-set-lang-mine'));
    expect(onTab).not.toHaveBeenCalled();
    expect(onSimple).not.toHaveBeenCalled();
  });

  it('命中后滚到目标并高亮 1.2 秒', async () => {
    const target = document.createElement('div');
    target.dataset.testid = 'set-lang-mine';
    document.body.appendChild(target);
    render(SettingsSearch, { props: { tab: 'simple', provider: 'gemini' } });
    const input = screen.getByTestId('settings-search-input') as HTMLInputElement;
    input.value = '我说';
    await fireEvent.input(input);
    await fireEvent.click(await screen.findByTestId('settings-search-hit-set-lang-mine'));
    await waitFor(() => expect(target).toHaveClass('settings-search-hl'));
    target.remove();
  });

  it('⌘F 聚焦并全选搜索框', async () => {
    render(SettingsSearch, { props: { tab: 'simple', provider: 'gemini' } });
    const input = screen.getByTestId('settings-search-input') as HTMLInputElement;
    input.blur();
    await fireEvent.keyDown(window, { key: 'f', metaKey: true });
    expect(input).toHaveFocus();
  });

  it('命中项焦点用 --focus-ring（≥3:1），不再用 accent-soft 淡底 + outline:none', () => {
    const src = readFileSync(resolve(process.cwd(), 'src/lib/settings/page/SettingsSearch.svelte'), 'utf8');
    const block = /\.hit:focus-visible\s*\{([\s\S]*?)\}/.exec(src)?.[1] ?? '';
    expect(block).toContain('var(--focus-ring)');
    expect(block).not.toContain('--accent-soft');
    expect(block).not.toMatch(/outline:\s*none/);
    // 悬停与焦点分开：悬停仍可叠淡底，但焦点块必须覆盖背景/文字，键盘用户不落在 1.2:1 的淡底上。
    expect(block).toContain('var(--surface-2)');
    expect(block).toContain('var(--ink)');
  });

  it('空结果写「没有找到设置项。」并给清除按钮', async () => {
    render(SettingsSearch, { props: { tab: 'simple', provider: 'gemini' } });
    const input = screen.getByTestId('settings-search-input') as HTMLInputElement;
    input.value = 'zzzz-no-such-setting';
    await fireEvent.input(input);
    expect(await screen.findByTestId('settings-search-empty')).toHaveTextContent('没有找到设置项。');
    await fireEvent.click(screen.getByTestId('settings-search-clear'));
    expect(input.value).toBe('');
  });
});
