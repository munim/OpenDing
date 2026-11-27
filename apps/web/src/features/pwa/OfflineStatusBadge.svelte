<script lang="ts">
  interface Props {
    offline: boolean;
  }

  let { offline }: Props = $props();
</script>

{#if offline}
  <span
    class="offline-badge"
    role="status"
    aria-live="polite"
    data-testid="offline-status-badge"
    title="Working offline — all changes save locally in IndexedDB"
  >
    <span class="offline-dot" aria-hidden="true"></span>
    <span>Offline</span>
  </span>
{/if}

<style>
  .offline-badge {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 3px 9px;
    border-radius: 999px;
    border: 1px solid var(--card-border);
    background: var(--card);
    color: var(--ink-soft);
    font-size: 12px;
    font-weight: 560;
    line-height: 1.2;
    white-space: nowrap;
  }

  .offline-dot {
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--teal);
    flex: none;
  }
</style>
