/**
 * Touch gesture state machine for mobile task rows (v44):
 * - Vertical-scroll disambiguation: immediately yields when |dy| > |dx| * 0.8
 * - 2-Stage horizontal swipe:
 *   - Short right (52..116px) -> reveal inline SwipeWhenStrip
 *   - Deep right (> 116px)    -> instant Move to This Evening
 *   - Short left (-116..-52px)-> Complete
 *   - Deep left (< -116px)    -> Complete & Log
 * - Long-press drag (350ms hold): lifts floating `.touch-drag-ghost` and
 *   places `.magic-drop-line` insertion indicator for reordering or dropping
 *   onto This Evening / Daytime / Upcoming date blocks, or highlights a project heading target.
 */

import { resolveHeadingDropTarget } from '../dnd/desktopDnd';

export const VERTICAL_SCROLL_RATIO = 0.8;
export const VERTICAL_DISAMBIGUATION_MIN_DY = 6;
export const SWIPE_ACTIVATE_THRESHOLD = 18;
export const SWIPE_SHORT_THRESHOLD = 52;
export const SWIPE_DEEP_THRESHOLD = 116;
export const SWIPE_MAX_CLAMP = 148;
export const LONG_PRESS_DELAY_MS = 350;
export const LONG_PRESS_MOVE_TOLERANCE = 8;

export type GesturePhase = 'idle' | 'pending' | 'scrolling' | 'swiping' | 'dragging';

export type SwipeStage = 'none' | 'short-right' | 'deep-right' | 'short-left' | 'deep-left';

export type SwipeOutcome =
  | 'none'
  | 'reveal-when'
  | 'move-evening'
  | 'complete'
  | 'complete-and-log';

export type DragDropTarget =
  | { kind: 'evening' }
  | { kind: 'daytime' }
  | { kind: 'date'; dateIso: string }
  | { kind: 'heading'; headingId: string }
  | { kind: 'row'; taskId: string; position: 'before' | 'after' }
  | null;

export interface RowGestureState {
  taskId: string;
  phase: GesturePhase;
  startX: number;
  startY: number;
  lastX: number;
  lastY: number;
  dx: number;
  dy: number;
  clampedDx: number;
  stage: SwipeStage;
  movedBeyondTap: boolean;
  cancelLongPress: boolean;
}

export function shouldYieldToVerticalScroll(dx: number, dy: number): boolean {
  return Math.abs(dy) > Math.abs(dx) * VERTICAL_SCROLL_RATIO;
}

export function clampSwipeOffset(dx: number): number {
  return Math.max(-SWIPE_MAX_CLAMP, Math.min(SWIPE_MAX_CLAMP, dx));
}

export function classifySwipeStage(dx: number): SwipeStage {
  if (dx > SWIPE_DEEP_THRESHOLD) return 'deep-right';
  if (dx > SWIPE_SHORT_THRESHOLD) return 'short-right';
  if (dx < -SWIPE_DEEP_THRESHOLD) return 'deep-left';
  if (dx < -SWIPE_SHORT_THRESHOLD) return 'short-left';
  return 'none';
}

export function resolveSwipeOutcome(dx: number): SwipeOutcome {
  const stage = classifySwipeStage(dx);
  switch (stage) {
    case 'deep-right':
      return 'move-evening';
    case 'short-right':
      return 'reveal-when';
    case 'deep-left':
      return 'complete-and-log';
    case 'short-left':
      return 'complete';
    case 'none':
      return 'none';
  }
}

export function createRowGestureState(
  taskId: string,
  startX: number,
  startY: number,
): RowGestureState {
  return {
    taskId,
    phase: 'pending',
    startX,
    startY,
    lastX: startX,
    lastY: startY,
    dx: 0,
    dy: 0,
    clampedDx: 0,
    stage: 'none',
    movedBeyondTap: false,
    cancelLongPress: false,
  };
}

