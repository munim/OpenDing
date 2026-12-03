<script lang="ts">
  import Icon from '../../lib/icons/Icon.svelte';
  import type { TagEntity } from '../views/model';
  import {
    buildTagTree,
    cleanTagName,
    flattenTagTree,
    getDescendantTagIds,
    QUICK_KEY_SLOTS,
  } from './model';

  interface Props {
    tags: readonly TagEntity[];
    tagUsageCounts?: ReadonlyMap<string, number>;
    onBack: () => void;
    onCreateTag: (payload: {
      name: string;
      parentId: string | null;
      shortcutSlot: number | null;
    }) => void | Promise<void>;
    onUpdateTag: (payload: {
      tagId: string;
      name: string;
      parentId: string | null;
      shortcutSlot: number | null;
    }) => void | Promise<void>;
    onDeleteTag: (tagId: string) => void | Promise<void>;
    onOpenTag?: (tagName: string) => void;
  }

  let {
    tags,
    tagUsageCounts = new Map<string, number>(),
    onBack,
    onCreateTag,
    onUpdateTag,
    onDeleteTag,
    onOpenTag,
  }: Props = $props();

  let newName = $state('');
  let newParentId = $state('');
  let newShortcut = $state('');

  let editingTagId = $state<string | null>(null);
  let editingName = $state('');
  let editingParentId = $state('');

  const flatNodes = $derived(flattenTagTree(buildTagTree(tags)));
  const excludedParentIds = $derived.by(() => {
    if (!editingTagId) return new Set<string>();
    const desc = getDescendantTagIds(editingTagId, tags);
    desc.add(editingTagId);
    return desc;
  });

  function startRename(tag: TagEntity): void {
    editingTagId = tag.id;
    editingName = cleanTagName(tag.name);
    editingParentId = tag.parent_id ?? '';
  }

  function cancelRename(): void {
    editingTagId = null;
    editingName = '';
    editingParentId = '';
  }

  async function saveRename(tag: TagEntity): Promise<void> {
    const cleaned = cleanTagName(editingName);
    if (!cleaned) {
      cancelRename();
      return;
    }
    const disallowed = getDescendantTagIds(tag.id, tags);
    disallowed.add(tag.id);
    const nextParent =
      editingParentId && !disallowed.has(editingParentId) ? editingParentId : null;
    await onUpdateTag({
      tagId: tag.id,
      name: cleaned,
      parentId: nextParent,
      shortcutSlot: tag.shortcut_slot,
    });
    cancelRename();
  }

  async function handleCreateSubmit(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    const cleaned = cleanTagName(newName);
    if (!cleaned) return;
    const slotNum = newShortcut ? Number.parseInt(newShortcut, 10) : null;
    await onCreateTag({
      name: cleaned,
      parentId: newParentId || null,
      shortcutSlot: slotNum && slotNum >= 1 && slotNum <= 6 ? slotNum : null,
    });
    newName = '';
    newParentId = '';
    newShortcut = '';
  }

  async function handleSlotChange(tag: TagEntity, value: string): Promise<void> {
    const slotNum = value ? Number.parseInt(value, 10) : null;
    await onUpdateTag({
      tagId: tag.id,
      name: cleanTagName(tag.name),
      parentId: tag.parent_id,
      shortcutSlot: slotNum && slotNum >= 1 && slotNum <= 6 ? slotNum : null,
    });
  }
</script>

<section
  class="tag-mgr-view"
  data-testid="tag-manager-view"
  aria-label="Manage Tags"
