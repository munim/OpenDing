import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  DesktopHotkeySettings,
  keyboardEventToShortcut,
  type HotkeyStatusSnapshot,
} from '..';

const ACTIVE_SNAPSHOT: HotkeyStatusSnapshot = {
  bindings: {
    quick_entry: 'Ctrl+Space',
    quick_entry_with_context: 'Ctrl+Alt+Space',
  },
  status: {
    kind: 'active',
    backend: 'mac_os',
    registered_quick_entry: 'Ctrl+Space',
    registered_context: 'Ctrl+Alt+Space',
  },
  platform: 'macos',
  wayland_detected: false,
  compositor_snippets: [],
};

const WAYLAND_FALLBACK_SNAPSHOT: HotkeyStatusSnapshot = {
  bindings: {
    quick_entry: 'Ctrl+Space',
    quick_entry_with_context: 'Ctrl+Alt+Shift+Space',
  },
  status: {
    kind: 'wayland_fallback',
    reason: 'org.freedesktop.portal.GlobalShortcuts unavailable',
    recommended_command: 'opending capture',
    compositor_snippets: [
      {
        compositor: 'Hyprland',
        instructions: 'Add to ~/.config/hypr/hyprland.conf',
        snippet: 'bind = CTRL, SPACE, exec, opending capture',
      },
      {
        compositor: 'Sway',
        instructions: 'Add to ~/.config/sway/config',
        snippet: 'bindsym Control+space exec opending capture',
      },
      {
        compositor: 'GNOME',
        instructions: 'Settings -> Keyboard -> Custom Shortcuts -> Command',
        snippet: 'opending capture',
      },
      {
        compositor: 'KDE Plasma',
        instructions: 'System Settings -> Shortcuts -> Add New -> Command or Script',
        snippet: 'opending capture',
      },
    ],
  },
  platform: 'linux-wayland',
  wayland_detected: true,
  compositor_snippets: [],
};

