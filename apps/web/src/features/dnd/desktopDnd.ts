import type { OrderContext, Task } from '../../lib/engine/client';
import type { HeadingEntity } from '../views/model';
import type { AppRoute } from '../views/router.svelte';

export const DND_MIME_TYPE = 'text/opending-task-id';

const HEADING_DROP_TARGET_SELECTOR = '[data-heading-dropzone]';
const HEADING_HEADER_SELECTOR = '.sec-head, .proj-sec-head';

/**
 * Interactive descendants inside a draggable task row that must never initiate
 * a row drag on click or minor pointer jitter (while row body and `.te-drag-grip`
 * remain draggable).
 */
export const DRAG_BLOCKED_SELECTOR = [
  'button',
  'input',
  'textarea',
  'select',
  'option',
  'label',
  'a',
  'form',
  '.chk',
  '.te-chk-badge',
  '.te-dl-flag',
  '.te-tag',
  '.whisper-tag',
  '.te-breadcrumb',
  '.parent-link',
  '.te-inbox-pill',
  '.te-checklist-peek-slot',
  '[role="button"]',
  '[role="checkbox"]',
  '[role="link"]',
  '[role="textbox"]',
  '[role="switch"]',
  '[contenteditable="true"]',
  '[contenteditable=""]',
  '[data-no-drag="true"]',
].join(', ');

function toElement(target: EventTarget | null): Element | null {
  if (!target || typeof target !== 'object') return null;
  if ('closest' in target && typeof target.closest === 'function') {
    return target as Element;
  }
  if ('parentElement' in target) {
    return (target as Node).parentElement;
  }
  return null;
}

export function isDragBlockedTarget(target: EventTarget | null): boolean {
  const el = toElement(target);
  if (!el) return false;
  return Boolean(el.closest(DRAG_BLOCKED_SELECTOR));
}

export type DropEdge = 'above' | 'below';
export type TodayDropZone = 'daytime' | 'evening' | null;

export interface RowReorderPayload {
  draggedIds: string[];
  targetTaskId: string;
  edge: DropEdge;
  orderedIds: string[];
  targetZone: TodayDropZone;
}

export interface HeadingDropPayload {
  draggedIds: string[];
  headingId: string;
}

export interface DesktopDndOptions {
  getSelectedIds: () => readonly string[];
  getProjectHeadings?: () => readonly HeadingEntity[];
  onReorderRow: (payload: RowReorderPayload) => void | Promise<void>;
  onDropHeading?: (payload: HeadingDropPayload) => void | Promise<void>;
}

export function resolveHeadingDropTarget(
  target: Element | null,
  getProjectHeadings?: DesktopDndOptions['getProjectHeadings'],
): { element: HTMLElement; headingId: string } | null {
  if (!target || target.closest(HEADING_HEADER_SELECTOR)) return null;

  const element = target.closest<HTMLElement>(HEADING_DROP_TARGET_SELECTOR);
  if (
    !element ||
    element.closest(HEADING_HEADER_SELECTOR) ||
    element.closest('[data-heading-readonly]')
  ) {
    return null;
  }

  const groupEl = element.closest<HTMLElement>(
    '[data-heading-id], [data-testid^="project-heading-section-"]',
  );
  if (groupEl?.dataset.headingId) return { element, headingId: groupEl.dataset.headingId };

  const testId = groupEl?.dataset.testid;
  if (testId?.startsWith('project-heading-section-')) {
    const headingId = testId.slice('project-heading-section-'.length);
    return headingId ? { element, headingId } : null;
  }

  const title = (
    element.closest('.proj-heading-group') ??
    groupEl ??
    element.parentElement
  )
    ?.querySelector('h2.project-heading')
    ?.textContent?.trim();
  if (!title) return null;
  const headingId = getProjectHeadings?.().find((heading) => heading.title.trim() === title)?.id;
  return headingId ? { element, headingId } : null;
}

let activeDragIds: string[] = [];
const dragCleanupListeners = new Set<() => void>();
const dragStateListeners = new Set<(dragging: boolean) => void>();

