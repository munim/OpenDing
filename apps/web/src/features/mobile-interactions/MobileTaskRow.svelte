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
  import { deriveTaskRowViewModel, TaskCheckbox, TaskMetaLine, TaskTitleInline } from '../task-row';
  import type { HeadingEntity, RepeatTemplateEntity, TagEntity, TaskRowContext } from '../views/model';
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
  const row = $derived(deriveTaskRowViewModel({
    variant: 'mobile', context, todayIso, overdueStyle: overdueStyle.style,
    allTags, projects, areas, headings, checklistItems, reminder, repeatTemplate,
  }));
  const isTrashed = $derived(row.isTrashed);
  const effectiveFocused = $derived(!selectMode && (onFocusTask ? isFocused : localFocused));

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

  function toggleChecklistPeek(): void {
    checklistPeekOpen = !checklistPeekOpen;
  }
</script>

<li
  bind:this={rowItemEl}
  class="mob-task-item task-row"
  class:completed={row.isCompleted}
  class:canceled={row.isCanceled}
  class:is-carried-over={Boolean(row.carriedOver)}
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
  data-overdue={row.isOverdue ? 'true' : undefined}
  data-carried-over={row.carriedOver ? 'true' : undefined}
  data-overdue-style={row.overdueStyle}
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
        {#if selectMode || !isTrashed}
          <TaskCheckbox
            model={row.checkbox}
            selected={selectMode ? isSelected : undefined}
            onToggle={selectMode ? onToggleSelect : onToggleComplete}
          />
        {:else}
          <span class="mob-trash-ico" aria-hidden="true">
            <Icon name="trash" size={16} />
          </span>
        {/if}
      </div>

      <div class="mob-content-col">
        <TaskTitleInline
          model={row}
          checklistOpen={checklistPeekOpen}
          onToggleChecklist={toggleChecklistPeek}
        />
        <TaskMetaLine
          model={row}
          onSelectTag={(name) => onSelectTag?.(name)}
          onOpenProject={(id) => onOpenProject?.(id)}
          onOpenArea={(id) => onOpenArea?.(id)}
        />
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
          <TaskMetaLine model={row} placement="trailing" />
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
        toggle: toggleChecklistPeek,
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

  .mob-trailing-col {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 6px;
    padding-top: 2px;
    flex: none;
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
