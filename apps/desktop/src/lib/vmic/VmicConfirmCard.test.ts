import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import VmicConfirmCard from './VmicConfirmCard.svelte';

afterEach(() => {
  cleanup();
  document.body.innerHTML = '';
});

describe('VmicConfirmCard 可访问性', () => {
  it('读屏能读到标题、说明与「一次性」；打开后焦点进入卡片', async () => {
    render(VmicConfirmCard, { name: 'BlackHole 2ch', onAcknowledge: vi.fn() });
    const card = screen.getByTestId('vmic-confirm-card');
    await waitFor(() => expect(document.activeElement).toBe(card));
    expect(card).toHaveAttribute('aria-labelledby', 'vmic-confirm-title');
    expect(card.getAttribute('aria-describedby')).toContain('vmic-confirm-once');
    expect(screen.getByText('一次性提示：确认后不再出现。')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: '知道了' })).toBeInTheDocument();
  });

  it('「知道了」只触发一次确认，并把焦点还给卡片出现前的控件', async () => {
    const opener = document.createElement('button');
    opener.textContent = '打开确认';
    document.body.appendChild(opener);
    opener.focus();
    const onAcknowledge = vi.fn();
    const { unmount } = render(VmicConfirmCard, { name: 'BlackHole 2ch', onAcknowledge });
    await waitFor(() => expect(document.activeElement).toBe(screen.getByTestId('vmic-confirm-card')));
    await fireEvent.click(screen.getByTestId('vmic-confirm-ok'));
    expect(onAcknowledge).toHaveBeenCalledTimes(1);
    unmount();
    await waitFor(() => expect(document.activeElement).toBe(opener));
  });

  it('有「以后再说」时 Esc 关闭并归还焦点', async () => {
    const opener = document.createElement('button');
    document.body.appendChild(opener);
    opener.focus();
    const onDismiss = vi.fn();
    const { unmount } = render(VmicConfirmCard, { name: 'BlackHole 2ch', onAcknowledge: vi.fn(), onDismiss });
    const card = screen.getByTestId('vmic-confirm-card');
    await waitFor(() => expect(document.activeElement).toBe(card));
    await fireEvent.keyDown(card, { key: 'Escape' });
    expect(onDismiss).toHaveBeenCalledTimes(1);
    unmount();
    await waitFor(() => expect(document.activeElement).toBe(opener));
  });
});
