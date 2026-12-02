import { cleanup, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import ShortcutsHub from '../../features/command-palette/ShortcutsHub.svelte';
import {
  DESKTOP_SHORTCUT_MAP,
  WEB_SHORTCUT_MAP,
  buildShortcutHubGroups,
  canTriggerNewBelowSelection,
  canonicalizeCombo,
  createDesktopKeyAdapter,
  formatShortcutForDisplay,
  getActiveShortcutMap,
  isDesktopRuntime,
  validateNoDuplicateBindings,
} from '../keyboard/desktop-map';
import { createKeyboardRouter } from '../keyboard/router';

type TauriGlobalWindow = Window & { __TAURI_INTERNALS__?: unknown };

afterEach(() => {
  cleanup();
  delete (window as TauriGlobalWindow).__TAURI_INTERNALS__;
});

describe('keyboard/desktop-map', () => {
  it('has ZERO duplicate keybindings in WEB_SHORTCUT_MAP', () => {
    const result = validateNoDuplicateBindings(WEB_SHORTCUT_MAP);
    expect(result.valid).toBe(true);
    expect(result.duplicates).toEqual([]);
  });

  it('has ZERO duplicate keybindings in DESKTOP_SHORTCUT_MAP', () => {
    const result = validateNoDuplicateBindings(DESKTOP_SHORTCUT_MAP);
    expect(result.valid).toBe(true);
    expect(result.duplicates).toEqual([]);
  });

  it('detects duplicate keybindings across modifier aliases and ordering', () => {
    const result = validateNoDuplicateBindings([
      { id: 'complete-task', group: 'lifecycle', keys: ['Mod+k'], description: 'Complete' },
      { id: 'quick-find', group: 'navigation', keys: ['CmdOrCtrl+K'], description: 'Palette' },
      { id: 'log-a', group: 'lifecycle', keys: ['Shift+Mod+y'], description: 'Log A' },
      { id: 'log-b', group: 'lifecycle', keys: ['Mod+Shift+Y'], description: 'Log B' },
    ]);

    expect(result.valid).toBe(false);
    expect(result.duplicates).toEqual([
      { combo: 'mod+k', bindingIds: ['complete-task', 'quick-find'] },
      { combo: 'mod+shift+y', bindingIds: ['log-a', 'log-b'] },
    ]);
  });

  it('includes the full conflict-free Things-style desktop shortcut matrix', () => {
    const byId = new Map(
      DESKTOP_SHORTCUT_MAP.bindings.map((b) => [b.id, b.keys.map(canonicalizeCombo)]),
    );

    // Creation
    expect(byId.get('new-task')).toEqual(['mod+n']);
    expect(byId.get('new-below-selection')).toEqual(['space']);
    expect(byId.get('new-project')).toEqual(['alt+mod+n']);
    expect(byId.get('new-heading')).toEqual(['mod+shift+n']);
    expect(byId.get('add-checklist')).toEqual(['mod+shift+c']);

    // Schedule & Meta
    expect(byId.get('open-schedule')).toEqual(['mod+s']);
    expect(byId.get('schedule-today')).toEqual(['mod+t']);
    expect(byId.get('schedule-evening')).toEqual(['mod+e']);
    expect(byId.get('schedule-anytime')).toEqual(['mod+r']);
    expect(byId.get('schedule-someday')).toEqual(['mod+o']);
    expect(byId.get('edit-deadline')).toEqual(['mod+shift+d']);
    expect(byId.get('edit-repeat')).toEqual(['mod+shift+r']);
    expect(byId.get('edit-tags')).toEqual(['mod+shift+t']);

    // Lifecycle & Edit
    expect(byId.get('complete-task')).toEqual(['mod+k']);
    expect(byId.get('cancel-task')).toEqual(['alt+mod+k']);
    expect(byId.get('log-completed-sweep')).toEqual(['mod+shift+y']);
    expect(byId.get('move-task')).toEqual(['mod+shift+m']);
    expect(byId.get('duplicate-task')).toEqual(['mod+d']);
    expect(byId.get('reorder-up')).toEqual(['mod+arrowup']);
    expect(byId.get('reorder-down')).toEqual(['mod+arrowdown']);

    // Navigation & Search (disambiguated: Mod+K Complete vs Mod+F/Mod+P Search)
    expect(byId.get('quick-find')).toEqual(['mod+f', 'mod+p']);
    expect(byId.get('show-parent-list')).toEqual(['mod+l']);
    expect(byId.get('nav-inbox')).toEqual(['mod+1']);
    expect(byId.get('nav-today')).toEqual(['mod+2']);
    expect(byId.get('nav-upcoming')).toEqual(['mod+3']);
    expect(byId.get('nav-anytime')).toEqual(['mod+4']);
    expect(byId.get('nav-someday')).toEqual(['mod+5']);
    expect(byId.get('nav-logbook')).toEqual(['mod+6']);
  });

  it('auto-detects Tauri runtime via window.__TAURI_INTERNALS__ and supports explicit override', () => {
    expect(isDesktopRuntime()).toBe(false);
    expect(getActiveShortcutMap().mode).toBe('web');

    expect(isDesktopRuntime(true)).toBe(true);
    expect(getActiveShortcutMap(true).mode).toBe('desktop');

    (window as TauriGlobalWindow).__TAURI_INTERNALS__ = {};
    expect(isDesktopRuntime()).toBe(true);
    expect(getActiveShortcutMap().mode).toBe('desktop');
    expect(isDesktopRuntime(false)).toBe(false);
  });

  it('auto-activates Desktop bindings in KeyboardRouter when running inside Tauri', () => {
    (window as TauriGlobalWindow).__TAURI_INTERNALS__ = {};
    const router = createKeyboardRouter(createDesktopKeyAdapter({ isMac: true }));

    const onQuickFind = vi.fn();
    const onComplete = vi.fn();
    const onInbox = vi.fn();

    // Register using Web default keys; Desktop adapter remaps quick-find -> Mod+f/Mod+p & nav-inbox -> Mod+1
    router.register({ id: 'quick-find', keys: ['Mod+k', '/'], handler: onQuickFind });
    router.register({ id: 'complete-task', keys: 'Mod+k', handler: onComplete });
    router.register({ id: 'nav-inbox', keys: '1', handler: onInbox });

    const detach = router.attach(window);

    // Mod+K on Desktop triggers Complete, NOT Quick Find
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'k', metaKey: true, bubbles: true }));
    expect(onComplete).toHaveBeenCalledTimes(1);
    expect(onQuickFind).not.toHaveBeenCalled();

    // Mod+F on Desktop triggers Quick Find
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'f', metaKey: true, bubbles: true }));
    expect(onQuickFind).toHaveBeenCalledTimes(1);

    // Bare "1" does not navigate on Desktop; Mod+1 navigates to Inbox
    window.dispatchEvent(new KeyboardEvent('keydown', { key: '1', bubbles: true }));
    expect(onInbox).not.toHaveBeenCalled();
    window.dispatchEvent(new KeyboardEvent('keydown', { key: '1', metaKey: true, bubbles: true }));
    expect(onInbox).toHaveBeenCalledTimes(1);

    detach();
  });

  it('preserves Web browser-safe bindings when not running inside Tauri', () => {
    const router = createKeyboardRouter(createDesktopKeyAdapter({ isMac: false }));
    const onQuickFind = vi.fn();
    const onInbox = vi.fn();

    router.register({ id: 'quick-find', keys: ['Mod+k', '/'], handler: onQuickFind });
    router.register({ id: 'nav-inbox', keys: '1', handler: onInbox });

    const detach = router.attach(window);

    // Ctrl+K on Web (Windows/Linux) opens Quick Find
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'k', ctrlKey: true, bubbles: true }));
    expect(onQuickFind).toHaveBeenCalledTimes(1);

    // Bare "1" on Web switches to Inbox
    window.dispatchEvent(new KeyboardEvent('keydown', { key: '1', bubbles: true }));
    expect(onInbox).toHaveBeenCalledTimes(1);

    detach();
  });

  it('formats keycaps cleanly for macOS and Windows/Linux', () => {
    expect(formatShortcutForDisplay('Shift+Mod+y', true)).toBe('⇧⌘Y');
    expect(formatShortcutForDisplay('Shift+Mod+y', false)).toBe('Ctrl+Shift+Y');
    expect(formatShortcutForDisplay('Mod+ArrowUp', true)).toBe('⌘↑');
    expect(formatShortcutForDisplay(['Mod+f', 'Mod+p'], true)).toBe('⌘F / ⌘P');
  });

  it('includes creation group with quick-entry (Ctrl+Space) in buildShortcutHubGroups for Web', () => {
    const winGroups = buildShortcutHubGroups(false, false);
    const winCreation = winGroups.find((g) => g.id === 'creation');
    expect(winCreation).toBeDefined();
    expect(winCreation?.items).toContainEqual({
      id: 'quick-entry',
      keys: 'Ctrl+Space',
      description: 'Open Quick Entry',
    });

    const macGroups = buildShortcutHubGroups(false, true);
    const macCreation = macGroups.find((g) => g.id === 'creation');
    expect(macCreation).toBeDefined();
    expect(macCreation?.items).toContainEqual({
      id: 'quick-entry',
      keys: '⌃Space',
      description: 'Open Quick Entry',
    });
  });

  it('renders ShortcutsHub dynamically for Web vs Desktop runtimes', () => {
    const onBack = vi.fn();

    // Web runtime (default when __TAURI_INTERNALS__ absent)
    const { unmount } = render(ShortcutsHub, {
      props: { backLabel: 'Back to Today', onBack, isMac: true },
    });
    expect(screen.getByTestId('shortcuts-hub')).toHaveAttribute('data-shortcut-mode', 'web');
    expect(screen.getByTestId('shortcuts-mode-badge')).toHaveTextContent('Web Browser-Safe');
    expect(screen.getByText('Open Quick Entry')).toBeInTheDocument();
    expect(screen.getByText('⌃Space')).toBeInTheDocument();
    expect(screen.getByText('⌘K / /')).toBeInTheDocument();
    expect(screen.getByText('1 – 6')).toBeInTheDocument();
    expect(screen.queryByText('New task')).not.toBeInTheDocument();
    unmount();

    // Desktop runtime (auto-detected via __TAURI_INTERNALS__)
    (window as TauriGlobalWindow).__TAURI_INTERNALS__ = {};
    render(ShortcutsHub, {
      props: { backLabel: 'Back to Today', onBack, isMac: true },
    });
    expect(screen.getByTestId('shortcuts-hub')).toHaveAttribute('data-shortcut-mode', 'desktop');
    expect(screen.getByTestId('shortcuts-mode-badge')).toHaveTextContent('Desktop Native');
    expect(screen.getByText('⌘N')).toBeInTheDocument();
    expect(screen.getByText('⌘K')).toBeInTheDocument();
    expect(screen.getByText('Complete selected task')).toBeInTheDocument();
    expect(screen.getByText('⌘F / ⌘P')).toBeInTheDocument();
    expect(screen.getByText('⌘1 – ⌘6')).toBeInTheDocument();
  });

  it('guards Desktop Space (new-below-selection) from hijacking child buttons, trashed, or read-only rows', () => {
    const row = document.createElement('li');
    row.setAttribute('data-testid', 'engine-task-row');
    row.tabIndex = 0;

    const checkboxBtn = document.createElement('button');
    checkboxBtn.type = 'button';
    row.appendChild(checkboxBtn);
    document.body.appendChild(row);

    // Direct row focus on a normal writable row -> allowed
    row.focus();
    expect(canTriggerNewBelowSelection(document.activeElement)).toBe(true);

    // Child button (e.g. checkbox) focused inside the row -> blocked
    checkboxBtn.focus();
    expect(canTriggerNewBelowSelection(document.activeElement)).toBe(false);

    // Read-only or trashed rows -> blocked even when row itself has focus
    row.focus();
    expect(canTriggerNewBelowSelection(document.activeElement, { isReadOnly: true })).toBe(false);
    expect(canTriggerNewBelowSelection(document.activeElement, { isTrashed: true })).toBe(false);

    // Router integration: Space on child button does NOT fire new-below-selection
    (window as TauriGlobalWindow).__TAURI_INTERNALS__ = {};
    const router = createKeyboardRouter(createDesktopKeyAdapter({ isMac: true }));
    const onNewBelow = vi.fn();
    router.register({
      id: 'new-below-selection',
      keys: 'Space',
      when: () => canTriggerNewBelowSelection(document.activeElement),
      handler: onNewBelow,
    });
    const detach = router.attach(window);

    checkboxBtn.focus();
    checkboxBtn.dispatchEvent(new KeyboardEvent('keydown', { key: ' ', bubbles: true }));
    expect(onNewBelow).not.toHaveBeenCalled();

    row.focus();
    row.dispatchEvent(new KeyboardEvent('keydown', { key: ' ', bubbles: true }));
    expect(onNewBelow).toHaveBeenCalledTimes(1);

    detach();
    row.remove();
  });

  it('supports Mod+N and Space (focused row only) in Web runtime router without hijacking child controls', () => {
    const row = document.createElement('li');
    row.setAttribute('data-testid', 'engine-task-row');
    row.tabIndex = 0;

    const checkboxBtn = document.createElement('button');
    checkboxBtn.type = 'button';
    row.appendChild(checkboxBtn);

    const input = document.createElement('input');
    document.body.appendChild(row);
    document.body.appendChild(input);

    const router = createKeyboardRouter(createDesktopKeyAdapter({ isDesktop: false, isMac: true }));
    const onNewTask = vi.fn();
    const onNewBelow = vi.fn();

    router.register({ id: 'new-task', keys: 'Mod+n', handler: onNewTask });
    router.register({
      id: 'new-below-selection',
      keys: 'Space',
      when: (event) => {
        if (
          event.target instanceof Element &&
          !event.target.matches('[data-testid="engine-task-row"]')
        ) {
          return false;
        }
        return canTriggerNewBelowSelection(document.activeElement);
      },
      handler: onNewBelow,
    });
    const detach = router.attach(window);

    // Mod+N fires outside editable inputs, ignored inside inputs
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'n', metaKey: true, bubbles: true }));
    expect(onNewTask).toHaveBeenCalledTimes(1);

    input.focus();
    input.dispatchEvent(new KeyboardEvent('keydown', { key: 'n', metaKey: true, bubbles: true }));
    expect(onNewTask).toHaveBeenCalledTimes(1);

    // Space on child button does NOT fire; Space on focused row DOES fire
    checkboxBtn.focus();
    checkboxBtn.dispatchEvent(new KeyboardEvent('keydown', { key: ' ', bubbles: true }));
    expect(onNewBelow).not.toHaveBeenCalled();

    row.focus();
    row.dispatchEvent(new KeyboardEvent('keydown', { key: ' ', bubbles: true }));
    expect(onNewBelow).toHaveBeenCalledTimes(1);

    detach();
    row.remove();
    input.remove();
  });
});
