<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { Task } from '../../lib/engine/client';
  import Icon from '../../lib/icons/Icon.svelte';
  import {
    finishTaskDrag,
    hasTaskDragPayload,
    onTaskDragCleanup,
    parseTransferTaskIds,
  } from '../dnd';
  import { formatEffort, isTaskClosed, type TaskRowContext } from './model';
  import TaskRow from './TaskRow.svelte';

  interface Props {
    eveningContexts: readonly TaskRowContext[];
    daytimeCandidates: readonly Task[];
    onToggleComplete?: (taskId: string) => void;
    onPullFromDaytime?: (taskId: string) => void | Promise<void>;
    onMoveToDaytime?: (taskId: string) => void | Promise<void>;
    onCreateEveningTask?: (title: string) => void | Promise<void>;
    onDropTask?: (taskIds: string[]) => void;
    onSelectTag?: (tagName: string) => void;
    onOpenProject?: (projectId: string) => void;
    onOpenArea?: (areaId: string) => void;
    taskRow?: Snippet<[TaskRowContext]>;
  }

  let {
    eveningContexts,
    daytimeCandidates,
    onToggleComplete,
    onPullFromDaytime,
    onMoveToDaytime,
    onCreateEveningTask,
    onDropTask,
    onSelectTag,
    onOpenProject,
    onOpenArea,
    taskRow,
  }: Props = $props();

  let pullTrayOpen = $state(false);
  let draftTitle = $state('');
  let creating = $state(false);
  let dragHover = $state(false);

  const openEveningEffort = $derived(
    eveningContexts.reduce((sum, ctx) => {
      if (isTaskClosed(ctx.task)) return sum;
      return sum + (ctx.task.effort_minutes ?? 0);
    }, 0),
  );

  const effortLabel = $derived(formatEffort(openEveningEffort));

  async function handleInlineCreate(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    const trimmed = draftTitle.trim();
    if (!trimmed || creating || !onCreateEveningTask) return;
    creating = true;
    try {
      await onCreateEveningTask(trimmed);
      draftTitle = '';
    } finally {
      creating = false;
    }
  }

  $effect(() =>
    onTaskDragCleanup(() => {
      dragHover = false;
    }),
  );

  function handleDragOver(event: DragEvent): void {
    if (!onDropTask || !hasTaskDragPayload(event.dataTransfer)) return;
    event.preventDefault();
    if (event.dataTransfer) {
      event.dataTransfer.dropEffect = 'move';
    }
    dragHover = true;
  }

  function handleDragLeave(event: DragEvent): void {
    const current = event.currentTarget as HTMLElement | null;
    const related = event.relatedTarget as Node | null;
    if (current && related && current.contains(related)) return;
    dragHover = false;
  }

  function handleDrop(event: DragEvent): void {
    if (!onDropTask || !hasTaskDragPayload(event.dataTransfer)) return;
    event.preventDefault();
    dragHover = false;
    const ids = parseTransferTaskIds(event.dataTransfer);
    finishTaskDrag();
    if (ids.length > 0) {
      onDropTask(ids);
    }
  }
</script>

<svelte:window ondragend={() => (dragHover = false)} />

<section
  class="evening-section"
  class:drop-hover={dragHover}
  data-drop-evening="1"
  data-testid="this-evening-section"
  aria-label="This Evening"
  ondragenter={handleDragOver}
  ondragover={handleDragOver}
  ondragleave={handleDragLeave}
  ondrop={handleDrop}
