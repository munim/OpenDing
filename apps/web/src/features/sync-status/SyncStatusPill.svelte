<script lang="ts">
  import type {
    RealtimeTransportState,
    RejectedOpRecord,
    SyncState,
  } from '../../lib/sync/types';
  import SyncDiagnosticsPopover from './SyncDiagnosticsPopover.svelte';

  interface Props {
    syncState: SyncState;
    pendingOps?: number;
    lastSyncedAt?: number | null;
    transport?: RealtimeTransportState;
    rejectedOps?: readonly RejectedOpRecord[];
    remoteConfigured?: boolean;
    variant?: 'sidebar' | 'row';
    nowMs?: number;
    onSyncNow?: () => void | Promise<void>;
    onClearRejected?: () => void | Promise<void>;
    onSignIn?: (tab?: 'signin' | 'signup') => void;
  }

  let {
    syncState,
    pendingOps = 0,
    lastSyncedAt = null,
    transport = 'disconnected',
    rejectedOps = [],
    remoteConfigured = false,
    variant = 'sidebar',
    nowMs,
    onSyncNow,
    onClearRejected,
    onSignIn,
  }: Props = $props();

  let popoverOpen = $state(false);
  let pillButtonEl = $state<HTMLButtonElement | null>(null);

  const label = $derived.by(() => {
    switch (syncState.kind) {
      case 'local_only':
        return 'Local';
      case 'syncing':
        return 'Syncing';
      case 'synced':
        return 'Synced';
      case 'offline':
        return 'Offline';
      case 'auth_expired':
        return 'Auth expired';
      case 'error':
        return 'Sync error';
    }
  });

  const badgeCount = $derived.by(() => {
    if (
      syncState.kind === 'offline' ||
      syncState.kind === 'error' ||
      syncState.kind === 'auth_expired'
    ) {
      return pendingOps > 0 ? pendingOps : null;
    }
    return null;
  });

  const ariaLabel = $derived.by(() => {
    const suffix = pendingOps > 0 ? ` (${pendingOps} pending)` : '';
    return `Sync status: ${label}${suffix}`;
  });

  function togglePopover(): void {
    popoverOpen = !popoverOpen;
  }
</script>

<button
  bind:this={pillButtonEl}
  type="button"
  class="sync-status-pill"
  class:variant-row={variant === 'row'}
  class:is-alert={syncState.kind === 'auth_expired' || syncState.kind === 'error'}
  data-testid="sync-status-pill"
  data-sync-state={syncState.kind}
  aria-label={ariaLabel}
  aria-expanded={popoverOpen}
  aria-haspopup="dialog"
  onclick={togglePopover}
>
  <span class="sync-pill-lead">
    {#if syncState.kind === 'syncing'}
      <span
        class="sync-spinner"
        data-testid="sync-status-spinner"
        aria-hidden="true"
      ></span>
    {:else}
      <span
        class={`sync-dot tone-${syncState.kind}`}
        data-testid="sync-status-dot"
        aria-hidden="true"
      ></span>
    {/if}
    <span class="sync-pill-label" data-testid="sync-status-label">{label}</span>
  </span>

  <span class="sync-pill-trail">
    {#if badgeCount !== null}
      <span class="sync-pending-badge" data-testid="sync-pending-badge">{badgeCount}</span>
    {/if}
    {#if rejectedOps.length > 0}
      <span
        class="sync-rejected-dot"
        data-testid="sync-rejected-cue"
        title={`${rejectedOps.length} rejected`}
        aria-hidden="true"
      ></span>
    {/if}
  </span>
</button>

<SyncDiagnosticsPopover
  bind:open={popoverOpen}
  anchor={pillButtonEl}
  {syncState}
  {pendingOps}
  {lastSyncedAt}
  {transport}
  {rejectedOps}
  {remoteConfigured}
  {nowMs}
  {onSyncNow}
  {onClearRejected}
  {onSignIn}
/>

<style>
  .sync-status-pill {
    display: inline-flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    width: 100%;
    min-height: 28px;
    padding: 4px 8px;
    border-radius: 7px;
    border: 1px solid transparent;
    background: transparent;
    color: var(--muted);
    font-size: 12px;
    font-weight: 520;
    line-height: 1.2;
    cursor: pointer;
    text-align: left;
    transition: background 0.12s ease, color 0.12s ease, border-color 0.12s ease;
  }

  .sync-status-pill:hover {
    background: var(--rail-hover);
    color: var(--ink-soft);
  }

  .sync-status-pill:focus-visible {
    outline: 2px solid var(--focus);
    outline-offset: 1px;
  }

  .sync-status-pill.variant-row {
    min-height: 42px;
    padding: 8px 10px;
    border-radius: 9px;
    font-size: 14px;
    color: var(--popover-text, var(--ink));
  }

  .sync-status-pill.is-alert {
    color: var(--danger);
  }

  .sync-pill-lead {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    min-width: 0;
  }

  .sync-pill-label {
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .sync-pill-trail {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    flex: none;
  }

  .sync-dot {
    width: 7px;
    height: 7px;
    border-radius: 50%;
    flex: none;
    background: var(--muted-faint);
  }

  .sync-dot.tone-synced {
    background: #16a34a;
  }

  .sync-dot.tone-offline {
    background: #d97706;
  }

  .sync-dot.tone-auth_expired,
  .sync-dot.tone-error {
    background: var(--danger);
  }

  .sync-spinner {
    width: 10px;
    height: 10px;
    border-radius: 50%;
    border: 1.5px solid var(--track);
    border-top-color: var(--muted);
    flex: none;
    animation: sync-spin 0.8s linear infinite;
  }

  .sync-pending-badge {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    min-width: 18px;
    height: 18px;
    padding: 0 5px;
    border-radius: 999px;
    background: rgba(217, 119, 6, 0.14);
    color: #b45309;
    font-size: 11px;
    font-weight: 600;
    font-variant-numeric: tabular-nums;
  }

  :global([data-theme='graphite']) .sync-pending-badge {
    background: rgba(245, 158, 11, 0.18);
    color: #fbbf24;
  }

  .sync-rejected-dot {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--danger);
    flex: none;
  }

  @keyframes sync-spin {
    to {
      transform: rotate(360deg);
    }
  }
</style>