function notifyTaskDragState(dragging: boolean): void {
  for (const listener of dragStateListeners) {
    listener(dragging);
  }
}

export function isTaskDragActive(): boolean {
  if (activeDragIds.length > 0) return true;
  if (typeof document !== 'undefined') {
    return document.body.classList.contains('is-dragging-task');
  }
  return false;
}

export function getActiveDragIds(): readonly string[] {
  return activeDragIds;
}

export function setActiveDragIds(ids: readonly string[]): void {
  activeDragIds = [...ids];
  notifyTaskDragState(isTaskDragActive());
}

export function clearActiveDragIds(): void {
  activeDragIds = [];
  notifyTaskDragState(isTaskDragActive());
}

export function onTaskDragStateChange(listener: (dragging: boolean) => void): () => void {
  dragStateListeners.add(listener);
  return () => {
    dragStateListeners.delete(listener);
  };
}

export function onTaskDragCleanup(listener: () => void): () => void {
  dragCleanupListeners.add(listener);
  return () => {
    dragCleanupListeners.delete(listener);
  };
}

/**
 * Clears active drag state, global dragging visuals, and any drop-zone hover
 * highlights. Needed on drop as well as `dragend` because unmounting a moved
 * dragged row causes browsers/WebViews to skip `dragend`.
 */
export function finishTaskDrag(): void {
  activeDragIds = [];
  if (typeof document !== 'undefined') {
    document.body.classList.remove('is-dragging-task');
    document
      .querySelectorAll<HTMLElement>('[data-testid="engine-task-row"].dragging')
      .forEach((el) => el.classList.remove('dragging'));
  }
  notifyTaskDragState(false);
  for (const listener of dragCleanupListeners) {
    listener();
  }
}

function isExplicitFileTransfer(
  dataTransfer:
    | Partial<Pick<DataTransfer, 'types' | 'files' | 'items'>>
    | null
    | undefined,
): boolean {
  if (!dataTransfer) return false;
  const types = dataTransfer.types ? Array.from(dataTransfer.types) : [];
  if (types.includes('Files')) return true;
  if (dataTransfer.files && dataTransfer.files.length > 0) return true;
  if (
    dataTransfer.items &&
    Array.from(dataTransfer.items).some((item) => item.kind === 'file')
  ) {
    return true;
  }
  return false;
}

export function hasTaskDragPayload(
  dataTransfer:
    | (Pick<DataTransfer, 'types' | 'getData'> &
        Partial<Pick<DataTransfer, 'files' | 'items'>>)
    | null
    | undefined,
): boolean {
  if (isExplicitFileTransfer(dataTransfer)) return false;
  if (activeDragIds.length > 0) return true;
  if (!dataTransfer) return false;
  const types = dataTransfer.types;
  if (types && types.length > 0) {
    return Array.from(types).includes(DND_MIME_TYPE);
  }
  if (typeof dataTransfer.getData === 'function') {
    return Boolean(
      dataTransfer.getData(DND_MIME_TYPE) || dataTransfer.getData('text/plain'),
    );
  }
  return false;
}

/**
 * Resolves the set of task IDs to drag:
 * when dragging a task that is part of a multi-selection (`length > 1`),
 * all selected tasks move together as a single batch.
 */
export function resolveDragTaskIds(
  draggedTaskId: string,
  selectedIds: readonly string[],
): string[] {
  if (selectedIds.length > 1 && selectedIds.includes(draggedTaskId)) {
    return [...selectedIds];
  }
  return [draggedTaskId];
}