>
  <div class="evening-head">
    <h2 class="evening-title">
      <span class="moon-ico">
        <Icon name="moon" size={15} />
      </span>
      <span>This Evening</span>
      {#if effortLabel}
        <span class="evening-effort" data-testid="evening-effort-sum">· ~{effortLabel}</span>
      {/if}
    </h2>

    {#if daytimeCandidates.length > 0 && onPullFromDaytime}
      <button
        type="button"
        class="evening-quiet-btn"
        class:active={pullTrayOpen}
        data-testid="toggle-evening-pull"
        aria-expanded={pullTrayOpen}
        onclick={() => (pullTrayOpen = !pullTrayOpen)}
      >
        + Move from Today ({daytimeCandidates.length})
      </button>
    {/if}
  </div>

  {#if pullTrayOpen && daytimeCandidates.length > 0}
    <div class="twilight-pull-tray" data-testid="evening-pull-tray">
      <div class="pull-head">
        <span>Pull from Daytime into This Evening</span>
        <button
          type="button"
          class="pull-done"
          data-testid="close-evening-pull"
          onclick={() => (pullTrayOpen = false)}
        >
          Done
        </button>
      </div>
      <div class="pull-chips">
        {#each daytimeCandidates as candidate (candidate.id)}
          <button
            type="button"
            class="pull-chip"
            data-testid={`pull-evening-${candidate.id}`}
            onclick={() => void onPullFromDaytime?.(candidate.id)}
          >
            <Icon name="moon" size={12} />
            <span class="pull-chip-title">{candidate.title}</span>
            {#if candidate.effort_minutes}
              <small class="pull-chip-effort">{formatEffort(candidate.effort_minutes)}</small>
            {/if}
          </button>
        {/each}
      </div>
    </div>
  {/if}

  {#if eveningContexts.length > 0}
    <ul class="spine-list" data-testid="evening-task-list">
      {#each eveningContexts as ctx (ctx.task.id)}
        {#if taskRow}
          {@render taskRow(ctx)}
        {:else}
          <TaskRow
            context={ctx}
            {onToggleComplete}
            {onSelectTag}
            {onOpenProject}
            {onOpenArea}
          >
            {#snippet trailing()}
              {#if onMoveToDaytime && !isTaskClosed(ctx.task)}
                <button
                  type="button"
                  class="move-daytime-btn"
                  title="Move back to Daytime"
                  aria-label={`Move "${ctx.task.title}" to Daytime`}
                  onclick={() => void onMoveToDaytime?.(ctx.task.id)}
                >
                  <Icon name="sun" size={13.5} />
                </button>
              {/if}
            {/snippet}
          </TaskRow>
        {/if}
      {/each}
    </ul>
  {/if}

  {#if onCreateEveningTask}
    <form
      class="evening-inline-add"
      data-testid="evening-inline-form"
      onsubmit={handleInlineCreate}
    >
      <span class="evening-plus" aria-hidden="true">
        <Icon name="plus" size={14} />
      </span>
      <input
        type="text"
        class="evening-inline-input"
        data-testid="evening-inline-input"
        placeholder="New evening to-do…"
        bind:value={draftTitle}
        disabled={creating}
        autocomplete="off"
        aria-label="New evening to-do"
      />
    </form>
  {/if}
</section>

<style>
  .evening-section {
    margin-top: 26px;
    padding: 0 0 18px;
    border-radius: 10px;
    min-height: 64px;
    background: transparent;
    transition: background 0.15s ease, outline-color 0.15s ease;
  }

  .evening-section.drop-hover {
    background: var(--twilight-glow);
    outline: 1.5px dashed var(--moon);
    outline-offset: 6px;
  }

  .evening-head {
    margin: 0 0 6px;
    padding-bottom: 6px;
    border-bottom: 1px solid var(--line);
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }

  .evening-title {
    margin: 0;
    font-size: 14px;
    font-weight: 650;
    color: var(--ink);
    display: inline-flex;
    align-items: center;
    gap: 7px;
  }

  .moon-ico {
    color: var(--moon);
    display: inline-flex;
    align-items: center;
  }

  .evening-effort {
    font-weight: 460;
    font-size: 12px;
    color: var(--muted);
    font-variant-numeric: tabular-nums;
  }

  .evening-quiet-btn {
    font-size: 11.5px;
    font-weight: 600;
    color: var(--muted);
    padding: 2px 9px;
    border-radius: 999px;
    border: 1px solid transparent;
    white-space: nowrap;
    flex-shrink: 0;
  }

  .evening-quiet-btn:hover,
  .evening-quiet-btn.active {
    background: var(--line-soft);
    color: var(--ink);
    border-color: var(--line);
  }

  .twilight-pull-tray {
    margin: 0 0 10px;
    padding: 10px 12px;
    border-radius: 12px;
    background: var(--card);
    border: 1px solid var(--twilight-border);
    box-shadow: 0 8px 22px -8px rgba(15, 23, 42, 0.08);
  }

  .pull-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    font-size: 11.5px;
    font-weight: 640;
    color: var(--muted);
    margin-bottom: 7px;
  }

  .pull-done {
    font-size: 11.5px;
    font-weight: 600;
    color: var(--muted);
    padding: 2px 7px;
  }

  .pull-chips {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }

  .pull-chip {
    font-size: 12px;
    font-weight: 540;
    padding: 5px 10px;
    border-radius: 999px;
    background: var(--line-soft);
    border: 1px solid var(--line);
    color: var(--ink-soft);
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }

  .pull-chip:hover {
    background: var(--twilight-glow);
    border-color: var(--moon);
    color: var(--moon);
  }

  .pull-chip-title {
    max-width: 240px;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .pull-chip-effort {
    opacity: 0.72;
    font-size: 11px;
  }

  .evening-inline-add {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 7px 4px 2px 0;
    opacity: 0.72;
    transition: opacity 0.15s ease;
  }

  .evening-inline-add:hover,
  .evening-inline-add:focus-within {
    opacity: 1;
  }

  .evening-plus {
    width: var(--spine-col);
    display: inline-flex;
    align-items: center;
    justify-content: flex-start;
    color: var(--muted);
    flex: none;
  }

  .evening-inline-input {
    flex: 1;
    border: 0;
    background: transparent;
    padding: 2px 0;
    font-size: 13.5px;
    color: var(--ink);
    min-width: 140px;
  }

  .evening-inline-input:focus-visible {
    outline: none;
  }

  .evening-inline-input::placeholder {
    color: var(--muted-faint);
  }

  .move-daytime-btn {
    width: 26px;
    height: 26px;
    padding: 0;
    display: inline-grid;
    place-items: center;
    color: var(--muted);
    opacity: 0;
    border-radius: 6px;
    transition: opacity 0.14s ease, color 0.12s ease;
  }

  :global(.spine-row:hover) .move-daytime-btn,
  .move-daytime-btn:focus-visible {
    opacity: 1;
  }

  .move-daytime-btn:hover {
    color: var(--sun);
  }
</style>