export function stepRowGestureMove(
  state: RowGestureState,
  clientX: number,
  clientY: number,
): RowGestureState {
  if (state.phase === 'idle' || state.phase === 'scrolling') {
    return state;
  }

  const dx = clientX - state.startX;
  const dy = clientY - state.startY;
  const absDx = Math.abs(dx);
  const absDy = Math.abs(dy);

  if (state.phase === 'dragging') {
    return {
      ...state,
      lastX: clientX,
      lastY: clientY,
      dx,
      dy,
      movedBeyondTap: true,
      cancelLongPress: true,
    };
  }

  const cancelLongPress =
    state.cancelLongPress ||
    absDx > LONG_PRESS_MOVE_TOLERANCE ||
    absDy > LONG_PRESS_MOVE_TOLERANCE;

  const movedBeyondTap = state.movedBeyondTap || absDx > 6 || absDy > 6;

  if (state.phase === 'pending') {
    if (absDy >= VERTICAL_DISAMBIGUATION_MIN_DY && shouldYieldToVerticalScroll(dx, dy)) {
      return {
        ...state,
        phase: 'scrolling',
        lastX: clientX,
        lastY: clientY,
        dx: 0,
        dy,
        clampedDx: 0,
        stage: 'none',
        movedBeyondTap: true,
        cancelLongPress: true,
      };
    }

    if (absDx >= SWIPE_ACTIVATE_THRESHOLD && !shouldYieldToVerticalScroll(dx, dy)) {
      const clampedDx = clampSwipeOffset(dx);
      return {
        ...state,
        phase: 'swiping',
        lastX: clientX,
        lastY: clientY,
        dx,
        dy,
        clampedDx,
        stage: classifySwipeStage(dx),
        movedBeyondTap: true,
        cancelLongPress: true,
      };
    }

    return {
      ...state,
      lastX: clientX,
      lastY: clientY,
      dx,
      dy,
      movedBeyondTap,
      cancelLongPress,
    };
  }

  // phase === 'swiping'
  const clampedDx = clampSwipeOffset(dx);
  return {
    ...state,
    lastX: clientX,
    lastY: clientY,
    dx,
    dy,
    clampedDx,
    stage: classifySwipeStage(dx),
    movedBeyondTap: true,
    cancelLongPress: true,
  };
}

export function triggerRowLongPress(state: RowGestureState): RowGestureState {
  if (state.phase !== 'pending' || state.cancelLongPress) {
    return state;
  }
  return {
    ...state,
    phase: 'dragging',
    movedBeyondTap: true,
    cancelLongPress: true,
  };
}

export function finishRowGesture(state: RowGestureState): {
  outcome: SwipeOutcome;
  wasDragging: boolean;
  wasTap: boolean;
} {
  if (state.phase === 'dragging') {
    return { outcome: 'none', wasDragging: true, wasTap: false };
  }
  if (state.phase === 'swiping') {
    return {
      outcome: resolveSwipeOutcome(state.dx),
      wasDragging: false,
      wasTap: false,
    };
  }
  return {
    outcome: 'none',
    wasDragging: false,
    wasTap: state.phase === 'pending' && !state.movedBeyondTap,
  };
}

export function resolveDropTargetAtPoint(
  clientX: number,
  clientY: number,
  draggedTaskId: string,
  doc: Document = document,
): { target: DragDropTarget; rowEl: HTMLElement | null; sectionEl: HTMLElement | null } {
  const under = doc.elementFromPoint?.(clientX, clientY) as HTMLElement | null;
  if (!under) {
    return { target: null, rowEl: null, sectionEl: null };
  }

  const rowEl = under.closest<HTMLElement>('[data-task-id]');
  const sectionEl = under.closest<HTMLElement>(
    '[data-drop-evening], [data-drop-carried-over], [data-drop-daytime], [data-drop-date], [data-date]',
  );

  const inCarriedOver = Boolean(
    rowEl?.closest('[data-drop-carried-over="1"]') ??
      sectionEl?.closest('[data-drop-carried-over="1"]'),
  );
  if (inCarriedOver) {
    const escapedId =
      typeof CSS !== 'undefined' && typeof CSS.escape === 'function'
        ? CSS.escape(draggedTaskId)
        : draggedTaskId;
    const draggedRowEl = doc.querySelector<HTMLElement>(`[data-task-id="${escapedId}"]`);
    const draggedIsCarriedOver = Boolean(draggedRowEl?.closest('[data-drop-carried-over="1"]'));
    if (!draggedIsCarriedOver) {
      return { target: null, rowEl: null, sectionEl: null };
    }
    if (rowEl && rowEl.dataset.taskId && rowEl.dataset.taskId !== draggedTaskId) {
      const rect = rowEl.getBoundingClientRect();
      const position: 'before' | 'after' =
        clientY - rect.top < rect.height / 2 ? 'before' : 'after';
      return {
        target: {
          kind: 'row',
          taskId: rowEl.dataset.taskId,
          position,
        },
        rowEl,
        sectionEl: null,
      };
    }
    return { target: null, rowEl: null, sectionEl: null };
  }

  if (rowEl && rowEl.dataset.taskId && rowEl.dataset.taskId !== draggedTaskId) {
    const rect = rowEl.getBoundingClientRect();
    const position: 'before' | 'after' =
      clientY - rect.top < rect.height / 2 ? 'before' : 'after';
    return {
      target: {
        kind: 'row',
        taskId: rowEl.dataset.taskId,
        position,
      },
      rowEl,
      sectionEl,
    };
  }

  const heading = resolveHeadingDropTarget(under);
  if (heading) {
    return {
      target: { kind: 'heading', headingId: heading.headingId },
      rowEl: null,
      sectionEl: heading.element,
    };
  }

  if (sectionEl) {
    if (sectionEl.dataset.dropEvening !== undefined) {
      return { target: { kind: 'evening' }, rowEl: null, sectionEl };
    }
    const dateIso = sectionEl.dataset.dropDate ?? sectionEl.dataset.date;
    if (dateIso) {
      return { target: { kind: 'date', dateIso }, rowEl: null, sectionEl };
    }
    if (sectionEl.dataset.dropDaytime !== undefined) {
      return { target: { kind: 'daytime' }, rowEl: null, sectionEl };
    }
  }

  return { target: null, rowEl: null, sectionEl: null };
}

