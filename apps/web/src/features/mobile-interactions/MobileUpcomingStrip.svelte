<script lang="ts">
  import type { Task, UserTaskPlan } from '../../lib/engine/client';
  import {
    buildPlanMap,
    forecastTemplateDateInWindow,
    getTaskScheduledDate,
    isTaskInUpcoming,
    isTaskOpen,
    offsetIsoDate,
    parseIsoDate,
    type CalendarEvent,
    type RepeatTemplateEntity,
  } from '../views/model';

  interface Props {
    todayIso: string;
    tasks: readonly Task[];
    plans: readonly UserTaskPlan[];
    repeatTemplates?: readonly RepeatTemplateEntity[];
    calendarEvents?: readonly CalendarEvent[];
    calendarVisible?: boolean;
    userId?: string;
    onJumpToDate?: (dateIso: string) => void;
  }

  let {
    todayIso,
    tasks,
    plans,
    repeatTemplates = [],
    calendarEvents = [],
    calendarVisible = true,
    userId,
    onJumpToDate,
  }: Props = $props();

  let activeDateIso = $state<string | null>(null);

  const planByTask = $derived(buildPlanMap(plans, userId));

  const upcomingPool = $derived(
    tasks.filter((t) => isTaskInUpcoming(t, planByTask.get(t.id), todayIso)),
  );

  const forecastDates = $derived.by(() => {
    const dates: Record<string, true> = {};
    for (const tpl of repeatTemplates) {
      const nextDate = forecastTemplateDateInWindow(tpl, todayIso, tasks, 7);
      if (nextDate) dates[nextDate] = true;
    }
    return dates;
  });

  const days = $derived.by(() => {
    const result: Array<{
      offset: number;
      iso: string;
      weekday: string;
      dayNum: number;
      hasItems: boolean;
      count: number;
    }> = [];

    for (let offset = 1; offset <= 7; offset += 1) {
      const iso = offsetIsoDate(todayIso, offset);
      const dt = parseIsoDate(iso);
      const weekday = dt.toLocaleDateString(undefined, { weekday: 'short' });
      const scheduledCount = upcomingPool.filter(
        (t) => getTaskScheduledDate(planByTask.get(t.id)) === iso,
      ).length;
      const deadlineCount = tasks.filter(
        (t) =>
          isTaskOpen(t) &&
          t.deadline === iso &&
          getTaskScheduledDate(planByTask.get(t.id)) !== iso,
      ).length;
      const eventCount = calendarVisible
        ? calendarEvents.filter((ev) => ev.dayOffset === offset).length
        : 0;
      const forecastCount = forecastDates[iso] ? 1 : 0;
      const count = scheduledCount + deadlineCount + eventCount + forecastCount;

      result.push({
        offset,
        iso,
        weekday,
        dayNum: dt.getDate(),
        hasItems: count > 0,
        count,
      });
    }
    return result;
  });

  function jumpToDay(iso: string): void {
    activeDateIso = iso;
    onJumpToDate?.(iso);
    if (typeof document !== 'undefined') {
      const block = document.querySelector<HTMLElement>(`.up-day-block[data-date="${iso}"]`);
      block?.scrollIntoView({ behavior: 'smooth', block: 'start' });
    }
  }
</script>

<nav
  class="mob-up-strip"
  data-testid="mobile-upcoming-strip"
  aria-label="Next 7 days quick jump"
>
  {#each days as day (day.iso)}
    <button
      type="button"
      class="mob-up-pill"
      class:has-items={day.hasItems}
      class:is-active={activeDateIso === day.iso}
      data-testid={`mob-up-pill-${day.offset}`}
      data-date={day.iso}
      aria-label={`Jump to ${day.weekday} ${day.dayNum}${day.hasItems ? ` (${day.count} scheduled)` : ''}`}
      onclick={() => jumpToDay(day.iso)}
    >
      <span class="mob-up-dow">{day.weekday}</span>
      <strong>{day.dayNum}</strong>
      {#if day.hasItems}
        <span class="up-dot" data-testid={`mob-up-dot-${day.offset}`} aria-hidden="true"></span>
      {/if}
    </button>
  {/each}
</nav>

<style>
  .mob-up-strip {
    display: flex;
    gap: 6px;
    overflow-x: auto;
    -webkit-overflow-scrolling: touch;
    scrollbar-width: none;
    margin: 0 -14px 10px;
    padding: 2px 14px 4px;
    max-width: calc(100% + 28px);
  }

  .mob-up-strip::-webkit-scrollbar {
    display: none;
  }

  .mob-up-pill {
    flex: none;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    min-width: 48px;
    min-height: 54px;
    padding: 6px 8px;
    border-radius: 12px;
    background: var(--line-soft);
    border: 1px solid var(--line);
    color: var(--ink-soft);
    font-size: 10.5px;
    font-weight: 620;
    gap: 1px;
  }

  .mob-up-dow {
    text-transform: uppercase;
    letter-spacing: 0.02em;
  }

  .mob-up-pill strong {
    font-size: 15px;
    font-weight: 720;
    color: var(--ink);
    line-height: 1.15;
  }

  .mob-up-pill.has-items {
    border-color: var(--select-border);
    background: var(--accent-soft);
  }

  .mob-up-pill.has-items strong {
    color: var(--accent);
  }

  .mob-up-pill.is-active {
    border-color: var(--accent);
    box-shadow: 0 0 0 1px var(--accent);
  }

  .up-dot {
    width: 5px;
    height: 5px;
    border-radius: 999px;
    background: var(--accent);
    margin-top: 2px;
  }
</style>