afterEach(() => {
  cleanup();
  delete (window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__;
});

describe('DesktopHotkeySettings', () => {
  it('stays hidden in browser runtime and renders in Tauri desktop runtime', async () => {
    const { unmount } = render(DesktopHotkeySettings, {
      props: {
        getStatus: vi.fn().mockResolvedValue(ACTIVE_SNAPSHOT),
      },
    });
    expect(screen.queryByTestId('desktop-hotkey-settings')).toBeNull();
    unmount();

    const invoke = vi.fn().mockResolvedValue(ACTIVE_SNAPSHOT);
    (window as unknown as { __TAURI_INTERNALS__?: { invoke: typeof invoke } }).__TAURI_INTERNALS__ =
      { invoke };

    render(DesktopHotkeySettings);

    await waitFor(() => {
      expect(screen.getByTestId('desktop-hotkey-settings')).toBeTruthy();
      expect(screen.getByTestId('hotkey-status-badge').textContent?.trim()).toBe('Active');
    });
    expect(invoke).toHaveBeenCalledWith('hotkey_get_status');
    // macOS formatting shows Option instead of Alt.
    expect(screen.getByTestId('hotkey-value-context').textContent?.trim()).toBe(
      'Ctrl+Option+Space',
    );
  });

  it('records a new shortcut via keydown, updates binding, and supports clearing secondary slot', async () => {
    const updateBinding = vi
      .fn()
      .mockResolvedValueOnce({
        ...ACTIVE_SNAPSHOT,
        bindings: {
          quick_entry: 'Ctrl+Shift+Space',
          quick_entry_with_context: 'Ctrl+Alt+Space',
        },
        status: {
          kind: 'active',
          backend: 'mac_os',
          registered_quick_entry: 'Ctrl+Shift+Space',
          registered_context: 'Ctrl+Alt+Space',
        },
      } satisfies HotkeyStatusSnapshot)
      .mockResolvedValueOnce({
        ...ACTIVE_SNAPSHOT,
        bindings: {
          quick_entry: 'Ctrl+Shift+Space',
          quick_entry_with_context: null,
        },
        status: {
          kind: 'active',
          backend: 'mac_os',
          registered_quick_entry: 'Ctrl+Shift+Space',
          registered_context: null,
        },
      } satisfies HotkeyStatusSnapshot);

    render(DesktopHotkeySettings, {
      props: {
        forceVisible: true,
        initialSnapshot: ACTIVE_SNAPSHOT,
        updateBinding,
      },
    });

    await fireEvent.click(screen.getByTestId('hotkey-record-quick-entry'));
    const recorder = screen.getByTestId('hotkey-recorder-quick-entry');

    // Bare modifier press is ignored while recording.
    await fireEvent.keyDown(recorder, { key: 'Control', code: 'ControlLeft', ctrlKey: true });
    expect(updateBinding).not.toHaveBeenCalled();

    // Full combo commits cleanly.
    await fireEvent.keyDown(recorder, {
      key: ' ',
      code: 'Space',
      ctrlKey: true,
      shiftKey: true,
    });

    await waitFor(() => {
      expect(updateBinding).toHaveBeenCalledWith('quick_entry', 'Ctrl+Shift+Space');
      expect(screen.getByTestId('hotkey-value-quick-entry').textContent?.trim()).toBe(
        'Ctrl+Shift+Space',
      );
    });

    // Clear optional secondary shortcut.
    await fireEvent.click(screen.getByTestId('hotkey-clear-context'));
    await waitFor(() => {
      expect(updateBinding).toHaveBeenCalledWith('quick_entry_with_context', null);
      expect(screen.getByTestId('hotkey-value-context').textContent?.trim()).toBe('Not set');
    });
  });

  it('surfaces live conflict validation errors cleanly without crashing', async () => {
    const updateBinding = vi
      .fn()
      .mockRejectedValue(new Error("shortcut 'Super+Space' conflicts with macOS Spotlight"));

    render(DesktopHotkeySettings, {
      props: {
        forceVisible: true,
        initialSnapshot: ACTIVE_SNAPSHOT,
        updateBinding,
      },
    });

    await fireEvent.click(screen.getByTestId('hotkey-record-quick-entry'));
    await fireEvent.keyDown(screen.getByTestId('hotkey-recorder-quick-entry'), {
      key: ' ',
      code: 'Space',
      metaKey: true,
    });

    await waitFor(() => {
      const alert = screen.getByTestId('hotkey-conflict-error');
      expect(alert.getAttribute('role')).toBe('alert');
      expect(alert.textContent).toContain('Super+Space');
      expect(alert.textContent).toContain('Spotlight');
    });
  });

  it('renders Wayland fallback status and one-click copy snippets for Hyprland/Sway/GNOME/KDE', async () => {
    const copied: string[] = [];
    const onCopySnippet = vi.fn(async (text: string) => {
      copied.push(text);
    });

    render(DesktopHotkeySettings, {
      props: {
        forceVisible: true,
        initialSnapshot: WAYLAND_FALLBACK_SNAPSHOT,
        onCopySnippet,
      },
    });

    expect(screen.getByTestId('hotkey-status-badge').textContent?.trim()).toBe(
      'Wayland CLI Fallback',
    );
    expect(screen.getByTestId('hotkey-wayland-panel')).toBeTruthy();
    expect(screen.getByTestId('hotkey-wayland-reason').textContent).toContain('opending capture');

    await fireEvent.click(screen.getByTestId('hotkey-copy-command'));
    await fireEvent.click(screen.getByTestId('hotkey-copy-hyprland'));
    await fireEvent.click(screen.getByTestId('hotkey-copy-sway'));
    await fireEvent.click(screen.getByTestId('hotkey-copy-gnome'));
    await fireEvent.click(screen.getByTestId('hotkey-copy-kde-plasma'));

    await waitFor(() => {
      expect(copied).toEqual([
        'opending capture',
        'bind = CTRL, SPACE, exec, opending capture',
        'bindsym Control+space exec opending capture',
        'opending capture',
        'opending capture',
      ]);
    });
  });

  it('converts DOM KeyboardEvent combinations to canonical shortcut strings', () => {
    const makeEvt = (init: KeyboardEventInit) => new KeyboardEvent('keydown', init);
    expect(keyboardEventToShortcut(makeEvt({ key: 'Control', ctrlKey: true }))).toBeNull();
    expect(keyboardEventToShortcut(makeEvt({ key: ' ', code: 'Space', ctrlKey: true }))).toBe(
      'Ctrl+Space',
    );
    expect(
      keyboardEventToShortcut(
        makeEvt({ key: 'j', code: 'KeyJ', ctrlKey: true, altKey: true, shiftKey: true }),
      ),
    ).toBe('Ctrl+Alt+Shift+J');
  });

  it('auto-focuses recorder pill and captures window/document.body keydown and Escape even if focus moves', async () => {
    const updateBinding = vi.fn().mockResolvedValue({
      ...ACTIVE_SNAPSHOT,
      bindings: {
        quick_entry: 'Ctrl+Space',
        quick_entry_with_context: 'Ctrl+Alt+J',
      },
      status: {
        kind: 'active',
        backend: 'mac_os',
        registered_quick_entry: 'Ctrl+Space',
        registered_context: 'Ctrl+Alt+J',
      },
    } satisfies HotkeyStatusSnapshot);

    render(DesktopHotkeySettings, {
      props: {
        forceVisible: true,
        initialSnapshot: ACTIVE_SNAPSHOT,
        updateBinding,
      },
    });

    await fireEvent.click(screen.getByTestId('hotkey-record-quick-entry'));
    const primaryRecorder = screen.getByTestId('hotkey-recorder-quick-entry');
    await waitFor(() => {
      expect(document.activeElement).toBe(primaryRecorder);
    });

    // Move focus away to document.body and press Escape on window -> cancels cleanly.
    primaryRecorder.blur();
    document.body.focus();
    await fireEvent.keyDown(window, { key: 'Escape', code: 'Escape' });
    await waitFor(() => {
      expect(screen.queryByTestId('hotkey-recorder-quick-entry')).toBeNull();
    });
    expect(updateBinding).not.toHaveBeenCalled();

    // Start recording secondary slot, verify auto-focus, then dispatch shortcut on document.body.
    await fireEvent.click(screen.getByTestId('hotkey-record-context'));
    const contextRecorder = screen.getByTestId('hotkey-recorder-context');
    await waitFor(() => {
      expect(document.activeElement).toBe(contextRecorder);
    });

    contextRecorder.blur();
    await fireEvent.keyDown(document.body, {
      key: 'j',
      code: 'KeyJ',
      ctrlKey: true,
      altKey: true,
    });

    await waitFor(() => {
      expect(updateBinding).toHaveBeenCalledWith('quick_entry_with_context', 'Ctrl+Alt+J');
      expect(screen.getByTestId('hotkey-value-context').textContent?.trim()).toBe(
        'Ctrl+Option+J',
      );
    });
  });
});
