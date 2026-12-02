<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { EngineClient, OrderEntry } from '../../lib/engine/client';
  import Icon from '../../lib/icons/Icon.svelte';
  import type { TaskRowContext } from '../views/model';
  import TaskRow from '../views/TaskRow.svelte';
  import InlineChecklistPeek from './InlineChecklistPeek.svelte';
  import { sortChecklistItems, type ChecklistItemEntity } from './model';

  interface Props {
    context: TaskRowContext;
    checklistItems?: readonly ChecklistItemEntity[];
    orderEntries?: readonly OrderEntry[];
    engineClient?: EngineClient | null;
    allowInlineCreate?: boolean;
    onToggleComplete?: (taskId: string) => void;
    onSelectTag?: (tagName: string) => void;
    onOpenProject?: (projectId: string) => void;
    onOpenArea?: (areaId: string) => void;
    onDragTaskStart?: (taskId: string, event: DragEvent) => void;
    onMutated?: () => void | Promise<void>;
    trailing?: Snippet<[TaskRowContext]>;
  }

  let {
    context,
    checklistItems = [],
    orderEntries = [],
    engineClient = null,
    allowInlineCreate = true,
    onToggleComplete,
    onSelectTag,
    onOpenProject,
    onOpenArea,
    onDragTaskStart,
    onMutated,
    trailing: extraTrailing,
  }: Props = $props();

  let peekOpen = $state(false);
  let localItems = $state<ChecklistItemEntity[] | null>(null);

  $effect(() => {
    void checklistItems;
    void orderEntries;
    localItems = null;
  });

  const orderedItems = $derived(
    localItems ?? sortChecklistItems(context.task.id, checklistItems, orderEntries),
  );
  const doneCount = $derived(orderedItems.filter((item) => item.completed).length);
  const isClosed = $derived(context.task.lifecycle.status !== 'open');
</script>

<TaskRow
  {context}
  {onToggleComplete}
  {onSelectTag}
  {onOpenProject}
  {onOpenArea}
  {onDragTaskStart}
>
  {#snippet titleInline(ctx)}
    {#if orderedItems.length > 0}
      <button
        type="button"
        class="spine-title-chip chk-badge-btn"
        class:open={peekOpen}
        data-testid={`checklist-badge-${ctx.task.id}`}
        aria-expanded={peekOpen}
        aria-label={`Toggle checklist (${doneCount} of ${orderedItems.length} done)`}
        title="Peek checklist steps inline"
        onclick={(event) => {
          event.stopPropagation();
          peekOpen = !peekOpen;
        }}
      >
        <Icon name="checklist" size={12} />
        <span>{doneCount}/{orderedItems.length}</span>
      </button>
    {/if}
  {/snippet}
  {#snippet trailing(ctx)}
    {#if orderedItems.length === 0 && allowInlineCreate && !isClosed}
      <button
        type="button"
        class="chk-add-trigger"
        class:open={peekOpen}
        data-testid={`checklist-add-trigger-${ctx.task.id}`}
        aria-expanded={peekOpen}
        aria-label={`Add checklist to "${ctx.task.title}"`}
        title="Add checklist steps inline"
        onclick={(event) => {
          event.stopPropagation();
          peekOpen = !peekOpen;
        }}
      >
        <Icon name="checklist" size={12.5} />
      </button>
    {/if}
    {#if extraTrailing}
      {@render extraTrailing(ctx)}
    {/if}
  {/snippet}
</TaskRow>

{#if peekOpen}
  <li class="inline-chk-li" data-testid={`inline-chk-wrapper-${context.task.id}`}>
    <InlineChecklistPeek
      taskId={context.task.id}
      items={orderedItems}
      disabled={isClosed}
      {engineClient}
      {onMutated}
      onLocalChange={(next) => (localItems = next)}
    />
  </li>
{/if}

<style>
  .chk-badge-btn {
    gap: 4px;
    padding: 0 7px;
    border-radius: 999px;
    font-size: 11px;
    font-weight: 600;
    font-variant-numeric: tabular-nums;
    color: var(--ink-soft);
    background: var(--line-soft);
    border: 1px solid var(--line);
  }

  .chk-badge-btn:hover,
  .chk-badge-btn.open {
    border-color: var(--accent);
    color: var(--accent);
    background: var(--accent-soft);
  }

  .chk-add-trigger {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 24px;
    height: 24px;
    padding: 0;
    border-radius: 6px;
    color: var(--muted-faint);
    opacity: 0.35;
    transition: opacity 0.12s ease, color 0.12s ease, background 0.12s ease;
  }

  :global(.task-row:hover) .chk-add-trigger,
  :global(.task-row:focus-within) .chk-add-trigger,
  .chk-add-trigger.open {
    opacity: 1;
  }

  .chk-add-trigger:hover,
  .chk-add-trigger.open {
    color: var(--accent);
    background: var(--accent-soft);
  }

  .inline-chk-li {
    list-style: none;
    margin: 0;
    padding: 0;
  }
</style>