>
  <header class="tm-head">
    <button
      type="button"
      class="tm-back-btn"
      data-testid="tag-manager-back"
      onclick={onBack}
    >
      ← Back
    </button>

    <div class="title-row">
      <h1>
        <span class="tm-ico"><Icon name="tag" size={21} /></span>
        <span>Manage Tags</span>
      </h1>
    </div>
    <p class="head-sub">
      Organize nested tag groups, rename or delete tags non-destructively, and bind ⌥1–⌥6 quick keys.
    </p>
  </header>

  <form
    class="tm-create-bar"
    data-testid="tag-manager-create-form"
    onsubmit={(e) => void handleCreateSubmit(e)}
  >
    <input
      type="text"
      class="tm-input"
      data-testid="tag-manager-new-name"
      placeholder="New tag name (e.g. deep-work)…"
      bind:value={newName}
      aria-label="New tag name"
    />

    <select
      class="tm-select"
      data-testid="tag-manager-new-parent"
      bind:value={newParentId}
      aria-label="Parent tag group"
    >
      <option value="">Top-level tag</option>
      {#each flatNodes as { tag, depth } (tag.id)}
        <option value={tag.id}>
          {'— '.repeat(depth)}#{cleanTagName(tag.name)}
        </option>
      {/each}
    </select>

    <select
      class="tm-select tm-slot-select"
      data-testid="tag-manager-new-slot"
      bind:value={newShortcut}
      aria-label="Quick key"
    >
      <option value="">No key</option>
      {#each QUICK_KEY_SLOTS as slot (slot)}
        <option value={String(slot)}>⌥{slot}</option>
      {/each}
    </select>

    <button
      type="submit"
      class="btn-primary tm-add-btn"
      data-testid="tag-manager-create-submit"
      disabled={!cleanTagName(newName)}
    >
      Add Tag
    </button>
  </form>

  {#if flatNodes.length === 0}
    <div class="tm-empty" data-testid="tag-manager-empty">
      No tags yet. Create your first tag above to organize tasks across lists.
    </div>
  {:else}
    <ul class="tm-list" data-testid="tag-manager-list">
      {#each flatNodes as { tag, depth } (tag.id)}
        {@const clean = cleanTagName(tag.name)}
        {@const usage = tagUsageCounts.get(tag.id) ?? 0}
        <li
          class="tm-row"
          data-testid={`tag-mgr-row-${tag.id}`}
          data-depth={depth}
          style={`padding-left: ${10 + depth * 20}px;`}
        >
          {#if editingTagId === tag.id}
            <form
              class="tm-edit-form"
              onsubmit={(e) => {
                e.preventDefault();
                void saveRename(tag);
              }}
            >
              <input
                type="text"
                class="tm-input tm-edit-input"
                data-testid={`tag-mgr-rename-input-${tag.id}`}
                bind:value={editingName}
                aria-label={`Rename tag ${clean}`}
                onkeydown={(e) => {
                  if (e.key === 'Escape') {
                    e.stopPropagation();
                    cancelRename();
                  }
                }}
              />
              <select
                class="tm-select"
                data-testid={`tag-mgr-parent-select-${tag.id}`}
                bind:value={editingParentId}
                aria-label="Parent tag"
              >
                <option value="">Top-level</option>
                {#each flatNodes as option (option.tag.id)}
                  {#if !excludedParentIds.has(option.tag.id)}
                    <option value={option.tag.id}>
                      {'— '.repeat(option.depth)}#{cleanTagName(option.tag.name)}
                    </option>
                  {/if}
                {/each}
              </select>
              <button
                type="submit"
                class="tm-action-btn primary"
                data-testid={`tag-mgr-save-${tag.id}`}
              >
                Save
              </button>
              <button
                type="button"
                class="tm-action-btn"
                onclick={cancelRename}
              >
                Cancel
              </button>
            </form>
          {:else}
            <div class="tm-row-main">
              <button
                type="button"
                class="tm-tag-link"
                onclick={() => onOpenTag?.(clean)}
              >
                <span class="tm-hash">#</span>{clean}
              </button>
              {#if usage > 0}
                <span class="tm-usage">{usage}</span>
              {/if}
            </div>

            <div class="tm-row-controls">
              <select
                class="tm-slot-pill"
                data-testid={`tag-mgr-slot-${tag.id}`}
                aria-label={`Quick key for #${clean}`}
                value={tag.shortcut_slot ? String(tag.shortcut_slot) : ''}
                onchange={(e) => void handleSlotChange(tag, (e.currentTarget as HTMLSelectElement).value)}
              >
                <option value="">Key</option>
                {#each QUICK_KEY_SLOTS as slot (slot)}
                  <option value={String(slot)}>⌥{slot}</option>
                {/each}
              </select>

              <button
                type="button"
                class="tm-action-btn"
                data-testid={`tag-mgr-rename-${tag.id}`}
                onclick={() => startRename(tag)}
              >
                Rename
              </button>

              <button
                type="button"
                class="tm-action-btn danger"
                data-testid={`tag-mgr-delete-${tag.id}`}
                title="Delete tag without deleting any tasks"
                onclick={() => void onDeleteTag(tag.id)}
              >
                Delete
              </button>
            </div>
          {/if}
        </li>
      {/each}
    </ul>
  {/if}
</section>

<style>
  .tag-mgr-view {
    display: flex;
    flex-direction: column;
    gap: 16px;
  }

  .tm-head {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .tm-back-btn {
    align-self: flex-start;
    font-size: 13px;
    font-weight: 600;
    color: var(--accent);
    padding: 4px 8px;
    margin-left: -8px;
    border-radius: 7px;
  }

  .tm-back-btn:hover {
    background: var(--accent-soft);
  }

  .tm-ico {
    display: inline-flex;
    align-items: center;
    color: var(--accent);
  }

  .tm-create-bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    padding: 10px 12px;
    border-radius: 11px;
    background: var(--card);
    border: 1px solid var(--line);
  }

  .tm-input {
    flex: 1 1 180px;
    min-width: 140px;
    height: 34px;
    font-size: 13px;
  }

  .tm-select {
    height: 34px;
    font-size: 12.5px;
    padding: 0 28px 0 9px;
  }

  .tm-slot-select {
    width: 92px;
  }

  .tm-add-btn {
    height: 34px;
    font-size: 12.5px;
    padding: 0 13px;
    display: inline-flex;
    align-items: center;
  }

  .tm-empty {
    padding: 20px 14px;
    border-radius: 10px;
    border: 1px dashed var(--line);
    color: var(--muted);
    font-size: 13.5px;
  }

  .tm-list {
    list-style: none;
    margin: 0;
    padding: 0;
    background: var(--card);
    border: 1px solid var(--line);
    border-radius: 12px;
    overflow: hidden;
  }

  .tm-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding: 8px 12px;
    border-bottom: 1px solid var(--line-soft);
  }

  .tm-row:last-child {
    border-bottom: 0;
  }

  .tm-row-main {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
  }

  .tm-tag-link {
    font-size: 13.5px;
    font-weight: 550;
    color: var(--ink);
    padding: 2px 6px;
    border-radius: 6px;
  }

  .tm-tag-link:hover {
    color: var(--accent);
    background: var(--accent-soft);
  }

  .tm-hash {
    opacity: 0.5;
  }

  .tm-usage {
    font-size: 11.5px;
    color: var(--muted);
    background: var(--line-soft);
    border-radius: 999px;
    padding: 1px 7px;
    font-variant-numeric: tabular-nums;
  }

  .tm-row-controls {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    flex: none;
  }

  .tm-slot-pill {
    min-height: 26px;
    height: 26px;
    font-size: 11.5px;
    font-weight: 600;
    padding: 0 24px 0 8px;
    border-radius: 6px;
    color: var(--muted);
    background-color: var(--line-soft);
    background-position: right 7px center;
    border: 1px solid var(--line);
  }

  .tm-action-btn {
    font-size: 12px;
    font-weight: 560;
    color: var(--muted);
    padding: 4px 8px;
    border-radius: 6px;
  }

  .tm-action-btn:hover {
    color: var(--ink);
    background: var(--row-hover);
  }

  .tm-action-btn.primary {
    background: var(--accent);
    color: var(--accent-ink);
  }

  .tm-action-btn.danger:hover {
    color: var(--danger);
    background: var(--danger-soft);
  }

  .tm-edit-form {
    display: flex;
    align-items: center;
    gap: 6px;
    flex: 1;
    flex-wrap: wrap;
  }

  .tm-edit-input {
    flex: 1 1 140px;
  }
</style>
