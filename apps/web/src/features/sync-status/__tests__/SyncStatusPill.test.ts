import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import SyncStatusPill from '../SyncStatusPill.svelte';

describe('SyncStatusPill & SyncDiagnosticsPopover', () => {
  afterEach(() => {
    cleanup();
  });

  it('renders synced state with green dot and opens diagnostics popover on click', async () => {
    const onSyncNow = vi.fn();
    const now = 1_700_000_120_000;

    render(SyncStatusPill, {
      syncState: { kind: 'synced', lastSyncedAt: now - 30_000 },
      pendingOps: 0,
      lastSyncedAt: now - 30_000,
      transport: 'websocket',
      rejectedOps: [],
      remoteConfigured: true,
      nowMs: now,
      onSyncNow,
    });

    const pill = screen.getByTestId('sync-status-pill');
    expect(pill).toHaveAttribute('data-sync-state', 'synced');
    expect(screen.getByTestId('sync-status-label')).toHaveTextContent('Synced');
    expect(screen.getByTestId('sync-status-dot')).toHaveClass('tone-synced');

    await fireEvent.click(pill);

    expect(screen.getByTestId('sync-diagnostics-surface')).toBeVisible();
    expect(screen.getByTestId('sync-diag-headline')).toHaveTextContent('All changes synced');
    expect(screen.getByTestId('sync-diag-last-synced')).toHaveTextContent('30s ago');
    expect(screen.getByTestId('sync-diag-pending')).toHaveTextContent('0 pending');
    expect(screen.getByTestId('sync-diag-channel')).toHaveTextContent('WebSocket (live)');

    const syncNowBtn = screen.getByTestId('sync-now-button');
    expect(syncNowBtn).not.toBeDisabled();
    await fireEvent.click(syncNowBtn);
    expect(onSyncNow).toHaveBeenCalledTimes(1);
  });

  it('renders syncing spinner and disables Sync Now while in flight', async () => {
    render(SyncStatusPill, {
      syncState: { kind: 'syncing', pendingOps: 2, lastSyncedAt: null },
      pendingOps: 2,
      lastSyncedAt: null,
      transport: 'connecting',
      remoteConfigured: true,
    });

    expect(screen.getByTestId('sync-status-spinner')).toBeInTheDocument();
    expect(screen.getByTestId('sync-status-label')).toHaveTextContent('Syncing');

    await fireEvent.click(screen.getByTestId('sync-status-pill'));
    expect(screen.getByTestId('sync-now-button')).toBeDisabled();
  });

  it('renders offline state with amber pending count badge and SSE transport details', async () => {
    render(SyncStatusPill, {
      syncState: { kind: 'offline', pendingOps: 5, lastSyncedAt: null },
      pendingOps: 5,
      lastSyncedAt: null,
      transport: 'sse',
      remoteConfigured: true,
    });

    expect(screen.getByTestId('sync-status-label')).toHaveTextContent('Offline');
    expect(screen.getByTestId('sync-status-dot')).toHaveClass('tone-offline');
    expect(screen.getByTestId('sync-pending-badge')).toHaveTextContent('5');

    await fireEvent.click(screen.getByTestId('sync-status-pill'));
    expect(screen.getByTestId('sync-diag-pending')).toHaveTextContent('5 pending');
    expect(screen.getByTestId('sync-diag-channel')).toHaveTextContent('SSE fallback (live)');
  });

  it('renders crimson auth-expired cue and rejected ops diagnostics with dismiss action', async () => {
    const onClearRejected = vi.fn();

    render(SyncStatusPill, {
      syncState: {
        kind: 'auth_expired',
        pendingOps: 1,
        lastSyncedAt: null,
        message: 'Session expired',
      },
      pendingOps: 1,
      lastSyncedAt: null,
      transport: 'disconnected',
      remoteConfigured: true,
      rejectedOps: [
        {
          opId: 'op-acl-1',
          code: 'permission_denied',
          reason: 'Read-only access on shared project',
          actionType: 'update_task_content',
          rejectedAt: 1_700_000_000_000,
        },
      ],
      onClearRejected,
    });

    const pill = screen.getByTestId('sync-status-pill');
    expect(pill).toHaveClass('is-alert');
    expect(screen.getByTestId('sync-status-dot')).toHaveClass('tone-auth_expired');
    expect(screen.getByTestId('sync-rejected-cue')).toBeInTheDocument();

    await fireEvent.click(pill);
    expect(screen.getByTestId('sync-diag-error')).toHaveTextContent('Session expired');
    expect(screen.getByTestId('sync-diag-rejected')).toHaveTextContent('permission_denied');
    expect(screen.getByTestId('sync-diag-rejected')).toHaveTextContent(
      'Read-only access on shared project',
    );

    await fireEvent.click(screen.getByTestId('sync-diag-clear-rejected'));
    expect(onClearRejected).toHaveBeenCalledTimes(1);
  });

  it('renders local-only state cleanly with Sync Now disabled', async () => {
    render(SyncStatusPill, {
      syncState: { kind: 'local_only' },
      pendingOps: 0,
      lastSyncedAt: null,
      transport: 'disconnected',
      remoteConfigured: false,
    });

    expect(screen.getByTestId('sync-status-label')).toHaveTextContent('Local');
    await fireEvent.click(screen.getByTestId('sync-status-pill'));
    expect(screen.getByTestId('sync-diag-headline')).toHaveTextContent('Local only');
    expect(screen.getByTestId('sync-now-button')).toBeDisabled();
    expect(screen.queryByTestId('sync-diag-signin-btn')).not.toBeInTheDocument();
  });

  it('renders Sign in CTA in local_only state and Re-sign in CTA in auth_expired state when onSignIn is provided', async () => {
    const onSignIn = vi.fn();

    render(SyncStatusPill, {
      syncState: { kind: 'local_only' },
      pendingOps: 0,
      lastSyncedAt: null,
      transport: 'disconnected',
      remoteConfigured: false,
      onSignIn,
    });

    await fireEvent.click(screen.getByTestId('sync-status-pill'));
    const signInBtn = screen.getByTestId('sync-diag-signin-btn');
    expect(signInBtn).toHaveTextContent('Sign in');
    await fireEvent.click(signInBtn);
    expect(onSignIn).toHaveBeenCalledWith('signin');

    cleanup();

    const onReSignIn = vi.fn();
    render(SyncStatusPill, {
      syncState: {
        kind: 'auth_expired',
        pendingOps: 2,
        lastSyncedAt: null,
        message: 'Session expired',
      },
      pendingOps: 2,
      lastSyncedAt: null,
      transport: 'disconnected',
      remoteConfigured: true,
      onSignIn: onReSignIn,
    });

    await fireEvent.click(screen.getByTestId('sync-status-pill'));
    const reSignInBtn = screen.getByTestId('sync-diag-resignin-btn');
    expect(reSignInBtn).toHaveTextContent('Re-sign in');
    await fireEvent.click(reSignInBtn);
    expect(onReSignIn).toHaveBeenCalledWith('signin');
  });
});
