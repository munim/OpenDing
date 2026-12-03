<script lang="ts">
  import { registerVisibleTaskSections } from '../../lib/workspace/visibleTaskRows.svelte';
  import type { Snippet } from 'svelte';
  import type { Area, Project, Task, UserTaskPlan } from '../../lib/engine/client';
  import Icon from '../../lib/icons/Icon.svelte';
  import ProgressPie from '../../lib/ui/ProgressPie.svelte';
  import {
    buildPlanMap,
    collectScopeTags,
    computeProjectProgress,
    getEffectiveTagIds,
    getTaskAreaId,
    getTaskProjectId,
    groupTasksByHierarchy,
    isProjectSomeday,
    isTaskInSomeday,
    isTaskOverdue,
    matchesAllTags,
    type TagEntity,
    type TaskRowContext,
  } from './model';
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
    onToggleComplete,
    onSelectTag,
    onOpenProject,
    onOpenArea,
    taskRow,
  }: Props = $props();

  let selectedTagIds = $state<string[]>([]);

  const planByTask = $derived(buildPlanMap(plans, userId));
  const projectById = $derived(new Map(projects.map((p) => [p.id, p])));
  const areaById = $derived(new Map(areas.map((a) => [a.id, a])));
  const tagById = $derived(new Map(tags.map((t) => [t.id, t])));

  const somedayProjects = $derived(projects.filter(isProjectSomeday));
  const somedayScope = $derived(
    tasks.filter((task) => isTaskInSomeday(task, planByTask.get(task.id))),
  );
  const availableTags = $derived(
    collectScopeTags(somedayScope, tags, projectById, areaById),
  );
  const filteredTasks = $derived(
    somedayScope.filter((task) => matchesAllTags(task, selectedTagIds, projectById, areaById)),
  );
  const hierarchy = $derived(
    groupTasksByHierarchy(filteredTasks, areas, projects, tasks),
  );
  registerVisibleTaskSections(() => [hierarchy.loose, ...hierarchy.groups.map((group) => group.tasks)]);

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
      isOverdue: isTaskOverdue(task, plan, todayIso),
      isToday: false,
      todayIso,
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

<section class="view-root" data-testid="someday-view" aria-label="Someday">
  <header class="page-head">
    <div class="title-row">
      <h1>
        <span class="head-ico">
          <Icon name="archive-box" size={22} />
        </span>
        <span>Someday</span>
      </h1>
    </div>
    <p class="head-sub">Ideas and deferred work held softly for later.</p>
  </header>

  <TagFilterBar
    {availableTags}
    {selectedTagIds}
    matchedCount={filteredTasks.length}
    onToggleTag={toggleTag}
    onClearTags={() => (selectedTagIds = [])}
  />

  {#if somedayProjects.length > 0}
    <div class="sec-head">
      <h2>Someday Projects</h2>
    </div>
    <div class="project-grid" data-testid="someday-projects-grid">
      {#each somedayProjects as project (project.id)}
        {@const prog = computeProjectProgress(project.id, tasks)}
        <button
          type="button"
          class="project-card"
          onclick={() => onOpenProject?.(project.id)}
        >
          <ProgressPie value={prog.ratio} size={17} />
          <div class="project-card-body">
            <span class="project-card-title">{project.title}</span>
            <span class="project-card-meta">
              {prog.open} open{project.area_id && areaById.get(project.area_id)
                ? ` · ${areaById.get(project.area_id)?.name}`
                : ''}
            </span>
          </div>
        </button>
      {/each}
    </div>
  {/if}

  {#if hierarchy.loose.length === 0 && hierarchy.groups.length === 0 && somedayProjects.length === 0}
    <div class="empty-state" data-testid="someday-empty">
      Nothing parked in Someday yet.
    </div>
  {:else}
    {#if hierarchy.loose.length > 0}
      <ul class="spine-list">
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
      <div class="group-section">
        <div class="sec-head">
          <button
            type="button"
            class="group-link"
            onclick={() =>
              group.kind === 'project'
                ? onOpenProject?.(group.id)
                : onOpenArea?.(group.id)}
          >
            {#if group.kind === 'project'}
              <ProgressPie value={group.progress ?? 0} size={15} />
            {:else}
              <Icon name="folder" size={15} />
            {/if}
            <span>{group.title}</span>
          </button>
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
</section>

<style>
  .head-ico {
    display: inline-flex;
    align-items: center;
    color: var(--muted);
  }

  .sec-head {
    margin: 20px 0 8px;
    padding-bottom: 6px;
    border-bottom: 1px solid var(--line);
    display: flex;
    align-items: center;
    justify-content: space-between;
  }

  .sec-head h2 {
    margin: 0;
    font-size: 13.5px;
    font-weight: 650;
    color: var(--ink);
  }

  .project-grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(210px, 1fr));
    gap: 8px;
    margin-bottom: 12px;
  }

  .project-card {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 10px 12px;
    border-radius: 10px;
    background: var(--card);
    border: 1px solid var(--line);
    text-align: left;
  }

  .project-card:hover {
    border-color: var(--card-border);
    background: var(--row-hover);
  }

  .project-card-body {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }

  .project-card-title {
    font-size: 13.5px;
    font-weight: 600;
    color: var(--ink);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .project-card-meta {
    font-size: 11.5px;
    color: var(--muted);
  }

  .group-section {
    margin-top: 16px;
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