export interface TouchDragDomSession {
  update: (clientX: number, clientY: number) => DragDropTarget;
  destroy: () => DragDropTarget;
}

export function startTouchDragDomSession(
  taskId: string,
  title: string,
  startX: number,
  startY: number,
  sourceRowEl: HTMLElement | null,
  doc: Document = document,
): TouchDragDomSession {
  const ghost = doc.createElement('div');
  ghost.className = 'touch-drag-ghost';
  ghost.setAttribute('data-testid', 'touch-drag-ghost');
  const gripSpan = doc.createElement('span');
  gripSpan.className = 'touch-drag-ghost-icon';
  gripSpan.textContent = '↕';
  const titleSpan = doc.createElement('span');
  titleSpan.className = 'touch-drag-ghost-title';
  titleSpan.textContent = title || 'Moving task';
  ghost.append(gripSpan, titleSpan);
  ghost.style.top = `${Math.max(12, startY - 22)}px`;
  doc.body.appendChild(ghost);

  sourceRowEl?.classList.add('mob-dragging');
  doc.body.classList.add('is-dragging-task');

  let activeDropLine: HTMLDivElement | null = null;
  let activeSectionEl: HTMLElement | null = null;
  let lastTarget: DragDropTarget = null;

  function clearIndicators(): void {
    activeDropLine?.remove();
    activeDropLine = null;
    if (activeSectionEl) {
      activeSectionEl.classList.remove('drop-hover', 'drop-target-active');
      activeSectionEl = null;
    }
  }

  function update(clientX: number, clientY: number): DragDropTarget {
    ghost.style.top = `${Math.max(12, clientY - 22)}px`;
    clearIndicators();

    const resolved = resolveDropTargetAtPoint(clientX, clientY, taskId, doc);
    lastTarget = resolved.target;

    if (resolved.target?.kind === 'row' && resolved.rowEl) {
      const line = doc.createElement('div');
      line.className = 'magic-drop-line';
      line.setAttribute('data-testid', 'magic-drop-line');
      if (resolved.target.position === 'before') {
        resolved.rowEl.before(line);
      } else {
        resolved.rowEl.after(line);
      }
      activeDropLine = line;
    }

    if (resolved.sectionEl) {
      resolved.sectionEl.classList.add(
        resolved.target?.kind === 'heading' ? 'drop-target-active' : 'drop-hover',
      );
      activeSectionEl = resolved.sectionEl;
      if (resolved.target?.kind === 'evening' && !activeDropLine) {
        const line = doc.createElement('div');
        line.className = 'magic-drop-line';
        line.setAttribute('data-testid', 'magic-drop-line');
        resolved.sectionEl.appendChild(line);
        activeDropLine = line;
      }
    }

    return lastTarget;
  }

  function destroy(): DragDropTarget {
    clearIndicators();
    ghost.remove();
    sourceRowEl?.classList.remove('mob-dragging');
    doc.body.classList.remove('is-dragging-task');
    return lastTarget;
  }

  // Initial target probe
  update(startX, startY);

  return { update, destroy };
}

export function reorderTaskIds(
  ids: readonly string[],
  draggedId: string,
  targetId: string,
  position: 'before' | 'after',
): string[] {
  if (draggedId === targetId) return [...ids];
  const rest = ids.filter((id) => id !== draggedId);
  const targetIndex = rest.indexOf(targetId);
  if (targetIndex === -1) return [...ids];
  const insertAt = position === 'after' ? targetIndex + 1 : targetIndex;
  rest.splice(insertAt, 0, draggedId);
  return rest;
}