export function parseTransferTaskIds(
  dataTransfer:
    | (Pick<DataTransfer, 'getData' | 'types'> &
        Partial<Pick<DataTransfer, 'files' | 'items'>>)
    | null
    | undefined,
  fallbackIds: readonly string[] = activeDragIds,
): string[] {
  if (isExplicitFileTransfer(dataTransfer)) return [];
  const customRaw = dataTransfer?.getData?.(DND_MIME_TYPE) || '';
  const hasCustomType = Boolean(
    dataTransfer?.types && Array.from(dataTransfer.types).includes(DND_MIME_TYPE),
  );
  const hasOtherExplicitTypes = Boolean(
    dataTransfer?.types && dataTransfer.types.length > 0 && !hasCustomType,
  );
  const plainRaw =
    !customRaw && (!hasOtherExplicitTypes || fallbackIds.length > 0)
      ? dataTransfer?.getData?.('text/plain') || ''
      : '';
  const raw = customRaw || plainRaw;
  const parsed = raw
    .split(',')
    .map((s) => s.trim())
    .filter(Boolean);
  if (parsed.length > 0) return parsed;
  return [...fallbackIds];
}

export function computeDropEdge(
  clientY: number,
  rect: { top: number; height: number },
): DropEdge {
  const midpoint = rect.top + rect.height / 2;
  return clientY < midpoint ? 'above' : 'below';
}

export function resolveOrderContextForRoute(
  route: AppRoute,
  userId: string,
  targetTask?: Task | null,
): OrderContext | null {
  if (route.kind === 'inbox') return 'inbox';
  if (route.kind === 'today') {
    return userId ? { personal_today: userId } : null;
  }
  if (route.kind === 'project') {
    if (
      targetTask?.parent &&
      'project' in targetTask.parent &&
      targetTask.parent.project.heading_id
    ) {
      return { heading: targetTask.parent.project.heading_id };
    }
    return { project: route.id };
  }
  if (route.kind === 'area') {
    return { area: route.id };
  }
  return null;
}

/**
 * Populates a native `DragEvent`'s `dataTransfer` with the resolved single or
 * multi-selected task IDs and tracks the active drag payload.
 */
export function prepareTaskDragTransfer(
  taskId: string,
  selectedIds: readonly string[],
  event: DragEvent,
): string[] {
  const ids = resolveDragTaskIds(taskId, selectedIds);
  setActiveDragIds(ids);
  const serialized = ids.join(',');
  event.dataTransfer?.setData(DND_MIME_TYPE, serialized);
  event.dataTransfer?.setData('text/plain', serialized);
  if (event.dataTransfer) {
    event.dataTransfer.effectAllowed = 'move';
  }
  return ids;
}

/**
 * Svelte action attached to the workspace sheet container to provide crisp
 * `drop-above` / `drop-below` insertion indicators, fractional row reordering,
 * and project heading drop zones while coexisting cleanly with native
 * Sidebar, Upcoming day-block, Daytime, and This Evening drop handlers.
 */
