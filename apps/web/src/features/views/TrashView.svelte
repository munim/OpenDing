<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { Area, Project, Task, UserTaskPlan } from '../../lib/engine/client';
  import Icon from '../../lib/icons/Icon.svelte';
  import {
    buildPlanMap,
    getEffectiveTagIds,
    getTaskAreaId,
    getTaskProjectId,
    type TagEntity,
    type TaskRowContext,
  } from './model';
  import TaskRow from './TaskRow.svelte';

  interface Props {
    tasks: readonly Task[];
    plans: readonly UserTaskPlan[];
    projects: readonly Project[];
    areas: readonly Area[];
    tags: readonly TagEntity[];
    userId?: string;
    onRestoreTask?: (taskId: string) => void | Promise<void>;
    onEmptyTrash?: (taskIds: string[]) => void | Promise<void>;
    onOpenProject?: (projectId: string) => void;
    onOpenArea?: (areaId: string) => void;
    taskRow?: Snippet<[TaskRowContext]>;
  }

  let {
    tasks,
    plans,
    projects,
    areas,
    tags,
    userId,
    onRestoreTask,
    onEmptyTrash,
    onOpenProject,
    onOpenArea,
    taskRow,
  }: Props = $props();

  let confirmingEmpty = $state(false);
  let busy = $state(false);

  const planByTask = $derived(buildPlanMap(plans, userId));
  const projectById = $derived(new Map(projects.map((p) => [p.id, p])));
  const areaById = $derived(new Map(areas.map((a) => [a.id, a])));
  const tagById = $derived(new Map(tags.map((t) => [t.id, t])));

  const trashedTasks = $derived(
    tasks
      .filter((t) => t.trashed_at !== null)
      .sort((a, b) => (b.trashed_at ?? 0) - (a.trashed_at ?? 0)),
  );

  function buildContext(task: Task): TaskRowContext {
    const plan = planByTask.get(task.id);
    const projectId = getTaskProjectId(task);
    const areaId = getTaskAreaId(task);
    const taskTags = getEffectiveTagIds(task, projectById, areaById)
      .map((id) => tagById.get(id))
      .filter((t): t is TagEntity => t !== undefined);
    return {
      task,
      plan,
      project: projectId ? projectById.get(projectId) : undefined,
      area: areaId ? areaById.get(areaId) : undefined,
      tags: taskTags,
      isEvening: false,
      isOverdue: false,
      isToday: false,
      showProjectBadge: true,
    };
  }

  async function handleConfirmEmpty(): Promise<void> {
    if (!onEmptyTrash || busy || trashedTasks.length === 0) return;
    busy = true;
    try {
      await onEmptyTrash(trashedTasks.map((t) => t.id));
      confirmingEmpty = false;
    } finally {
      busy = false;
    }
  }
</script>

<section class="view-root" data-testid="trash-view" aria-label="Trash">
  <header class="page-head">
    <div class="title-row">
      <h1>
        <span class="head-ico">
          <Icon name="trash" size={22} />
        </span>
        <span>Trash</span>
      </h1>
    </div>
    <p class="head-sub">Restore items or permanently empty Trash.</p>
  </header>

  {#if trashedTasks.length > 0}
    <div class="trash-controls">
      {#if !confirmingEmpty}
        <button
          type="button"
          class="danger-pill"
          data-testid="empty-trash-trigger"
          onclick={() => (confirmingEmpty = true)}
        >
          Empty Trash ({trashedTasks.length})
        </button>
      {:else}
        <div
          class="inline-confirm"
          data-testid="empty-trash-confirm"
          role="alertdialog"
          aria-label="Confirm empty trash"
        >
          <span class="confirm-text">
            Permanently delete {trashedTasks.length}
            {trashedTasks.length === 1 ? 'item' : 'items'}? This cannot be undone.
          </span>
          <div class="confirm-actions">
            <button
              type="button"
              class="confirm-cancel"
              data-testid="cancel-empty-trash"
              disabled={busy}
              onclick={() => (confirmingEmpty = false)}
            >
              Cancel
            </button>
            <button
              type="button"
              class="danger-solid"
              data-testid="confirm-empty-trash"
              disabled={busy}
              onclick={() => void handleConfirmEmpty()}
            >
              Delete Permanently
            </button>
          </div>
        </div>
      {/if}
    </div>

    <ul class="spine-list" data-testid="trash-task-list">
      {#each trashedTasks as task (task.id)}
        {@const ctx = buildContext(task)}
        {#if taskRow}
          {@render taskRow(ctx)}
        {:else}
          <TaskRow
            context={ctx}
            {onOpenProject}
            {onOpenArea}
          >
            {#snippet trailing()}
              {#if onRestoreTask}
                <button
                  type="button"
                  class="restore-btn"
                  data-testid={`restore-task-${task.id}`}
                  onclick={() => void onRestoreTask?.(task.id)}
                >
                  <Icon name="undo" size={13} />
                  <span>Restore</span>
                </button>
              {/if}
            {/snippet}
          </TaskRow>
        {/if}
      {/each}
    </ul>
  {:else}
    <div class="empty-state" data-testid="trash-empty">
      Trash is empty.
    </div>
  {/if}
</section>

<style>
  .head-ico {
    display: inline-flex;
    align-items: center;
    color: var(--muted);
  }

  .trash-controls {
    margin-bottom: 14px;
  }

  .danger-pill {
    font-size: 12.5px;
    font-weight: 600;
    color: var(--danger);
    background: var(--danger-soft);
    border: 1px solid color-mix(in srgb, var(--danger) 28%, transparent);
    padding: 5px 12px;
    border-radius: 8px;
  }

  .danger-pill:hover {
    background: color-mix(in srgb, var(--danger) 18%, transparent);
  }

  .inline-confirm {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding: 10px 13px;
    border-radius: 10px;
    background: var(--danger-soft);
    border: 1px solid color-mix(in srgb, var(--danger) 32%, transparent);
  }

  .confirm-text {
    font-size: 12.5px;
    font-weight: 560;
    color: var(--danger);
  }

  .confirm-actions {
    display: flex;
    align-items: center;
    gap: 6px;
  }

  .confirm-cancel {
    font-size: 12px;
    font-weight: 560;
    color: var(--ink-soft);
    padding: 5px 10px;
  }

  .danger-solid {
    font-size: 12px;
    font-weight: 620;
    color: #ffffff;
    background: var(--danger);
    padding: 5px 11px;
    border-radius: 8px;
  }

  .danger-solid:hover:not(:disabled) {
    background: color-mix(in srgb, var(--danger) 88%, #000000);
  }

  .restore-btn {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    font-size: 12px;
    font-weight: 560;
    color: var(--accent);
    background: var(--accent-soft);
    padding: 3px 9px;
    border-radius: 7px;
  }

  .restore-btn:hover {
    background: color-mix(in srgb, var(--accent) 18%, transparent);
  }

  .empty-state {
    padding: 28px 16px;
    text-align: center;
    font-size: 13.5px;
    color: var(--muted);
    border: 1px dashed var(--line);
    border-radius: 12px;
    margin-top: 8px;
  }
</style>
