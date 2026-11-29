<script lang="ts">
  import { tick } from 'svelte';
  import FloatingSurface from '../../../lib/ui/FloatingSurface.svelte';
  import type { TagEntity } from '../../views/model';
  import { buildTagTree, cleanTagName, flattenTagTree } from '../model';

  interface Props {
    open?: boolean;
    anchor?: HTMLElement | null;
    allTags: readonly TagEntity[];
    directTagIds: readonly string[];
    inheritedTagIds?: readonly string[];
    onToggleTag: (tagId: string) => void | Promise<void>;
    onCreateTag: (name: string) => void | Promise<void>;
    onClose?: () => void;
  }

  let {
    open = $bindable(false),
    anchor = null,
    allTags,
    directTagIds,
    inheritedTagIds = [],
    onToggleTag,
    onCreateTag,
    onClose,
  }: Props = $props();

  let query = $state('');
  let searchEl = $state<HTMLInputElement | null>(null);
  let activeIndex = $state(0);
  let navigated = $state(false);

  const flatHierarchy = $derived(flattenTagTree(buildTagTree(allTags)));
  const cleanedQuery = $derived(cleanTagName(query));
  const lowered = $derived(cleanedQuery.toLowerCase());

  const filtered = $derived(
    lowered
      ? flatHierarchy.filter((item) => cleanTagName(item.tag.name).toLowerCase().includes(lowered))
      : flatHierarchy,
  );

  const exactMatch = $derived(
    lowered.length > 0 &&
      allTags.some((t) => cleanTagName(t.name).toLowerCase() === lowered),
  );

  const canCreate = $derived(Boolean(cleanedQuery && !exactMatch));

  $effect(() => {
    if (open) {
      activeIndex = 0;
      navigated = false;
      void tick().then(() => searchEl?.focus());
    } else {
      query = '';
    }
  });

  $effect(() => {
    void query;
    activeIndex = 0;
    navigated = false;
  });

  async function handleCreate(): Promise<void> {
    if (!cleanedQuery) return;
    const toCreate = cleanedQuery;
    query = '';
    await onCreateTag(toCreate);
  }

  async function handleKeydown(event: KeyboardEvent): Promise<void> {
    const total = filtered.length + (canCreate ? 1 : 0);
    if (event.key === 'ArrowDown' && total > 0) {
      event.preventDefault();
      activeIndex = (activeIndex + 1) % total;
      navigated = true;
      return;
    }
    if (event.key === 'ArrowUp' && total > 0) {
      event.preventDefault();
      activeIndex = (activeIndex - 1 + total) % total;
      navigated = true;
      return;
    }
    if (event.key !== 'Enter') return;
    event.preventDefault();
    if (cleanedQuery) {
      if (!navigated) {
        const exact = allTags.find((t) => cleanTagName(t.name).toLowerCase() === lowered);
        if (exact) {
          await onToggleTag(exact.id);
          query = '';
          return;
        }
      }
      if (activeIndex < filtered.length && filtered[activeIndex]) {
        await onToggleTag(filtered[activeIndex].tag.id);
        query = '';
        return;
      }
      await handleCreate();
      return;
    }
    if (activeIndex < filtered.length && filtered[activeIndex]) {
      await onToggleTag(filtered[activeIndex].tag.id);
    }
  }
</script>

<FloatingSurface
  bind:open
  {anchor}
  align="end"
  label="Tags"
  mobileTitle="Tags"
  testId="picker-tags"
  {onClose}
>
  <div class="tag-picker-body">
    <input
      bind:this={searchEl}
      type="text"
      class="tag-search"
      data-testid="tag-picker-search"
      placeholder="Filter or create #tag…"
      bind:value={query}
      autocomplete="off"
      aria-label="Filter or create tag"
      onkeydown={(e) => void handleKeydown(e)}
    />

    <div class="tag-list" role="listbox" aria-label="Available tags">
      {#each filtered as { tag, depth }, idx (tag.id)}
        {@const isDirect = directTagIds.includes(tag.id)}
        {@const isInherited = !isDirect && inheritedTagIds.includes(tag.id)}
        <button
          type="button"
          class="tag-row"
          class:is-on={isDirect}
          class:is-focused={idx === activeIndex}
          class:is-inherited={isInherited}
          style={`padding-left: ${10 + depth * 14}px;`}
          data-testid={`tag-opt-${cleanTagName(tag.name)}`}
          onmouseenter={() => (activeIndex = idx)}
          onclick={() => void onToggleTag(tag.id)}
        >
          <span class="tag-name">
            <span class="tag-hash">#</span>{cleanTagName(tag.name)}
          </span>
          <span class="tag-meta">
            {#if tag.shortcut_slot}
              <kbd class="tag-kbd">⌥{tag.shortcut_slot}</kbd>
            {/if}
            {#if isDirect}
              <span class="tag-check">✓</span>
            {:else if isInherited}
              <span class="tag-inh">inherited</span>
            {/if}
          </span>
        </button>
      {/each}

      {#if cleanedQuery && !exactMatch}
        <button
          type="button"
          class="tag-row create-row"
          data-testid="tag-picker-create"
          onclick={() => void handleCreate()}
        >
          <span>+ Create <strong>#{cleanedQuery}</strong></span>
          <span>↵</span>
        </button>
      {/if}

      {#if filtered.length === 0 && !cleanedQuery}
        <p class="tag-empty">Type a tag name and press Enter.</p>
      {/if}
    </div>
  </div>
</FloatingSurface>

<style>
  .tag-picker-body {
    display: flex;
    flex-direction: column;
    gap: 7px;
    min-width: 230px;
  }

  .tag-search {
    width: 100%;
    padding: 6px 9px;
    border-radius: 8px;
    border: 1px solid var(--card-border);
    background: var(--input);
    color: var(--ink);
    font-size: 12.5px;
  }

  .tag-list {
    max-height: 200px;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  .tag-row {
    width: 100%;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 6px 9px;
    border-radius: 7px;
    font-size: 12.5px;
    color: var(--popover-text);
  }

  .tag-row:hover,
  .tag-row.is-focused:not(.is-on) {
    background: var(--row-hover);
  }

  .tag-row.is-on {
    background: var(--accent-soft);
    color: var(--accent);
    font-weight: 600;
  }

  .tag-row.is-inherited {
    color: var(--popover-muted);
  }

  .tag-row.create-row {
    color: var(--accent);
    font-weight: 600;
    background: var(--accent-soft);
  }

  .tag-hash {
    opacity: 0.5;
  }

  .tag-meta {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: 11px;
  }

  .tag-kbd {
    font-family: inherit;
    font-size: 10.5px;
    padding: 1px 5px;
    border-radius: 4px;
    background: var(--line-soft);
    color: var(--popover-muted);
  }

  .tag-inh {
    font-style: italic;
    color: var(--popover-muted);
  }

  .tag-empty {
    margin: 4px 0;
    padding: 4px 8px;
    font-size: 12px;
    color: var(--popover-muted);
  }
</style>
