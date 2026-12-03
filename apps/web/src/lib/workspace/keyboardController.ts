import type { SelectionModifiers, SelectionStore } from '../../features/batch-dock/selectionStore.svelte';
import { shouldTriggerTypeToSearch } from '../../features/command-palette/typeToSearch';
import type { RowReorderPayload } from '../../features/dnd';
import type { BuiltInViewKind } from '../../features/views/router.svelte';
import type { PlanningBucket } from '../engine';
import { createDesktopKeyAdapter } from '../keyboard/desktop-map';
import { createKeyboardRouter, type ShortcutBinding } from '../keyboard/router';

export interface KeyboardState {
  readonly isMobile: boolean;
  readonly quickFindOpen: boolean;
  readonly preferencesOpen: boolean;
  readonly quickEntryOpen: boolean;
  readonly tagManagerOpen: boolean;
  readonly shortcutsHubOpen: boolean;
  readonly hasOpenSurface: boolean;
  readonly editingTaskId: string | null;
  readonly activeTaskId: string | null;
  readonly inProject: boolean;
  readonly todayIso: string;
}

export interface KeyboardActions {
  quickCapture(): void;
  toggleFocusMode(): void;
  toggleTheme(): void;
  toggleQuickFind(): void;
  toggleSchedule(): void;
  logCompletedSweep(): void;
  openShortcutsHub(): void;
  openPreferences(): void;
  closeShortcutsHub(): void;
  closeTagManager(): void;
  undo(): void;
  activateTagSlot(slot: number): void;
  selectBuiltIn(kind: BuiltInViewKind): void;
  newTask(): void;
  canCreateBelowSelection(event: KeyboardEvent): boolean;
  newBelowSelection(): void;
  newProject(): void;
  newHeading(): void;
  editTask(id: string): void;
  openTagManager(): void;
  scheduleTask(id: string, planning: PlanningBucket, evening: boolean): void;
  scheduleBatch(planning: PlanningBucket, evening: boolean): void;
  moveTaskToEvening(id: string): void;
  moveBatchToEvening(): void;
  completeTask(id: string): void;
  completeBatch(): void;
  cancelTask(id: string): void;
  duplicateTask(id: string): void;
  duplicateBatch(): void;
  reorder(payload: RowReorderPayload): void;
  showParentList(id: string): void;
  openQuickFindWithSeed(seed: string): void;
}

export interface KeyboardControllerOptions {
  isDesktop: boolean;
  isMac?: boolean;
  state: KeyboardState;
  selection: SelectionStore;
  visibleTaskIds(): readonly string[];
  focusTaskRow(id: string): void;
  actions: KeyboardActions;
}

export type RowDirection = 'up' | 'down';

const NUMERIC_VIEWS: readonly BuiltInViewKind[] = [
  'inbox', 'today', 'upcoming', 'anytime', 'someday', 'logbook',
];

function adjacentId(ids: readonly string[], id: string, direction: RowDirection): string | undefined {
  const index = ids.indexOf(id);
  return index < 0 ? undefined : ids[index + (direction === 'up' ? -1 : 1)];
}

