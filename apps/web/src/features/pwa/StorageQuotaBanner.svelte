<script lang="ts">
  import Icon from '../../lib/icons/Icon.svelte';

  interface Props {
    visible: boolean;
    message: string | null;
    exportBusy?: boolean;
    onExportBackup: () => void | Promise<void>;
    onOpenPreferences?: () => void;
    onDismiss: () => void;
  }

  let {
    visible,
    message,
    exportBusy = false,
    onExportBackup,
    onOpenPreferences,
    onDismiss,
  }: Props = $props();
</script>

{#if visible}
  <section
    class="quota-banner"
    role="alert"
    aria-live="assertive"
    data-testid="storage-quota-banner"
  >
    <div class="quota-body">
      <span class="quota-icon" aria-hidden="true">
        <Icon name="flag" size={16} />
      </span>
      <div class="quota-copy">
        <strong class="quota-title">Local storage is full (QuotaExceededError)</strong>
        <p class="quota-text">
          {message ??
            'Browser storage quota reached. Your last change was safely rolled back — export a JSON backup now to protect your data.'}
        </p>
      </div>
    </div>
    <div class="quota-actions">
      <button
        type="button"
        class="quota-export-btn"
        data-testid="quota-export-backup-btn"
        disabled={exportBusy}
        onclick={() => void onExportBackup()}
      >
        {exportBusy ? 'Exporting…' : 'Export Backup JSON'}
      </button>
      {#if onOpenPreferences}
        <button
          type="button"
          class="meta-pill"
          data-testid="quota-open-prefs-btn"
          onclick={onOpenPreferences}
        >
          Preferences
        </button>
      {/if}
      <button
        type="button"
        class="quota-dismiss-btn"
        data-testid="quota-dismiss-btn"
        onclick={onDismiss}
      >
        Dismiss
      </button>
    </div>
  </section>
{/if}

<style>
  .quota-banner {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 12px 14px;
    margin-bottom: 14px;
    border-radius: 12px;
    border: 1px solid color-mix(in srgb, var(--danger) 42%, var(--card-border));
    background: var(--card);
    color: var(--ink);
  }

  .quota-body {
    display: flex;
    align-items: flex-start;
    gap: 10px;
  }

  .quota-icon {
    color: var(--danger);
    display: inline-flex;
    padding-top: 2px;
    flex: none;
  }

  .quota-copy {
    display: flex;
    flex-direction: column;
    gap: 3px;
    min-width: 0;
  }

  .quota-title {
    font-size: 13.5px;
    font-weight: 650;
    color: var(--ink);
  }

  .quota-text {
    margin: 0;
    font-size: 13px;
    line-height: 1.45;
    color: var(--ink-soft);
  }

  .quota-actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }

  .quota-export-btn {
    padding: 6px 12px;
    border-radius: 8px;
    font-size: 12.5px;
    font-weight: 620;
    background: var(--accent);
    color: var(--accent-ink);
  }

  .quota-export-btn:hover:not(:disabled) {
    background: color-mix(in srgb, var(--accent) 88%, #000000);
  }

  .quota-dismiss-btn {
    font-size: 12.5px;
    font-weight: 560;
    color: var(--muted);
    padding: 5px 10px;
  }

  .quota-dismiss-btn:hover {
    color: var(--ink);
  }
</style>
