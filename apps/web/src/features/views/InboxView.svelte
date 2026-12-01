<script lang="ts">
  import type { Snippet } from 'svelte';
  import type {
    Area,
    PlanningBucket,
    Project,
    Task,
    UserTaskPlan,
  } from '../../lib/engine/client';
  import Icon from '../../lib/icons/Icon.svelte';
  import {
    buildPlanMap,
    collectScopeTags,
    getEffectiveTagIds,
    getTaskAreaId,
    getTaskProjectId,
    isTaskEvening,
    isTaskInInbox,
    isTaskInToday,
    isTaskOverdue,
    matchesAllTags,
    parseNaturalDateHint,
    type TagEntity,
    type TaskRowContext,
  } from './model';
  import InlineTaskComposer from './InlineTaskComposer.svelte';
  import TagFilterBar from './TagFilterBar.svelte';
  import TaskRow from './TaskRow.svelte';

  export interface ProcessedInboxItem {
    id: string;
    title: string;
    destination?: string;
  }

  interface Props {
    tasks: readonly Task[];
    plans: readonly UserTaskPlan[];
    projects: readonly Project[];
    areas: readonly Area[];
    tags: readonly TagEntity[];
    todayIso: string;
    userId?: string;
    processedItems?: readonly ProcessedInboxItem[];
    inlineCreateOpen?: boolean;
    onCreateInlineTask?: (title: string) => Promise<boolean | void> | boolean | void;
    onOpenInlineCreate?: () => void;
    onCloseInlineCreate?: () => void;
    onToggleComplete?: (taskId: string) => void;
    onScheduleTask?: (
      taskId: string,
      planning: PlanningBucket,
      evening: boolean,
      label?: string,
    ) => void | Promise<void>;
    onDismissProcessed?: () => void;
    onSelectTag?: (tagName: string) => void;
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
    todayIso,
    userId,
    processedItems = [],
    inlineCreateOpen,
    onCreateInlineTask,
    onOpenInlineCreate,
    onCloseInlineCreate,
    onToggleComplete,
    onScheduleTask,
    onDismissProcessed,
    onSelectTag,
    onOpenProject,
    onOpenArea,
    taskRow,
  }: Props = $props();

  let selectedTagIds = $state<string[]>([]);
  let editingTaskId = $state<string | null>(null);
  let naturalInput = $state('');
  let localInlineOpen = $state(false);

  const isInlineCreateOpen = $derived(
    inlineCreateOpen !== undefined ? inlineCreateOpen : localInlineOpen,
  );

  function openInlineCreate(): void {
    if (inlineCreateOpen === undefined) {
      localInlineOpen = true;
    }
    onOpenInlineCreate?.();
  }

  function closeInlineCreate(): void {
    if (inlineCreateOpen === undefined) {
      localInlineOpen = false;
    }
    onCloseInlineCreate?.();
  }

  const planByTask = $derived(buildPlanMap(plans, userId));
  const projectById = $derived(new Map(projects.map((p) => [p.id, p])));
  const areaById = $derived(new Map(areas.map((a) => [a.id, a])));
  const tagById = $derived(new Map(tags.map((t) => [t.id, t])));

  const inboxScope = $derived(tasks.filter((task) => isTaskInInbox(task)));
  const availableTags = $derived(
    collectScopeTags(inboxScope, tags, projectById, areaById),
  );
  const filteredTasks = $derived(
    inboxScope.filter((task) => matchesAllTags(task, selectedTagIds, projectById, areaById)),
  );

  const parsedHint = $derived(parseNaturalDateHint(naturalInput, todayIso));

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
      isEvening: isTaskEvening(task, plan, todayIso),
      isOverdue: isTaskOverdue(task, plan, todayIso),
      isToday: isTaskInToday(task, plan, todayIso),
      todayIso,
      isInbox: true,
    };
  }

  function toggleTag(tagId: string): void {
    if (selectedTagIds.includes(tagId)) {
      selectedTagIds = selectedTagIds.filter((id) => id !== tagId);
    } else {
      selectedTagIds = [...selectedTagIds, tagId];
    }
  }

  function openDatePill(taskId: string): void {
    editingTaskId = taskId;
    naturalInput = '';
  }

  function closeDatePill(): void {
    editingTaskId = null;
    naturalInput = '';
  }

  async function submitNaturalDate(taskId: string, event: SubmitEvent): Promise<void> {
    event.preventDefault();
    const parsed = parseNaturalDateHint(naturalInput, todayIso);
    if (!parsed) return;
    await onScheduleTask?.(taskId, parsed.planning, parsed.evening, parsed.label);
    closeDatePill();
  }

  async function quickSchedule(taskId: string, expr: string): Promise<void> {
    const parsed = parseNaturalDateHint(expr, todayIso);
    if (!parsed) return;
    await onScheduleTask?.(taskId, parsed.planning, parsed.evening, parsed.label);
    closeDatePill();
  }
