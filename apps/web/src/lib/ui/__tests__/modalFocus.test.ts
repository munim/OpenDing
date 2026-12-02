import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import { createRawSnippet, tick } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { focusTrap, type FocusTrapOptions } from '../focusTrap';
import Modal from '../Modal.svelte';
import { getSurfaceStackSize, registerSurfaceLayer } from '../surfaceStack';
import { viewport } from '../viewport.svelte';
import ModalFocusHarness from './ModalFocusHarness.svelte';

function snippet(html: string) {
  return createRawSnippet(() => ({ render: () => html }));
}

function tab(from: EventTarget, shiftKey = false) {
  const event = new KeyboardEvent('keydown', { key: 'Tab', shiftKey, bubbles: true, cancelable: true });
  from.dispatchEvent(event);
  return event.defaultPrevented;
}

function backdrop(dialog: HTMLElement) {
  const element = dialog.previousElementSibling;
  if (!element) throw new Error('Expected a backdrop before the dialog');
  return element;
}

let teardownAction: (() => void) | undefined;

function trapFixture(content: string, options: FocusTrapOptions) {
  const host = document.createElement('div');
  host.innerHTML = `<button type="button">Trigger</button><div>${content}</div>`;
  document.body.append(host);
  const trigger = within(host).getByRole('button', { name: 'Trigger' });
  const container = host.lastElementChild as HTMLElement;
  trigger.focus();
  const action = focusTrap(container, options);
  teardownAction = () => {
    action.destroy();
    host.remove();
  };
  return { host, container, trigger, action };
}

afterEach(() => {
  cleanup();
  teardownAction?.();
  teardownAction = undefined;
  viewport.setForTest(1360);
  vi.useRealTimers();
});

