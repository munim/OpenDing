<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { Area, Project, Task, UserTaskPlan } from '../../lib/engine/client';
  import Icon from '../../lib/icons/Icon.svelte';
  import {
    finishTaskDrag,
    hasTaskDragPayload,
    onTaskDragCleanup,
    parseTransferTaskIds,
  } from '../dnd';
  import {
    buildPlanMap,
    collectScopeTags,
    forecastTemplateDateInWindow,
    formatCadenceLabel,
    formatDayHeading,
    formatMonthYear,
    getEffectiveTagIds,
    getTaskAreaId,
    getTaskProjectId,
    getTaskScheduledDate,
    isTaskClosed,
    isTaskInUpcoming,
    isTaskOpen,
    isTaskOverdue,
    matchesAllTags,
    offsetIsoDate,
    parseIsoDate,
    type CalendarEvent,
    type RepeatTemplateEntity,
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
    repeatTemplates?: readonly RepeatTemplateEntity[];
    calendarEvents?: readonly CalendarEvent[];
    calendarVisible?: boolean;
    todayIso: string;
    userId?: string;
    onToggleComplete?: (taskId: string) => void;
    onPlanOnDate?: (dateIso: string, title: string) => void | Promise<void>;
    onDropOnDate?: (dateIso: string, taskIds: string[]) => void;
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
    repeatTemplates = [],
    calendarEvents = [],
    calendarVisible = true,
    todayIso,
    userId,
    onToggleComplete,
    onPlanOnDate,
    onDropOnDate,
    onSelectTag,
    onOpenProject,
    onOpenArea,
    taskRow,
  }: Props = $props();

  let selectedTagIds = $state<string[]>([]);
  let planningDateIso = $state<string | null>(null);
  let draftTitle = $state('');
  let dragOverDate = $state<string | null>(null);

  const planByTask = $derived(buildPlanMap(plans, userId));
  const projectById = $derived(new Map(projects.map((p) => [p.id, p])));
  const areaById = $derived(new Map(areas.map((a) => [a.id, a])));
  const tagById = $derived(new Map(tags.map((t) => [t.id, t])));

  const upcomingPool = $derived(
    tasks.filter((t) => isTaskInUpcoming(t, planByTask.get(t.id), todayIso)),
  );
  const availableTags = $derived(
    collectScopeTags(upcomingPool, tags, projectById, areaById),
  );
  const filteredUpcoming = $derived(
    upcomingPool.filter((t) => matchesAllTags(t, selectedTagIds, projectById, areaById)),
  );

  const deadlinePool = $derived(
    tasks.filter((t) => {
      if (!isTaskOpen(t)) return false;
      if (!t.deadline || t.deadline <= todayIso) return false;
      const scheduled = getTaskScheduledDate(planByTask.get(t.id));
      if (scheduled === t.deadline) return false;
      return matchesAllTags(t, selectedTagIds, projectById, areaById);
    }),
  );

  const forecastsByDate = $derived.by(() => {
    const map: Record<string, RepeatTemplateEntity[]> = {};
    for (const tpl of repeatTemplates) {
      const nextDate = forecastTemplateDateInWindow(tpl, todayIso, tasks, 7);
      if (!nextDate) continue;
      const list = map[nextDate] ?? [];
      list.push(tpl);
      map[nextDate] = list;
    }
    return map;
  });

  const sevenDays = $derived.by(() => {
    const days: Array<{
      offset: number;
      iso: string;
      dayNum: number;
      heading: string;
      items: Task[];
      deadlines: Task[];
      forecasts: RepeatTemplateEntity[];
      events: CalendarEvent[];
      isClear: boolean;
    }> = [];

    for (let offset = 1; offset <= 7; offset += 1) {
      const iso = offsetIsoDate(todayIso, offset);
      const dt = parseIsoDate(iso);
      const items = filteredUpcoming.filter(
        (t) => getTaskScheduledDate(planByTask.get(t.id)) === iso,
      );
      const deadlines = deadlinePool.filter((t) => t.deadline === iso);
      const forecasts = forecastsByDate[iso] ?? [];
      const events = calendarVisible
        ? calendarEvents.filter((ev) => ev.dayOffset === offset)
        : [];
      const isClear =
        items.length === 0 &&
        deadlines.length === 0 &&
        forecasts.length === 0 &&
        events.length === 0;

      days.push({
        offset,
        iso,
        dayNum: dt.getDate(),
        heading: formatDayHeading(iso, offset),
        items,
        deadlines,
        forecasts,
        events,
        isClear,
      });
    }
    return days;
  });

  const horizonMonths = $derived.by(() => {
    const cutoff = offsetIsoDate(todayIso, 7);
    const beyond = filteredUpcoming
      .filter((t) => {
        const d = getTaskScheduledDate(planByTask.get(t.id));
        return d !== null && d > cutoff;
      })
      .sort((a, b) => {
        const da = getTaskScheduledDate(planByTask.get(a.id)) ?? '';
        const db = getTaskScheduledDate(planByTask.get(b.id)) ?? '';
        return da.localeCompare(db);
      });

    const grouped: Record<string, { label: string; items: Task[] }> = {};
    const order: string[] = [];
    for (const task of beyond) {
      const d = getTaskScheduledDate(planByTask.get(task.id)) ?? cutoff;
      const key = d.slice(0, 7);
      if (!grouped[key]) {
        grouped[key] = { label: formatMonthYear(d), items: [] };
        order.push(key);
      }
      grouped[key].items.push(task);
    }
    return order.map((key) => ({
      key,
      label: grouped[key]!.label,
      items: grouped[key]!.items,
    }));
  });

  function buildContext(task: Task, showStartPrefix = false): TaskRowContext {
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
      showProjectBadge: true,
      showStartPrefix,
    };
  }

  function toggleTag(tagId: string): void {
    if (selectedTagIds.includes(tagId)) {
      selectedTagIds = selectedTagIds.filter((id) => id !== tagId);
    } else {
      selectedTagIds = [...selectedTagIds, tagId];
    }
  }

  async function submitPlan(dateIso: string, event: SubmitEvent): Promise<void> {
    event.preventDefault();
    const trimmed = draftTitle.trim();
    if (!trimmed || !onPlanOnDate) return;
    await onPlanOnDate(dateIso, trimmed);
    draftTitle = '';
    planningDateIso = null;
  }

  $effect(() =>
    onTaskDragCleanup(() => {
      dragOverDate = null;
    }),
  );

  function handleDragOver(dateIso: string, event: DragEvent): void {
    if (!onDropOnDate || !hasTaskDragPayload(event.dataTransfer)) return;
    event.preventDefault();
    if (event.dataTransfer) {
      event.dataTransfer.dropEffect = 'move';
    }
    dragOverDate = dateIso;
  }

  function handleDragLeave(dateIso: string, event: DragEvent): void {
    const current = event.currentTarget as HTMLElement | null;
    const related = event.relatedTarget as Node | null;
    if (current && related && current.contains(related)) return;
    if (dragOverDate === dateIso) {
      dragOverDate = null;
    }
  }

  function handleDrop(dateIso: string, event: DragEvent): void {
    if (!onDropOnDate || !hasTaskDragPayload(event.dataTransfer)) return;
    event.preventDefault();
    dragOverDate = null;
    const ids = parseTransferTaskIds(event.dataTransfer);
    finishTaskDrag();
    if (ids.length > 0) {
      onDropOnDate(dateIso, ids);
    }
  }
