<script lang="ts">
  import type {
    RealtimeTransportState,
    RejectedOpRecord,
    SyncState,
  } from '../../lib/sync/types';
  import FloatingSurface from '../../lib/ui/FloatingSurface.svelte';

  interface Props {
    open?: boolean;
    anchor?: HTMLElement | null;
    syncState: SyncState;
    pendingOps: number;
    lastSyncedAt: number | null;
    transport: RealtimeTransportState;
    rejectedOps: readonly RejectedOpRecord[];
    remoteConfigured: boolean;
    nowMs?: number;
    onSyncNow?: () => void | Promise<void>;
    onClearRejected?: () => void | Promise<void>;
    onSignIn?: (tab?: 'signin' | 'signup') => void;
    onClose?: () => void;
  }

  let {
    open = $bindable(false),
    anchor = null,
    syncState,
    pendingOps,
    lastSyncedAt,
    transport,
    rejectedOps,
    remoteConfigured,
    nowMs,
    onSyncNow,
    onClearRejected,
    onSignIn,
    onClose,
  }: Props = $props();

  const statusHeadline = $derived.by(() => {
    switch (syncState.kind) {
      case 'local_only':
        return 'Local only';
      case 'syncing':
        return 'Syncing…';
      case 'synced':
        return 'All changes synced';
      case 'offline':
        return 'Offline';
      case 'auth_expired':
        return 'Sign-in required';
      case 'error':
        return 'Sync interrupted';
    }
  });

  const transportLabel = $derived.by(() => {
    if (!remoteConfigured) return 'Local storage';
    switch (transport) {
      case 'websocket':
        return 'WebSocket (live)';
      case 'sse':
        return 'SSE fallback (live)';
      case 'connecting':
        return 'Connecting…';
      case 'disconnected':
        return 'Disconnected';
    }
  });

  const lastSyncedLabel = $derived.by(() => {
    if (lastSyncedAt === null) return 'Never';
    const current = nowMs ?? Date.now();
    const diffSec = Math.max(0, Math.floor((current - lastSyncedAt) / 1000));
    if (diffSec < 10) return 'Just now';
    if (diffSec < 60) return `${diffSec}s ago`;
    const diffMin = Math.floor(diffSec / 60);
    if (diffMin < 60) return `${diffMin}m ago`;
    const diffHr = Math.floor(diffMin / 60);
    if (diffHr < 24) return `${diffHr}h ago`;
    return new Date(lastSyncedAt).toLocaleDateString();
  });

  const retryLabel = $derived.by(() => {
    if (syncState.kind !== 'error' || syncState.retryAt === null) return null;
    const current = nowMs ?? Date.now();
    const remainSec = Math.max(1, Math.ceil((syncState.retryAt - current) / 1000));
    return `Retrying in ~${remainSec}s`;
  });

  const syncNowDisabled = $derived(!remoteConfigured || syncState.kind === 'syncing');

  function handleSyncNow(): void {
    if (syncNowDisabled) return;
    void onSyncNow?.();
  }

  function handleSignIn(): void {
    open = false;
    onClose?.();
    onSignIn?.('signin');
  }
</script>

<FloatingSurface
  bind:open
  {anchor}
  align="start"
  label="Sync diagnostics"
  mobileTitle="Sync Status"
  testId="sync-diagnostics-surface"
  {onClose}
