<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { Area, Project, Task, UserTaskPlan } from '../../lib/engine/client';
  import Icon from '../../lib/icons/Icon.svelte';
  import ProgressPie from '../../lib/ui/ProgressPie.svelte';
  import {
    buildPlanMap,
    collectScopeTags,
    getEffectiveTagIds,
    getTaskAreaId,
    getTaskProjectId,
    groupTasksByHierarchy,
    isTaskEvening,
    isTaskInAnytime,
    isTaskInToday,
    isTaskOverdue,
    matchesAllTags,
    type TagEntity,
    type TaskRowContext,
  } from './model';
  import InlineTaskComposer from './InlineTaskComposer.svelte';
  import TagFilterBar from './TagFilterBar.svelte';
  import TaskRow from './TaskRow.svelte';

  interface Props {
    tasks: readonly Task[];
    plans: readonly UserTaskPlan[];
    projects: readonly Project[];
    areas: readonly Area[];
    tags: readonly TagEntity[];
    todayIso: string;
    userId?: string;
    inlineCreateOpen?: boolean;
    onCreateInlineTask?: (title: string) => Promise<boolean | void> | boolean | void;
    onOpenInlineCreate?: () => void;
    onCloseInlineCreate?: () => void;
    onToggleComplete?: (taskId: string) => void;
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
    inlineCreateOpen,
    onCreateInlineTask,
    onOpenInlineCreate,
    onCloseInlineCreate,
    onToggleComplete,
    onSelectTag,
    onOpenProject,
    onOpenArea,
    taskRow,
  }: Props = $props();

  let selectedTagIds = $state<string[]>([]);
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

  const anytimeScope = $derived(
    tasks.filter((task) => isTaskInAnytime(task, planByTask.get(task.id), todayIso)),
  );
  const availableTags = $derived(
    collectScopeTags(anytimeScope, tags, projectById, areaById),
  );
  const filteredTasks = $derived(
    anytimeScope.filter((task) => matchesAllTags(task, selectedTagIds, projectById, areaById)),
  );
  const hierarchy = $derived(
    groupTasksByHierarchy(filteredTasks, areas, projects, tasks),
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
      isEvening: isTaskEvening(task, plan, todayIso),
      isOverdue: isTaskOverdue(task, plan, todayIso),
      isToday: isTaskInToday(task, plan, todayIso),
      todayIso,
      showTodayStar: true,
      showProjectBadge: false,
    };
  }

  function toggleTag(tagId: string): void {
    if (selectedTagIds.includes(tagId)) {
      selectedTagIds = selectedTagIds.filter((id) => id !== tagId);
    } else {
      selectedTagIds = [...selectedTagIds, tagId];
    }
  }
</script>

<section class="view-root" data-testid="anytime-view" aria-label="Anytime">
  <header class="page-head">
    <div class="title-row">
      <h1>
        <span class="head-ico anytime-tone">
          <Icon name="layers" size={22} />
        </span>
        <span>Anytime</span>
      </h1>
    </div>
    <p class="head-sub">All active tasks ready to work on now.</p>
  </header>

  <TagFilterBar
    {availableTags}
    {selectedTagIds}
    matchedCount={filteredTasks.length}
    onToggleTag={toggleTag}
    onClearTags={() => (selectedTagIds = [])}
  />

  {#if hierarchy.loose.length === 0 && hierarchy.groups.length === 0}
    <div class="empty-state" data-testid="anytime-empty">
      {selectedTagIds.length > 0
        ? 'No active tasks match the selected tags.'
        : 'No active tasks in Anytime.'}
    </div>
  {:else}
    {#if hierarchy.loose.length > 0}
      <ul class="spine-list" data-testid="anytime-loose-list">
        {#each hierarchy.loose as task (task.id)}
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
            />
          {/if}
        {/each}
      </ul>
    {/if}

    {#each hierarchy.groups as group (`${group.kind}:${group.id}`)}
      <div class="group-section" data-testid={`anytime-group-${group.kind}-${group.id}`}>
        <div class="group-head">
          <button
            type="button"
            class="group-link"
            onclick={() =>
              group.kind === 'project'
                ? onOpenProject?.(group.id)
                : onOpenArea?.(group.id)}
          >
            {#if group.kind === 'project'}
              <ProgressPie value={group.progress ?? 0} size={15.5} />
            {:else}
              <Icon name="folder" size={15.5} />
            {/if}
            <span>{group.title}</span>
          </button>
          {#if group.areaName}
            <span class="group-area">{group.areaName}</span>
          {/if}
        </div>

        <ul class="spine-list">
          {#each group.tasks as task (task.id)}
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
              />
            {/if}
          {/each}
        </ul>
      </div>
    {/each}
  {/if}

  {#if onCreateInlineTask}
    <div class="inline-create-slot">
      {#if isInlineCreateOpen}
        <InlineTaskComposer
          open={true}
          placeholder="New Anytime to-do…"
          ariaLabel="New Anytime to-do"
          testId="anytime-inline-composer"
          onCreate={onCreateInlineTask}
          onClose={closeInlineCreate}
        />
      {:else}
        <button
          type="button"
          class="inline-create-trigger"
          data-testid="anytime-inline-create-btn"
          onclick={openInlineCreate}
        >
          <Icon name="plus" size={14} />
          <span>New To-Do</span>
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

  .anytime-tone {
    color: var(--teal);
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

  .group-section {
    margin-top: 20px;
  }

  .group-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding-bottom: 6px;
    margin-bottom: 4px;
    border-bottom: 1px solid var(--line);
  }

  .group-link {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    padding: 2px 6px;
    margin-left: -6px;
    font-size: 14px;
    font-weight: 650;
    color: var(--ink);
  }

  .group-link:hover {
    color: var(--accent);
    background: transparent;
  }

  .group-area {
    font-size: 11.5px;
    color: var(--muted-faint);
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
