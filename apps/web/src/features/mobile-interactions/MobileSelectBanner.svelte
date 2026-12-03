<script lang="ts">
  interface Props {
    selectedCount: number;
    onDone: () => void;
    onClearSelection?: () => void;
  }

  let { selectedCount, onDone, onClearSelection }: Props = $props();
</script>

<div
  class="mob-sel-banner"
  data-testid="mobile-select-banner"
  role="region"
  aria-label="Multi-select mode"
>
  <span class="mob-sel-count" data-testid="mob-select-count">
    {selectedCount === 0 ? 'Tap tasks to select' : `${selectedCount} selected`}
  </span>

  <div class="mob-sel-acts">
    {#if selectedCount > 0 && onClearSelection}
      <button
        type="button"
        class="mob-sel-clear"
        data-testid="mob-select-clear"
        onclick={onClearSelection}
      >
        Clear
      </button>
    {/if}
    <button
      type="button"
      class="mob-sel-done"
      data-testid="mob-select-done"
      onclick={onDone}
    >
      Done
    </button>
  </div>
</div>

<style>
  .mob-sel-banner {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    margin: 0 0 10px;
    padding: 8px 12px;
    border-radius: 11px;
    background: var(--accent-soft);
    border: 1px solid var(--select-border);
    font-size: 13px;
    font-weight: 620;
    color: var(--accent);
  }

  .mob-sel-count {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .mob-sel-acts {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    flex: none;
  }

  .mob-sel-clear {
    min-height: 30px;
    padding: 4px 10px;
    border-radius: 8px;
    background: transparent;
    color: var(--accent);
    font-size: 12.5px;
    font-weight: 600;
  }

  .mob-sel-done {
    min-height: 30px;
    padding: 4px 12px;
    border-radius: 8px;
    background: var(--accent);
    color: var(--accent-ink);
    font-size: 12.5px;
    font-weight: 650;
  }
</style>
