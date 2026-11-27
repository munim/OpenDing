<script lang="ts">
  import Icon from '../../lib/icons/Icon.svelte';
  import type { TagEntity } from './model';

  interface Props {
    availableTags: readonly TagEntity[];
    selectedTagIds: readonly string[];
    matchedCount?: number;
    onToggleTag: (tagId: string) => void;
    onClearTags: () => void;
  }

  let {
    availableTags,
    selectedTagIds,
    matchedCount,
    onToggleTag,
    onClearTags,
  }: Props = $props();

  let expanded = $state(false);

  const hasActive = $derived(selectedTagIds.length > 0);
  const selectedTags = $derived(
    availableTags.filter((tag) => selectedTagIds.includes(tag.id)),
  );
  const showChips = $derived(expanded || hasActive);
</script>

{#if availableTags.length > 0 || hasActive}
  <div class="tag-filter-wrap" data-testid="tag-filter-bar">
    <div class="tag-filter-row">
      <button
        type="button"
        class="tag-toggle-btn"
        class:active={showChips}
        data-testid="tag-filter-toggle"
        aria-expanded={showChips}
        onclick={() => (expanded = !expanded)}
      >
        <Icon name="tag" size={13} />
        <span>{showChips ? 'Hide tags' : 'Filter by tag'}</span>
      </button>

      {#if showChips}
        <div class="ghost-chips" role="group" aria-label="Tag filters">
          {#each availableTags as tag (tag.id)}
            {@const isSelected = selectedTagIds.includes(tag.id)}
            <button
              type="button"
              class="tag-chip"
              class:selected={isSelected}
              data-testid={`tag-chip-${tag.id}`}
              aria-pressed={isSelected}
              onclick={() => onToggleTag(tag.id)}
            >
              <span class="hash">#</span>{tag.name}
            </button>
          {/each}
        </div>
      {/if}
    </div>

    {#if hasActive}
      <div class="active-tag-banner" data-testid="active-tag-banner" role="status">
        <div class="banner-left">
          <Icon name="tag" size={13.5} />
          <span class="banner-label">
            Filtering by
            {#each selectedTags as tag, index (tag.id)}
              {#if index > 0}<span class="and-join">AND</span>{/if}
              <strong>#{tag.name}</strong>
            {/each}
          </span>
          {#if matchedCount !== undefined}
            <span class="banner-count">· {matchedCount} {matchedCount === 1 ? 'item' : 'items'}</span>
          {/if}
        </div>
        <button
          type="button"
          class="banner-clear"
          data-testid="clear-tag-filters"
          onclick={onClearTags}
        >
          Clear
        </button>
      </div>
    {/if}
  </div>
{/if}

<style>
  .tag-filter-wrap {
    margin: 6px 0 12px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .tag-filter-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
  }

  .tag-toggle-btn {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    font-size: 12px;
    font-weight: 520;
    color: var(--muted);
    padding: 3px 8px;
    border-radius: 999px;
    border: 1px solid transparent;
  }

  .tag-toggle-btn:hover,
  .tag-toggle-btn.active {
    color: var(--ink-soft);
    background: var(--line-soft);
    border-color: var(--line);
  }

  .ghost-chips {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 5px;
  }

  .tag-chip {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    font-size: 12px;
    font-weight: 520;
    padding: 3px 9px;
    border-radius: 999px;
    border: 1px solid var(--line);
    background: transparent;
    color: var(--muted);
  }

  .tag-chip:hover {
    color: var(--ink);
    border-color: var(--card-border);
    background: var(--row-hover);
  }

  .tag-chip.selected {
    background: var(--mint-soft);
    border-color: color-mix(in srgb, var(--teal) 45%, transparent);
    color: var(--teal);
    font-weight: 600;
  }

  .hash {
    opacity: 0.58;
  }

  .active-tag-banner {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding: 7px 12px;
    border-radius: 10px;
    background: var(--mint-soft);
    border: 1px solid color-mix(in srgb, var(--teal) 32%, transparent);
    color: var(--teal);
    font-size: 12.5px;
  }

  .banner-left {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }

  .banner-label {
    display: inline-flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 5px;
  }

  .and-join {
    font-size: 10.5px;
    font-weight: 700;
    letter-spacing: 0.04em;
    opacity: 0.75;
  }

  .banner-count {
    opacity: 0.85;
    font-variant-numeric: tabular-nums;
  }

  .banner-clear {
    font-size: 12px;
    font-weight: 650;
    color: var(--teal);
    padding: 2px 8px;
    border-radius: 7px;
    flex: none;
  }

  .banner-clear:hover {
    background: color-mix(in srgb, var(--teal) 14%, transparent);
  }
</style>
