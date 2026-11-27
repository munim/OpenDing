import { describe, expect, it, vi } from 'vitest';
import { createKeyboardRouter, isEditableTarget } from '../keyboard/router';

describe('keyboard/router', () => {
  it('dispatches single-key and modifier shortcuts', () => {
    const router = createKeyboardRouter({ isMac: true });
    const onFocus = vi.fn();
    const onFind = vi.fn();
    const onTags = vi.fn();

    router.register({ id: 'focus', keys: 'f', handler: onFocus });
    router.register({ id: 'find', keys: 'Mod+k', handler: onFind });
    router.register({ id: 'tags', keys: 'Shift+Mod+t', handler: onTags });

    const detach = router.attach(window);

    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'f', bubbles: true }));
    expect(onFocus).toHaveBeenCalledTimes(1);

    // Wrong modifier on Mac (ctrl instead of meta) should not match Mod+k
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'k', ctrlKey: true, bubbles: true }));
    expect(onFind).not.toHaveBeenCalled();

    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'k', metaKey: true, bubbles: true }));
    expect(onFind).toHaveBeenCalledTimes(1);

    window.dispatchEvent(
      new KeyboardEvent('keydown', { key: 'T', metaKey: true, shiftKey: true, bubbles: true }),
    );
    expect(onTags).toHaveBeenCalledTimes(1);

    detach();
  });

  it('suppresses shortcuts when focus is inside input, textarea, select, or contenteditable', () => {
    const router = createKeyboardRouter({ isMac: false });
    const onFocus = vi.fn();
    router.register({ id: 'focus', keys: 'f', handler: onFocus });

    const detach = router.attach(window);

    const input = document.createElement('input');
    const textarea = document.createElement('textarea');
    const select = document.createElement('select');
    const editable = document.createElement('div');
    editable.setAttribute('contenteditable', 'true');

    document.body.append(input, textarea, select, editable);

    for (const el of [input, textarea, select, editable]) {
      expect(isEditableTarget(el)).toBe(true);
      el.dispatchEvent(new KeyboardEvent('keydown', { key: 'f', bubbles: true }));
    }

    expect(onFocus).not.toHaveBeenCalled();

    input.remove();
    textarea.remove();
    select.remove();
    editable.remove();
    detach();
  });

  it('allows shortcuts flagged with allowInInput inside editable elements', () => {
    const router = createKeyboardRouter({ isMac: false });
    const onEsc = vi.fn();
    const onSave = vi.fn();

    router.register({ id: 'escape', keys: 'Escape', allowInInput: true, handler: onEsc });
    router.register({ id: 'save', keys: 'Mod+Enter', allowInInput: true, handler: onSave });

    const detach = router.attach(window);
    const input = document.createElement('input');
    document.body.append(input);

    input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    input.dispatchEvent(
      new KeyboardEvent('keydown', { key: 'Enter', ctrlKey: true, bubbles: true }),
    );

    expect(onEsc).toHaveBeenCalledTimes(1);
    expect(onSave).toHaveBeenCalledTimes(1);

    input.remove();
    detach();
  });

  it('supports runtime shortcut overrides and platform adapters', () => {
    const router = createKeyboardRouter({ isMac: false });
    const onQuick = vi.fn();
    router.register({ id: 'quick', keys: 'Mod+Space', handler: onQuick });
    router.setOverride('quick', 'Alt+q');

    const detach = router.attach(window);

    window.dispatchEvent(
      new KeyboardEvent('keydown', { key: ' ', ctrlKey: true, bubbles: true }),
    );
    expect(onQuick).not.toHaveBeenCalled();

    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'q', altKey: true, bubbles: true }));
    expect(onQuick).toHaveBeenCalledTimes(1);

    detach();
  });
});
