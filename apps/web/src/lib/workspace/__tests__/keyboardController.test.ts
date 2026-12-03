import { describe, expect, it, vi } from 'vitest';
import { createSelectionStore } from '../../../features/batch-dock/selectionStore.svelte';
import { createKeyboardController, type KeyboardActions, type KeyboardState } from '../keyboardController';
import { VisibleTaskRows } from '../visibleTaskRows.svelte';

function setup(isDesktop = true) {
  const state = {
    isMobile: false, quickFindOpen: false, preferencesOpen: false, quickEntryOpen: false,
    tagManagerOpen: false, shortcutsHubOpen: false, hasOpenSurface: false,
    editingTaskId: null, activeTaskId: null, inProject: false, todayIso: '2026-12-02',
  } as { -readonly [K in keyof KeyboardState]: KeyboardState[K] };
  const actions = {
    quickCapture: vi.fn(), toggleFocusMode: vi.fn(), toggleTheme: vi.fn(), toggleQuickFind: vi.fn(),
    toggleSchedule: vi.fn(), logCompletedSweep: vi.fn(), openShortcutsHub: vi.fn(),
    openPreferences: vi.fn(), closeShortcutsHub: vi.fn(), closeTagManager: vi.fn(), undo: vi.fn(),
    activateTagSlot: vi.fn(), selectBuiltIn: vi.fn(), newTask: vi.fn(),
    canCreateBelowSelection: vi.fn(() => false), newBelowSelection: vi.fn(), newProject: vi.fn(),
    newHeading: vi.fn(), editTask: vi.fn(), openTagManager: vi.fn(), scheduleTask: vi.fn(),
    scheduleBatch: vi.fn(), moveTaskToEvening: vi.fn(), moveBatchToEvening: vi.fn(),
    completeTask: vi.fn(), completeBatch: vi.fn(), cancelTask: vi.fn(), duplicateTask: vi.fn(),
    duplicateBatch: vi.fn(), reorder: vi.fn(), showParentList: vi.fn(), openQuickFindWithSeed: vi.fn(),
  } satisfies KeyboardActions;
  const selection = createSelectionStore();
  const rows = new VisibleTaskRows();
  const focusTaskRow = vi.fn();
  const controller = createKeyboardController({
    isDesktop, isMac: false, state, selection, visibleTaskIds: () => rows.ids, focusTaskRow, actions,
  });
  const target = document.createElement('div');
  const detach = controller.attach(target);
  function press(key: string, init?: KeyboardEventInit, source: EventTarget = target) {
    const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init });
    source.dispatchEvent(event);
    return event;
  }
  return { actions, controller, detach, focusTaskRow, press, rows, selection, state, target };
}

const ctrl = { ctrlKey: true };
const section = (...ids: string[]) => ids.map((id) => ({ id }));

describe('keyboardController', () => {
  it('navigates and extends a range in the live section order without inspecting rendered rows', () => {
    const { actions, controller, focusTaskRow, press, rows, selection, state } = setup();
    let showFirstSection = true;
    const leave = rows.register(() => [showFirstSection ? section('b', 'a') : [], section('d', 'c')]);
    controller.navigateRow('down', 'b');
    expect(selection.ids).toEqual(['a']);
    expect(focusTaskRow).toHaveBeenLastCalledWith('a');
    controller.selectRow('c', { shiftKey: true });
    expect(selection.ids).toEqual(['a', 'd', 'c']);
    controller.selectRow('d', { shiftKey: true });
    expect(selection.ids).toEqual(['a', 'd']);

    showFirstSection = false;
    press('a', ctrl);
    expect(selection.ids).toEqual(['d', 'c']);
    controller.navigateRow('down', 'a'); // a collapsed out of the view
    controller.navigateRow('down', 'c'); // no wrap at end
    expect(focusTaskRow).toHaveBeenCalledTimes(1);
    state.activeTaskId = 'c';
    press('ArrowUp', ctrl);
    expect(actions.reorder).toHaveBeenCalledWith({
      draggedIds: ['d', 'c'], targetTaskId: 'd', edge: 'above', orderedIds: ['d', 'c'], targetZone: null,
    });
    leave();
    press('ArrowUp', ctrl);
    expect(actions.reorder).toHaveBeenCalledTimes(1);
  });

  it('does not let teardown of a previous view clear a replacement reader', () => {
    const { press, rows, selection, controller, focusTaskRow } = setup(false);
    const leaveOld = rows.register(() => [section('old-1', 'old-2')]);
    const leaveNew = rows.register(() => [section('new')]);
    leaveOld();
    press('a', ctrl);
    expect(selection.ids).toEqual(['new']);
    leaveNew();
    press('Escape');
    press('a', ctrl);
    controller.navigateRow('down', 'old-1');
    expect(selection.ids).toEqual([]);
    expect(focusTaskRow).not.toHaveBeenCalled();
  });

  it('preserves desktop command precedence, batch dispatch, editing and undo', () => {
    const { actions, press, selection, state } = setup();
    state.activeTaskId = 'active';
    press('k', ctrl);
    expect(actions.completeTask).toHaveBeenCalledWith('active');
    expect(actions.toggleQuickFind).not.toHaveBeenCalled();
    press('f', ctrl);
    expect(actions.toggleQuickFind).toHaveBeenCalledWith();
    press('d', { ...ctrl, shiftKey: true });
    expect(actions.editTask).toHaveBeenCalledWith('active');
    selection.selectAll(['second', 'active']);
    press('t', ctrl);
    expect(actions.scheduleBatch).toHaveBeenCalledWith({ scheduled: '2026-12-02' }, false);
    expect(actions.scheduleTask).not.toHaveBeenCalled();
    press('2', { altKey: true });
    expect(actions.activateTagSlot).toHaveBeenCalledWith(2);
    press('z', ctrl);
    expect(actions.undo).toHaveBeenCalledWith();
    press('Escape');
    expect(selection.ids).toEqual([]);
  });

  it('keeps focus and type-to-search out of inputs, overlays and mobile, and detaches cleanly', () => {
    const { actions, detach, press, state, target } = setup(false);
    const input = document.createElement('textarea');
    target.append(input);
    press('f', {}, input);
    press('b', {}, input);
    press('z', ctrl, input);
    press('b', { isComposing: true });
    expect(actions.toggleFocusMode).not.toHaveBeenCalled();
    expect(actions.openQuickFindWithSeed).not.toHaveBeenCalled();
    expect(actions.undo).not.toHaveBeenCalled();

    press('f');
    expect(actions.toggleFocusMode).toHaveBeenCalledOnce();
    expect(press('B').defaultPrevented).toBe(true);
    expect(actions.openQuickFindWithSeed).toHaveBeenLastCalledWith('B');
    state.editingTaskId = 'active';
    press('b');
    state.editingTaskId = null;
    state.hasOpenSurface = true;
    press('f');
    press('b');
    press('k', ctrl); // Web Quick Find still permits its modified shortcut.
    expect(actions.toggleQuickFind).toHaveBeenCalledOnce();
    state.hasOpenSurface = false;
    state.isMobile = true;
    press('b');
    press('s');
    expect(actions.toggleSchedule).toHaveBeenCalledWith();
    detach();
    press('f');
    press('z', ctrl);
    expect(actions.toggleFocusMode).toHaveBeenCalledOnce();
    expect(actions.openQuickFindWithSeed).toHaveBeenCalledOnce();
    expect(actions.undo).not.toHaveBeenCalled();
  });
});
