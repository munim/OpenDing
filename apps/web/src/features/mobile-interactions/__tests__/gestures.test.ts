import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  classifySwipeStage,
  createRowGestureState,
  finishRowGesture,
  LONG_PRESS_DELAY_MS,
  reorderTaskIds,
  resolveDropTargetAtPoint,
  resolveSwipeOutcome,
  shouldYieldToVerticalScroll,
  startTouchDragDomSession,
  stepRowGestureMove,
  triggerRowLongPress,
} from '../gestures';

describe('mobile touch gesture state machine', () => {
  afterEach(() => {
    document.body.innerHTML = '';
    document.body.className = '';
    vi.restoreAllMocks();
  });

  it('yields immediately to vertical scroll when |dy| > |dx| * 0.8', () => {
    expect(shouldYieldToVerticalScroll(10, 9)).toBe(true); // 9 > 8
    expect(shouldYieldToVerticalScroll(10, 8)).toBe(false); // 8 === 8
    expect(shouldYieldToVerticalScroll(20, 17)).toBe(true); // 17 > 16
    expect(shouldYieldToVerticalScroll(20, 10)).toBe(false); // 10 < 16

    let state = createRowGestureState('task-1', 100, 200);
    state = stepRowGestureMove(state, 108, 208); // dx=8, dy=8 -> 8 > 6.4 -> scrolling
    expect(state.phase).toBe('scrolling');
    expect(state.cancelLongPress).toBe(true);

    // Subsequent horizontal movement while scrolling must stay yielded
    state = stepRowGestureMove(state, 240, 210);
    expect(state.phase).toBe('scrolling');
    expect(finishRowGesture(state)).toEqual({
      outcome: 'none',
      wasDragging: false,
      wasTap: false,
    });
  });

  it('classifies short & deep horizontal swipe thresholds in both directions', () => {
    expect(classifySwipeStage(40)).toBe('none');
    expect(classifySwipeStage(64)).toBe('short-right');
    expect(classifySwipeStage(130)).toBe('deep-right');
    expect(classifySwipeStage(-40)).toBe('none');
    expect(classifySwipeStage(-70)).toBe('short-left');
    expect(classifySwipeStage(-130)).toBe('deep-left');

    expect(resolveSwipeOutcome(64)).toBe('reveal-when');
    expect(resolveSwipeOutcome(130)).toBe('move-evening');
    expect(resolveSwipeOutcome(-70)).toBe('complete');
    expect(resolveSwipeOutcome(-130)).toBe('complete-and-log');
    expect(resolveSwipeOutcome(15)).toBe('none');
  });

  it('transitions through swiping phases cleanly on horizontal movement', () => {
    let state = createRowGestureState('task-1', 100, 200);
    state = stepRowGestureMove(state, 125, 202); // dx=25, dy=2 -> swiping
    expect(state.phase).toBe('swiping');
    expect(state.stage).toBe('none');

    state = stepRowGestureMove(state, 172, 203); // dx=72 -> short-right
    expect(state.stage).toBe('short-right');
    expect(finishRowGesture(state).outcome).toBe('reveal-when');

    state = stepRowGestureMove(state, 232, 204); // dx=132 -> deep-right
    expect(state.stage).toBe('deep-right');
    expect(finishRowGesture(state).outcome).toBe('move-evening');
  });

  it('activates long-press drag after 350ms hold and cancels if pointer moves > 8px', () => {
    expect(LONG_PRESS_DELAY_MS).toBe(350);

    // Stationary hold activates dragging
    const held = createRowGestureState('task-1', 100, 200);
    const dragging = triggerRowLongPress(held);
    expect(dragging.phase).toBe('dragging');
    expect(finishRowGesture(dragging)).toEqual({
      outcome: 'none',
      wasDragging: true,
      wasTap: false,
    });

    // Moving > 8px before 350ms cancels long-press eligibility
    const moved = stepRowGestureMove(createRowGestureState('task-2', 100, 200), 112, 200);
    expect(moved.cancelLongPress).toBe(true);
    expect(triggerRowLongPress(moved).phase).toBe('pending');
  });

  it('renders .touch-drag-ghost and .magic-drop-line and resolves Evening and Row drop targets', () => {
    const rowA = document.createElement('li');
    rowA.dataset.taskId = 'task-a';
    const rowB = document.createElement('li');
    rowB.dataset.taskId = 'task-b';
    rowB.getBoundingClientRect = () =>
      ({ top: 100, bottom: 150, height: 50, left: 0, right: 390, width: 390 }) as DOMRect;

    const eveningSec = document.createElement('section');
    eveningSec.dataset.dropEvening = '1';

    document.body.append(rowA, rowB, eveningSec);

    const elemMock = vi.fn().mockReturnValue(rowB);
    Object.defineProperty(document, 'elementFromPoint', {
      configurable: true,
      writable: true,
      value: elemMock,
    });

    const session = startTouchDragDomSession('task-a', 'Ship M1-11', 120, 140, rowA);
    expect(document.querySelector('.touch-drag-ghost')).not.toBeNull();
    expect(document.querySelector('.magic-drop-line')).not.toBeNull();
    expect(rowA.classList.contains('mob-dragging')).toBe(true);
    expect(document.body.classList.contains('is-dragging-task')).toBe(true);

    // Point near bottom half of rowB -> drop after rowB
    expect(resolveDropTargetAtPoint(120, 140, 'task-a').target).toEqual({
      kind: 'row',
      taskId: 'task-b',
      position: 'after',
    });

    // Move over This Evening section -> drop onto evening
    elemMock.mockReturnValue(eveningSec);
    const eveTarget = session.update(120, 320);
    expect(eveTarget).toEqual({ kind: 'evening' });
    expect(eveningSec.classList.contains('drop-hover')).toBe(true);
    expect(document.querySelector('.magic-drop-line')).not.toBeNull();

    // Cleanup on destroy
    const finalTarget = session.destroy();
    expect(finalTarget).toEqual({ kind: 'evening' });
    expect(document.querySelector('.touch-drag-ghost')).toBeNull();
    expect(document.querySelector('.magic-drop-line')).toBeNull();
    expect(eveningSec.classList.contains('drop-hover')).toBe(false);
    expect(document.body.classList.contains('is-dragging-task')).toBe(false);
  });

  it('reorders task IDs cleanly before or after a target row', () => {
    expect(reorderTaskIds(['a', 'b', 'c'], 'c', 'a', 'before')).toEqual(['c', 'a', 'b']);
    expect(reorderTaskIds(['a', 'b', 'c'], 'a', 'c', 'after')).toEqual(['b', 'c', 'a']);
    expect(reorderTaskIds(['a', 'b', 'c'], 'b', 'b', 'before')).toEqual(['a', 'b', 'c']);
  });

  it('disallows touch dropping Today tasks into Carried over while allowing reorder within Carried over', () => {
    const carriedSec = document.createElement('div');
    carriedSec.dataset.dropCarriedOver = '1';
    const co1 = document.createElement('li');
    co1.dataset.taskId = 'co-1';
    const co2 = document.createElement('li');
    co2.dataset.taskId = 'co-2';
    co2.getBoundingClientRect = () =>
      ({ top: 100, bottom: 140, height: 40, left: 0, right: 390, width: 390 }) as DOMRect;
    carriedSec.append(co1, co2);

    const todaySec = document.createElement('div');
    todaySec.dataset.dropDaytime = '1';
    const td1 = document.createElement('li');
    td1.dataset.taskId = 'td-1';
    todaySec.append(td1);

    document.body.append(carriedSec, todaySec);

    const elemMock = vi.fn().mockReturnValue(co2);
    Object.defineProperty(document, 'elementFromPoint', {
      configurable: true,
      writable: true,
      value: elemMock,
    });

    // Today task over Carried over row -> disallowed (no target, no magic drop line)
    const todaySession = startTouchDragDomSession('td-1', 'Today item', 120, 110, td1);
    expect(todaySession.update(120, 110)).toBeNull();
    expect(document.querySelector('.magic-drop-line')).toBeNull();
    expect(carriedSec.classList.contains('drop-hover')).toBe(false);
    todaySession.destroy();

    // Carried over task over another Carried over row -> allowed row reorder
    const coSession = startTouchDragDomSession('co-1', 'Carryover item', 120, 130, co1);
    expect(coSession.update(120, 130)).toEqual({
      kind: 'row',
      taskId: 'co-2',
      position: 'after',
    });
    expect(document.querySelector('.magic-drop-line')).not.toBeNull();
    coSession.destroy();
  });
});
