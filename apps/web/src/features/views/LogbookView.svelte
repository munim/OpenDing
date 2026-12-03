<script lang="ts">
  import { registerVisibleTaskSections } from '../../lib/workspace/visibleTaskRows.svelte';
  import type { Snippet } from 'svelte';
  import type { Area, Project, Task, UserTaskPlan } from '../../lib/engine/client';
  import Icon from '../../lib/icons/Icon.svelte';
  import {
    buildPlanMap,
    formatMonthYear,
    formatTimestampDate,
    getEffectiveTagIds,
    getTaskAreaId,
    getTaskProjectId,
    isTaskUnloggedClosed,
    type LogbookFilter,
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
    userId?: string;
    filter?: LogbookFilter;
    onToggleComplete?: (taskId: string) => void;
    onLogCompleted?: (taskIds: string[]) => void | Promise<void>;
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
    userId,
    filter = $bindable<LogbookFilter>('all'),
    onToggleComplete,
    onLogCompleted,
    onSelectTag,
    onOpenProject,
    onOpenArea,
    taskRow,
  }: Props = $props();

  let expandedWindow = $state.raw<{ filter: LogbookFilter; limit: number } | null>(null);
  const limit = $derived(expandedWindow?.filter === filter ? expandedWindow.limit : PAGE_SIZE);

  $effect.pre(() => {
    if (expandedWindow && expandedWindow.filter !== filter) expandedWindow = null;
  });

  const planByTask = $derived(buildPlanMap(plans, userId));
  const projectById = $derived(new Map(projects.map((p) => [p.id, p])));
  const areaById = $derived(new Map(areas.map((a) => [a.id, a])));
  const tagById = $derived(new Map(tags.map((t) => [t.id, t])));

  const allLogged = $derived(
    tasks.filter((t) => !t.trashed_at && t.logged_at !== null),
  );
  const completedCount = $derived(
    allLogged.filter((t) => t.lifecycle.status === 'completed').length,
  );
  const canceledCount = $derived(
    allLogged.filter((t) => t.lifecycle.status === 'canceled').length,
  );
  const unloggedClosed = $derived(tasks.filter(isTaskUnloggedClosed));

  const filteredLogged = $derived.by(() => {
    const base = allLogged.filter((t) => {
      if (filter === 'completed') return t.lifecycle.status === 'completed';
      if (filter === 'canceled') return t.lifecycle.status === 'canceled';
      return true;
    });
    return [...base].sort((a, b) => (b.logged_at ?? 0) - (a.logged_at ?? 0));
  });

  const groupedByMonth = $derived.by(() => {
    const groups: Record<string, { label: string; items: Task[] }> = {};
    const order: string[] = [];
    for (const task of filteredLogged) {
      const ts =
        task.lifecycle.status === 'completed' || task.lifecycle.status === 'canceled'
          ? task.lifecycle.at
          : (task.logged_at ?? Date.now());
      const iso = formatTimestampDate(ts);
      const key = iso.slice(0, 7);
      if (!groups[key]) {
        groups[key] = { label: formatMonthYear(iso), items: [] };
        order.push(key);
      }
      groups[key].items.push(task);
    }
    return order.map((key) => ({
      key,
      label: groups[key]!.label,
      items: groups[key]!.items,
    }));
  });

  const visibleCount = $derived(Math.min(limit, filteredLogged.length));
  const visibleMonths = $derived.by(() => {
    let remaining = visibleCount;
    const months = [];
    for (const month of groupedByMonth) {
      if (remaining === 0) break;
      const items = month.items.slice(0, remaining);
      months.push({ ...month, items, count: month.items.length });
      remaining -= items.length;
    }
    return months;
  });

  registerVisibleTaskSections(() => visibleMonths.map((month) => month.items));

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
      showStopDate: true,
    };
  }
</script>

<section class="view-root" data-testid="logbook-view" aria-label="Logbook">
  <header class="page-head">
    <div class="title-row">
      <h1>
        <span class="head-ico logbook-tone">
          <Icon name="check-circle" size={22} />
        </span>
        <span>Logbook</span>
      </h1>
    </div>
    <p class="head-sub">Completed and canceled work archived cleanly by month.</p>
  </header>

  <div class="filter-bar" data-testid="logbook-filter-bar" role="group" aria-label="Logbook status filter">
    <button
      type="button"
      class="meta-pill"
      class:active={filter === 'all'}
      data-testid="logbook-filter-all"
      aria-pressed={filter === 'all'}
      onclick={() => (filter = 'all')}
    >
      All ({allLogged.length})
    </button>
    <button
      type="button"
      class="meta-pill"
      class:active={filter === 'completed'}
      data-testid="logbook-filter-completed"
      aria-pressed={filter === 'completed'}
      onclick={() => (filter = 'completed')}
    >
      Completed ({completedCount})
    </button>
    <button
      type="button"
      class="meta-pill"
      class:active={filter === 'canceled'}
      data-testid="logbook-filter-canceled"
      aria-pressed={filter === 'canceled'}
      onclick={() => (filter = 'canceled')}
    >
      Canceled ({canceledCount})
    </button>

    {#if unloggedClosed.length > 0 && onLogCompleted}
      <button
        type="button"
        class="meta-pill active sweep-pill"
        data-testid="logbook-sweep-btn"
        onclick={() => void onLogCompleted?.(unloggedClosed.map((t) => t.id))}
      >
        Sweep {unloggedClosed.length} unlogged · ⇧⌘Y
      </button>
    {/if}
  </div>

  {#if groupedByMonth.length === 0}
    <div class="empty-state" data-testid="logbook-empty">
      {filter === 'all'
        ? 'Completed and canceled tasks collect here.'
        : `No ${filter} items in Logbook yet.`}
    </div>
  {:else}
    <p class="archive-count" role="status">Showing {visibleCount} of {filteredLogged.length} items</p>
    {#each visibleMonths as month (month.key)}
      <div class="month-group" data-testid={`logbook-month-${month.key}`}>
        <div class="sec-head">
          <h2>{month.label}</h2>
          <span class="month-count">{month.count}</span>
        </div>
        <ul class="spine-list">
          {#each month.items as task (task.id)}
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
    {#if visibleCount < filteredLogged.length}
      <button
        type="button"
        class="meta-pill load-more"
        onclick={() => (expandedWindow = { filter, limit: limit + PAGE_SIZE })}
      >
        Load more ({filteredLogged.length - visibleCount} remaining)
      </button>
    {/if}
  {/if}
</section>

<style>
  .head-ico {
    display: inline-flex;
    align-items: center;
  }

  .logbook-tone {
    color: var(--mint);
  }

  .filter-bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    margin-bottom: 14px;
  }

  .sweep-pill {
    margin-left: auto;
  }

  .archive-count {
    margin: 0 0 8px;
    font-size: 12px;
    color: var(--muted);
  }

  .load-more {
    margin-top: 12px;
  }

  .month-group {
    margin-top: 18px;
  }

  .sec-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding-bottom: 6px;
    margin-bottom: 4px;
    border-bottom: 1px solid var(--line);
  }

  .sec-head h2 {
    margin: 0;
    font-size: 14px;
    font-weight: 650;
    color: var(--ink);
  }

  .month-count {
    font-size: 12px;
    color: var(--muted);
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
</style>