</script>

<section class="view-root" data-testid="inbox-view" aria-label="Inbox">
  <header class="page-head">
    <div class="title-row">
      <h1>
        <span class="head-ico inbox-tone">
          <Icon name="inbox" size={22} />
        </span>
        <span>Inbox</span>
      </h1>
      {#if inboxScope.length > 0}
        <span class="head-count">{inboxScope.length}</span>
      {/if}
    </div>
    <p class="head-sub">Capture quickly, then give each item a calm home when ready.</p>
  </header>

  <TagFilterBar
    {availableTags}
    {selectedTagIds}
    matchedCount={filteredTasks.length}
    onToggleTag={toggleTag}
    onClearTags={() => (selectedTagIds = [])}
  />

  {#if filteredTasks.length === 0}
    <div class="empty-state" data-testid="inbox-empty">
      {selectedTagIds.length > 0
        ? 'No Inbox items match the selected tags.'
        : 'Inbox zero — everything has a place.'}
    </div>
  {:else}
    <ul class="spine-list inbox-list" data-testid="inbox-task-list">
      {#each filteredTasks as task (task.id)}
        {@const ctx = buildContext(task)}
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
              {#if editingTaskId === task.id}
                <form
                  class="inbox-date-editor"
                  data-testid={`inbox-date-editor-${task.id}`}
                  onsubmit={(e) => void submitNaturalDate(task.id, e)}
                >
                  <input
                    type="text"
                    class="inbox-nl-input"
                    data-testid={`inbox-date-input-${task.id}`}
                    placeholder="today, tonight, fri, someday…"
                    bind:value={naturalInput}
                    aria-label={`Schedule "${task.title}"`}
                    onkeydown={(e) => {
                      if (e.key === 'Escape') {
                        e.stopPropagation();
                        closeDatePill();
                      }
                    }}
                  />
                  {#if parsedHint}
                    <button
                      type="submit"
                      class="inbox-nl-apply"
                      data-testid={`inbox-date-apply-${task.id}`}
                    >
                      {parsedHint.label}
                    </button>
                  {:else}
                    <button
                      type="button"
                      class="inbox-quick-chip"
                      onclick={() => void quickSchedule(task.id, 'today')}
                    >
                      Today
                    </button>
                    <button
                      type="button"
                      class="inbox-quick-chip"
                      onclick={() => void quickSchedule(task.id, 'tomorrow')}
                    >
                      Tmr
                    </button>
                  {/if}
                  <button
                    type="button"
                    class="inbox-nl-close"
                    aria-label="Cancel scheduling"
                    onclick={closeDatePill}
                  >
                    ×
                  </button>
                </form>
              {:else}
                <button
                  type="button"
                  class="inbox-date-pill"
                  data-testid={`inbox-date-pill-${task.id}`}
                  title="Schedule with natural date (today, tonight, tomorrow, fri…)"
                  onclick={() => openDatePill(task.id)}
                >
                  <Icon name="calendar" size={12.5} />
                  <span>When…</span>
                </button>
              {/if}
            {/snippet}
          </TaskRow>
        {/if}
      {/each}
    </ul>
  {/if}

  {#if onCreateInlineTask}
    <div class="inline-create-slot">
      {#if isInlineCreateOpen}
        <InlineTaskComposer
          open={true}
          placeholder="New Inbox to-do…"
          ariaLabel="New Inbox to-do"
          testId="inbox-inline-composer"
          onCreate={onCreateInlineTask}
          onClose={closeInlineCreate}
        />
      {:else}
        <button
          type="button"
          class="inline-create-trigger"
          data-testid="inbox-inline-create-btn"
          onclick={openInlineCreate}
        >
          <Icon name="plus" size={14} />
          <span>New To-Do</span>
        </button>
      {/if}
    </div>
  {/if}

  {#if processedItems.length > 0}
    <div class="inbox-processed-banner" data-testid="inbox-processed-banner" role="status">
      <div class="processed-copy">
        <Icon name="check-circle" size={14.5} />
        <span>
          Processed <strong>{processedItems.length}</strong>
          {processedItems.length === 1 ? 'item' : 'items'}:
          {processedItems
            .slice(-2)
            .map((item) => item.title)
            .join(' · ')}
        </span>
      </div>
      {#if onDismissProcessed}
        <button
          type="button"
          class="processed-dismiss"
          data-testid="dismiss-inbox-banner"
          onclick={onDismissProcessed}
        >
          Dismiss
        </button>
      {/if}
    </div>
  {/if}
</section>

<style>
  .head-ico {
    display: inline-flex;
    align-items: center;
  }

  .inbox-tone {
    color: var(--accent);
  }

  .head-count {
    font-size: 13px;
    font-weight: 600;
    color: var(--muted);
    background: var(--line-soft);
    padding: 2px 8px;
    border-radius: 999px;
    font-variant-numeric: tabular-nums;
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

  /* v60 softened hover/focus inline natural-date pill */
  .inbox-date-pill {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    font-size: 11.5px;
    font-weight: 520;
    color: var(--muted);
    background: transparent;
    border: 1px solid transparent;
    padding: 3px 8px;
    border-radius: 999px;
    opacity: 0.28;
    transition: opacity 0.14s ease, background 0.14s ease, border-color 0.14s ease, color 0.14s ease;
    white-space: nowrap;
  }

  :global(.spine-row:hover) .inbox-date-pill,
  :global(.spine-row:focus-within) .inbox-date-pill,
  .inbox-date-pill:focus-visible {
    opacity: 1;
    background: var(--card);
    border-color: var(--line);
    color: var(--ink-soft);
  }

  .inbox-date-pill:hover {
    border-color: var(--accent);
    color: var(--accent);
  }

  .inbox-date-editor {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 2px 4px;
    border-radius: 9px;
    background: var(--card);
    border: 1px solid var(--card-border);
    box-shadow: 0 4px 12px -4px rgba(15, 23, 42, 0.12);
  }

  .inbox-nl-input {
    width: 138px;
    font-size: 12px;
    padding: 3px 6px;
    border: 0;
    background: transparent;
    outline: none;
  }

  .inbox-nl-apply {
    font-size: 11px;
    font-weight: 600;
    color: var(--accent);
    background: var(--accent-soft);
    padding: 2px 7px;
    border-radius: 6px;
    white-space: nowrap;
  }

  .inbox-quick-chip {
    font-size: 11px;
    font-weight: 560;
    color: var(--muted);
    padding: 2px 6px;
    border-radius: 6px;
    background: var(--line-soft);
  }

  .inbox-quick-chip:hover {
    color: var(--ink);
  }

  .inbox-nl-close {
    font-size: 13px;
    color: var(--muted);
    padding: 1px 5px;
    line-height: 1;
  }

  .inbox-processed-banner {
    margin-top: 18px;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 9px 13px;
    border-radius: 11px;
    background: var(--card);
    border: 1px solid var(--line);
    font-size: 12.5px;
    color: var(--ink-soft);
  }

  .processed-copy {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    min-width: 0;
    color: var(--mint);
  }

  .processed-copy span {
    color: var(--ink-soft);
  }

  .processed-dismiss {
    font-size: 12px;
    font-weight: 600;
    color: var(--accent);
    padding: 3px 8px;
    flex: none;
  }

  .inline-create-slot {
    margin-top: 8px;
  }

  .inline-create-trigger {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    padding: 5px 8px 5px 2px;
    border-radius: 8px;
    font-size: 13px;
    font-weight: 500;
    color: var(--muted);
    transition: background 0.12s ease, color 0.12s ease;
  }

  .inline-create-trigger:hover {
    background: var(--row-hover);
    color: var(--ink);
  }
</style>