export function desktopDnd(
  node: HTMLElement,
  initialOptions: DesktopDndOptions,
): { update: (next: DesktopDndOptions) => void; destroy: () => void } {
  let options = initialOptions;
  let hoveredRowEl: HTMLElement | null = null;
  let hoveredEdge: DropEdge | null = null;
  let hoveredHeadingEl: HTMLElement | null = null;
  let dragOriginBlocked = false;

  function clearRowIndicator(): void {
    if (hoveredRowEl) {
      hoveredRowEl.classList.remove('drop-above', 'drop-below');
      delete hoveredRowEl.dataset.dropEdge;
      hoveredRowEl = null;
      hoveredEdge = null;
    }
  }

  function clearHeadingIndicator(): void {
    if (hoveredHeadingEl) {
      hoveredHeadingEl.classList.remove('drop-target-active');
      hoveredHeadingEl = null;
    }
  }

  function clearDraggingVisuals(): void {
    clearRowIndicator();
    clearHeadingIndicator();
    if (typeof document !== 'undefined') {
      document.body.classList.remove('is-dragging-task');
      document
        .querySelectorAll<HTMLElement>('[data-testid="engine-task-row"].dragging')
        .forEach((el) => el.classList.remove('dragging'));
    }
  }

  function handlePointerDownCapture(event: PointerEvent | MouseEvent): void {
    dragOriginBlocked = isDragBlockedTarget(event.target);
  }

  function clearPointerOriginGuard(): void {
    dragOriginBlocked = false;
  }

  function collectSiblingTaskIds(rowEl: HTMLElement): string[] {
    const list = rowEl.closest('ul.spine-list');
    const scope = list ?? node;
    return Array.from(scope.querySelectorAll<HTMLElement>('[data-testid="engine-task-row"]'))
      .map((el) => el.dataset.taskId ?? '')
      .filter(Boolean);
  }

  function handleDragStart(event: DragEvent): void {
    if (event.defaultPrevented) {
      dragOriginBlocked = false;
      return;
    }
    const target = toElement(event.target);
    const rowEl = target?.closest<HTMLElement>('[data-testid="engine-task-row"]');
    const taskId = rowEl?.dataset.taskId;
    if (!taskId || rowEl.getAttribute('draggable') === 'false') return;

    if (dragOriginBlocked || isDragBlockedTarget(event.target)) {
      dragOriginBlocked = false;
      event.preventDefault();
      return;
    }

    const ids = prepareTaskDragTransfer(taskId, options.getSelectedIds(), event);
    if (typeof document !== 'undefined') {
      document.body.classList.add('is-dragging-task');
      const idSet = new Set(ids);
      node
        .querySelectorAll<HTMLElement>('[data-testid="engine-task-row"]')
        .forEach((el) => {
          if (el.dataset.taskId && idSet.has(el.dataset.taskId)) {
            el.classList.add('dragging');
          }
        });
    }
  }

  function handleDragOver(event: DragEvent): void {
    if (!hasTaskDragPayload(event.dataTransfer)) {
      clearRowIndicator();
      clearHeadingIndicator();
      return;
    }

    const target = toElement(event.target);
    if (!target) return;

    const rowEl = target.closest<HTMLElement>('[data-testid="engine-task-row"]');
    if (rowEl && rowEl.dataset.taskId) {
      // Upcoming day blocks accept whole-day rescheduling drops rather than intra-day row reordering.
      if (rowEl.closest('.up-day-block')) {
        clearRowIndicator();
        clearHeadingIndicator();
        return;
      }

      clearHeadingIndicator();
      const targetId = rowEl.dataset.taskId;
      if (activeDragIds.includes(targetId)) {
        clearRowIndicator();
        return;
      }

      event.preventDefault();
      if (event.dataTransfer) {
        event.dataTransfer.dropEffect = 'move';
      }

      const edge = computeDropEdge(event.clientY, rowEl.getBoundingClientRect());
      if (hoveredRowEl !== rowEl || hoveredEdge !== edge) {
        clearRowIndicator();
        hoveredRowEl = rowEl;
        hoveredEdge = edge;
        rowEl.classList.add(edge === 'above' ? 'drop-above' : 'drop-below');
        rowEl.dataset.dropEdge = edge;
      }
      return;
    }

    clearRowIndicator();

    const heading = options.onDropHeading &&
      resolveHeadingDropTarget(target, options.getProjectHeadings);
    if (heading) {
      event.preventDefault();
      if (event.dataTransfer) {
        event.dataTransfer.dropEffect = 'move';
      }
      if (hoveredHeadingEl !== heading.element) {
        clearHeadingIndicator();
        hoveredHeadingEl = heading.element;
        hoveredHeadingEl.classList.add('drop-target-active');
      }
      return;
    }

    clearHeadingIndicator();
  }

  function handleDragLeave(event: DragEvent): void {
    const related = toElement(event.relatedTarget);
    if (!node.contains(related)) clearRowIndicator();
    if (
      hoveredHeadingEl?.contains(toElement(event.target)) &&
      !hoveredHeadingEl.contains(related)
    ) {
      clearHeadingIndicator();
    }
  }

  function handleDrop(event: DragEvent): void {
    if (!hasTaskDragPayload(event.dataTransfer)) {
      clearRowIndicator();
      clearHeadingIndicator();
      return;
    }

    const target = toElement(event.target);
    const rowEl = target?.closest<HTMLElement>('[data-testid="engine-task-row"]') ?? null;

    if (rowEl && rowEl.dataset.taskId && !rowEl.closest('.up-day-block')) {
      const draggedIds = parseTransferTaskIds(event.dataTransfer);
      const targetTaskId = rowEl.dataset.taskId;
      const edge =
        hoveredRowEl === rowEl && hoveredEdge
          ? hoveredEdge
          : computeDropEdge(event.clientY, rowEl.getBoundingClientRect());

      if (draggedIds.length > 0 && !draggedIds.includes(targetTaskId)) {
        event.preventDefault();
        event.stopPropagation();

        const orderedIds = collectSiblingTaskIds(rowEl);
        const targetZone: TodayDropZone = rowEl.closest('[data-drop-evening="1"]')
          ? 'evening'
          : rowEl.closest('[data-drop-daytime="1"]')
            ? 'daytime'
            : null;

        finishTaskDrag();
        void options.onReorderRow({
          draggedIds,
          targetTaskId,
          edge,
          orderedIds,
          targetZone,
        });
        return;
      }
    }

    const heading = resolveHeadingDropTarget(target, options.getProjectHeadings);
    if (heading && options.onDropHeading) {
      const draggedIds = parseTransferTaskIds(event.dataTransfer);
      if (draggedIds.length > 0) {
        event.preventDefault();
        event.stopPropagation();
        finishTaskDrag();
        void options.onDropHeading({ draggedIds, headingId: heading.headingId });
        return;
      }
    }

    // Non-row/non-heading drop (e.g. empty Daytime zone, This Evening section, Upcoming day block):
    // clean up row indicators without stopping propagation or clearing activeDragIds yet so the inner container handles it.
    clearRowIndicator();
    clearHeadingIndicator();
  }

  function handleDragEnd(): void {
    dragOriginBlocked = false;
    finishTaskDrag();
  }

  function handleWindowDrop(): void {
    dragOriginBlocked = false;
    finishTaskDrag();
  }

  const unregisterCleanup = onTaskDragCleanup(clearDraggingVisuals);

  node.addEventListener('pointerdown', handlePointerDownCapture, { capture: true });
  node.addEventListener('mousedown', handlePointerDownCapture, { capture: true });
  node.addEventListener('dragstart', handleDragStart);
  node.addEventListener('dragenter', handleDragOver);
  node.addEventListener('dragover', handleDragOver);
  node.addEventListener('dragleave', handleDragLeave);
  node.addEventListener('dragend', handleDragEnd);
  // Capture phase ensures row-to-row reorder intercepts drops BEFORE inner
  // daytime-zone / this-evening-section bubble handlers fire (while allowing Upcoming day blocks through).
  node.addEventListener('drop', handleDrop, { capture: true });
  if (typeof window !== 'undefined') {
    window.addEventListener('dragend', handleDragEnd);
    window.addEventListener('drop', handleWindowDrop);
    window.addEventListener('pointerup', clearPointerOriginGuard);
    window.addEventListener('mouseup', clearPointerOriginGuard);
    window.addEventListener('pointercancel', clearPointerOriginGuard);
  }

  return {
    update(next: DesktopDndOptions) {
      options = next;
    },
    destroy() {
      unregisterCleanup();
      finishTaskDrag();
      clearDraggingVisuals();
      node.removeEventListener('pointerdown', handlePointerDownCapture, { capture: true });
      node.removeEventListener('mousedown', handlePointerDownCapture, { capture: true });
      node.removeEventListener('dragstart', handleDragStart);
      node.removeEventListener('dragenter', handleDragOver);
      node.removeEventListener('dragover', handleDragOver);
      node.removeEventListener('dragleave', handleDragLeave);
      node.removeEventListener('dragend', handleDragEnd);
      node.removeEventListener('drop', handleDrop, { capture: true });
      if (typeof window !== 'undefined') {
        window.removeEventListener('dragend', handleDragEnd);
        window.removeEventListener('drop', handleWindowDrop);
        window.removeEventListener('pointerup', clearPointerOriginGuard);
        window.removeEventListener('mouseup', clearPointerOriginGuard);
        window.removeEventListener('pointercancel', clearPointerOriginGuard);
      }
    },
  };
}
