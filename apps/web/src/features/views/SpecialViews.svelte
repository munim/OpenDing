<script lang="ts">
  import { registerVisibleTaskSections } from '../../lib/workspace/visibleTaskRows.svelte';
  import type { Snippet } from 'svelte';
  import type { Area, Project, Task, UserTaskPlan } from '../../lib/engine/client';
  import Icon from '../../lib/icons/Icon.svelte';
  import ProgressPie from '../../lib/ui/ProgressPie.svelte';
  import {
    buildArchivedHeadingIdSet,
    buildPlanMap,
    computeProjectProgress,
    formatCadenceLabel,
    formatFullDate,
    getEffectiveTagIds,
    getTaskAreaId,
    getTaskHeadingId,
    getTaskProjectId,
    getTaskScheduledDate,
    isProjectActive,
    isProjectLogged,
    isProjectSomeday,
    isTaskInArchivedHeading,
    isTaskInToday,
    isTaskOpen,
    isTaskOverdue,
    offsetIsoDate,
    type HeadingEntity,
    type RepeatTemplateEntity,
    type TagEntity,
    type TaskRowContext,
  } from './model';
  import type { AppRoute } from './router.svelte';
  import TaskRow from './TaskRow.svelte';

  export type SpecialRoute = Extract<
    AppRoute,
    | { kind: 'tomorrow' }
    | { kind: 'deadlines' }
    | { kind: 'repeating' }
    | { kind: 'all-projects' }
    | { kind: 'logged-projects' }
    | { kind: 'global-tag' }
    | { kind: 'area' }
    | { kind: 'project' }
  >;

  interface Props {
    route: SpecialRoute;
    tasks: readonly Task[];
    plans: readonly UserTaskPlan[];
    projects: readonly Project[];
    areas: readonly Area[];
    tags: readonly TagEntity[];
    headings?: readonly HeadingEntity[];
    repeatTemplates?: readonly RepeatTemplateEntity[];
    todayIso: string;
    userId?: string;
    canGoBack?: boolean;
    onBack?: () => void;
    onToggleComplete?: (taskId: string) => void;
    onSelectTag?: (tagName: string) => void;
    onOpenProject?: (projectId: string) => void;
    onOpenArea?: (areaId: string) => void;
    taskRow?: Snippet<[TaskRowContext]>;
  }

  let {
    route,
    tasks,
    plans,
    projects,
    areas,
    tags,
    headings = [],
    repeatTemplates = [],
    todayIso,
    userId,
    canGoBack = false,
    onBack,
    onToggleComplete,
    onSelectTag,
    onOpenProject,
    onOpenArea,
    taskRow,
  }: Props = $props();

  let showProjectLater = $state(false);
  let showProjectLogged = $state(false);

  const planByTask = $derived(buildPlanMap(plans, userId));
  const projectById = $derived(new Map(projects.map((p) => [p.id, p])));
  const areaById = $derived(new Map(areas.map((a) => [a.id, a])));
  const tagById = $derived(new Map(tags.map((t) => [t.id, t])));
  const archivedHeadingIds = $derived(buildArchivedHeadingIdSet(headings));

  const tomorrowIso = $derived(offsetIsoDate(todayIso, 1));
  const openTasks = $derived(
    tasks.filter((t) => isTaskOpen(t) && !isTaskInArchivedHeading(t, archivedHeadingIds)),
  );

  const tomorrowTasks = $derived(
    openTasks.filter((t) => getTaskScheduledDate(planByTask.get(t.id)) === tomorrowIso),
  );

  const deadlineTasks = $derived(
    openTasks
      .filter((t) => t.deadline !== null)
      .sort((a, b) => (a.deadline ?? '').localeCompare(b.deadline ?? '')),
  );

  const repeatingTasks = $derived(
    openTasks.filter((t) => t.repeat_occurrence !== null),
  );

  const openProjects = $derived(
    projects.filter((p) => !p.trashed_at && !p.logged_at && p.lifecycle.status === 'open'),
  );

  const loggedProjects = $derived(projects.filter(isProjectLogged));

  const globalTagTasks = $derived.by(() => {
    if (route.kind !== 'global-tag') return [];
    const targetName = route.tag.toLowerCase();
    const matchingTagIds = new Set(
      tags.filter((t) => t.name.toLowerCase() === targetName).map((t) => t.id),
    );
    return openTasks.filter((task) => {
      const effective = getEffectiveTagIds(task, projectById, areaById);
      return effective.some((id) => matchingTagIds.has(id) || id.toLowerCase() === targetName);
    });
  });

  const activeArea = $derived(route.kind === 'area' ? areaById.get(route.id) : undefined);
  const activeProject = $derived(route.kind === 'project' ? projectById.get(route.id) : undefined);

  const areaActiveProjects = $derived(
    route.kind === 'area'
      ? projects.filter((p) => p.area_id === route.id && isProjectActive(p))
      : [],
  );
  const areaSomedayProjects = $derived(
    route.kind === 'area'
      ? projects.filter((p) => p.area_id === route.id && isProjectSomeday(p))
      : [],
  );
  const areaLooseTasks = $derived(
    route.kind === 'area'
      ? openTasks.filter((t) => getTaskAreaId(t) === route.id)
      : [],
  );

  const projectHeadings = $derived(
    route.kind === 'project'
      ? headings.filter((h) => h.project_id === route.id && h.archived_at === null)
      : [],
  );
  const projectAllOpen = $derived(
    route.kind === 'project'
      ? tasks.filter(
          (t) =>
            !t.trashed_at &&
            !t.logged_at &&
            getTaskProjectId(t) === route.id &&
            !isTaskInArchivedHeading(t, archivedHeadingIds),
        )
      : [],
  );
  const projectActiveNow = $derived(
    projectAllOpen.filter((t) => {
      const plan = planByTask.get(t.id);
      if (plan?.planning === 'someday') return false;
      const sched = getTaskScheduledDate(plan);
      return !sched || sched <= todayIso;
    }),
  );
  const projectLaterTasks = $derived(
    projectAllOpen.filter((t) => !projectActiveNow.includes(t)),
  );
  const projectLoggedTasks = $derived(
    route.kind === 'project'
      ? tasks.filter(
          (t) => !t.trashed_at && t.logged_at !== null && getTaskProjectId(t) === route.id,
        )
      : [],
  );
  const projectProgress = $derived(
    route.kind === 'project'
      ? computeProjectProgress(route.id, tasks, archivedHeadingIds)
      : { completed: 0, open: 0, total: 0, ratio: 0 },
  );

  const unheaded = $derived(projectActiveNow.filter((task) => !getTaskHeadingId(task)));
  const activeHeadingSections = $derived(projectHeadings.map((heading) => ({
    heading,
    tasks: projectActiveNow.filter((task) => getTaskHeadingId(task) === heading.id),
  })));

  registerVisibleTaskSections(() => {
    switch (route.kind) {
      case 'tomorrow': return [tomorrowTasks];
      case 'deadlines': return [deadlineTasks];
      case 'repeating': return [repeatingTasks];
      case 'global-tag': return [globalTagTasks];
      case 'area': return [areaLooseTasks];
      case 'project': return [
        unheaded,
        ...activeHeadingSections.map((section) => section.tasks),
        showProjectLater ? projectLaterTasks : [],
        showProjectLogged ? projectLoggedTasks : [],
      ];
      default: return [];
    }
  });

  function buildContext(task: Task, opts: { showProjectBadge?: boolean; showStartPrefix?: boolean; showStopDate?: boolean } = {}): TaskRowContext {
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
      isToday: isTaskInToday(task, plan, todayIso, archivedHeadingIds),
      todayIso,
      showProjectBadge: opts.showProjectBadge ?? true,
      showStartPrefix: opts.showStartPrefix ?? false,
      showStopDate: opts.showStopDate ?? false,
    };
  }
