<script lang="ts">
  import { onDestroy, type Snippet } from 'svelte';
  import Icon from '../../lib/icons/Icon.svelte';
  import { overdueStyle } from '../../lib/ui/overdueStyle.svelte';
  import {
    DND_MIME_TYPE,
    finishTaskDrag,
    getActiveDragIds,
    isDragBlockedTarget,
    setActiveDragIds,
  } from '../dnd';
  import {
    computeTaskOverdueState,
    formatShortDate,
    formatTimestampDate,
    getTaskScheduledDate,
    isTaskOpen,
    type TaskRowContext,
  } from './model';

  interface Props {
    context: TaskRowContext;
    todayIso?: string;
    onToggleComplete?: (taskId: string) => void;
    onSelectTag?: (tagName: string) => void;
    onOpenProject?: (projectId: string) => void;
    onOpenArea?: (areaId: string) => void;
    onDragTaskStart?: (taskId: string, event: DragEvent) => void;
    titleInline?: Snippet<[TaskRowContext]>;
    trailing?: Snippet<[TaskRowContext]>;
  }

  let {
    context,
    todayIso,
    onToggleComplete,
    onSelectTag,
    onOpenProject,
    onOpenArea,
    onDragTaskStart,
    titleInline,
    trailing,
  }: Props = $props();

  const task = $derived(context.task);
  const hasNotes = $derived(task.notes.trim().length > 0);
  const isCompleted = $derived(task.lifecycle.status === 'completed');
  const isCanceled = $derived(task.lifecycle.status === 'canceled');
  const isTrashed = $derived(task.trashed_at !== null);
  const isOpenTask = $derived(isTaskOpen(task));
  const scheduledDate = $derived(getTaskScheduledDate(context.plan));
  const effectiveTodayIso = $derived(todayIso ?? context.todayIso ?? null);
  const overdueState = $derived(
    effectiveTodayIso ? computeTaskOverdueState(task, context.plan, effectiveTodayIso) : null,
  );
  const carriedOverBadge = $derived(overdueState?.carriedOver ?? null);
  const isRowOverdue = $derived(
    overdueState ? overdueState.isOverdue : isOpenTask && context.isOverdue,
  );
  const isDeadlineOverdue = $derived(
    overdueState
      ? overdueState.isDeadlineOverdue
      : isOpenTask && Boolean(task.deadline) && context.isOverdue,
  );
  const activeOverdueStyle = $derived(overdueStyle.style);
  const showCheckboxAge = $derived(
    activeOverdueStyle === 'checkbox' && Boolean(carriedOverBadge),
  );
  const showSublineOverdue = $derived(
    activeOverdueStyle === 'subline' && Boolean(carriedOverBadge),
  );
  const showSectionDate = $derived(
    activeOverdueStyle === 'section' && Boolean(carriedOverBadge),
  );
  const checkboxOverdueTone = $derived<'deadline' | 'amber' | null>(
    !isOpenTask
      ? null
      : isDeadlineOverdue &&
          (activeOverdueStyle === 'checkbox' || activeOverdueStyle === 'section')
        ? 'deadline'
        : activeOverdueStyle === 'checkbox' && carriedOverBadge
          ? 'amber'
          : null,
  );
  const stopDate = $derived.by(() => {
    if (task.lifecycle.status === 'completed' || task.lifecycle.status === 'canceled') {
      return formatTimestampDate(task.lifecycle.at);
    }
    return null;
  });

  let dragOriginBlocked = false;
  let isDragSource = false;
  let rowEl: HTMLLIElement | null = null;
  let windowDragGuardAttached = false;

  function detachWindowDragGuard(): void {
    if (!windowDragGuardAttached || typeof window === 'undefined') return;
    windowDragGuardAttached = false;
    window.removeEventListener('pointerup', restoreDragOriginGuard, true);
    window.removeEventListener('pointercancel', restoreDragOriginGuard, true);
    window.removeEventListener('mouseup', restoreDragOriginGuard, true);
    window.removeEventListener('blur', restoreDragOriginGuard);
  }

  function restoreDragOriginGuard(): void {
    dragOriginBlocked = false;
    if (rowEl) {
      rowEl.draggable = !isTrashed;
    }
    detachWindowDragGuard();
  }

  function attachWindowDragGuard(): void {
    if (windowDragGuardAttached || typeof window === 'undefined') return;
    windowDragGuardAttached = true;
    window.addEventListener('pointerup', restoreDragOriginGuard, true);
    window.addEventListener('pointercancel', restoreDragOriginGuard, true);
    window.addEventListener('mouseup', restoreDragOriginGuard, true);
    window.addEventListener('blur', restoreDragOriginGuard);
  }

  onDestroy(() => {
    detachWindowDragGuard();
    if (isDragSource && getActiveDragIds().includes(task.id)) {
      finishTaskDrag();
    }
  });

  function handlePointerOriginDown(event: PointerEvent | MouseEvent): void {
    const blocked = isDragBlockedTarget(event.target);
    dragOriginBlocked = blocked;
    const el = rowEl ?? (event.currentTarget instanceof HTMLElement ? event.currentTarget : null);
    if (el) {
      el.draggable = !isTrashed && !blocked;
    }
    if (blocked) {
      attachWindowDragGuard();
    } else {
      detachWindowDragGuard();
    }
  }

  function clearDragOriginGuard(): void {
    restoreDragOriginGuard();
  }

  function handleDragEnd(): void {
    isDragSource = false;
    restoreDragOriginGuard();
  }

  function handleDragStart(event: DragEvent): void {
    if (isTrashed || dragOriginBlocked || isDragBlockedTarget(event.target)) {
      dragOriginBlocked = false;
      event.preventDefault();
      return;
    }
    isDragSource = true;
    setActiveDragIds([task.id]);
    event.dataTransfer?.setData(DND_MIME_TYPE, task.id);
    event.dataTransfer?.setData('text/plain', task.id);
    if (event.dataTransfer) {
      event.dataTransfer.effectAllowed = 'move';
    }
    onDragTaskStart?.(task.id, event);
  }

  const INLINE_SPACE = ' ';
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<li
  bind:this={rowEl}
  class="spine-row task-row"
  class:completed={isCompleted}
  class:canceled={isCanceled}
  class:is-carried-over={Boolean(carriedOverBadge)}
  data-testid="engine-task-row"
  data-task-id={task.id}
  data-overdue={isRowOverdue ? 'true' : undefined}
  data-carried-over={carriedOverBadge ? 'true' : undefined}
  data-overdue-style={activeOverdueStyle}
  draggable={!isTrashed}
  onpointerdowncapture={handlePointerOriginDown}
  onmousedowncapture={handlePointerOriginDown}
  onpointerup={clearDragOriginGuard}
  onmouseup={clearDragOriginGuard}
  onpointercancel={clearDragOriginGuard}
  ondragstart={handleDragStart}
  ondragend={handleDragEnd}