/** Dispatch workspace shortcuts using live state. The shell supplies effects, including focus. */
export function createKeyboardController(options: KeyboardControllerOptions) {
  const { isDesktop, isMac, state, selection, visibleTaskIds, focusTaskRow, actions } = options;
  const keyboard = createKeyboardRouter(createDesktopKeyAdapter({ isDesktop, isMac }));
  const noOverlayOpen = (): boolean =>
    !state.quickFindOpen && !state.preferencesOpen && !state.quickEntryOpen && !state.hasOpenSurface;
  const canSelect = (): boolean =>
    !state.isMobile && !state.editingTaskId && !state.tagManagerOpen && !state.shortcutsHubOpen && noOverlayOpen();
  const bind = (
    id: string,
    keys: ShortcutBinding['keys'],
    handler: () => void,
    when?: ShortcutBinding['when'],
  ): void => {
    keyboard.register({ id, keys, handler: () => handler(), when });
  };
  const withActiveTask = (act: (id: string) => void): void => {
    const id = state.activeTaskId;
    if (id) act(id);
  };
  const singleOrBatch = (single: (id: string) => void, batch: () => void): void => {
    if (selection.count > 1) batch();
    else withActiveTask(single);
  };

  function navigateRow(direction: RowDirection, currentId: string): void {
    const nextId = adjacentId(visibleTaskIds(), currentId, direction);
    if (!nextId) return;
    selection.selectOnly(nextId);
    focusTaskRow(nextId);
  }

  function reorder(direction: RowDirection): void {
    withActiveTask((activeId) => {
      const orderedIds = [...visibleTaskIds()];
      const targetTaskId = adjacentId(orderedIds, activeId, direction);
      if (!targetTaskId) return;
      actions.reorder({
        draggedIds: selection.isSelected(activeId) && selection.count > 1 ? [...selection.ids] : [activeId],
        targetTaskId,
        edge: direction === 'up' ? 'above' : 'below',
        orderedIds,
        targetZone: null,
      });
    });
  }

  bind('quick-entry', 'Ctrl+Space', actions.quickCapture, () => !state.isMobile && noOverlayOpen());
  bind('toggle-focus', 'f', actions.toggleFocusMode, noOverlayOpen);
  bind('toggle-theme', 't', actions.toggleTheme, noOverlayOpen);
  bind('quick-find', ['Mod+k', '/'], actions.toggleQuickFind,
    (event) => event.metaKey || event.ctrlKey || noOverlayOpen());
  bind('open-schedule', 's', actions.toggleSchedule, () => state.isMobile && noOverlayOpen());
  bind('log-completed-sweep', 'Mod+Shift+y', actions.logCompletedSweep);
  bind('open-shortcuts-hub', '?', actions.openShortcutsHub, noOverlayOpen);
  bind('open-preferences-view', 'Mod+,', actions.openPreferences);
  bind('select-all-visible', 'Mod+a', () => {
    const visible = visibleTaskIds();
    if (visible.length > 0) selection.selectAll(visible);
  }, canSelect);
  bind('clear-selection-or-hub', 'Escape', () => {
    if (selection.hasSelection) selection.clear();
    else if (state.shortcutsHubOpen) actions.closeShortcutsHub();
    else if (state.tagManagerOpen) actions.closeTagManager();
  }, () => !state.editingTaskId && noOverlayOpen() &&
    (selection.hasSelection || state.shortcutsHubOpen || state.tagManagerOpen));
  bind('undo-task-mutation', 'Mod+z', actions.undo);

  for (let slot = 1; slot <= 6; slot += 1) {
    bind(`tag-quick-key-${slot}`, `Alt+${slot}`, () => actions.activateTagSlot(slot));
  }
  NUMERIC_VIEWS.forEach((kind, index) => {
    bind(`nav-${kind}`, String(index + 1), () => actions.selectBuiltIn(kind), noOverlayOpen);
  });

  bind('new-task', 'Mod+n', actions.newTask, () => (!state.isMobile || isDesktop) && noOverlayOpen());
  bind('new-below-selection', 'Space', actions.newBelowSelection, (event) =>
    (isDesktop || !state.isMobile) && noOverlayOpen() && !state.editingTaskId &&
    actions.canCreateBelowSelection(event));

  if (isDesktop) {
    function schedule(planning: PlanningBucket): void {
      singleOrBatch(
        (id) => actions.scheduleTask(id, planning, false),
        () => actions.scheduleBatch(planning, false),
      );
    }

    bind('new-project', 'Alt+Mod+n', actions.newProject, noOverlayOpen);
    bind('new-heading', 'Shift+Mod+n', actions.newHeading, () => noOverlayOpen() && state.inProject);
    bind('add-checklist', 'Shift+Mod+c', () => withActiveTask(actions.editTask), noOverlayOpen);
    bind('schedule-today', 'Mod+t', () => schedule({ scheduled: state.todayIso }), noOverlayOpen);
    bind('schedule-evening', 'Mod+e', () =>
      singleOrBatch(actions.moveTaskToEvening, actions.moveBatchToEvening), noOverlayOpen);
    bind('schedule-anytime', 'Mod+r', () => schedule('active'), noOverlayOpen);
    bind('schedule-someday', 'Mod+o', () => schedule('someday'), noOverlayOpen);
    bind('edit-deadline', 'Shift+Mod+d', () => withActiveTask(actions.editTask), noOverlayOpen);
    bind('edit-repeat', 'Shift+Mod+r', () => withActiveTask(actions.editTask), noOverlayOpen);
    bind('edit-tags', 'Shift+Mod+t', () => {
      if (state.activeTaskId) actions.editTask(state.activeTaskId);
      else actions.openTagManager();
    }, noOverlayOpen);
    bind('complete-task', 'Mod+k', () => singleOrBatch(actions.completeTask, actions.completeBatch), noOverlayOpen);
    bind('cancel-task', 'Alt+Mod+k', () => withActiveTask(actions.cancelTask), noOverlayOpen);
    bind('move-task', 'Shift+Mod+m', () => withActiveTask(actions.editTask), noOverlayOpen);
    bind('duplicate-task', 'Mod+d', () => singleOrBatch(actions.duplicateTask, actions.duplicateBatch), noOverlayOpen);
    bind('reorder-up', 'Mod+ArrowUp', () => reorder('up'), noOverlayOpen);
    bind('reorder-down', 'Mod+ArrowDown', () => reorder('down'), noOverlayOpen);
    bind('show-parent-list', 'Mod+l', () => withActiveTask(actions.showParentList), noOverlayOpen);
  }

  function handleKeydown(event: KeyboardEvent): void {
    if (keyboard.handleKeydown(event)) return;
    if (!shouldTriggerTypeToSearch(event, { isBlocked: !canSelect() })) return;
    event.preventDefault();
    actions.openQuickFindWithSeed(event.key);
  }

  return {
    navigateRow,
    selectRow(id: string, modifiers: SelectionModifiers): void {
      selection.handleRowClick(id, modifiers, visibleTaskIds());
    },
    attach(target: EventTarget): () => void {
      const listener = (event: Event): void => {
        if (event instanceof KeyboardEvent) handleKeydown(event);
      };
      target.addEventListener('keydown', listener);
      return () => target.removeEventListener('keydown', listener);
    },
  };
}