</script>

<section class="view-root" data-testid={`special-view-${route.kind}`}>
  {#if canGoBack && onBack && !['area', 'project'].includes(route.kind)}
    <div class="back-row">
      <button type="button" class="back-btn" data-testid="view-back-btn" onclick={onBack}>
        ← Back
      </button>
    </div>
  {/if}

  {#if route.kind === 'tomorrow'}
    <header class="page-head">
      <div class="title-row">
        <h1>
          <span class="head-ico sun-tone"><Icon name="sun" size={22} /></span>
          <span>Tomorrow</span>
        </h1>
        <span class="head-date">{formatFullDate(tomorrowIso)}</span>
      </div>
      <p class="head-sub">Tasks scheduled to start tomorrow.</p>
    </header>

    {#if tomorrowTasks.length === 0}
      <div class="empty-state">Nothing scheduled for tomorrow yet.</div>
    {:else}
      <ul class="spine-list">
        {#each tomorrowTasks as task (task.id)}
          {@const ctx = buildContext(task)}
          {#if taskRow}
            {@render taskRow(ctx)}
          {:else}
            <TaskRow context={ctx} {onToggleComplete} {onSelectTag} {onOpenProject} {onOpenArea} />
          {/if}
        {/each}
      </ul>
    {/if}

  {:else if route.kind === 'deadlines'}
    <header class="page-head">
      <div class="title-row">
        <h1>
          <span class="head-ico danger-tone"><Icon name="flag" size={22} /></span>
          <span>Deadlines</span>
        </h1>
      </div>
      <p class="head-sub">All open tasks with due dates, ordered chronologically.</p>
    </header>

    {#if deadlineTasks.length === 0}
      <div class="empty-state">No upcoming deadlines.</div>
    {:else}
      <ul class="spine-list">
        {#each deadlineTasks as task (task.id)}
          {@const ctx = buildContext(task)}
          {#if taskRow}
            {@render taskRow(ctx)}
          {:else}
            <TaskRow context={ctx} {onToggleComplete} {onSelectTag} {onOpenProject} {onOpenArea} />
          {/if}
        {/each}
      </ul>
    {/if}

  {:else if route.kind === 'repeating'}
    <header class="page-head">
      <div class="title-row">
        <h1>
          <span class="head-ico accent-tone"><Icon name="repeat" size={22} /></span>
          <span>Repeating</span>
        </h1>
      </div>
      <p class="head-sub">Active repeating schedules and current occurrences.</p>
    </header>

    {#if repeatTemplates.length > 0}
      <div class="sec-head">
        <h2>Repeat Rules ({repeatTemplates.length})</h2>
      </div>
      <div class="repeat-list" data-testid="repeating-templates-list">
        {#each repeatTemplates as tpl (tpl.id)}
          <div class="repeat-row">
            <Icon name="repeat" size={14} />
            <span class="repeat-title">{tpl.title}</span>
            <span class="repeat-meta">
              {formatCadenceLabel(tpl.cadence)}{tpl.paused ? ' · Paused' : ''}
            </span>
          </div>
        {/each}
      </div>
    {/if}

    {#if repeatingTasks.length > 0}
      <div class="sec-head">
        <h2>Active Occurrences ({repeatingTasks.length})</h2>
      </div>
      <ul class="spine-list">
        {#each repeatingTasks as task (task.id)}
          {@const ctx = buildContext(task)}
          {#if taskRow}
            {@render taskRow(ctx)}
          {:else}
            <TaskRow context={ctx} {onToggleComplete} {onSelectTag} {onOpenProject} {onOpenArea} />
          {/if}
        {/each}
      </ul>
    {:else if repeatTemplates.length === 0}
      <div class="empty-state">No repeating tasks configured.</div>
    {/if}

  {:else if route.kind === 'all-projects'}
    <header class="page-head">
      <div class="title-row">
        <h1>
          <span class="head-ico accent-tone"><Icon name="layers" size={22} /></span>
          <span>All Projects</span>
        </h1>
      </div>
      <p class="head-sub">{openProjects.length} open {openProjects.length === 1 ? 'project' : 'projects'} across all areas.</p>
    </header>

    {#if openProjects.length === 0}
      <div class="empty-state">No open projects yet.</div>
    {:else}
      <div class="project-grid" data-testid="all-projects-grid">
        {#each openProjects as project (project.id)}
          {@const prog = computeProjectProgress(project.id, tasks, archivedHeadingIds)}
          <button
            type="button"
            class="project-card"
            onclick={() => onOpenProject?.(project.id)}
          >
            <ProgressPie value={prog.ratio} size={18} />
            <div class="project-card-body">
              <span class="project-card-title">{project.title}</span>
              <span class="project-card-meta">
                {prog.open} open · {Math.round(prog.ratio * 100)}%
                {#if project.area_id && areaById.get(project.area_id)}
                  · {areaById.get(project.area_id)?.name}
                {/if}
              </span>
            </div>
          </button>
        {/each}
      </div>
    {/if}

  {:else if route.kind === 'logged-projects'}
    <header class="page-head">
      <div class="title-row">
        <h1>
          <span class="head-ico mint-tone"><Icon name="check-circle" size={22} /></span>
          <span>Logged Projects</span>
        </h1>
      </div>
      <p class="head-sub">Completed and archived projects.</p>
    </header>

    {#if loggedProjects.length === 0}
      <div class="empty-state">No logged projects yet.</div>
    {:else}
      <div class="project-grid" data-testid="logged-projects-grid">
        {#each loggedProjects as project (project.id)}
          {@const prog = computeProjectProgress(project.id, tasks, archivedHeadingIds)}
          <button
            type="button"
            class="project-card"
            onclick={() => onOpenProject?.(project.id)}
          >
            <ProgressPie value={1} size={18} />
            <div class="project-card-body">
              <span class="project-card-title">{project.title}</span>
              <span class="project-card-meta">
                {prog.completed} completed
                {#if project.area_id && areaById.get(project.area_id)}
                  · {areaById.get(project.area_id)?.name}
                {/if}
              </span>
            </div>
          </button>
        {/each}
      </div>
    {/if}

  {:else if route.kind === 'global-tag'}
    <header class="page-head">
      <div class="title-row">
        <h1>
          <span class="head-ico teal-tone"><Icon name="tag" size={22} /></span>
          <span>#{route.tag}</span>
        </h1>
      </div>
      <p class="head-sub">Global Tag View across Inbox, Today, Upcoming, Projects, and Someday.</p>
    </header>

    {#if globalTagTasks.length === 0}
      <div class="empty-state">No open tasks tagged #{route.tag}.</div>
    {:else}
      <ul class="spine-list" data-testid="global-tag-list">
        {#each globalTagTasks as task (task.id)}
          {@const ctx = buildContext(task)}
          {#if taskRow}
            {@render taskRow(ctx)}
          {:else}
            <TaskRow context={ctx} {onToggleComplete} {onSelectTag} {onOpenProject} {onOpenArea} />
          {/if}
        {/each}
      </ul>
    {/if}

  {:else if route.kind === 'area'}
    <header class="page-head">
      <div class="title-row">
        <h1>
          <span class="head-ico"><Icon name="folder" size={22} /></span>
          <span>{activeArea?.name ?? 'Area'}</span>
        </h1>
      </div>
      <p class="head-sub">Ongoing area of responsibility.</p>
    </header>

    <div class="sec-head">
      <h2>Active Projects ({areaActiveProjects.length})</h2>
    </div>
    {#if areaActiveProjects.length > 0}
      <div class="project-grid" data-testid="area-projects-grid">
        {#each areaActiveProjects as project (project.id)}
          {@const prog = computeProjectProgress(project.id, tasks, archivedHeadingIds)}
          <button
            type="button"
            class="project-card"
            onclick={() => onOpenProject?.(project.id)}
          >
            <ProgressPie value={prog.ratio} size={17} />
            <div class="project-card-body">
              <span class="project-card-title">{project.title}</span>
              <span class="project-card-meta">{prog.open} open</span>
            </div>
          </button>
        {/each}
      </div>
    {:else}
      <div class="empty-state">No active projects in this area yet.</div>
    {/if}

    <div class="sec-head">
      <h2>Area To-Dos ({areaLooseTasks.length})</h2>
    </div>
    {#if areaLooseTasks.length === 0}
      <div class="empty-state">No standalone to-dos in this area.</div>
    {:else}
      <ul class="spine-list">
        {#each areaLooseTasks as task (task.id)}
          {@const ctx = buildContext(task, { showProjectBadge: false })}
          {#if taskRow}
            {@render taskRow(ctx)}
          {:else}
            <TaskRow context={ctx} {onToggleComplete} {onSelectTag} {onOpenProject} {onOpenArea} />
          {/if}
        {/each}
      </ul>
    {/if}

    {#if areaSomedayProjects.length > 0}
      <div class="sec-head">
        <h2>Someday Projects ({areaSomedayProjects.length})</h2>
      </div>
      <div class="project-grid">
        {#each areaSomedayProjects as project (project.id)}
          {@const prog = computeProjectProgress(project.id, tasks, archivedHeadingIds)}
          <button
            type="button"
            class="project-card"
            onclick={() => onOpenProject?.(project.id)}
          >
            <ProgressPie value={prog.ratio} size={17} />
            <div class="project-card-body">
              <span class="project-card-title">{project.title}</span>
              <span class="project-card-meta">Someday</span>
            </div>
          </button>
        {/each}
      </div>
    {/if}

  {:else if route.kind === 'project'}
    <header class="page-head">
      <div class="title-row">
        <h1>
          <ProgressPie value={projectProgress.ratio} size={22} />
          <span>{activeProject?.title ?? 'Project'}</span>
        </h1>
      </div>
      {#if activeProject?.area_id && areaById.get(activeProject.area_id)}
        <p class="head-sub">{areaById.get(activeProject.area_id)?.name}</p>
      {:else if activeProject?.notes}
        <p class="head-sub">{activeProject.notes}</p>
      {/if}
    </header>

    {#if unheaded.length > 0}
      <ul class="spine-list">
        {#each unheaded as task (task.id)}
          {@const ctx = buildContext(task, { showProjectBadge: false })}
          {#if taskRow}
            {@render taskRow(ctx)}
          {:else}
            <TaskRow context={ctx} {onToggleComplete} {onSelectTag} {onOpenProject} {onOpenArea} />
          {/if}
        {/each}
      </ul>
    {:else if projectHeadings.length === 0}
      <div class="empty-state">No active tasks in this project yet.</div>
    {/if}

    {#each activeHeadingSections as { heading, tasks: hTasks } (heading.id)}
      <div class="sec-head">
        <h2 class="project-heading">{heading.title}</h2>
      </div>
      {#if hTasks.length === 0}
        <p class="quiet-hint">No active tasks under this heading.</p>
      {:else}
        <ul class="spine-list">
          {#each hTasks as task (task.id)}
            {@const ctx = buildContext(task, { showProjectBadge: false })}
            {#if taskRow}
              {@render taskRow(ctx)}
            {:else}
              <TaskRow context={ctx} {onToggleComplete} {onSelectTag} {onOpenProject} {onOpenArea} />
            {/if}
          {/each}
        </ul>
      {/if}
    {/each}

    {#if projectLaterTasks.length > 0}
      <div class="disclosure-wrap">
        <button
          type="button"
          class="disclosure-btn"
          onclick={() => (showProjectLater = !showProjectLater)}
        >
          {showProjectLater
            ? '▾ Hide scheduled / someday'
            : `▸ Show ${projectLaterTasks.length} scheduled / someday`}
        </button>
        {#if showProjectLater}
          <ul class="spine-list">
            {#each projectLaterTasks as task (task.id)}
              {@const ctx = buildContext(task, { showProjectBadge: false, showStartPrefix: true })}
              {#if taskRow}
                {@render taskRow(ctx)}
              {:else}
                <TaskRow context={ctx} {onToggleComplete} {onSelectTag} {onOpenProject} {onOpenArea} />
              {/if}
            {/each}
          </ul>
        {/if}
      </div>
    {/if}

    {#if projectLoggedTasks.length > 0}
      <div class="disclosure-wrap">
        <button
          type="button"
          class="disclosure-btn"
          onclick={() => (showProjectLogged = !showProjectLogged)}
        >
          {showProjectLogged
            ? '▾ Hide logged items'
            : `▸ Show ${projectLoggedTasks.length} logged`}
        </button>
        {#if showProjectLogged}
          <ul class="spine-list">
            {#each projectLoggedTasks as task (task.id)}
              {@const ctx = buildContext(task, { showProjectBadge: false, showStopDate: true })}
              {#if taskRow}
                {@render taskRow(ctx)}
              {:else}
                <TaskRow context={ctx} {onToggleComplete} {onSelectTag} {onOpenProject} {onOpenArea} />
              {/if}
            {/each}
          </ul>
        {/if}
      </div>
    {/if}
  {/if}
</section>

<style>
  .back-row {
    margin-bottom: 10px;
  }

  .back-btn {
    font-size: 12.5px;
    font-weight: 560;
    color: var(--muted);
    padding: 4px 9px;
  }

  .back-btn:hover {
    color: var(--ink);
  }

  .head-ico {
    display: inline-flex;
    align-items: center;
    color: var(--muted);
  }

  .sun-tone {
    color: var(--sun);
  }

  .danger-tone {
    color: var(--danger);
  }

  .accent-tone {
    color: var(--accent);
  }

  .mint-tone {
    color: var(--mint);
  }

  .teal-tone {
    color: var(--teal);
  }

  .head-date {
    font-size: 14px;
    font-weight: 480;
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
    font-size: 14px;
    font-weight: 650;
    color: var(--ink);
  }

  .sec-head h2.project-heading {
    color: var(--accent);
  }

  .project-grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(210px, 1fr));
    gap: 8px;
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

  .repeat-list {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .repeat-row {
    display: flex;
    align-items: center;
    gap: 9px;
    padding: 8px 11px;
    border-radius: 9px;
    background: var(--card);
    border: 1px solid var(--line);
    font-size: 13.5px;
    color: var(--ink-soft);
  }

  .repeat-title {
    font-weight: 540;
    color: var(--ink);
  }

  .repeat-meta {
    margin-left: auto;
    font-size: 12px;
    color: var(--muted);
  }

  .disclosure-wrap {
    margin-top: 14px;
  }

  .disclosure-btn {
    font-size: 12.5px;
    font-weight: 560;
    color: var(--muted);
    padding: 4px 8px;
  }

  .disclosure-btn:hover {
    color: var(--ink);
  }

  .quiet-hint {
    font-size: 12.5px;
    color: var(--muted);
    margin: 4px 0 8px;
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
