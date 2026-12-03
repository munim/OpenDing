import { fireEvent, render, screen } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import ShortcutsHub from '../ShortcutsHub.svelte';

describe('ShortcutsHub focus', () => {
  it.each([false, true])('cycles at Back and returns to a connected opener (desktop: %s)', async (isDesktop) => {
    const opener = document.body.appendChild(document.createElement('button'));
    opener.focus();
    try {
      const onBack = vi.fn(() => unmount());
      const { unmount } = render(ShortcutsHub, { props: { onBack, isDesktop } });
      const back = screen.getByTestId('shortcuts-back');
      expect(back).toHaveFocus();
      expect(await fireEvent.keyDown(back, { key: 'Tab' })).toBe(false);
      expect(await fireEvent.keyDown(back, { key: 'Tab', shiftKey: true })).toBe(false);
      expect(back).toHaveFocus();
      await fireEvent.click(back);
      expect(onBack).toHaveBeenCalledOnce();
      expect(opener).toHaveFocus();
    } finally {
      opener.remove();
    }
  });
});