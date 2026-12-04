// 折叠分组（主窗口 §1.7）：标题行整行可点，右侧折叠指示；点一下展开、再点收起。
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { createRawSnippet } from 'svelte';
import { afterEach, describe, expect, it } from 'vitest';
import Fold from './Fold.svelte';

afterEach(cleanup);
const body = createRawSnippet(() => ({ render: () => '<p data-testid="fold-kid">内容</p>' }));

describe('Fold', () => {
  it('标题行带折叠指示，点击整行可展开与收起', async () => {
    render(Fold, { props: { secKey: 'capability', title: '这台 Mac 的能力', children: body } });
    const summary = screen.getByTestId('set-adv-capability-summary');
    expect(summary).toHaveTextContent('这台 Mac 的能力');
    expect(summary.querySelector('.chev')).not.toBeNull();
    expect(screen.queryByTestId('fold-kid')).toBeNull();
    await fireEvent.click(summary);
    expect(summary.closest('details')?.open).toBe(true);
    await waitFor(() => expect(screen.getByTestId('fold-kid')).toBeInTheDocument());
    await fireEvent.click(summary);
    expect(summary.closest('details')?.open).toBe(false);
    await waitFor(() => expect(screen.queryByTestId('fold-kid')).toBeNull());
  });

  it('深链 forceOpen：首次渲染就展开', () => {
    render(Fold, { props: { secKey: 'downloads', title: '模型与下载', forceOpen: true, children: body } });
    expect(screen.getByTestId('fold-kid')).toBeInTheDocument();
  });
});
