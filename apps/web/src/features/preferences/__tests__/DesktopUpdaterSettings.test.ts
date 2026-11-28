import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import updaterSource from '../DesktopUpdaterSettings.svelte?raw';
import {
  DesktopUpdaterSettings,
  type CliInstallResult,
  type UpdateCheckOutcome,
  type UpdaterPreferences,
} from '..';

const DEFAULT_PREFS: UpdaterPreferences = {
  auto_check_updates: true,
  channel: 'stable',
};

const UPDATE_AVAILABLE_OUTCOME: UpdateCheckOutcome = {
  kind: 'update_available',
  current_version: '0.1.0',
  version: '0.2.0',
  notes: 'Faster Quick Entry HUD & <img src=x onerror=alert(1)> plain-text safety check.',
  pub_date: '2026-11-28T12:00:00Z',
  download_url: 'https://github.com/munim/OpenDing/releases/download/v0.2.0/OpenDing.dmg',
  signature: 'AAAA',
  platform_key: 'darwin-aarch64',
};

const CLI_INSTALL_OK: CliInstallResult = {
  installed_path: '/Users/demo/.local/bin/opending',
  target_binary: '/Applications/OpenDing.app/Contents/MacOS/opending',
  on_path: true,
  message: "Installed 'opending' CLI at /Users/demo/.local/bin/opending (already on PATH).",
};

afterEach(() => {
  cleanup();
  delete (window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__;
});

describe('DesktopUpdaterSettings', () => {
  it('stays hidden in browser runtime and renders in Tauri desktop runtime', async () => {
    const { unmount } = render(DesktopUpdaterSettings, {
      props: {
        getPreferences: vi.fn().mockResolvedValue(DEFAULT_PREFS),
      },
    });
    expect(screen.queryByTestId('desktop-updater-settings')).toBeNull();
    unmount();

    const invoke = vi.fn().mockResolvedValue(DEFAULT_PREFS);
    (window as unknown as { __TAURI_INTERNALS__?: { invoke: typeof invoke } }).__TAURI_INTERNALS__ =
      { invoke };

    render(DesktopUpdaterSettings);

    await waitFor(() => {
      expect(screen.getByTestId('desktop-updater-settings')).toBeTruthy();
      expect(screen.getByTestId('updater-status-badge').textContent?.trim()).toBe(
        'Ed25519 Verified',
      );
    });
    expect(invoke).toHaveBeenCalledWith('updater_get_preferences');
    expect(screen.getByTestId('updater-airgap-note').textContent).toContain(
      'zero background update requests',
    );
  });

  it('toggles automatic update checks and reflects air-gapped state', async () => {
    const setAutoCheck = vi.fn().mockResolvedValue({
      auto_check_updates: false,
      channel: 'stable',
    } satisfies UpdaterPreferences);

    render(DesktopUpdaterSettings, {
      props: {
        forceVisible: true,
        initialPreferences: DEFAULT_PREFS,
        setAutoCheck,
      },
    });

    const toggle = screen.getByTestId('updater-auto-check-toggle') as HTMLInputElement;
    expect(toggle.checked).toBe(true);

    await fireEvent.click(toggle);

    await waitFor(() => {
      expect(setAutoCheck).toHaveBeenCalledWith(false);
      expect(screen.getByTestId('updater-status-badge').textContent?.trim()).toBe(
        'Air-Gapped (Manual)',
      );
    });
  });

  it('checks for updates, renders calm banner with escaped release notes, and triggers restart', async () => {
    const checkNow = vi.fn().mockResolvedValue(UPDATE_AVAILABLE_OUTCOME);
    const onRestartToUpdate = vi.fn();

    render(DesktopUpdaterSettings, {
      props: {
        forceVisible: true,
        initialPreferences: DEFAULT_PREFS,
        checkNow,
        onRestartToUpdate,
      },
    });

    await fireEvent.click(screen.getByTestId('updater-check-now'));

    await waitFor(() => {
      expect(screen.getByTestId('updater-available-banner')).toBeTruthy();
      expect(screen.getByTestId('updater-available-version').textContent).toContain('0.2.0');
    });

    // Release notes must render as escaped plain text (never injected HTML / zero {@html}).
    const notesEl = screen.getByTestId('updater-release-notes');
    expect(notesEl.textContent).toContain('<img src=x onerror=alert(1)>');
    expect(notesEl.querySelector('img')).toBeNull();

    await fireEvent.click(screen.getByTestId('updater-restart-btn'));
    expect(onRestartToUpdate).toHaveBeenCalledWith(UPDATE_AVAILABLE_OUTCOME);
  });

  it('installs the opending CLI command on one click and displays status feedback', async () => {
    const installCliCommand = vi.fn().mockResolvedValue(CLI_INSTALL_OK);

    render(DesktopUpdaterSettings, {
      props: {
        forceVisible: true,
        initialPreferences: DEFAULT_PREFS,
        installCliCommand,
      },
    });

    await fireEvent.click(screen.getByTestId('updater-install-cli-btn'));

    await waitFor(() => {
      expect(installCliCommand).toHaveBeenCalledTimes(1);
      expect(screen.getByTestId('updater-cli-result').textContent).toContain(
        '/Users/demo/.local/bin/opending',
      );
    });
  });

  it('invokes Tauri updater_install_update IPC on Restart to Update when no override is supplied', async () => {
    const invoke = vi.fn().mockImplementation((cmd: string) => {
      if (cmd === 'updater_get_preferences') {
        return Promise.resolve(DEFAULT_PREFS);
      }
      if (cmd === 'updater_install_update') {
        return Promise.resolve({
          version: '0.2.0',
          staged_path: '/tmp/opending-update-0.2.0.bin',
          verified: true,
          message: 'Verified Ed25519 signature and staged OpenDing v0.2.0 for restart.',
        });
      }
      return Promise.reject(new Error(`unexpected command ${cmd}`));
    });
    (window as unknown as { __TAURI_INTERNALS__?: { invoke: typeof invoke } }).__TAURI_INTERNALS__ =
      { invoke };

    render(DesktopUpdaterSettings, {
      props: {
        initialPreferences: DEFAULT_PREFS,
        initialOutcome: UPDATE_AVAILABLE_OUTCOME,
      },
    });

    await fireEvent.click(screen.getByTestId('updater-restart-btn'));

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith('updater_install_update', {
        update: UPDATE_AVAILABLE_OUTCOME,
      });
    });
  });

  it('contains zero {@html} directives in DesktopUpdaterSettings.svelte', () => {
    expect(updaterSource).not.toContain('{@html');
  });
});
