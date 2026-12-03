<script lang="ts">
  import { onDestroy, type Snippet } from 'svelte';
  import type {
    Area,
    PlanningBucket,
    Project,
  } from '../../lib/engine/client';
  import Icon from '../../lib/icons/Icon.svelte';
  import { overdueStyle } from '../../lib/ui/overdueStyle.svelte';
  import type {
    ChecklistItemEntity,
    ChecklistPeekSlotProps,
    ReminderEntity,
  } from '../task-editor';
  import {
    cleanTagName,
    computeDeadlineBadge,
    computeTaskOverdueState,
    formatMoveBreadcrumb,
    parseRepeatConfig,
    splitDirectAndInheritedTags,
  } from '../task-editor/model';
  import {
    formatEffort,
    formatShortDate,
    getTaskScheduledDate,
    isTaskOpen,
    type HeadingEntity,
    type RepeatTemplateEntity,
    type TagEntity,
    type TaskRowContext,
  } from '../views/model';
  import {
    createRowGestureState,
    finishRowGesture,
    LONG_PRESS_DELAY_MS,
    startTouchDragDomSession,
    stepRowGestureMove,
    triggerRowLongPress,
    type DragDropTarget,
    type RowGestureState,
    type TouchDragDomSession,
  } from './gestures';
  import SwipeWhenStrip from './SwipeWhenStrip.svelte';

  interface Props {
    context: TaskRowContext;
    todayIso: string;
    allTags?: readonly TagEntity[];
    projects?: readonly Project[];
    areas?: readonly Area[];
    headings?: readonly HeadingEntity[];
    checklistItems?: readonly ChecklistItemEntity[];
    reminder?: ReminderEntity;
    repeatTemplate?: RepeatTemplateEntity;
    selectMode?: boolean;
    isSelected?: boolean;
    isFocused?: boolean;
    swipeWhenOpen?: boolean;
    onFocusTask?: (taskId: string | null) => void;
    onOpenEditor?: (taskId: string) => void;
    onToggleSelect?: (taskId: string) => void;
    onToggleComplete?: (taskId: string) => void | Promise<void>;
    onCompleteAndLog?: (taskId: string) => void | Promise<void>;
    onMoveToEvening?: (taskId: string) => void | Promise<void>;
    onScheduleTask?: (
      taskId: string,
      planning: PlanningBucket,
      evening: boolean,
      label?: string,
    ) => void | Promise<void>;
    onToggleSwipeWhen?: (taskId: string | null) => void;
    onTouchDrop?: (taskId: string, target: DragDropTarget) => void | Promise<void>;
    onRestoreTask?: (taskId: string) => void | Promise<void>;
    onSelectTag?: (tagName: string) => void;
    onOpenProject?: (projectId: string) => void;
    onOpenArea?: (areaId: string) => void;
    checklistPeek?: Snippet<[ChecklistPeekSlotProps]>;
  }

  let {
    context,
    todayIso,
    allTags = [],
    projects = [],
    areas = [],
    headings = [],
    checklistItems = [],
    reminder,
    repeatTemplate,
    selectMode = false,
    isSelected = false,
    isFocused = false,
    swipeWhenOpen = false,
    onFocusTask,
    onOpenEditor,
    onToggleSelect,
    onToggleComplete,
    onCompleteAndLog,
    onMoveToEvening,
    onScheduleTask,
    onToggleSwipeWhen,
    onTouchDrop,
    onRestoreTask,
    onSelectTag,
    onOpenProject,
    onOpenArea,
    checklistPeek,
  }: Props = $props();

  let rowItemEl = $state<HTMLLIElement | null>(null);
  let checklistPeekOpen = $state(false);
  let localFocused = $state(false);
  let swipeDx = $state(0);
  let swipeStage = $state<'none' | 'short-right' | 'deep-right' | 'short-left' | 'deep-left'>(
    'none',
  );
  let isSwiping = $state(false);

  let gestureState: RowGestureState | null = null;
  let activePointerId: number | null = null;
  let longPressTimer: ReturnType<typeof setTimeout> | null = null;
  let dragSession: TouchDragDomSession | null = null;
  let suppressClickUntil = 0;

  const task = $derived(context.task);
  const effectiveFocused = $derived(!selectMode && (onFocusTask ? isFocused : localFocused));
  const isCompleted = $derived(task.lifecycle.status === 'completed');
  const isCanceled = $derived(task.lifecycle.status === 'canceled');
  const isClosed = $derived(isCompleted || isCanceled);
  const isTrashed = $derived(task.trashed_at !== null);
  const scheduledDate = $derived(getTaskScheduledDate(context.plan));
  const isLater = $derived(
    context.plan?.planning === 'someday' || (scheduledDate !== null && scheduledDate > todayIso),
  );

  const projectById = $derived(new Map(projects.map((p) => [p.id, p])));
  const areaById = $derived(new Map(areas.map((a) => [a.id, a])));

  const splitTags = $derived.by(() => {
    const sourceTags = allTags.length > 0 ? allTags : context.tags;
    return splitDirectAndInheritedTags(task, sourceTags, projectById, areaById);
  });

  const breadcrumb = $derived(
    context.showProjectBadge ? formatMoveBreadcrumb(task, projects, areas, headings) : null,
  );

  const isOpenTask = $derived(isTaskOpen(task));
  const overdueState = $derived(computeTaskOverdueState(task, context.plan, todayIso));
  const carriedOverBadge = $derived(overdueState.carriedOver);
  const isDeadlineOverdue = $derived(overdueState.isDeadlineOverdue);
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

  const deadlineBadge = $derived(
    isOpenTask ? computeDeadlineBadge(task.deadline, todayIso) : null,
  );

  const checklistTotal = $derived(checklistItems.length);
  const checklistDone = $derived(checklistItems.filter((item) => item.completed).length);
  const hasNotes = $derived(task.notes.trim().length > 0);
  const effortLabel = $derived(
    task.effort_minutes !== null ? formatEffort(task.effort_minutes) : null,
  );
  const activeReminder = $derived(
    reminder && reminder.state !== 'dismissed' ? reminder : undefined,
  );
  const repeatSummary = $derived(parseRepeatConfig(repeatTemplate));
  const hasRepeat = $derived(
    Boolean(task.repeat_occurrence) || (repeatSummary.cadence !== 'none' && !repeatSummary.stopped),
  );

  const hasMetaLine = $derived(
    showSublineOverdue ||
      Boolean(effortLabel) ||
      splitTags.direct.length > 0 ||
      splitTags.inherited.length > 0 ||
      Boolean(breadcrumb) ||
      Boolean(activeReminder) ||
      hasRepeat ||
      (context.showStartPrefix && Boolean(scheduledDate)),
  );

  const swipeRightLabel = $derived(
    swipeStage === 'deep-right' ? '☾ Move to Tonight' : '★ Schedule inline',
  );
  const swipeLeftLabel = $derived(
    swipeStage === 'deep-left' ? '✓ Complete & Log' : '✓ Complete',
  );

  function clearLongPressTimer(): void {
    if (longPressTimer !== null) {
      clearTimeout(longPressTimer);
      longPressTimer = null;
    }
  }

  function onActiveDragTouchMove(event: TouchEvent): void {
    if (gestureState?.phase === 'dragging' && event.cancelable) {
      event.preventDefault();
    }
  }

  function attachDragTouchGuard(): void {
    if (typeof window === 'undefined') return;
    window.addEventListener('touchmove', onActiveDragTouchMove, { passive: false });
  }

  function detachDragTouchGuard(): void {
    if (typeof window === 'undefined') return;
    window.removeEventListener('touchmove', onActiveDragTouchMove);
  }

  function detachWindowListeners(): void {
    if (typeof window === 'undefined') return;
    window.removeEventListener('pointermove', onWindowPointerMove);
    window.removeEventListener('pointerup', onWindowPointerUp);
    window.removeEventListener('pointercancel', onWindowPointerCancel);
    detachDragTouchGuard();
  }

  function resetGestureVisuals(): void {
    swipeDx = 0;
    swipeStage = 'none';
    isSwiping = false;
  }

  function cleanupGesture(): void {
    clearLongPressTimer();
    detachWindowListeners();
    if (dragSession) {
      dragSession.destroy();
      dragSession = null;
    }
    gestureState = null;
    activePointerId = null;
    resetGestureVisuals();
  }

  onDestroy(() => {
    cleanupGesture();
  });

  function isInteractiveTarget(target: EventTarget | null): boolean {
    if (!(target instanceof Element)) return false;
    return Boolean(
      target.closest(
        'button.chk, .mob-chk-peek, .mob-tag-chip, .mob-proj-chip, .mob-restore-btn, input, textarea, select, a, .swipe-when-strip',
      ),
    );
  }

  function onRowPointerDown(event: PointerEvent): void {
    if (isTrashed || selectMode) return;
    if (event.pointerType === 'mouse' && event.buttons !== 1) return;
    if (isInteractiveTarget(event.target)) return;

    cleanupGesture();
    activePointerId = event.pointerId;
    gestureState = createRowGestureState(task.id, event.clientX, event.clientY);

    window.addEventListener('pointermove', onWindowPointerMove, { passive: true });
    window.addEventListener('pointerup', onWindowPointerUp);
    window.addEventListener('pointercancel', onWindowPointerCancel);

    longPressTimer = setTimeout(() => {
      longPressTimer = null;
      if (!gestureState || gestureState.phase !== 'pending' || gestureState.cancelLongPress) {
        return;
      }
      gestureState = triggerRowLongPress(gestureState);
      if (gestureState.phase === 'dragging') {
        attachDragTouchGuard();
        dragSession = startTouchDragDomSession(
          task.id,
          task.title,
          gestureState.lastX,
          gestureState.lastY,
          rowItemEl,
        );
      }
    }, LONG_PRESS_DELAY_MS);
  }

  function onWindowPointerMove(event: PointerEvent): void {
    if (!gestureState) return;
    if (activePointerId !== null && event.pointerId !== activePointerId) return;

    const next = stepRowGestureMove(gestureState, event.clientX, event.clientY);
    gestureState = next;

    if (next.cancelLongPress) {
      clearLongPressTimer();
    }

    if (next.phase === 'scrolling') {
      resetGestureVisuals();
      detachWindowListeners();
      gestureState = null;
      activePointerId = null;
      return;
    }

    if (next.phase === 'dragging' && dragSession) {
      dragSession.update(event.clientX, event.clientY);
      return;
    }

    if (next.phase === 'swiping') {
      isSwiping = true;
      swipeDx = next.clampedDx;
      swipeStage = next.stage;
    }
  }

  function onWindowPointerUp(event: PointerEvent): void {
    if (!gestureState) return;
    if (activePointerId !== null && event.pointerId !== activePointerId) return;

    clearLongPressTimer();
    detachWindowListeners();

    const finalState = gestureState;
    gestureState = null;
    activePointerId = null;

    if (finalState.phase === 'dragging') {
      const target = dragSession?.destroy() ?? null;
      dragSession = null;
      resetGestureVisuals();
      suppressClickUntil = Date.now() + 350;
      localFocused = false;
      onFocusTask?.(null);
      if (target) {
        void onTouchDrop?.(task.id, target);
      }
      return;
    }

    const { outcome } = finishRowGesture(finalState);
    resetGestureVisuals();

    if (finalState.phase === 'swiping' || finalState.movedBeyondTap) {
      suppressClickUntil = Date.now() + 350;
    }

    if (outcome !== 'none') {
      suppressClickUntil = Date.now() + 350;
      localFocused = false;
      onFocusTask?.(null);
      if (outcome === 'reveal-when') {
        onToggleSwipeWhen?.(swipeWhenOpen ? null : task.id);
      } else if (outcome === 'move-evening') {
        void onMoveToEvening?.(task.id);
      } else if (outcome === 'complete') {
        void onToggleComplete?.(task.id);
      } else if (outcome === 'complete-and-log') {
        void onCompleteAndLog?.(task.id);
      }
    }
  }

  function onWindowPointerCancel(): void {
    cleanupGesture();
  }

  function handleRowClick(event: MouseEvent): void {
    if (Date.now() < suppressClickUntil) {
      event.preventDefault();
      event.stopPropagation();
      return;
    }
    if (isInteractiveTarget(event.target)) return;

    if (selectMode) {
      onToggleSelect?.(task.id);
      return;
    }
    if (isTrashed) return;

    if (!effectiveFocused) {
      if (onFocusTask) {
        onFocusTask(task.id);
      } else {
        localFocused = true;
      }
      return;
    }

    if (onFocusTask) {
      onFocusTask(null);
    } else {
      localFocused = false;
    }
    onOpenEditor?.(task.id);
  }

  function handleCheckboxClick(event: MouseEvent): void {
    event.stopPropagation();
    if (selectMode) {
      onToggleSelect?.(task.id);
      return;
    }
    void onToggleComplete?.(task.id);
  }

  function toggleChecklistPeek(event: MouseEvent): void {
    event.stopPropagation();
    checklistPeekOpen = !checklistPeekOpen;
  }

  const INLINE_SPACE = ' ';