describe('focusTrap', () => {
  it('activates on update, honors a selector, cycles both directions, and restores once', () => {
    const { container, trigger, action } = trapFixture(`
      <button type="button">First</button>
      <button type="button" id="last">Last</button>
    `, { active: false });
    const first = within(container).getByRole('button', { name: 'First' });
    const last = within(container).getByRole('button', { name: 'Last' });
    expect(trigger).toHaveFocus();
    expect(tab(trigger)).toBe(false);

    action.update({ active: true, initialFocus: '#last' });
    expect(last).toHaveFocus();
    expect(tab(last)).toBe(true);
    expect(first).toHaveFocus();
    expect(tab(first, true)).toBe(true);
    expect(last).toHaveFocus();

    action.update({ active: true, initialFocus: first, returnFocusTo: null });
    expect(last).toHaveFocus();
    action.update({ active: false });
    expect(trigger).toHaveFocus();
    expect(tab(trigger)).toBe(false);
    first.focus();
    action.destroy();
    expect(first).toHaveFocus();
  });

  it('recaptures outside focus and recalculates the candidates after disabling or removing them', () => {
    const { container, trigger } = trapFixture(`
      <button type="button" disabled>Disabled</button>
      <div hidden><button type="button">Hidden</button></div>
      <div style="display: none"><button type="button">CSS hidden</button></div>
      <div inert><button type="button">Inert</button></div>
      <button type="button" tabindex="-1">Programmatic</button>
      <button type="button">First</button>
      <button type="button">Second</button>
      <button type="button">Last</button>
    `, { active: true });
    const first = within(container).getByRole<HTMLButtonElement>('button', { name: 'First' });
    const second = within(container).getByRole('button', { name: 'Second' });
    const last = within(container).getByRole('button', { name: 'Last' });
    expect(first).toHaveFocus();
    trigger.focus();
    expect(first).toHaveFocus();

    first.disabled = true;
    second.remove();
    expect(tab(document)).toBe(true);
    expect(last).toHaveFocus();
    last.remove();
    expect(tab(document, true)).toBe(true);
    expect(container).toHaveFocus();
    expect(container).toHaveAttribute('tabindex', '-1');
  });

  it('supports an explicit initial element and restores an explicit target on destroy', () => {
    const { container, action } = trapFixture(`
      <h2 tabindex="-1">Details</h2>
      <button type="button">Action</button>
    `, { active: false });
    const destination = document.body.appendChild(document.createElement('button'));
    try {
      const heading = within(container).getByRole('heading');
      action.update({ active: true, initialFocus: heading, returnFocusTo: destination });
      expect(heading).toHaveFocus();
      action.destroy();
      expect(destination).toHaveFocus();
      expect(tab(destination)).toBe(false);
    } finally {
      destination.remove();
    }
  });

  it('falls back to the container and cleans up without focusing a detached return target', () => {
    const { container, trigger, action } = trapFixture('<p>Only text</p>', { active: false });
    action.update({ active: true, initialFocus: trigger });
    expect(container).toHaveFocus();
    expect(container).toHaveAttribute('tabindex', '-1');
    const focus = vi.spyOn(trigger, 'focus');
    trigger.remove();
    action.destroy();
    expect(focus).not.toHaveBeenCalled();
    expect(container).not.toHaveAttribute('tabindex');
    expect(tab(document)).toBe(false);
  });

  it('preserves a supplied tabindex and lets a null target opt out of focus restoration', () => {
    const { container, trigger, action } = trapFixture('<p>Only text</p>', { active: false });
    container.tabIndex = 0;
    action.update({ active: true, returnFocusTo: null });
    expect(container).toHaveFocus();
    expect(container).toHaveAttribute('tabindex', '-1');
    action.destroy();
    expect(container).toHaveAttribute('tabindex', '0');
    expect(trigger).not.toHaveFocus();
  });

  it('follows positive tabindex order and leaves modified Tab shortcuts alone', () => {
    const { container } = trapFixture(`
      <button type="button">Natural</button>
      <button type="button" tabindex="2">Two</button>
      <button type="button" tabindex="1">One</button>
    `, { active: true });
    const one = within(container).getByRole('button', { name: 'One' });
    const two = within(container).getByRole('button', { name: 'Two' });
    expect(one).toHaveFocus();
    const shortcut = new KeyboardEvent('keydown', { key: 'Tab', ctrlKey: true, bubbles: true, cancelable: true });
    one.dispatchEvent(shortcut);
    expect(shortcut.defaultPrevented).toBe(false);
    expect(one).toHaveFocus();
    expect(tab(one)).toBe(true);
    expect(two).toHaveFocus();
    expect(tab(two)).toBe(true);
    expect(within(container).getByRole('button', { name: 'Natural' })).toHaveFocus();
  });

  it('lets the browser Tab between internal stops in either direction', () => {
    const { container } = trapFixture(`
      <button type="button">First</button>
      <input aria-label="Unchecked" type="radio" name="choice">
      <input aria-label="Checked" type="radio" name="choice" checked>
      <button type="button">Last</button>
    `, { active: true });
    const first = within(container).getByRole('button', { name: 'First' });
    const checked = within(container).getByRole('radio', { name: 'Checked' });
    const last = within(container).getByRole('button', { name: 'Last' });
    expect(first).toHaveFocus();
    expect(tab(first)).toBe(false);
    // jsdom does not move focus for an uncancelled Tab.
    checked.focus();
    expect(tab(checked)).toBe(false);
    expect(tab(checked, true)).toBe(false);
    last.focus();
    expect(tab(last, true)).toBe(false);
    expect(tab(last)).toBe(true);
    expect(first).toHaveFocus();
  });

  it('uses the checked enabled radio or first enabled radio per name and form owner', () => {
    const { container } = trapFixture(`
      <form id="primary">
        <input aria-label="Disabled" type="radio" name="size" disabled>
        <input aria-label="Primary first" type="radio" name="size">
        <input aria-label="Primary checked" type="radio" name="size" checked>
      </form>
      <form id="secondary">
        <input aria-label="Secondary first" type="radio" name="size">
      </form>
      <input aria-label="Secondary last" type="radio" name="size" form="secondary">
    `, { active: true });
    const radios = within(container);
    const chosen = radios.getByRole<HTMLInputElement>('radio', { name: 'Primary checked' });
    const secondary = radios.getByRole('radio', { name: 'Secondary first' });
    expect(chosen).toHaveFocus();
    expect(tab(chosen)).toBe(true);
    expect(secondary).toHaveFocus();
    expect(tab(secondary)).toBe(true);
    expect(chosen).toHaveFocus();
    expect(tab(chosen, true)).toBe(true);
    expect(secondary).toHaveFocus();

    chosen.disabled = true;
    expect(tab(secondary)).toBe(true);
    expect(radios.getByRole('radio', { name: 'Primary first' })).toHaveFocus();
  });

  it('uses the first unchecked radio when entering backwards and skips manually focused group members', () => {
    const { container } = trapFixture(`
      <button type="button">Before</button>
      <input aria-label="First option" type="radio" name="option">
      <input aria-label="Second option" type="radio" name="option">
      <button type="button">After</button>
    `, { active: true });
    const after = within(container).getByRole('button', { name: 'After' });
    const first = within(container).getByRole('radio', { name: 'First option' });
    const second = within(container).getByRole('radio', { name: 'Second option' });
    after.focus();
    expect(tab(after, true)).toBe(true);
    expect(first).toHaveFocus();
    second.focus();
    expect(tab(second)).toBe(true);
    expect(after).toHaveFocus();
  });

  it('does not handle Tab while composing with an IME, even at the edge', () => {
    const { container } = trapFixture(`
      <button type="button">First</button>
      <input aria-label="Last">
    `, { active: true });
    const last = within(container).getByRole('textbox', { name: 'Last' });
    last.focus();
    const event = new KeyboardEvent('keydown', { key: 'Tab', isComposing: true, bubbles: true, cancelable: true });
    last.dispatchEvent(event);
    expect(event.defaultPrevented).toBe(false);
    expect(last).toHaveFocus();
    expect(tab(last)).toBe(true);
    expect(within(container).getByRole('button', { name: 'First' })).toHaveFocus();
  });
});