>
  <div class="sync-diag" data-testid="sync-diagnostics-body">
    <div class="sync-diag-head">
      <div class="sync-diag-title-wrap">
        <span
          class={`sync-diag-dot tone-${syncState.kind}`}
          aria-hidden="true"
        ></span>
        <strong class="sync-diag-title" data-testid="sync-diag-headline">
          {statusHeadline}
        </strong>
      </div>
      <span class="sync-diag-transport" data-testid="sync-diag-transport">
        {transportLabel}
      </span>
    </div>

    {#if syncState.kind === 'auth_expired'}
      <p class="sync-diag-alert" role="alert" data-testid="sync-diag-error">
        {syncState.message || 'Your session expired. Sign in again to resume syncing.'}
      </p>
    {:else if syncState.kind === 'error'}
      <p class="sync-diag-alert" role="alert" data-testid="sync-diag-error">
        {syncState.message}
        {#if retryLabel}
          <span class="sync-diag-retry"> · {retryLabel}</span>
        {/if}
      </p>
    {:else if syncState.kind === 'local_only'}
      <p class="sync-diag-note">
        Changes are saved locally in this browser. Sign in to sync across devices.
      </p>
    {/if}

    <dl class="sync-diag-grid">
      <div class="sync-diag-row">
        <dt>Last synced</dt>
        <dd data-testid="sync-diag-last-synced">{lastSyncedLabel}</dd>
      </div>
      <div class="sync-diag-row">
        <dt>Pending changes</dt>
        <dd data-testid="sync-diag-pending">
          {pendingOps === 0 ? '0 pending' : `${pendingOps} pending`}
        </dd>
      </div>
      <div class="sync-diag-row">
        <dt>Live channel</dt>
        <dd data-testid="sync-diag-channel">{transportLabel}</dd>
      </div>
    </dl>

    {#if rejectedOps.length > 0}
      <div class="sync-diag-rejected" data-testid="sync-diag-rejected">
        <div class="sync-diag-rejected-head">
          <span>Rejected changes ({rejectedOps.length})</span>
          {#if onClearRejected}
            <button
              type="button"
              class="sync-diag-clear-btn"
              data-testid="sync-diag-clear-rejected"
              onclick={() => void onClearRejected?.()}
            >
              Dismiss
            </button>
          {/if}
        </div>
        <ul class="sync-diag-rejected-list">
          {#each rejectedOps.slice(-5) as rej (rej.opId)}
            <li class="sync-diag-rejected-item">
              <span class="sync-diag-rejected-code">{rej.code}</span>
              <span class="sync-diag-rejected-reason">{rej.reason}</span>
            </li>
          {/each}
        </ul>
      </div>
    {/if}

    <div class="sync-diag-actions">
      {#if onSignIn && syncState.kind === 'local_only'}
        <button
          type="button"
          class="sync-auth-btn"
          data-testid="sync-diag-signin-btn"
          onclick={handleSignIn}
        >
          Sign in
        </button>
      {:else if onSignIn && syncState.kind === 'auth_expired'}
        <button
          type="button"
          class="sync-auth-btn is-expired"
          data-testid="sync-diag-resignin-btn"
          onclick={handleSignIn}
        >
          Re-sign in
        </button>
      {/if}
      <button
        type="button"
        class="sync-now-btn"
        data-testid="sync-now-button"
        disabled={syncNowDisabled}
        onclick={handleSyncNow}
      >
        {syncState.kind === 'syncing' ? 'Syncing…' : 'Sync Now'}
      </button>
    </div>
  </div>
</FloatingSurface>

<style>
  .sync-diag {
    width: min(286px, calc(100vw - 32px));
    padding: 4px 2px 2px;
    display: flex;
    flex-direction: column;
    gap: 10px;
    color: var(--popover-text, var(--ink));
  }

  .sync-diag-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }

  .sync-diag-title-wrap {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    min-width: 0;
  }

  .sync-diag-title {
    font-size: 13px;
    font-weight: 600;
    line-height: 1.25;
  }

  .sync-diag-transport {
    font-size: 11px;
    font-weight: 520;
    color: var(--popover-muted, var(--muted));
    white-space: nowrap;
  }

  .sync-diag-dot {
    width: 7px;
    height: 7px;
    border-radius: 50%;
    flex: none;
    background: var(--muted-faint);
  }

  .sync-diag-dot.tone-synced {
    background: #16a34a;
  }

  .sync-diag-dot.tone-syncing {
    background: var(--muted);
  }

  .sync-diag-dot.tone-offline {
    background: #d97706;
  }

  .sync-diag-dot.tone-auth_expired,
  .sync-diag-dot.tone-error {
    background: var(--danger);
  }

  .sync-diag-note {
    margin: 0;
    font-size: 12px;
    line-height: 1.45;
    color: var(--popover-muted, var(--muted));
  }

  .sync-diag-alert {
    margin: 0;
    padding: 7px 9px;
    border-radius: 8px;
    background: var(--danger-soft);
    color: var(--danger);
    font-size: 12px;
    line-height: 1.4;
  }

  .sync-diag-retry {
    opacity: 0.85;
  }

  .sync-diag-grid {
    margin: 0;
    padding: 8px 0;
    border-top: 1px solid var(--line);
    border-bottom: 1px solid var(--line);
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .sync-diag-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    font-size: 12px;
  }

  .sync-diag-row dt {
    color: var(--popover-muted, var(--muted));
  }

  .sync-diag-row dd {
    margin: 0;
    font-weight: 540;
    font-variant-numeric: tabular-nums;
    color: var(--popover-text, var(--ink));
  }

  .sync-diag-rejected {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px 9px;
    border-radius: 8px;
    border: 1px solid var(--line);
    background: var(--input);
  }

  .sync-diag-rejected-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    font-size: 11.5px;
    font-weight: 600;
    color: var(--danger);
  }

  .sync-diag-clear-btn {
    border: none;
    background: transparent;
    color: var(--muted);
    font-size: 11.5px;
    font-weight: 520;
    cursor: pointer;
    padding: 2px 4px;
    border-radius: 5px;
  }

  .sync-diag-clear-btn:hover {
    color: var(--ink);
    background: var(--row-hover);
  }

  .sync-diag-rejected-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .sync-diag-rejected-item {
    display: flex;
    flex-direction: column;
    gap: 1px;
    font-size: 11.5px;
    line-height: 1.35;
  }

  .sync-diag-rejected-code {
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 10.5px;
    color: var(--muted);
  }

  .sync-diag-rejected-reason {
    color: var(--ink-soft);
  }

  .sync-diag-actions {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .sync-auth-btn {
    width: 100%;
    height: 32px;
    border-radius: 8px;
    border: 1px solid transparent;
    background: var(--accent);
    color: #fff;
    font-size: 12.5px;
    font-weight: 600;
    cursor: pointer;
    transition: opacity 0.12s ease, filter 0.12s ease;
  }

  :global([data-theme='graphite']) .sync-auth-btn {
    color: #0b1220;
  }

  .sync-auth-btn:hover:not(:disabled) {
    background: var(--accent);
    filter: brightness(0.95);
  }

  .sync-auth-btn.is-expired {
    background: var(--danger);
  }

  .sync-auth-btn.is-expired:hover:not(:disabled) {
    background: var(--danger);
    filter: brightness(0.95);
  }

  .sync-auth-btn:focus-visible {
    outline: 2px solid var(--focus);
    outline-offset: 1px;
  }

  .sync-now-btn {
    width: 100%;
    height: 32px;
    border-radius: 8px;
    border: 1px solid var(--card-border);
    background: var(--card);
    color: var(--ink);
    font-size: 12.5px;
    font-weight: 560;
    cursor: pointer;
    transition: background 0.12s ease, border-color 0.12s ease;
  }

  .sync-now-btn:hover:not(:disabled) {
    background: var(--rail-hover);
  }

  .sync-now-btn:disabled {
    opacity: 0.5;
    cursor: not-allowed;
  }
</style>