</script>

<li
  bind:this={rowItemEl}
  class="mob-task-item task-row"
  class:completed={isCompleted}
  class:canceled={isCanceled}
  class:is-carried-over={Boolean(carriedOverBadge)}
  class:selected={selectMode && isSelected}
  class:focused={effectiveFocused}
  class:swiping-r={isSwiping && swipeDx > 24}
  class:swiping-deep-r={isSwiping && swipeStage === 'deep-right'}
  class:swiping-l={isSwiping && swipeDx < -24}
  class:swiping-deep-l={isSwiping && swipeStage === 'deep-left'}
  data-testid="engine-task-row"
  data-task-id={task.id}
  data-selected={selectMode && isSelected ? 'true' : undefined}
  data-focused={effectiveFocused ? 'true' : undefined}
  data-overdue={overdueState.isOverdue ? 'true' : undefined}
  data-carried-over={carriedOverBadge ? 'true' : undefined}
  data-overdue-style={activeOverdueStyle}
>
  <div class="mob-row-wrap" role="presentation" onpointerdown={onRowPointerDown}>
    {#if isSwiping}
      <div class="swipe-hint" aria-hidden="true" data-testid="swipe-hint">
        <span class="swipe-hint-r" data-swipe-r-lbl>{swipeRightLabel}</span>
        <span class="swipe-hint-l" data-swipe-l-lbl>{swipeLeftLabel}</span>
      </div>
    {/if}

    <div
      class="mob-row-surface"
      role="button"
      tabindex="0"
      style={swipeDx !== 0 ? `transform: translateX(${swipeDx}px); transition: none;` : undefined}
      data-testid="mobile-edit-task"
      data-edit-task-id={task.id}
      onclick={handleRowClick}
      onkeydown={(event) => {
        if (event.key === 'Enter' || event.key === ' ') {
          event.preventDefault();
          if (selectMode) {
            onToggleSelect?.(task.id);
          } else if (!isTrashed) {
            onOpenEditor?.(task.id);
          }
        }
      }}
    >
      <div class="task-title-check">
        {#if selectMode}
          <button
            type="button"
            class="chk mob-chk mob-select-chk"
            class:checked={isSelected}
            aria-pressed={isSelected}
            aria-label={`Select "${task.title}"`}
            data-testid={`mob-select-chk-${task.id}`}
            onclick={handleCheckboxClick}
          ></button>
        {:else if !isTrashed}
          <button
            type="button"
            class="chk mob-chk"
            class:checked={isCompleted}
            class:canceled={isCanceled}
            class:later={isLater && !isClosed}
            class:is-overdue-amber={checkboxOverdueTone === 'amber'}
            class:is-overdue-deadline={checkboxOverdueTone === 'deadline'}
            data-overdue-tone={checkboxOverdueTone ?? undefined}
            aria-pressed={isCompleted}
            aria-label={`Toggle "${task.title}"`}
            onclick={handleCheckboxClick}
          ></button>
        {:else}
          <span class="mob-trash-ico" aria-hidden="true">
            <Icon name="trash" size={16} />
          </span>
        {/if}
      </div>

      <div class="mob-content-col">
        <div class="mob-title-line">
          <span class="mob-title">{task.title}</span>
          {#if hasNotes}
            {INLINE_SPACE}<span
              class="mob-title-chip mob-notes-glyph"
              title="Has notes"
              aria-label="Has notes"
              data-testid="mob-notes-glyph"
            >
              <Icon name="notes" size={12} />
            </span>
          {/if}
          {#if checklistTotal > 0}
            {INLINE_SPACE}<button
              type="button"
              class="mob-title-chip mob-chk-peek"
              class:is-open={checklistPeekOpen}
              data-testid="mob-checklist-peek-btn"
              aria-expanded={checklistPeekOpen}
              onclick={toggleChecklistPeek}
            >
              <Icon name="checklist" size={11.5} />
              <span>{checklistDone}/{checklistTotal}</span>
            </button>
          {/if}
        </div>

        {#if hasMetaLine}
          <div class="mob-meta-line" data-testid="mob-row-meta">
            {#if context.showStartPrefix && scheduledDate && !carriedOverBadge}
              <span class="mob-meta-chip">
                <Icon name="calendar" size={11.5} />
                <span>{formatShortDate(scheduledDate)}</span>
              </span>
            {/if}

            {#if effortLabel}
              <span class="mob-meta-chip mob-effort-chip" data-testid="mob-effort-chip">
                <Icon name="clock" size={11.5} />
                <span>{effortLabel}</span>
              </span>
            {/if}

            {#if breadcrumb}
              <button
                type="button"
                class="mob-proj-chip"
                onclick={(event) => {
                  event.stopPropagation();
                  if (task.parent && 'project' in task.parent) {
                    onOpenProject?.(task.parent.project.project_id);
                  } else if (task.parent && 'area' in task.parent) {
                    onOpenArea?.(task.parent.area);
                  }
                }}
              >
                {breadcrumb}
              </button>
            {/if}

            {#if showSublineOverdue && carriedOverBadge}
              {#if breadcrumb}
                <span class="mob-sub-sep" aria-hidden="true">·</span>
              {/if}
              <span
                class="mob-overdue-subline"
                data-testid="mob-overdue-subline"
                title={`Scheduled for ${carriedOverBadge.scheduledIso}`}
                aria-label={carriedOverBadge.ariaLabel}
              >
                <span class="mob-overdue-dot" aria-hidden="true"></span>
                <span>{carriedOverBadge.relativeAgeLabel}</span>
              </span>
            {/if}

            {#if activeReminder}
              <span class="mob-meta-chip">
                <Icon name="clock" size={11.5} />
                <span>{activeReminder.time}</span>
              </span>
            {/if}

            {#if hasRepeat}
              <span class="mob-meta-glyph" title="Repeating" aria-label="Repeating">
                <Icon name="repeat" size={11.5} />
              </span>
            {/if}

            {#each splitTags.direct as tag (tag.id)}
              <button
                type="button"
                class="mob-tag-chip"
                onclick={(event) => {
                  event.stopPropagation();
                  onSelectTag?.(cleanTagName(tag.name));
                }}
              >
                #{cleanTagName(tag.name)}
              </button>
            {/each}

            {#each splitTags.inherited as tag (tag.id)}
              <button
                type="button"
                class="mob-tag-chip inherited"
                onclick={(event) => {
                  event.stopPropagation();
                  onSelectTag?.(cleanTagName(tag.name));
                }}
              >
                #{cleanTagName(tag.name)}
              </button>
            {/each}
          </div>
        {/if}
      </div>

      <div class="mob-trailing-col">
        {#if isTrashed && onRestoreTask}
          <button
            type="button"
            class="mob-restore-btn"
            onclick={(event) => {
              event.stopPropagation();
              void onRestoreTask?.(task.id);
            }}
          >
            Restore
          </button>
        {:else}
          {#if showCheckboxAge && carriedOverBadge}
            <span
              class="mob-overdue-age"
              data-testid="mob-overdue-age"
              title={`Scheduled for ${carriedOverBadge.scheduledIso}`}
              aria-label={carriedOverBadge.ariaLabel}
            >
              {carriedOverBadge.compactAgeLabel}
            </span>
          {/if}
          {#if showSectionDate && carriedOverBadge}
            <span
              class="mob-overdue-date"
              data-testid="mob-overdue-date"
              title={`Scheduled for ${carriedOverBadge.scheduledIso}`}
              aria-label={carriedOverBadge.ariaLabel}
            >
              {carriedOverBadge.dateLabel}
            </span>
          {/if}
          {#if deadlineBadge}
            <span
              class="mob-dl-flag"
              class:urgent={deadlineBadge.tone === 'overdue' || deadlineBadge.tone === 'today'}
              class:soon={deadlineBadge.tone === 'soon'}
              data-testid="mob-dl-flag"
              title={`Deadline: ${deadlineBadge.iso}`}
              aria-label={`Deadline: ${deadlineBadge.label} (${deadlineBadge.iso})`}
            >
              <Icon name="flag" size={11.5} />
              <span>{deadlineBadge.label}</span>
            </span>
          {/if}
        {/if}
      </div>
    </div>
  </div>

  {#if swipeWhenOpen && onScheduleTask}
    <SwipeWhenStrip
      taskId={task.id}
      {todayIso}
      onSchedule={onScheduleTask}
      onClose={() => onToggleSwipeWhen?.(null)}
    />
  {/if}

  {#if checklistPeekOpen && checklistPeek}
    <div class="mob-peek-wrap" data-testid="mob-checklist-peek-panel">
      {@render checklistPeek({
        task,
        items: checklistItems,
        open: checklistPeekOpen,
        toggle: () => (checklistPeekOpen = !checklistPeekOpen),
      })}
    </div>
  {/if}
</li>

<style>
  .mob-task-item {
    list-style: none;
    position: relative;
    margin: 0;
    padding: 0;
    border-radius: 10px;
  }

  .mob-task-item:global(.mob-dragging) {
    opacity: 0.32;
  }

  .mob-task-item:global(.mob-dragging) .mob-row-surface {
    touch-action: none;
  }

  .mob-row-wrap {
    position: relative;
    overflow: hidden;
    border-radius: 10px;
  }

  .swipe-hint {
    position: absolute;
    inset: 0;
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 0 14px;
    border-radius: 10px;
    font-size: 12.5px;
    font-weight: 650;
    pointer-events: none;
  }

  .mob-task-item.swiping-r .swipe-hint {
    background: var(--accent-soft);
    color: var(--accent);
  }

  .mob-task-item.swiping-deep-r .swipe-hint {
    background: var(--twilight-glow);
    color: var(--moon);
  }

  .mob-task-item.swiping-r .swipe-hint-l {
    visibility: hidden;
  }

  .mob-task-item.swiping-l .swipe-hint {
    background: var(--mint-soft);
    color: var(--mint);
  }

  .mob-task-item.swiping-deep-l .swipe-hint {
    background: color-mix(in srgb, var(--mint) 22%, transparent);
    color: var(--mint);
  }

  .mob-task-item.swiping-l .swipe-hint-r {
    visibility: hidden;
  }

  .mob-row-surface {
    --task-title-line-height: 21px;
    position: relative;
    z-index: 1;
    display: grid;
    grid-template-columns: 31px minmax(0, 1fr) auto;
    align-items: start;
    column-gap: 4px;
    padding: 10px 6px 10px 2px;
    border-radius: 10px;
    background: var(--paper);
    touch-action: pan-y;
    cursor: pointer;
    transition:
      transform 0.16s cubic-bezier(0.22, 1, 0.36, 1),
      background 0.12s ease;
  }

  .mob-row-surface:active {
    background: var(--row-hover);
  }

  .mob-task-item.selected .mob-row-surface,
  .mob-task-item.focused .mob-row-surface {
    background: var(--accent-soft);
    box-shadow: inset 0 0 0 1px var(--select-border);
  }

  /* 21x21px mobile checkbox with -10px expanded invisible touch target (v44) */
  .mob-chk {
    position: relative;
    width: 21px;
    height: 21px;
    min-width: 21px;
    min-height: 21px;
    border-radius: 6px;
    border: 1.75px solid var(--check);
    padding: 0;
    background: transparent;
    display: inline-grid;
    place-items: center;
    flex: none;
  }

  .mob-chk::after {
    content: '';
    position: absolute;
    inset: -10px;
  }

  .mob-chk.later {
    border-style: dashed;
  }

  .mob-chk.is-overdue-amber {
    border-color: var(--overdue-amber);
    background: var(--overdue-amber-soft);
  }

  .mob-chk.is-overdue-deadline {
    border-color: var(--danger);
    background: var(--danger-soft);
  }

  .mob-chk.checked {
    background: var(--accent);
    border-color: var(--accent);
  }

  .mob-chk.checked::before {
    content: '';
    width: 6px;
    height: 10px;
    border: solid var(--accent-ink);
    border-width: 0 2px 2px 0;
    transform: rotate(42deg) translate(-0.5px, -1px);
  }

  .mob-chk.canceled {
    background: var(--muted-faint);
    border-color: var(--muted-faint);
  }

  .mob-select-chk {
    border-radius: 999px;
    border-color: var(--accent);
  }

  .mob-trash-ico {
    width: 21px;
    height: 21px;
    display: inline-grid;
    place-items: center;
    color: var(--muted-faint);
  }

  .mob-content-col {
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .mob-title-line {
    display: block;
    min-width: 0;
    font-size: 15px;
    line-height: var(--task-title-line-height);
    word-spacing: 2px;
  }

  .mob-overdue-age {
    font-size: 11.5px;
    font-weight: 580;
    line-height: 1.2;
    white-space: nowrap;
    flex: none;
    font-variant-numeric: tabular-nums;
    color: var(--overdue-amber-muted);
  }

  .mob-overdue-date {
    font-size: 11.5px;
    font-weight: 500;
    line-height: 1.2;
    white-space: nowrap;
    flex: none;
    font-variant-numeric: tabular-nums;
    color: var(--muted);
  }

  .mob-sub-sep {
    color: var(--muted-faint);
    font-size: 11.5px;
    line-height: 1;
    user-select: none;
  }

  .mob-overdue-subline {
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

  .mob-overdue-dot {
    width: 5.5px;
    height: 5.5px;
    border-radius: 999px;
    background: var(--overdue-amber);
    flex: none;
  }

  .mob-title {
    font-size: 15px;
    font-weight: 500;
    line-height: var(--task-title-line-height);
    color: var(--ink);
    overflow-wrap: anywhere;
    word-break: break-word;
    word-spacing: normal;
  }

  .mob-title-chip {
    display: inline-flex;
    align-items: center;
    block-size: 19px;
    line-height: 1;
    white-space: nowrap;
    vertical-align: middle;
    word-spacing: normal;
  }

  .mob-notes-glyph {
    color: var(--muted);
  }

  .mob-task-item.completed .mob-title,
  .mob-task-item.canceled .mob-title {
    color: var(--muted);
    text-decoration: line-through;
  }

  .mob-meta-line {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    font-size: 12px;
    color: var(--muted);
  }

  .mob-meta-glyph {
    display: inline-flex;
    align-items: center;
    color: var(--muted);
  }

  .mob-meta-chip {
    display: inline-flex;
    align-items: center;
    gap: 3px;
    padding: 1px 7px;
    border-radius: 999px;
    background: var(--line-soft);
    color: var(--muted);
    font-size: 11.5px;
    font-weight: 540;
  }

  .mob-chk-peek {
    position: relative;
    gap: 4px;
    padding: 0 7px;
    border-radius: 999px;
    background: var(--line-soft);
    color: var(--ink-soft);
    font-size: 11.5px;
    font-weight: 600;
    font-variant-numeric: tabular-nums;
  }

  .mob-chk-peek::after {
    content: '';
    position: absolute;
    inset: -6px -4px;
  }

  .mob-chk-peek.is-open {
    background: var(--accent-soft);
    color: var(--accent);
  }

  .mob-proj-chip {
    padding: 1px 6px;
    border-radius: 6px;
    font-size: 11.5px;
    font-weight: 520;
    color: var(--muted);
    max-width: 160px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .mob-tag-chip {
    padding: 1px 7px;
    border-radius: 999px;
    background: var(--line-soft);
    color: var(--ink-soft);
    font-size: 11.5px;
    font-weight: 540;
  }

  .mob-tag-chip.inherited {
    opacity: 0.72;
  }

  .mob-trailing-col {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 6px;
    padding-top: 2px;
    flex: none;
  }

  .mob-dl-flag {
    display: inline-flex;
    align-items: center;
    gap: 3px;
    font-size: 12px;
    font-weight: 600;
    color: var(--muted);
    white-space: nowrap;
  }

  .mob-dl-flag.soon {
    color: var(--sun);
  }

  .mob-dl-flag.urgent {
    color: var(--danger);
  }

  .mob-restore-btn {
    min-height: 30px;
    padding: 4px 10px;
    border-radius: 8px;
    background: var(--accent-soft);
    color: var(--accent);
    font-size: 12.5px;
    font-weight: 620;
  }

  .mob-peek-wrap {
    margin: 2px 0 8px 31px;
  }
</style>