describe('Modal', () => {
  it('names the dialog, renders the snippets, switches at 780px, and closes on backdrop click only', async () => {
    viewport.setForTest(781);
    const onClose = vi.fn();
    const { rerender } = render(Modal, {
      props: {
        label: 'Edit project',
        onClose,
        header: snippet('<h2>Project details</h2>'),
        children: snippet('<button type="button">Rename</button>'),
        footer: snippet('<button type="button" id="save">Save</button>'),
        initialFocus: '#save',
      },
    });
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    expect(getSurfaceStackSize()).toBe(0);
    await rerender({ open: true });
    const dialog = screen.getByRole('dialog', { name: 'Edit project' });
    const save = within(dialog).getByRole('button', { name: 'Save' });
    expect(dialog).toHaveAttribute('aria-modal', 'true');
    expect(dialog).toHaveAttribute('data-surface-mode', 'dialog');
    expect(dialog.parentElement).toHaveStyle('z-index: var(--z-modal, 44)');
    expect(within(dialog).getByRole('heading', { name: 'Project details' })).toBeInTheDocument();
    expect(save).toHaveFocus();
    expect(getSurfaceStackSize()).toBe(1);

    viewport.setForTest(780);
    await tick();
    expect(dialog).toHaveAttribute('data-surface-mode', 'sheet');
    expect(save).toHaveFocus();
    await fireEvent.pointerDown(backdrop(dialog));
    await fireEvent.click(within(dialog).getByRole('button', { name: 'Rename' }));
    expect(onClose).not.toHaveBeenCalled();
    await fireEvent.click(backdrop(dialog));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(dialog).not.toBeInTheDocument();
    expect(getSurfaceStackSize()).toBe(0);
  });

  it('suspends the underlying modal and restores to each trigger on topmost dismissal', async () => {
    render(ModalFocusHarness);
    const openOuter = screen.getByRole('button', { name: 'Open outer' });
    openOuter.focus();
    await fireEvent.click(openOuter);
    const outer = screen.getByRole('dialog', { name: 'Outer' });
    const openInner = within(outer).getByRole('button', { name: 'Open inner' });
    expect(openInner).toHaveFocus();
    await fireEvent.click(openInner);
    const inner = within(outer).getByRole('dialog', { name: 'Inner' });
    const first = within(inner).getByRole('button', { name: 'Inner first' });
    const last = within(inner).getByRole('button', { name: 'Inner last' });
    expect(first).toHaveFocus();
    expect(getSurfaceStackSize()).toBe(2);

    openInner.focus();
    expect(first).toHaveFocus();
    expect(tab(first, true)).toBe(true);
    expect(last).toHaveFocus();
    await fireEvent.click(backdrop(outer));
    expect(getSurfaceStackSize()).toBe(2);
    await fireEvent.keyDown(last, { key: 'Escape' });
    expect(inner).not.toBeInTheDocument();
    expect(outer).toBeInTheDocument();
    expect(openInner).toHaveFocus();
    expect(getSurfaceStackSize()).toBe(1);

    await fireEvent.click(openInner);
    await fireEvent.click(backdrop(within(outer).getByRole('dialog', { name: 'Inner' })));
    expect(openInner).toHaveFocus();
    await fireEvent.keyDown(openInner, { key: 'Escape' });
    expect(openOuter).toHaveFocus();
    expect(getSurfaceStackSize()).toBe(0);
  });

  it('does not restore focus from an unmounted underlying modal', async () => {
    const opener = document.body.appendChild(document.createElement('button'));
    opener.focus();
    try {
      const bottom = render(Modal, {
        props: { open: true, label: 'Bottom', children: snippet('<button type="button">Bottom action</button>') },
      });
      render(Modal, {
        props: { open: true, label: 'Top', children: snippet('<button type="button">Top action</button>') },
      });
      const top = screen.getByRole('button', { name: 'Top action' });
      const restore = vi.spyOn(opener, 'focus');
      bottom.unmount();
      expect(restore).not.toHaveBeenCalled();
      expect(top).toHaveFocus();
      expect(getSurfaceStackSize()).toBe(1);
      await fireEvent.keyDown(top, { key: 'Escape' });
      expect(getSurfaceStackSize()).toBe(0);
    } finally {
      opener.remove();
    }
  });

  it('yields to another registered surface and protects the backdrop from that surface’s dismiss click', async () => {
    vi.useFakeTimers({ toFake: ['Date'] });
    vi.setSystemTime(new Date('2020-01-01'));
    const { unmount } = render(Modal, {
      props: { open: true, label: 'Modal', children: snippet('<button type="button">Modal action</button>') },
    });
    const dialog = screen.getByRole('dialog');
    const higherTarget = document.body.appendChild(document.createElement('button'));
    const higher = registerSurfaceLayer({
      id: Symbol('higher surface'),
      close: () => higher.unregister(),
      containsTarget: (target) => target === higherTarget,
      containsAnchor: () => false,
    });
    try {
      higherTarget.focus();
      expect(higherTarget).toHaveFocus();
      expect(tab(higherTarget)).toBe(false);
      await fireEvent.click(backdrop(dialog));
      expect(getSurfaceStackSize()).toBe(2);
      await fireEvent.pointerDown(backdrop(dialog));
      await fireEvent.click(backdrop(dialog));
      expect(dialog).toBeInTheDocument();
      expect(getSurfaceStackSize()).toBe(1);
      expect(tab(higherTarget)).toBe(true);
      expect(within(dialog).getByRole('button')).toHaveFocus();
      vi.advanceTimersByTime(250);
      await fireEvent.click(backdrop(dialog));
      expect(dialog).not.toBeInTheDocument();
    } finally {
      higher.unregister();
      higherTarget.remove();
      unmount();
    }
    expect(getSurfaceStackSize()).toBe(0);
    expect(tab(document)).toBe(false);
  });

  it('puts a modal in the next z-index pair above a registered surface and traps only the top', async () => {
    const surface = document.body.appendChild(document.createElement('button'));
    surface.style.cssText = 'position: fixed; z-index: 49'; // Legacy CommandPalette panel at depth 0.
    const below = registerSurfaceLayer({
      id: Symbol('preceding surface'),
      close: () => below.unregister(),
      containsTarget: (target) => target === surface,
      containsAnchor: () => false,
    });
    surface.focus();
    try {
      render(Modal, {
        props: { open: true, label: 'Top', children: snippet('<button type="button">Top action</button>') },
      });
      const dialog = screen.getByRole('dialog', { name: 'Top' });
      const top = within(dialog).getByRole('button');
      expect(dialog.parentElement).toHaveStyle('z-index: calc(var(--z-surface, 50) + 2)');
      expect(getSurfaceStackSize()).toBe(2);
      expect(top).toHaveFocus();
      surface.focus();
      expect(top).toHaveFocus();
      expect(tab(top)).toBe(true);
      expect(top).toHaveFocus();

      await fireEvent.keyDown(top, { key: 'Escape' });
      expect(dialog).not.toBeInTheDocument();
      expect(getSurfaceStackSize()).toBe(1);
      expect(surface).toHaveFocus();
      expect(tab(surface)).toBe(false);
    } finally {
      below.unregister();
      surface.remove();
    }
  });

  it('notifies after unregistering and restoring focus so the callback can move focus', async () => {
    const opener = document.body.appendChild(document.createElement('button'));
    const destination = document.body.appendChild(document.createElement('button'));
    opener.focus();
    const onClose = vi.fn(() => {
      expect(getSurfaceStackSize()).toBe(0);
      expect(opener).toHaveFocus();
      destination.focus();
    });
    try {
      const { rerender } = render(Modal, {
        props: { open: true, label: 'Modal', onClose, children: snippet('<button type="button">Action</button>') },
      });
      await fireEvent.keyDown(screen.getByRole('button', { name: 'Action' }), { key: 'Escape' });
      expect(onClose).toHaveBeenCalledTimes(1);
      expect(destination).toHaveFocus();

      await rerender({ open: true });
      await rerender({ open: false });
      expect(onClose).toHaveBeenCalledTimes(1);
    } finally {
      opener.remove();
      destination.remove();
    }
  });
});
