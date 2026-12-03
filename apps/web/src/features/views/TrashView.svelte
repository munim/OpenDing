<script lang="ts">
  import { registerVisibleTaskSections } from '../../lib/workspace/visibleTaskRows.svelte';
  import type { Snippet } from 'svelte';
  import type { Area, Project, Task, UserTaskPlan } from '../../lib/engine/client';
  import Icon from '../../lib/icons/Icon.svelte';
  import {
    buildPlanMap,
    getEffectiveTagIds,
    getTaskAreaId,
    getTaskProjectId,
    type HeadingEntity,
    type TagEntity,
    type TaskRowContext,
  } from './model';
  import TaskRow from './TaskRow.svelte';

  const PAGE_SIZE = 100;

  interface Props {
    tasks: readonly Task[];
    plans: readonly UserTaskPlan[];
    projects: readonly Project[];
    areas: readonly Area[];
    tags: readonly TagEntity[];
    headings?: readonly HeadingEntity[];
    userId?: string;
    isHeadingReadOnly?: (heading: HeadingEntity) => boolean;
    isTaskReadOnly?: (task: Task) => boolean;
    onRestoreTask?: (taskId: string) => void | Promise<void>;
    onRestoreHeading?: (headingId: string) => void | Promise<void>;
    onEmptyTrash?: (taskIds: string[], headingIds?: string[]) => void | Promise<void>;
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
    headings = [],
    userId,
    isHeadingReadOnly,
    isTaskReadOnly,
    onRestoreTask,
    onRestoreHeading,
    onEmptyTrash,
    onOpenProject,
    onOpenArea,
    taskRow,
  }: Props = $props();

  let confirmingEmpty = $state(false);
  let busy = $state(false);
  let limit = $state(PAGE_SIZE);

  const planByTask = $derived(buildPlanMap(plans, userId));
  const projectById = $derived(new Map(projects.map((p) => [p.id, p])));
  const areaById = $derived(new Map(areas.map((a) => [a.id, a])));
  const tagById = $derived(new Map(tags.map((t) => [t.id, t])));

  const trashedTasks = $derived(
    tasks
      .filter((t) => t.trashed_at !== null)
      .sort((a, b) => (b.trashed_at ?? 0) - (a.trashed_at ?? 0)),
  );

  const trashedHeadings = $derived(
    headings
      .filter((h) => h.trashed_at != null && projectById.has(h.project_id))
      .sort((a, b) => (b.trashed_at ?? 0) - (a.trashed_at ?? 0)),
  );

  // Headings precede tasks in Trash and share the same row budget.
  const visibleHeadings = $derived(trashedHeadings.slice(0, limit));
  const visibleTasks = $derived(trashedTasks.slice(0, limit - visibleHeadings.length));
  const visibleCount = $derived(visibleHeadings.length + visibleTasks.length);
  registerVisibleTaskSections(() => [visibleTasks]);

  const totalTrashedCount = $derived(trashedTasks.length + trashedHeadings.length);
  const editableTrashedTasks = $derived(
    trashedTasks.filter((t) => !(isTaskReadOnly?.(t) ?? false)),
  );
  const editableTrashedHeadings = $derived(
    trashedHeadings.filter((h) => !(isHeadingReadOnly?.(h) ?? false)),
  );
  const editableTrashedCount = $derived(
    editableTrashedTasks.length + editableTrashedHeadings.length,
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
    if (!onEmptyTrash || busy || editableTrashedCount === 0) return;
    busy = true;
    try {
      const taskIds = editableTrashedTasks.map((t) => t.id);
      const headingIds = editableTrashedHeadings.map((h) => h.id);
      if (headingIds.length > 0) {
        await onEmptyTrash(taskIds, headingIds);
      } else {
        await onEmptyTrash(taskIds);
      }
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
    {#if totalTrashedCount > 0}
      <p class="archive-count" role="status">Showing {visibleCount} of {totalTrashedCount} items</p>
    {/if}
  </header>

  {#if totalTrashedCount > 0}
    <div class="trash-controls">
      {#if !confirmingEmpty}
        <button
          type="button"
          class="danger-pill"
          data-testid="empty-trash-trigger"
          disabled={editableTrashedCount === 0}
          title={editableTrashedCount === 0
            ? 'Read-only items cannot be permanently deleted'
            : undefined}
          aria-label={editableTrashedCount === 0
            ? 'Empty Trash unavailable for read-only items'
            : `Empty Trash (${editableTrashedCount})`}
          onclick={() => {
            if (editableTrashedCount === 0) return;
            confirmingEmpty = true;
          }}
        >
          Empty Trash ({editableTrashedCount})
        </button>
      {:else}
        <div
          class="inline-confirm"
          data-testid="empty-trash-confirm"
          role="alertdialog"
          aria-label="Confirm empty trash"
        >
          <span class="confirm-text">
            Permanently delete {editableTrashedCount}
            {editableTrashedCount === 1 ? 'item' : 'items'}? This cannot be undone.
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
              disabled={busy || editableTrashedCount === 0}
              onclick={() => void handleConfirmEmpty()}
            >
              Delete Permanently
            </button>
          </div>
        </div>
      {/if}
    </div>

    {#if visibleHeadings.length > 0}
      <div class="trash-group" data-testid="trash-headings-section">
        {#if trashedTasks.length > 0}
          <h2 class="trash-group-title">Headings ({trashedHeadings.length})</h2>
        {/if}
        <ul class="spine-list trash-heading-list" data-testid="trash-heading-list">
          {#each visibleHeadings as heading (heading.id)}
            {@const parentProject = projectById.get(heading.project_id)}
            {@const headingReadOnly = isHeadingReadOnly?.(heading) ?? false}
            {@const headingRestoreDisabled = Boolean(parentProject?.trashed_at) || headingReadOnly}
            {@const headingRestoreTitle = headingReadOnly
              ? `Cannot restore heading ${heading.title} (read-only)`
              : parentProject?.trashed_at
                ? 'Restore parent project first'
                : `Restore heading ${heading.title}`}
            <li
              class="trashed-heading-row"
              data-testid={`trashed-heading-${heading.id}`}
            >
              <div class="trashed-heading-main">
                <span class="trashed-heading-ico" aria-hidden="true">
                  <Icon name="archive-box" size={15} />
                </span>
                <span
                  class="trashed-heading-title"
                  data-testid={`trashed-heading-title-${heading.id}`}
                >
                  {heading.title}
                </span>
                {#if parentProject}
                  {#if onOpenProject && !parentProject.trashed_at}
                    <button
                      type="button"
                      class="trashed-heading-crumb is-link"
                      data-testid={`trashed-heading-project-${heading.id}`}
                      onclick={() => onOpenProject?.(parentProject.id)}
                    >
                      <Icon name="layers" size={11} />
                      <span>{parentProject.title}</span>
                    </button>
                  {:else}
                    <span
                      class="trashed-heading-crumb"
                      data-testid={`trashed-heading-project-${heading.id}`}
                    >
                      <Icon name="layers" size={11} />
                      <span>{parentProject.title}</span>
                    </span>
                  {/if}
                {/if}
              </div>

              {#if onRestoreHeading}
                <button
                  type="button"
                  class="restore-btn"
                  data-testid={`restore-heading-${heading.id}`}
                  disabled={headingRestoreDisabled}
                  title={headingRestoreTitle}
                  aria-label={headingRestoreTitle}
                  onclick={() => {
                    if (headingRestoreDisabled) return;
                    void onRestoreHeading?.(heading.id);
                  }}
                >
                  <Icon name="undo" size={13} />
                  <span>Restore</span>
                </button>
              {/if}
            </li>
          {/each}
        </ul>
      </div>
    {/if}

    {#if visibleTasks.length > 0}
      <div class="trash-group" data-testid="trash-tasks-section">
        {#if trashedHeadings.length > 0}
          <h2 class="trash-group-title">Tasks ({trashedTasks.length})</h2>
        {/if}
        <ul class="spine-list" data-testid="trash-task-list">
          {#each visibleTasks as task (task.id)}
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
                    {@const taskReadOnly = isTaskReadOnly?.(task) ?? false}
                    <button
                      type="button"
                      class="restore-btn"
                      data-testid={`restore-task-${task.id}`}
                      disabled={taskReadOnly}
                      title={taskReadOnly
                        ? `Cannot restore ${task.title} (read-only)`
                        : `Restore ${task.title}`}
                      aria-label={taskReadOnly
                        ? `Cannot restore ${task.title} (read-only)`
                        : `Restore ${task.title}`}
                      onclick={() => {
                        if (taskReadOnly) return;
                        void onRestoreTask?.(task.id);
                      }}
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
      </div>
    {/if}
    {#if visibleCount < totalTrashedCount}
      <button type="button" class="meta-pill load-more" onclick={() => (limit += PAGE_SIZE)}>
        Load more ({totalTrashedCount - visibleCount} remaining)
      </button>
    {/if}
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

  .archive-count {
    margin: 6px 0 0;
    font-size: 12px;
    color: var(--muted);
  }

  .load-more {
    margin-top: 12px;
  }

  .trash-controls {
    margin-bottom: 14px;
  }

  .danger-pill {
    font-size: 12.5px;
    font-weight: 600;
    color: color-mix(in srgb, var(--danger) 75%, var(--ink));
    background: var(--danger-soft);
    border: 1px solid color-mix(in srgb, var(--danger) 28%, transparent);
    padding: 5px 12px;
    border-radius: 8px;
  }

  .danger-pill:hover:not(:disabled) {
    background: color-mix(in srgb, var(--danger) 18%, transparent);
  }

  .danger-pill:disabled {
    opacity: 0.45;
    cursor: not-allowed;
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
    color: var(--danger-ink);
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

  .restore-btn:hover:not(:disabled) {
    background: color-mix(in srgb, var(--accent) 18%, transparent);
  }

  .restore-btn:disabled {
    opacity: 0.45;
    cursor: not-allowed;
  }

  .trash-group + .trash-group {
    margin-top: 18px;
  }

  .trash-group-title {
    margin: 0 0 8px;
    font-size: 11.5px;
    font-weight: 640;
    text-transform: uppercase;
    letter-spacing: 0.04em;
    color: var(--muted);
  }

  .trash-heading-list {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .trashed-heading-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding: 8px 11px;
    border-radius: 9px;
    border: 1px solid var(--line);
    background: var(--rail);
  }

  .trashed-heading-main {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 7px;
    min-width: 0;
    flex: 1;
  }

  .trashed-heading-ico {
    display: inline-flex;
    align-items: center;
    color: var(--muted);
    flex: none;
  }

  .trashed-heading-title {
    font-size: 13.5px;
    font-weight: 600;
    color: var(--ink-soft);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-width: 100%;
  }

  .trashed-heading-crumb {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: 11.5px;
    font-weight: 540;
    color: var(--muted);
    background: var(--card);
    border: 1px solid var(--line);
    border-radius: 999px;
    padding: 1px 8px;
    max-width: 220px;
  }

  .trashed-heading-crumb span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  button.trashed-heading-crumb.is-link:hover {
    color: var(--accent);
    border-color: var(--select-border);
    background: var(--accent-soft);
  }

  @media (max-width: 780px) {
    .trashed-heading-row {
      padding: 9px 10px;
    }

    .restore-btn {
      min-height: 32px;
      padding: 5px 10px;
    }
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