>
  <div class="task-title-check">
    <button
      type="button"
      class="chk"
      class:checked={isCompleted}
      class:is-canceled={isCanceled}
      class:is-overdue-amber={checkboxOverdueTone === 'amber'}
      class:is-overdue-deadline={checkboxOverdueTone === 'deadline'}
      data-overdue-tone={checkboxOverdueTone ?? undefined}
      aria-pressed={isCompleted}
      aria-label={isCompleted ? `Mark "${task.title}" incomplete` : `Complete "${task.title}"`}
      onclick={() => onToggleComplete?.(task.id)}
    >
      <span class="chk-box" aria-hidden="true">
        {#if isCompleted}
          <svg
            width="12"
            height="12"
            viewBox="0 0 12 12"
            fill="none"
            stroke="currentColor"
            stroke-width="2"
            stroke-linecap="round"
            stroke-linejoin="round"
            aria-hidden="true"
          >
            <path d="m2.5 6.2 2.3 2.3 4.7-5" />
          </svg>
        {:else if isCanceled}
          <svg
            width="10"
            height="10"
            viewBox="0 0 10 10"
            fill="none"
            stroke="currentColor"
            stroke-width="1.8"
            stroke-linecap="round"
            aria-hidden="true"
          >
            <path d="m2.5 2.5 5 5m0-5-5 5" />
          </svg>
        {/if}
      </span>
    </button>
  </div>

  <div class="spine-content">
    <div class="spine-title-line">
      {#if context.showStartPrefix && scheduledDate}
        <span class="spine-title-chip start-prefix" data-no-drag="true">{formatShortDate(scheduledDate)}</span>
      {/if}
      {#if context.showTodayStar && context.isToday}
        <span
          class="spine-title-chip today-star"
          data-testid="today-star-marker"
          data-no-drag="true"
          title="Planned for Today"
        >
          <Icon name="star" size={13} />
        </span>
      {/if}
      <div class="spine-title-flow">
        <span class="spine-title">{task.title}</span>
        {#if hasNotes}
          {INLINE_SPACE}<span
            class="spine-title-chip views-notes-glyph"
            data-testid={`notes-glyph-${task.id}`}
            data-no-drag="true"
            title="Has notes"
          >
            <Icon name="notes" size={12.5} />
          </span>
        {/if}
        {#if titleInline}
          {INLINE_SPACE}{@render titleInline(context)}
        {/if}
      </div>
    </div>

    {#if task.deadline || task.effort_minutes || task.repeat_occurrence || context.tags.length > 0 || (context.showProjectBadge && (context.project || context.area)) || showSublineOverdue || (context.showStopDate && stopDate)}
      <div class="spine-meta">
        {#if context.showProjectBadge && context.project}
          <button
            type="button"
            class="parent-link"
            onclick={() => context.project && onOpenProject?.(context.project.id)}
          >
            {context.project.title}
          </button>
        {:else if context.showProjectBadge && context.area}
          <button
            type="button"
            class="parent-link"
            onclick={() => context.area && onOpenArea?.(context.area.id)}
          >
            {context.area.name}
          </button>
        {/if}

        {#if showSublineOverdue && carriedOverBadge}
          {#if context.showProjectBadge && (context.project || context.area)}
            <span class="views-sub-sep" aria-hidden="true">·</span>
          {/if}
          <span
            class="views-overdue-subline"
            data-testid={`views-row-overdue-subline-${task.id}`}
            data-no-drag="true"
            title={`Scheduled for ${carriedOverBadge.scheduledIso}`}
            aria-label={carriedOverBadge.ariaLabel}
          >
            <span class="views-overdue-dot" aria-hidden="true"></span>
            <span>{carriedOverBadge.relativeAgeLabel}</span>
          </span>
        {/if}

        {#if task.deadline}
          <span
            class="spine-meta-item"
            class:overdue-meta={isDeadlineOverdue}
            data-testid={`views-row-deadline-${task.id}`}
            data-no-drag="true"
          >
            <Icon name="flag" size={12.5} />
            <span>{task.deadline}</span>
          </span>
        {/if}

        {#if task.effort_minutes}
          <span
            class="spine-meta-item"
            data-testid={`views-row-effort-${task.id}`}
            data-no-drag="true"
          >
            <Icon name="clock" size={12.5} />
            <span>{task.effort_minutes}m</span>
          </span>
        {/if}

        {#if task.repeat_occurrence}
          <span class="spine-meta-item" data-no-drag="true" title="Repeating occurrence">
            <Icon name="repeat" size={12.5} />
          </span>
        {/if}

        {#each context.tags as tag (tag.id)}
          <button
            type="button"
            class="whisper-tag"
            onclick={() => onSelectTag?.(tag.name)}
          >
            #{tag.name}
          </button>
        {/each}

        {#if context.showStopDate && stopDate}
          <span class="spine-meta-item stop-date" data-no-drag="true">
            {isCanceled ? 'Canceled' : 'Logged'} · {formatShortDate(stopDate)}
          </span>
        {/if}
      </div>
    {/if}
  </div>

  <div class="spine-trailing views-trailing">
    {#if showCheckboxAge && carriedOverBadge}
      <span
        class="views-overdue-age"
        data-testid={`views-row-overdue-age-${task.id}`}
        data-no-drag="true"
        title={`Scheduled for ${carriedOverBadge.scheduledIso}`}
        aria-label={carriedOverBadge.ariaLabel}
      >
        {carriedOverBadge.compactAgeLabel}
      </span>
    {/if}
    {#if showSectionDate && carriedOverBadge}
      <span
        class="views-overdue-date"
        data-testid={`views-row-overdue-date-${task.id}`}
        data-no-drag="true"
        title={`Scheduled for ${carriedOverBadge.scheduledIso}`}
        aria-label={carriedOverBadge.ariaLabel}
      >
        {carriedOverBadge.dateLabel}
      </span>
    {/if}
    {#if trailing}
      {@render trailing(context)}
    {/if}
  </div>
</li>

<style>
  .views-trailing {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }

  .views-overdue-age {
    font-size: 11.5px;
    font-weight: 580;
    line-height: 1.2;
    white-space: nowrap;
    flex: none;
    font-variant-numeric: tabular-nums;
    color: var(--overdue-amber-muted);
  }

  .views-overdue-date {
    font-size: 11.5px;
    font-weight: 500;
    line-height: 1.2;
    white-space: nowrap;
    flex: none;
    font-variant-numeric: tabular-nums;
    color: var(--muted);
  }

  .views-sub-sep {
    color: var(--muted-faint);
    font-size: 11.5px;
    line-height: 1;
    user-select: none;
  }

  .views-overdue-subline {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    font-size: 11.5px;
    font-weight: 540;
    line-height: 1.25;
    white-space: nowrap;
    font-variant-numeric: tabular-nums;
    color: var(--overdue-amber-muted);
  }

  .views-overdue-dot {
    width: 5.5px;
    height: 5.5px;
    border-radius: 999px;
    background: var(--overdue-amber);
    flex: none;
  }

  .today-star {
    color: var(--sun);
  }

  .views-notes-glyph {
    color: var(--muted-faint);
  }

  .start-prefix {
    font-size: 11.5px;
    font-weight: 600;
    color: var(--muted);
    background: var(--line-soft);
    border-radius: 5px;
    padding: 0 6px;
    font-variant-numeric: tabular-nums;
  }

  .overdue-meta {
    color: var(--danger);
    font-weight: 560;
  }

  .parent-link {
    padding: 0;
    font-size: 12px;
    color: var(--muted);
    font-weight: 500;
    border-radius: 4px;
  }

  .parent-link:hover {
    color: var(--accent);
    background: transparent;
  }

  .whisper-tag {
    padding: 1px 6px;
    border-radius: 999px;
    font-size: 11.5px;
    font-weight: 500;
    color: var(--muted);
    background: var(--line-soft);
  }

  .whisper-tag:hover {
    color: var(--ink);
    background: var(--rail-hover);
  }

  .stop-date {
    color: var(--muted-faint);
  }

  .task-row.canceled .spine-title {
    color: var(--muted);
    text-decoration: line-through;
    opacity: 0.78;
  }
</style>
