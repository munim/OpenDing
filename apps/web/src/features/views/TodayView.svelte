<script lang="ts">
  import { registerVisibleTaskSections } from '../../lib/workspace/visibleTaskRows.svelte';
  import type { Snippet } from 'svelte';
  import type { Area, PlanningBucket, Project, Task, UserTaskPlan } from '../../lib/engine/client';
  import Icon from '../../lib/icons/Icon.svelte';
  import FloatingSurface from '../../lib/ui/FloatingSurface.svelte';
  import {
    overdueStyle as overdueStyleStore,
    type OverdueStyle,
  } from '../../lib/ui/overdueStyle.svelte';
  import ProgressPie from '../../lib/ui/ProgressPie.svelte';
  import {
    finishTaskDrag,
    hasTaskDragPayload,
    onTaskDragCleanup,
    parseTransferTaskIds,
  } from '../dnd';
  import {
    buildPlanMap,
    collectScopeTags,
    computeTaskOverdueState,
    formatEffort,
    formatFullDate,
    formatShortDate,
    formatTimestampDate,
    formatWeekdayShort,
    getEffectiveTagIds,
    getNextMondayIso,
    getTaskAreaId,
    getTaskProjectId,
    groupTasksByHierarchy,
    isTaskClosed,
    isTaskEvening,
    isTaskInToday,
    isTaskOverdue,
    isTaskUnloggedClosed,
    matchesAllTags,
    offsetIsoDate,
    type CalendarEvent,
    type LogMode,
    type TagEntity,
    type TaskRowContext,
  } from './model';
  import TagFilterBar from './TagFilterBar.svelte';
  import TaskRow from './TaskRow.svelte';
  import ThisEveningSection from './ThisEveningSection.svelte';

  const CARRIED_OVER_COLLAPSED_KEY = 'opending-today-carried-over-collapsed';

  function readCarriedOverCollapsed(): boolean {
    if (typeof window === 'undefined') return false;
    try {
      return window.sessionStorage.getItem(CARRIED_OVER_COLLAPSED_KEY) === 'true';
    } catch {
      return false;
    }
  }

  interface Props {
    tasks: readonly Task[];
    plans: readonly UserTaskPlan[];
    projects: readonly Project[];
    areas: readonly Area[];
    tags: readonly TagEntity[];
    todayIso: string;
    userId?: string;
    overdueStyle?: OverdueStyle;
    groupByProject?: boolean;
    logMode?: LogMode;
    calendarVisible?: boolean;
    calendarEvents?: readonly CalendarEvent[];
    onToggleGroupByProject?: () => void;
    onToggleLogMode?: () => void;
    onToggleCalendar?: () => void;
    onToggleComplete?: (taskId: string) => void;
    onMoveToEvening?: (taskId: string) => void | Promise<void>;
    onMoveToDaytime?: (taskId: string) => void | Promise<void>;
    onCreateEveningTask?: (title: string) => Promise<boolean | void> | boolean | void;
    onLogCompleted?: (taskIds: string[]) => void | Promise<void>;
    onRescheduleCarriedOver?: (
      taskIds: string[],
      planning: PlanningBucket,
      targetLabel: string,
    ) => void | Promise<void>;
    onDropDaytime?: (taskIds: string[]) => void;
    onDropEvening?: (taskIds: string[]) => void;
    onSelectTag?: (tagName: string) => void;
    onOpenProject?: (projectId: string) => void;
    onOpenArea?: (areaId: string) => void;
    calendarSlot?: Snippet<[{ todayIso: string; visible: boolean }]>;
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
    overdueStyle: overdueStyleProp,
    groupByProject = $bindable(false),
    logMode = $bindable<LogMode>('immediate'),
    calendarVisible = $bindable(true),
    calendarEvents = [],
    onToggleGroupByProject,
    onToggleLogMode,
    onToggleCalendar,
    onToggleComplete,
    onMoveToEvening,
    onMoveToDaytime,
    onCreateEveningTask,
    onLogCompleted,
    onRescheduleCarriedOver,
    onDropDaytime,
    onDropEvening,
    onSelectTag,
    onOpenProject,
    onOpenArea,
    calendarSlot,
    taskRow,
  }: Props = $props();

  let selectedTagIds = $state<string[]>([]);
  let daytimeDragHover = $state(false);
  let carriedOverCollapsed = $state<boolean>(readCarriedOverCollapsed());
  let rescheduleOpen = $state(false);
  let rescheduleAnchor = $state<HTMLButtonElement | null>(null);
  let pickDateOpen = $state(false);
  let customDateIso = $state('');

  const planByTask = $derived(buildPlanMap(plans, userId));
  const projectById = $derived(new Map(projects.map((p) => [p.id, p])));
  const areaById = $derived(new Map(areas.map((a) => [a.id, a])));
  const tagById = $derived(new Map(tags.map((t) => [t.id, t])));

  const todayAll = $derived(
    tasks.filter((task) => isTaskInToday(task, planByTask.get(task.id), todayIso)),
  );

  const openToday = $derived(todayAll.filter((t) => !isTaskClosed(t)));
  const completedTodayCount = $derived(
    tasks.filter((t) => {
      if (t.trashed_at) return false;
      if (t.lifecycle.status !== 'completed') return false;
      return formatTimestampDate(t.lifecycle.at) === todayIso;
    }).length,
  );
  const totalTodayCount = $derived(openToday.length + completedTodayCount);
  const plannedMinutes = $derived(
    openToday.reduce((sum, task) => sum + (task.effort_minutes ?? 0), 0),
  );
  const plannedEffortLabel = $derived(formatEffort(plannedMinutes));

  const unloggedClosed = $derived(tasks.filter(isTaskUnloggedClosed));

  const availableTags = $derived(
    collectScopeTags(todayAll, tags, projectById, areaById),
  );

  const filteredToday = $derived(
    todayAll.filter((task) => matchesAllTags(task, selectedTagIds, projectById, areaById)),
  );

  const activeOverdueStyle = $derived(overdueStyleProp ?? overdueStyleStore.style);

  const daytimeTasks = $derived(
    filteredToday.filter((task) => !isTaskEvening(task, planByTask.get(task.id), todayIso)),
  );
  const eveningTasks = $derived(
    filteredToday.filter((task) => isTaskEvening(task, planByTask.get(task.id), todayIso)),
  );
  const openDaytimeTasks = $derived(daytimeTasks.filter((t) => !isTaskClosed(t)));

  const carriedOverTasks = $derived(
    activeOverdueStyle === 'section'
      ? daytimeTasks.filter(
          (task) =>
            computeTaskOverdueState(task, planByTask.get(task.id), todayIso).carriedOver !== null,
        )
      : [],
  );
  const showCarriedOverSection = $derived(
    activeOverdueStyle === 'section' && carriedOverTasks.length > 0,
  );
  const carriedOverIdSet = $derived(new Set(carriedOverTasks.map((t) => t.id)));
  const todayOnlyTasks = $derived(
    showCarriedOverSection
      ? daytimeTasks.filter((task) => !carriedOverIdSet.has(task.id))
      : daytimeTasks,
  );

  const groupedDaytime = $derived(
    groupTasksByHierarchy(todayOnlyTasks, areas, projects, tasks),
  );
  const visibleCarriedOver = $derived(showCarriedOverSection && !carriedOverCollapsed);
  registerVisibleTaskSections(() => [
    visibleCarriedOver ? carriedOverTasks : [],
    ...(groupByProject
      ? [groupedDaytime.loose, ...groupedDaytime.groups.map((group) => group.tasks)]
      : [todayOnlyTasks]),
    eveningTasks,
  ]);

  const tomorrowIso = $derived(offsetIsoDate(todayIso, 1));
  const nextMondayIso = $derived(getNextMondayIso(todayIso));
  const nextWeekHint = $derived(
    `${formatWeekdayShort(nextMondayIso)}, ${formatShortDate(nextMondayIso)}`,
  );
  const isCustomDateValid = $derived(/^\d{4}-\d{2}-\d{2}$/.test(customDateIso.trim()));

  const todayEvents = $derived(calendarEvents.filter((ev) => ev.dayOffset === 0));

  function buildContext(task: Task, showProjectBadge = true): TaskRowContext {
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
      isToday: true,
      todayIso,
      showProjectBadge,
    };
  }

  const eveningContexts = $derived(eveningTasks.map((t) => buildContext(t, true)));

  function toggleTag(tagId: string): void {
    if (selectedTagIds.includes(tagId)) {
      selectedTagIds = selectedTagIds.filter((id) => id !== tagId);
    } else {
      selectedTagIds = [...selectedTagIds, tagId];
    }
  }

  function handleGroupToggle(): void {
    if (onToggleGroupByProject) {
      onToggleGroupByProject();
    } else {
      groupByProject = !groupByProject;
    }
  }

  function handleLogModeToggle(): void {
    if (onToggleLogMode) {
      onToggleLogMode();
    } else {
      logMode = logMode === 'manual' ? 'immediate' : 'manual';
    }
  }

  function handleCalendarToggle(): void {
    if (onToggleCalendar) {
      onToggleCalendar();
    } else {
      calendarVisible = !calendarVisible;
    }
  }

  $effect(() =>
    onTaskDragCleanup(() => {
      daytimeDragHover = false;
    }),
  );

  $effect(() => {
    if (!showCarriedOverSection && rescheduleOpen) {
      rescheduleOpen = false;
      pickDateOpen = false;
    }
  });

  function toggleCarriedOverCollapsed(): void {
    carriedOverCollapsed = !carriedOverCollapsed;
    if (typeof window !== 'undefined') {
      try {
        window.sessionStorage.setItem(
          CARRIED_OVER_COLLAPSED_KEY,
          carriedOverCollapsed ? 'true' : 'false',
        );
      } catch {
        // Ignore storage errors in restricted environments
      }
    }
  }

  function closeRescheduleMenu(): void {
    rescheduleOpen = false;
    pickDateOpen = false;
  }

  function toggleRescheduleMenu(): void {
    if (rescheduleOpen) {
      closeRescheduleMenu();
      return;
    }
    customDateIso = tomorrowIso;
    pickDateOpen = false;
    rescheduleOpen = true;
  }

  function applyBulkReschedule(planning: PlanningBucket, targetLabel: string): void {
    const ids = carriedOverTasks.map((task) => task.id);
    closeRescheduleMenu();
    if (ids.length === 0) return;
    void onRescheduleCarriedOver?.(ids, planning, targetLabel);
  }

  function handleCustomDateSubmit(event: SubmitEvent): void {
    event.preventDefault();
    const trimmed = customDateIso.trim();
    if (!/^\d{4}-\d{2}-\d{2}$/.test(trimmed)) return;
    applyBulkReschedule({ scheduled: trimmed }, formatShortDate(trimmed));
  }

  function handleDaytimeDragOver(event: DragEvent): void {
    if (!onDropDaytime || !hasTaskDragPayload(event.dataTransfer)) return;
    event.preventDefault();
    if (event.dataTransfer) {
      event.dataTransfer.dropEffect = 'move';
    }
    daytimeDragHover = true;
  }

  function handleDaytimeDragLeave(event: DragEvent): void {
    const current = event.currentTarget as HTMLElement | null;
    const related = event.relatedTarget as Node | null;
    if (current && related && current.contains(related)) return;
    daytimeDragHover = false;
  }

  function handleDaytimeDrop(event: DragEvent): void {
    if (!onDropDaytime || !hasTaskDragPayload(event.dataTransfer)) return;
    event.preventDefault();
    daytimeDragHover = false;
    const ids = parseTransferTaskIds(event.dataTransfer);
    finishTaskDrag();
    if (ids.length > 0) {
      onDropDaytime(ids);
    }
  }
