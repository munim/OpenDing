<script module lang="ts">
  export interface TagPickerOption {
    id: string;
    name: string;
    selected: boolean;
    inherited?: boolean;
    depth?: number;
    shortcutSlot?: number | null;
    // Preserve catalog order for exact-name matches when the display is hierarchical.
    matchOrder?: number;
  }
</script>

<script lang="ts">
  import { tick } from 'svelte';
  import FloatingSurface from '../../lib/ui/FloatingSurface.svelte';

  interface Props {
    variant: 'task-editor' | 'quick-entry';
    open?: boolean;
    anchor?: HTMLElement | null;
    forceMode?: 'auto' | 'popover' | 'sheet';
    tags: readonly TagPickerOption[];
    onToggleTag: (id: string) => void | Promise<void>;
    onCreateTag: (name: string) => void | Promise<void>;
    onClose?: () => void;
  }

  let {
    variant,
    open = $bindable(false),
    anchor = null,
    forceMode = 'auto',
    tags,
    onToggleTag,
    onCreateTag,
    onClose,
  }: Props = $props();

  let query = $state('');
  let inputEl = $state<HTMLInputElement | null>(null);
  let activeIndex = $state(0);
  let navigated = $state(false);

  const isQuickEntry = $derived(variant === 'quick-entry');
  const cleanedQuery = $derived(query.trim().replace(/^#+/, ''));
  const lowered = $derived(cleanedQuery.toLowerCase());
  const filtered = $derived(
    lowered ? tags.filter((tag) => tag.name.toLowerCase().includes(lowered)) : tags,
  );
  const exactMatch = $derived.by(() => {
    if (!lowered) return undefined;
    let match: TagPickerOption | undefined;
    for (const tag of filtered) {
      if (
        tag.name.toLowerCase() === lowered &&
        (!match || (tag.matchOrder ?? 0) < (match.matchOrder ?? 0))
      ) {
        match = tag;
      }
    }
    return match;
  });
  const canCreate = $derived(
    Boolean(cleanedQuery && !exactMatch && (!isQuickEntry || /^[\p{L}\p{N}_/-]+$/u.test(cleanedQuery))),
  );

  $effect(() => {
    if (open) {
      if (isQuickEntry) query = '';
      activeIndex = 0;
      navigated = false;
      void tick().then(() => inputEl?.focus());
    } else if (!isQuickEntry) {
      query = '';
    }
  });

  $effect(() => {
    void query;
    activeIndex = 0;
    navigated = false;
  });

  async function handleCreate(): Promise<void> {
    if (!canCreate) return;
    const name = cleanedQuery;
    if (isQuickEntry) {
      void onCreateTag(name);
      query = '';
      void tick().then(() => inputEl?.focus());
    } else {
      query = '';
      await onCreateTag(name);
    }
  }

  async function handleKeydown(event: KeyboardEvent): Promise<void> {
    if (!isQuickEntry && (event.key === 'ArrowDown' || event.key === 'ArrowUp')) {
      const total = filtered.length + (canCreate ? 1 : 0);
      if (total > 0) {
        event.preventDefault();
        const step = event.key === 'ArrowDown' ? 1 : -1;
        activeIndex = (activeIndex + step + total) % total;
        navigated = true;
      }
      return;
    }
    if (event.key !== 'Enter') return;
    event.preventDefault();

    const activeTag = filtered[isQuickEntry ? 0 : activeIndex];
    const chosen = !isQuickEntry && !navigated ? (exactMatch ?? activeTag) : activeTag;
    if (!chosen) {
      await handleCreate();
    } else if (isQuickEntry) {
      void onToggleTag(chosen.id);
    } else {
      const clearQuery = Boolean(cleanedQuery);
      await onToggleTag(chosen.id);
      if (clearQuery) query = '';
    }
  }
</script>

<FloatingSurface
  bind:open
  {anchor}
  align="end"
  label={isQuickEntry ? 'Select or create tags' : 'Tags'}
  mobileTitle="Tags"
  {forceMode}
  testId={isQuickEntry ? 'qe-pop-tags' : 'picker-tags'}
  {onClose}
>
  <div class={isQuickEntry ? 'tag-panel' : 'tag-picker-body'}>
    <input
      bind:this={inputEl}
      bind:value={query}
      type="text"
      class="tag-search"
      data-testid={isQuickEntry ? 'qe-tag-search' : 'tag-picker-search'}
      placeholder="Filter or create #tag…"
      autocomplete="off"
      aria-label={isQuickEntry ? undefined : 'Filter or create tag'}
      onkeydown={(event) => void handleKeydown(event)}
    />

    <div class="tag-list" role="listbox" aria-label={isQuickEntry ? 'Tag options' : 'Available tags'}>
      {#each filtered as tag, idx (tag.id)}
        <button
          type="button"
          role={isQuickEntry ? 'option' : undefined}
          aria-selected={isQuickEntry ? tag.selected : undefined}
          class="tag-row"
          class:is-selected={tag.selected}
          class:is-focused={!isQuickEntry && idx === activeIndex}
          class:is-inherited={tag.inherited}
          style:padding-left={tag.depth === undefined ? undefined : `${10 + tag.depth * 14}px`}
          data-testid={isQuickEntry ? `qe-tag-opt-${tag.name.toLowerCase()}` : `tag-opt-${tag.name}`}
          onmouseenter={isQuickEntry ? undefined : () => (activeIndex = idx)}
          onclick={() => void onToggleTag(tag.id)}
        >
          <span><span class="tag-hash">#</span>{tag.name}</span>
          {#if !isQuickEntry || tag.selected}
            <span class:tag-meta={!isQuickEntry}>
              {#if tag.shortcutSlot}
                <kbd class="tag-kbd">⌥{tag.shortcutSlot}</kbd>
              {/if}
              {#if tag.selected}
                <span class="tag-check" aria-hidden={isQuickEntry ? 'true' : undefined}>✓</span>
              {:else if tag.inherited}
                <span class="tag-inh">inherited</span>
              {/if}
            </span>
          {/if}
        </button>
      {/each}

      {#if canCreate}
        <button
          type="button"
          class="tag-row tag-create"
          data-testid={isQuickEntry ? 'qe-tag-create' : 'tag-picker-create'}
          onclick={() => void handleCreate()}
        >
          <span>{isQuickEntry ? 'Create' : '+ Create'} <strong>#{cleanedQuery}</strong></span>
          <span class:tag-hint={isQuickEntry}>↵</span>
        </button>
      {/if}

      {#if filtered.length === 0 && (isQuickEntry ? !canCreate : !cleanedQuery)}
        <p class="tag-empty">
          {isQuickEntry ? 'Type a tag name to create one' : 'Type a tag name and press Enter.'}
        </p>
      {/if}
    </div>
  </div>
</FloatingSurface>

<style>
  .tag-panel,
  .tag-picker-body {
    display: flex;
    flex-direction: column;
    gap: 7px;
  }

  .tag-panel {
    width: 232px;
    font-size: 13px;
  }

  .tag-picker-body {
    min-width: 230px;
    font-size: 12.5px;
  }

  .tag-search {
    width: 100%;
    padding: 6px 9px;
    border-radius: 8px;
    border: 1px solid var(--line);
    background: var(--input);
    color: var(--popover-text);
    font-size: inherit;
  }

  .tag-picker-body .tag-search {
    border-color: var(--card-border);
    color: var(--ink);
  }

  .tag-list {
    display: flex;
    flex-direction: column;
    gap: 2px;
    max-height: 196px;
    overflow-y: auto;
  }

  .tag-picker-body .tag-list {
    max-height: 200px;
  }

  .tag-row {
    width: 100%;
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 6px 9px;
    border-radius: 8px;
    font-size: inherit;
    color: var(--popover-text);
  }

  :where(.tag-picker-body) .tag-row {
    gap: 8px;
    border-radius: 7px;
  }

  .tag-row:hover,
  .tag-row.is-focused:not(.is-selected) {
    background: var(--row-hover);
  }

  .tag-row.is-selected {
    background: var(--accent-soft);
    color: var(--accent);
    font-weight: 600;
  }

  .tag-row.is-inherited {
    color: var(--popover-muted);
  }

  .tag-hash {
    opacity: 0.52;
    margin-right: 1px;
  }

  .tag-picker-body .tag-hash {
    opacity: 0.5;
    margin-right: 0;
  }

  .tag-panel .tag-check {
    font-size: 12px;
    font-weight: 700;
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

  .tag-row.tag-create {
    color: var(--accent);
  }

  .tag-picker-body .tag-create {
    font-weight: 600;
    background: var(--accent-soft);
  }

  .tag-hint {
    font-size: 11px;
    color: var(--popover-muted);
  }

  .tag-empty {
    margin: 6px 0;
    text-align: center;
    font-size: 12px;
    color: var(--popover-muted);
  }

  .tag-picker-body .tag-empty {
    margin: 4px 0;
    padding: 4px 8px;
    text-align: start;
  }
</style>
