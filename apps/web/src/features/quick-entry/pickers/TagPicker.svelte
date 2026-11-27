<script lang="ts">
  import { tick } from 'svelte';
  import FloatingSurface from '../../../lib/ui/FloatingSurface.svelte';

  interface Props {
    open: boolean;
    anchor: HTMLElement | null;
    forceMode?: 'auto' | 'popover' | 'sheet';
    availableTags: string[];
    selectedTags: string[];
    onToggleTag: (name: string) => void;
    onCreateTag: (name: string) => void;
    onClose: () => void;
  }

  let {
    open,
    anchor,
    forceMode = 'auto',
    availableTags,
    selectedTags,
    onToggleTag,
    onCreateTag,
    onClose,
  }: Props = $props();

  let query = $state('');
  let inputEl = $state<HTMLInputElement | null>(null);

  $effect(() => {
    if (open) {
      query = '';
      void tick().then(() => inputEl?.focus());
    }
  });

  const normalizedQuery = $derived(query.trim().replace(/^#+/, ''));

  const mergedCatalog = $derived.by(() => {
    const out: string[] = [];
    for (const t of [...availableTags, ...selectedTags]) {
      const key = t.toLowerCase();
      if (!out.some((existing) => existing.toLowerCase() === key)) {
        out.push(t);
      }
    }
    return out;
  });

  const filteredTags = $derived.by(() => {
    const q = normalizedQuery.toLowerCase();
    if (!q) return mergedCatalog;
    return mergedCatalog.filter((t) => t.toLowerCase().includes(q));
  });

  const canCreateNew = $derived.by(() => {
    if (!normalizedQuery) return false;
    if (!/^[\p{L}\p{N}_/-]+$/u.test(normalizedQuery)) return false;
    const lower = normalizedQuery.toLowerCase();
    return !mergedCatalog.some((t) => t.toLowerCase() === lower);
  });

  function isSelected(tag: string): boolean {
    const lower = tag.toLowerCase();
    return selectedTags.some((t) => t.toLowerCase() === lower);
  }

  function handleCreate(): void {
    if (!canCreateNew) return;
    onCreateTag(normalizedQuery);
    query = '';
    void tick().then(() => inputEl?.focus());
  }

  function onInputKeydown(event: KeyboardEvent): void {
    if (event.key === 'Enter') {
      event.preventDefault();
      if (canCreateNew && filteredTags.length === 0) {
        handleCreate();
      } else if (filteredTags.length > 0) {
        onToggleTag(filteredTags[0]);
      } else if (canCreateNew) {
        handleCreate();
      }
    }
  }
</script>

<FloatingSurface
  {open}
  {anchor}
  align="end"
  label="Select or create tags"
  mobileTitle="Tags"
  {forceMode}
  testId="qe-pop-tags"
  {onClose}
>
  <div class="tag-panel">
    <input
      bind:this={inputEl}
      bind:value={query}
      type="text"
      class="tag-search"
      data-testid="qe-tag-search"
      placeholder="Filter or create #tag…"
      autocomplete="off"
      onkeydown={onInputKeydown}
    />

    <div class="tag-list" role="listbox" aria-label="Tag options">
      {#each filteredTags as tag (tag)}
        <button
          type="button"
          role="option"
          aria-selected={isSelected(tag)}
          class="tag-row"
          class:is-selected={isSelected(tag)}
          data-testid={`qe-tag-opt-${tag.toLowerCase()}`}
          onclick={() => onToggleTag(tag)}
        >
          <span><span class="tag-hash">#</span>{tag}</span>
          {#if isSelected(tag)}
            <span class="tag-check" aria-hidden="true">✓</span>
          {/if}
        </button>
      {/each}

      {#if canCreateNew}
        <button
          type="button"
          class="tag-row tag-create"
          data-testid="qe-tag-create"
          onclick={handleCreate}
        >
          <span>Create <strong>#{normalizedQuery}</strong></span>
          <span class="tag-hint">↵</span>
        </button>
      {/if}

      {#if filteredTags.length === 0 && !canCreateNew}
        <p class="tag-empty">Type a tag name to create one</p>
      {/if}
    </div>
  </div>
</FloatingSurface>

<style>
  .tag-panel {
    display: flex;
    flex-direction: column;
    gap: 7px;
    width: 232px;
  }

  .tag-search {
    width: 100%;
    font-size: 13px;
    padding: 6px 9px;
    border-radius: 8px;
    border: 1px solid var(--line);
    background: var(--input);
    color: var(--popover-text);
  }

  .tag-list {
    display: flex;
    flex-direction: column;
    gap: 2px;
    max-height: 196px;
    overflow-y: auto;
  }

  .tag-row {
    width: 100%;
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 6px 9px;
    border-radius: 8px;
    font-size: 13px;
    color: var(--popover-text);
  }

  .tag-row:hover {
    background: var(--row-hover);
  }

  .tag-row.is-selected {
    background: var(--accent-soft);
    color: var(--accent);
    font-weight: 600;
  }

  .tag-hash {
    opacity: 0.52;
    margin-right: 1px;
  }

  .tag-check {
    font-size: 12px;
    font-weight: 700;
  }

  .tag-create {
    color: var(--accent);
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
</style>