</script>

<svelte:window ondragend={() => (daytimeDragHover = false)} />

<section class="view-root" data-testid="today-view" aria-label="Today">
  <header class="page-head">
    <div class="title-row">
      <h1>
        <span class="head-ico today-tone">
          <Icon name="star" size={22} />
        </span>
        <span>Today</span>
      </h1>
      <span class="head-date" data-testid="today-formatted-date">{formatFullDate(todayIso)}</span>
    </div>

    <div class="today-status-strip" data-testid="today-status-strip">
      <span class="status-metrics">
        <strong>{completedTodayCount}/{totalTodayCount}</strong> done ·
        <strong>{openToday.length}</strong> left
        {#if plannedEffortLabel}
          · <span class="effort-total">~{plannedEffortLabel} planned</span>
        {/if}
      </span>

      <div class="status-toggles">
        <button
          type="button"
          class="quiet-toggle"
          class:active={groupByProject}
          data-testid="today-group-toggle"
          aria-pressed={groupByProject}
          onclick={handleGroupToggle}
        >
          {groupByProject ? 'Flat order' : 'Group by project'}
        </button>

        <button
          type="button"
          class="quiet-toggle"
          data-testid="today-log-mode-toggle"
          title="Toggle Manual vs Immediate completion logging"
          onclick={handleLogModeToggle}
        >
          {logMode === 'manual' ? 'Log: Manual' : 'Log: Immediate'}
        </button>

        <button
          type="button"
          class="quiet-toggle"
          data-testid="today-cal-toggle"
          aria-pressed={calendarVisible}
          onclick={handleCalendarToggle}
        >
          {calendarVisible ? 'Hide cal' : 'Show cal'}
        </button>
      </div>
    </div>
  </header>

  <TagFilterBar
    {availableTags}
    {selectedTagIds}
    matchedCount={filteredToday.length}
    onToggleTag={toggleTag}
    onClearTags={() => (selectedTagIds = [])}
  />

  {#if unloggedClosed.length > 0}
    <div class="manual-log-bar" data-testid="manual-log-sweep-bar" role="region" aria-label="Unlogged completed tasks">
      <span class="log-bar-copy">
        <strong>{unloggedClosed.length}</strong> completed in place · stays visible until logged
      </span>
      <button
        type="button"
        class="log-sweep-btn"
        data-testid="log-completed-btn"
        onclick={() => void onLogCompleted?.(unloggedClosed.map((t) => t.id))}
      >
        <Icon name="check-circle" size={13.5} />
        <span>Log Completed ({unloggedClosed.length}) · ⇧⌘Y</span>
      </button>
    </div>
  {/if}

  {#if calendarVisible}
    <div class="calendar-slot" data-testid="calendar-agenda-slot">
      {#if calendarSlot}
        {@render calendarSlot({ todayIso, visible: calendarVisible })}
      {:else if todayEvents.length > 0}
        {#each todayEvents as ev (ev.id)}
          <div class="cal-strip" data-testid={`cal-event-${ev.id}`}>
            <div class="cal-left">
              <span class="cal-time">{ev.time}</span>
              <span class="cal-title">{ev.title}</span>
            </div>
            <span class="cal-note">{ev.calendar ?? 'Agenda'}</span>
          </div>
        {/each}
      {/if}
    </div>
  {/if}

  {#if showCarriedOverSection}
    <div
      class="carried-over-section"
      data-testid="carried-over-section"
      data-drop-carried-over="1"
      role="region"
      aria-label="Carried over tasks"
    >
      <div class="carried-over-head">
        <button
          type="button"
          class="carried-over-toggle"
          data-testid="carried-over-toggle"
          aria-expanded={!carriedOverCollapsed}
          onclick={toggleCarriedOverCollapsed}
        >
          <svg
            class="disclosure-chevron"
            class:is-open={!carriedOverCollapsed}
            width="12"
            height="12"
            viewBox="0 0 12 12"
            fill="none"
            stroke="currentColor"
            stroke-width="1.6"
            stroke-linecap="round"
            stroke-linejoin="round"
            aria-hidden="true"
          >
            <path d="m4.5 2.5 3.5 3.5-3.5 3.5" />
          </svg>
          <span>Carried over ({carriedOverTasks.length})</span>
        </button>

        <button
          bind:this={rescheduleAnchor}
          type="button"
          class="reschedule-trigger"
          data-testid="carried-over-reschedule-btn"
          aria-haspopup="menu"
          aria-expanded={rescheduleOpen}
          onclick={toggleRescheduleMenu}
        >
          <span>Reschedule</span>
          <svg
            class="reschedule-chevron"
            width="11"
            height="11"
            viewBox="0 0 12 12"
            fill="none"
            stroke="currentColor"
            stroke-width="1.6"
            stroke-linecap="round"
            stroke-linejoin="round"
            aria-hidden="true"
          >
            <path d="m3 4.5 3 3 3-3" />
          </svg>
        </button>
      </div>

      {#if visibleCarriedOver}
        <ul class="spine-list" data-testid="carried-over-list">
          {#each carriedOverTasks as task (task.id)}
            {@const ctx = buildContext(task, true)}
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
                  {#if onMoveToEvening && !isTaskClosed(task)}
                    <button
                      type="button"
                      class="quick-eve-btn"
                      title="Move to This Evening"
                      aria-label={`Move "${task.title}" to This Evening`}
                      onclick={() => void onMoveToEvening?.(task.id)}
                    >
                      <Icon name="moon" size={13.5} />
                    </button>
                  {/if}
                {/snippet}
              </TaskRow>
            {/if}
          {/each}
        </ul>
      {/if}
    </div>
  {/if}

  <div
    class="daytime-zone"
    class:drop-hover={daytimeDragHover}
    class:has-carried-over={showCarriedOverSection}
    data-drop-daytime="1"
    data-testid="daytime-zone"
    ondragenter={handleDaytimeDragOver}
    ondragover={handleDaytimeDragOver}
    ondragleave={handleDaytimeDragLeave}
    ondrop={handleDaytimeDrop}
    role="region"
    aria-label="Daytime tasks"
  >
    {#if showCarriedOverSection}
      <div class="today-subhead" data-testid="today-subhead">
        <span>Today</span>
      </div>
    {/if}

    {#if todayOnlyTasks.length === 0}
      {#if showCarriedOverSection}
        <p class="today-drop-empty" data-testid="today-drop-empty">
          Drop tasks here to move to Today.
        </p>
      {:else}
        <p class="daytime-empty" data-testid="daytime-empty">
          {selectedTagIds.length > 0
            ? 'No daytime tasks match the active tag filter.'
            : 'Daytime list is clear.'}
        </p>
      {/if}
    {:else if groupByProject}
      <div class="grouped-today" data-testid="today-grouped-list">
        {#if groupedDaytime.loose.length > 0}
          <ul class="spine-list">
            {#each groupedDaytime.loose as task (task.id)}
              {@const ctx = buildContext(task, false)}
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
                    {#if onMoveToEvening && !isTaskClosed(task)}
                      <button
                        type="button"
                        class="quick-eve-btn"
                        title="Move to This Evening"
                        aria-label={`Move "${task.title}" to This Evening`}
                        onclick={() => void onMoveToEvening?.(task.id)}
                      >
                        <Icon name="moon" size={13.5} />
                      </button>
                    {/if}
                  {/snippet}
                </TaskRow>
              {/if}
            {/each}
          </ul>
        {/if}

        {#each groupedDaytime.groups as group (`${group.kind}:${group.id}`)}
          <div class="group-block" data-testid={`today-group-${group.kind}-${group.id}`}>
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
                  <ProgressPie value={group.progress ?? 0} size={15} />
                {:else}
                  <Icon name="folder" size={15} />
                {/if}
                <span>{group.title}</span>
              </button>
              {#if group.areaName}
                <span class="group-sub">{group.areaName}</span>
              {/if}
            </div>
            <ul class="spine-list">
              {#each group.tasks as task (task.id)}
                {@const ctx = buildContext(task, false)}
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
                      {#if onMoveToEvening && !isTaskClosed(task)}
                        <button
                          type="button"
                          class="quick-eve-btn"
                          title="Move to This Evening"
                          aria-label={`Move "${task.title}" to This Evening`}
                          onclick={() => void onMoveToEvening?.(task.id)}
                        >
                          <Icon name="moon" size={13.5} />
                        </button>
                      {/if}
                    {/snippet}
                  </TaskRow>
                {/if}
              {/each}
            </ul>
          </div>
        {/each}
      </div>
    {:else}
      <ul class="spine-list" data-testid="today-flat-list">
        {#each todayOnlyTasks as task (task.id)}
          {@const ctx = buildContext(task, true)}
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
                {#if onMoveToEvening && !isTaskClosed(task)}
                  <button
                    type="button"
                    class="quick-eve-btn"
                    title="Move to This Evening"
                    aria-label={`Move "${task.title}" to This Evening`}
                    onclick={() => void onMoveToEvening?.(task.id)}
                  >
                    <Icon name="moon" size={13.5} />
                  </button>
                {/if}
              {/snippet}
            </TaskRow>
          {/if}
        {/each}
      </ul>
    {/if}
  </div>

  <FloatingSurface
    bind:open={rescheduleOpen}
    anchor={rescheduleAnchor}
    align="end"
    label="Reschedule carried over tasks"
    mobileTitle={`Reschedule ${carriedOverTasks.length} ${carriedOverTasks.length === 1 ? 'task' : 'tasks'}`}
    testId="reschedule-carried-over-menu"
    onClose={closeRescheduleMenu}
  >
    <div class="reschedule-menu" role="menu">
      <button
        type="button"
        class="reschedule-item"
        role="menuitem"
        data-testid="reschedule-opt-today"
        onclick={() => applyBulkReschedule({ scheduled: todayIso }, 'Today')}
      >
        <span class="reschedule-item-lead">
          <Icon name="star" size={15} />
          <span>Today</span>
        </span>
      </button>

      <button
        type="button"
        class="reschedule-item"
        role="menuitem"
        data-testid="reschedule-opt-tomorrow"
        onclick={() => applyBulkReschedule({ scheduled: tomorrowIso }, 'Tomorrow')}
      >
        <span class="reschedule-item-lead">
          <Icon name="calendar" size={15} />
          <span>Tomorrow</span>
        </span>
        <span class="reschedule-item-hint">{formatShortDate(tomorrowIso)}</span>
      </button>

      <button
        type="button"
        class="reschedule-item"
        role="menuitem"
        data-testid="reschedule-opt-next-week"
        onclick={() => applyBulkReschedule({ scheduled: nextMondayIso }, 'Next Week')}
      >
        <span class="reschedule-item-lead">
          <Icon name="calendar" size={15} />
          <span>Next Week</span>
        </span>
        <span class="reschedule-item-hint">{nextWeekHint}</span>
      </button>

      <button
        type="button"
        class="reschedule-item"
        role="menuitem"
        data-testid="reschedule-opt-anytime"
        onclick={() => applyBulkReschedule('active', 'Anytime')}
      >
        <span class="reschedule-item-lead">
          <Icon name="layers" size={15} />
          <span>Anytime</span>
        </span>
      </button>

      <button
        type="button"
        class="reschedule-item"
        role="menuitem"
        data-testid="reschedule-opt-someday"
        onclick={() => applyBulkReschedule('someday', 'Someday')}
      >
        <span class="reschedule-item-lead">
          <Icon name="archive-box" size={15} />
          <span>Someday</span>
        </span>
      </button>

      <div class="reschedule-sep" role="separator"></div>

      <button
        type="button"
        class="reschedule-item"
        role="menuitem"
        aria-expanded={pickDateOpen}
        data-testid="reschedule-opt-pick-date"
        onclick={() => (pickDateOpen = !pickDateOpen)}
      >
        <span class="reschedule-item-lead">
          <Icon name="calendar" size={15} />
          <span>Pick Date…</span>
        </span>
      </button>

      {#if pickDateOpen}
        <form class="reschedule-date-form" onsubmit={handleCustomDateSubmit}>
          <input
            type="date"
            class="reschedule-date-input"
            data-testid="reschedule-date-input"
            aria-label="Pick target date"
            bind:value={customDateIso}
            required
          />
          <button
            type="submit"
            class="reschedule-date-apply"
            data-testid="reschedule-date-apply"
            disabled={!isCustomDateValid}
          >
            Apply
          </button>
        </form>
      {/if}
    </div>
  </FloatingSurface>

  <ThisEveningSection
    {eveningContexts}
    daytimeCandidates={openDaytimeTasks}
    {onToggleComplete}
    onPullFromDaytime={onMoveToEvening}
    {onMoveToDaytime}
    {onCreateEveningTask}
    onDropTask={onDropEvening}
    {onSelectTag}
    {onOpenProject}
    {onOpenArea}
    {taskRow}
  />
</section>

<style>
  .head-ico {
    display: inline-flex;
    align-items: center;
  }

  .today-tone {
    color: var(--sun);
  }

  .head-date {
    font-size: 14px;
    font-weight: 480;
    color: var(--muted);
    margin-left: 2px;
  }

  .today-status-strip {
    margin-top: 8px;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 8px 14px;
    font-size: 12.5px;
    color: var(--muted);
  }

  .status-metrics {
    font-variant-numeric: tabular-nums;
  }

  .status-metrics strong {
    color: var(--ink-soft);
    font-weight: 600;
  }

  .effort-total {
    color: var(--muted);
  }

  .status-toggles {
    display: inline-flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px;
  }

  .quiet-toggle {
    font-size: 12px;
    font-weight: 520;
    color: var(--muted);
    padding: 3px 8px;
    border-radius: 7px;
    white-space: nowrap;
  }

  .quiet-toggle:hover {
    color: var(--ink);
    background: var(--row-hover);
  }

  .quiet-toggle.active {
    color: var(--accent);
    background: var(--accent-soft);
    font-weight: 580;
  }

  .manual-log-bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 8px 12px;
    padding: 8px 12px;
    margin: 0 0 12px;
    border-radius: 10px;
    background: var(--card);
    border: 1px solid var(--line);
    font-size: 12.5px;
    color: var(--muted);
  }

  .log-bar-copy strong {
    color: var(--ink);
  }

  .log-sweep-btn {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: 12px;
    font-weight: 620;
    color: var(--accent);
    background: var(--accent-soft);
    padding: 4px 10px;
    border-radius: 8px;
    white-space: nowrap;
  }

  .log-sweep-btn:hover {
    background: color-mix(in srgb, var(--accent) 18%, transparent);
  }

  .calendar-slot {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin-bottom: 10px;
  }

  .cal-strip {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding: 7px 11px;
    border-radius: 9px;
    background: var(--card);
    border: 1px solid var(--line-soft);
    font-size: 12.5px;
    color: var(--ink-soft);
  }

  .cal-left {
    display: inline-flex;
    align-items: center;
    gap: 10px;
    min-width: 0;
  }

  .cal-time {
    font-variant-numeric: tabular-nums;
    font-weight: 600;
    color: var(--muted);
    white-space: nowrap;
  }

  .cal-title {
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .cal-note {
    font-size: 11.5px;
    color: var(--muted-faint);
    white-space: nowrap;
  }

  .carried-over-section {
    margin-bottom: 14px;
  }

  .carried-over-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding-bottom: 5px;
    margin-bottom: 4px;
    border-bottom: 1px solid var(--line);
  }

  .carried-over-toggle {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 2px 6px;
    margin-left: -6px;
    border-radius: 6px;
    font-size: 12.5px;
    font-weight: 600;
    color: var(--muted);
    font-variant-numeric: tabular-nums;
  }

  .carried-over-toggle:hover:not(:disabled) {
    color: var(--ink);
    background: var(--row-hover);
  }

  .disclosure-chevron {
    flex: none;
    transition: transform 0.14s ease;
  }

  .disclosure-chevron.is-open {
    transform: rotate(90deg);
  }

  .reschedule-trigger {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 3px 8px;
    border-radius: 7px;
    font-size: 12px;
    font-weight: 560;
    color: var(--muted);
    white-space: nowrap;
  }

  .reschedule-trigger:hover:not(:disabled),
  .reschedule-trigger[aria-expanded='true'] {
    color: var(--ink);
    background: var(--row-hover);
  }

  .reschedule-chevron {
    flex: none;
    opacity: 0.78;
  }

  .today-subhead {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding-bottom: 5px;
    margin-bottom: 4px;
    border-bottom: 1px solid var(--line);
    font-size: 12.5px;
    font-weight: 600;
    color: var(--muted);
  }

  .daytime-zone {
    border-radius: 10px;
    transition: background 0.14s ease, outline-color 0.14s ease;
  }

  .daytime-zone.has-carried-over {
    min-height: 44px;
  }

  .daytime-zone.drop-hover {
    background: var(--accent-soft);
    outline: 1.5px dashed var(--accent);
    outline-offset: 4px;
  }

  .daytime-empty,
  .today-drop-empty {
    margin: 6px 0 0;
    padding: 18px 12px;
    font-size: 13px;
    color: var(--muted);
    border-radius: 10px;
    border: 1px dashed var(--line);
    text-align: center;
  }

  .today-drop-empty {
    padding: 14px 12px;
    font-size: 12.5px;
    color: var(--muted-faint);
  }

  .reschedule-menu {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 210px;
  }

  .reschedule-item {
    width: 100%;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 8px 10px;
    border-radius: 8px;
    font-size: 13px;
    font-weight: 520;
    color: var(--popover-text);
    text-align: left;
  }

  .reschedule-item:hover:not(:disabled) {
    background: var(--row-hover);
    color: var(--popover-text);
  }

  .reschedule-item-lead {
    display: inline-flex;
    align-items: center;
    gap: 9px;
    min-width: 0;
  }

  .reschedule-item-hint {
    font-size: 11.5px;
    color: var(--popover-muted);
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }

  .reschedule-sep {
    height: 1px;
    margin: 4px 6px;
    background: var(--line);
  }

  .reschedule-date-form {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 6px 8px 4px;
  }

  .reschedule-date-input {
    flex: 1 1 auto;
    min-width: 0;
    padding: 5px 8px;
    border-radius: 7px;
    border: 1px solid var(--line);
    background: var(--input);
    color: var(--ink);
    font-size: 12.5px;
    font-variant-numeric: tabular-nums;
  }

  .reschedule-date-apply {
    flex: none;
    padding: 5px 10px;
    border-radius: 7px;
    font-size: 12px;
    font-weight: 600;
    background: var(--accent);
    color: #ffffff;
  }

  .reschedule-date-apply:hover:not(:disabled) {
    background: color-mix(in srgb, var(--accent) 88%, #000000);
    color: #ffffff;
  }

  :global([data-theme='graphite']) .reschedule-date-apply,
  :global([data-theme='graphite']) .reschedule-date-apply:hover:not(:disabled) {
    color: #0b1220;
  }

  .reschedule-date-apply:disabled {
    opacity: 0.45;
    cursor: not-allowed;
  }

  .group-block {
    margin-top: 18px;
  }

  .group-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding-bottom: 5px;
    margin-bottom: 4px;
    border-bottom: 1px solid var(--line);
  }

  .group-link {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    padding: 2px 6px;
    margin-left: -6px;
    font-size: 13.5px;
    font-weight: 640;
    color: var(--ink);
  }

  .group-link:hover {
    color: var(--accent);
    background: transparent;
  }

  .group-sub {
    font-size: 11.5px;
    color: var(--muted-faint);
  }

  .quick-eve-btn {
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

  :global(.spine-row:hover) .quick-eve-btn,
  .quick-eve-btn:focus-visible {
    opacity: 1;
  }

  .quick-eve-btn:hover {
    color: var(--moon);
  }
</style>