</script>

<svelte:window ondragend={() => (dragOverDate = null)} />

<section class="view-root" data-testid="upcoming-view" aria-label="Upcoming">
  <header class="page-head">
    <div class="title-row">
      <h1>
        <span class="head-ico upcoming-tone">
          <Icon name="calendar" size={22} />
        </span>
        <span>Upcoming</span>
      </h1>
    </div>
    <p class="head-sub">Next 7 days and scheduled horizon.</p>
  </header>

  <TagFilterBar
    {availableTags}
    {selectedTagIds}
    matchedCount={filteredUpcoming.length}
    onToggleTag={toggleTag}
    onClearTags={() => (selectedTagIds = [])}
  />

  <div class="timeline" data-testid="upcoming-timeline">
    {#each sevenDays as day (day.iso)}
      <div
        class="up-day-block"
        class:is-clear={day.isClear && planningDateIso !== day.iso}
        class:drop-hover={dragOverDate === day.iso}
        data-testid={`upcoming-day-${day.offset}`}
        data-date={day.iso}
        data-clear={day.isClear ? 'true' : 'false'}
        role="region"
        aria-label={day.heading}
        ondragenter={(e) => handleDragOver(day.iso, e)}
        ondragover={(e) => handleDragOver(day.iso, e)}
        ondragleave={(e) => handleDragLeave(day.iso, e)}
        ondrop={(e) => handleDrop(day.iso, e)}
      >
        <div class="upcoming-row-head" data-drop-date={day.iso}>
          <span class="up-num">{day.dayNum}</span>
          <span class="up-day">{day.heading}</span>
          {#if day.isClear && planningDateIso !== day.iso}
            <span class="up-clear-hint" data-testid={`upcoming-clear-${day.offset}`}>· Clear</span>
          {/if}
          {#if onPlanOnDate}
            <button
              type="button"
              class="up-add-date"
              data-testid={`upcoming-plan-here-${day.offset}`}
              onclick={() => {
                planningDateIso = planningDateIso === day.iso ? null : day.iso;
                draftTitle = '';
              }}
            >
              + Plan here
            </button>
          {/if}
        </div>

        {#if planningDateIso === day.iso}
          <form
            class="plan-inline-form"
            data-testid={`upcoming-plan-form-${day.offset}`}
            onsubmit={(e) => void submitPlan(day.iso, e)}
          >
            <input
              type="text"
              class="plan-inline-input"
              data-testid={`upcoming-plan-input-${day.offset}`}
              placeholder={`Plan a task for ${day.heading}…`}
              bind:value={draftTitle}
              autocomplete="off"
              onkeydown={(e) => {
                if (e.key === 'Escape') {
                  e.stopPropagation();
                  planningDateIso = null;
                }
              }}
            />
            <button type="submit" class="btn-primary plan-save" disabled={!draftTitle.trim()}>
              Add
            </button>
            <button type="button" class="plan-cancel" onclick={() => (planningDateIso = null)}>
              Cancel
            </button>
          </form>
        {/if}

        {#each day.events as ev (ev.id)}
          <div class="up-cal-strip">
            <span class="cal-time">{ev.time}</span>
            <span>{ev.title}</span>
          </div>
        {/each}

        {#if day.deadlines.length > 0}
          <div class="deadline-list">
            {#each day.deadlines as dlTask (dlTask.id)}
              <div class="up-due-pill" data-testid={`upcoming-deadline-${dlTask.id}`}>
                <Icon name="flag" size={12} />
                <span>Due · {dlTask.title}</span>
              </div>
            {/each}
          </div>
        {/if}

        {#if day.items.length > 0}
          <ul class="spine-list">
            {#each day.items as task (task.id)}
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
                />
              {/if}
            {/each}
          </ul>
        {/if}

        {#each day.forecasts as fc (fc.id)}
          <div class="up-forecast-row" data-testid={`upcoming-forecast-${fc.id}`}>
            <Icon name="repeat" size={13} />
            <span>{fc.title}</span>
            <span class="fc-cadence">{formatCadenceLabel(fc.cadence)}</span>
          </div>
        {/each}
      </div>
    {/each}
  </div>

  {#if horizonMonths.length > 0}
    <div class="horizon-wrap" data-testid="upcoming-horizon">
      {#each horizonMonths as month (month.key)}
        <div class="up-month-card" data-testid="upcoming-month-card">
          <div class="up-month-head">
            <h2>{month.label}</h2>
            <span class="month-count">
              {month.items.filter((t) => !isTaskClosed(t)).length} scheduled
            </span>
          </div>
          <ul class="spine-list">
            {#each month.items as task (task.id)}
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
                />
              {/if}
            {/each}
          </ul>
        </div>
      {/each}
    </div>
  {/if}
</section>

<style>
  .head-ico {
    display: inline-flex;
    align-items: center;
  }

  .upcoming-tone {
    color: var(--danger);
  }

  .up-day-block {
    margin-bottom: 10px;
    border-radius: 9px;
    transition: background 0.14s ease, outline-color 0.14s ease;
  }

  .up-day-block.drop-hover {
    background: var(--accent-soft);
    outline: 1.5px dashed var(--accent);
    outline-offset: 4px;
  }

  .upcoming-row-head {
    margin: 18px 0 6px;
    padding-bottom: 6px;
    border-bottom: 1px solid var(--line);
    display: flex;
    align-items: baseline;
    gap: 9px;
  }

  .up-num {
    font-size: 21px;
    font-weight: 700;
    color: var(--ink);
    font-variant-numeric: tabular-nums;
    letter-spacing: -0.02em;
    min-width: 24px;
  }

  .up-day {
    font-size: 13.5px;
    font-weight: 600;
    color: var(--ink-soft);
  }

  /* v60 inline clear-day folding */
  .up-day-block.is-clear {
    margin-bottom: 2px;
  }

  .up-day-block.is-clear .upcoming-row-head {
    margin: 10px 0 2px;
    padding-bottom: 4px;
    border-bottom-color: var(--line-soft);
  }

  .up-day-block.is-clear .up-num {
    font-size: 17px;
    font-weight: 620;
    color: var(--muted);
  }

  .up-day-block.is-clear .up-day {
    font-size: 12.5px;
    font-weight: 500;
    color: var(--muted-faint);
  }

  .up-clear-hint {
    font-size: 12px;
    color: var(--muted-faint);
    font-weight: 450;
  }

  .up-add-date {
    margin-left: auto;
    opacity: 0;
    font-size: 11.5px;
    font-weight: 580;
    color: var(--accent);
    padding: 2px 8px;
    border-radius: 999px;
    background: var(--accent-soft);
    transition: opacity 0.14s ease;
    white-space: nowrap;
  }

  .upcoming-row-head:hover .up-add-date,
  .up-add-date:focus-visible {
    opacity: 1;
  }

  .plan-inline-form {
    display: flex;
    align-items: center;
    gap: 6px;
    margin: 6px 0 8px;
  }

  .plan-inline-input {
    flex: 1;
    min-width: 0;
    font-size: 13px;
    padding: 5px 9px;
  }

  .plan-save {
    font-size: 12px;
    padding: 5px 11px;
  }

  .plan-cancel {
    font-size: 12px;
    color: var(--muted);
    padding: 5px 8px;
  }

  .up-cal-strip {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 5px 10px;
    border-radius: 8px;
    background: var(--card);
    border: 1px solid var(--line-soft);
    font-size: 12.5px;
    color: var(--ink-soft);
    margin: 4px 0 6px;
  }

  .cal-time {
    font-variant-numeric: tabular-nums;
    font-weight: 600;
    color: var(--muted);
  }

  .deadline-list {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin: 4px 0 6px;
  }

  .up-due-pill {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: 12px;
    font-weight: 560;
    color: var(--danger);
    background: var(--danger-soft);
    padding: 3.5px 10px;
    border-radius: 8px;
  }

  .up-forecast-row {
    display: flex;
    align-items: center;
    gap: 9px;
    padding: 6px 10px;
    border-radius: 8px;
    border: 1px dashed var(--line);
    color: var(--muted);
    font-size: 13px;
    margin: 4px 0;
  }

  .fc-cadence {
    margin-left: auto;
    font-size: 11.5px;
    color: var(--muted-faint);
  }

  .up-month-card {
    margin-top: 18px;
    padding: 12px 14px;
    border-radius: 12px;
    background: var(--card);
    border: 1px solid var(--card-border);
    box-shadow: 0 2px 8px rgba(15, 23, 42, 0.03);
  }

  .up-month-head {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    margin-bottom: 8px;
    padding-bottom: 6px;
    border-bottom: 1px solid var(--line-soft);
  }

  .up-month-head h2 {
    margin: 0;
    font-size: 15px;
    font-weight: 700;
    letter-spacing: -0.01em;
  }

  .month-count {
    font-size: 12px;
    color: var(--muted);
    font-variant-numeric: tabular-nums;
  }
</style>
