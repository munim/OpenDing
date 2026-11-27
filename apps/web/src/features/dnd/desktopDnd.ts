import type { OrderContext, Task } from '../../lib/engine/client';
import type { HeadingEntity } from '../views/model';
import type { AppRoute } from '../views/router.svelte';

export const DND_MIME_TYPE = 'text/opending-task-id';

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

let activeDragIds: string[] = [];

export function getActiveDragIds(): readonly string[] {
  return activeDragIds;
}

export function setActiveDragIds(ids: readonly string[]): void {
  activeDragIds = [...ids];
}

export function clearActiveDragIds(): void {
  activeDragIds = [];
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
  dataTransfer: Pick<DataTransfer, 'getData'> | null | undefined,
  fallbackIds: readonly string[] = activeDragIds,
): string[] {
  const raw =
    dataTransfer?.getData(DND_MIME_TYPE) ||
    dataTransfer?.getData('text/plain') ||
    '';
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

  function findHeadingId(secHead: HTMLElement): string | null {
    const groupEl = secHead.closest<HTMLElement>('[data-testid^="project-heading-section-"]');
    const testId = groupEl?.dataset.testid;
    if (testId && testId.startsWith('project-heading-section-')) {
      return testId.slice('project-heading-section-'.length);
    }
    const titleEl = secHead.querySelector<HTMLElement>('h2.project-heading');
    if (!titleEl) return null;
    const title = titleEl.textContent?.trim();
    if (!title) return null;
    const headings = options.getProjectHeadings?.() ?? [];
    const match = headings.find((h) => h.title.trim() === title);
    return match?.id ?? null;
  }

  function collectSiblingTaskIds(rowEl: HTMLElement): string[] {
    const list = rowEl.closest('ul.spine-list');
    const scope = list ?? node;
    return Array.from(scope.querySelectorAll<HTMLElement>('[data-testid="engine-task-row"]'))
      .map((el) => el.dataset.taskId ?? '')
      .filter(Boolean);
  }

  function handleDragStart(event: DragEvent): void {
    const target = event.target as HTMLElement | null;
    const rowEl = target?.closest<HTMLElement>('[data-testid="engine-task-row"]');
    const taskId = rowEl?.dataset.taskId;
    if (!taskId) return;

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
    const target = event.target as HTMLElement | null;
    if (!target) return;

    const rowEl = target.closest<HTMLElement>('[data-testid="engine-task-row"]');
    if (rowEl && rowEl.dataset.taskId) {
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

    const secHead = target.closest<HTMLElement>('.sec-head, .proj-sec-head');
    if (secHead && options.onDropHeading && findHeadingId(secHead)) {
      event.preventDefault();
      if (event.dataTransfer) {
        event.dataTransfer.dropEffect = 'move';
      }
      if (hoveredHeadingEl !== secHead) {
        clearHeadingIndicator();
        hoveredHeadingEl = secHead;
        secHead.classList.add('drop-target-active');
      }
      return;
    }

    clearHeadingIndicator();
  }

  function handleDragLeave(event: DragEvent): void {
    const related = event.relatedTarget as Node | null;
    if (related && node.contains(related)) return;
    clearRowIndicator();
    clearHeadingIndicator();
  }

  function handleDrop(event: DragEvent): void {
    const target = event.target as HTMLElement | null;
    const rowEl = target?.closest<HTMLElement>('[data-testid="engine-task-row"]') ?? null;

    if (rowEl && rowEl.dataset.taskId) {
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

        clearDraggingVisuals();
        clearActiveDragIds();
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

    const secHead = target?.closest<HTMLElement>('.sec-head, .proj-sec-head') ?? null;
    if (secHead && options.onDropHeading) {
      const headingId = findHeadingId(secHead);
      const draggedIds = parseTransferTaskIds(event.dataTransfer);
      if (headingId && draggedIds.length > 0) {
        event.preventDefault();
        event.stopPropagation();
        clearDraggingVisuals();
        clearActiveDragIds();
        void options.onDropHeading({ draggedIds, headingId });
        return;
      }
    }

    // Non-row/non-heading drop (e.g. empty Daytime zone, This Evening section, Upcoming day block):
    // clean up row indicators without stopping propagation so the inner container handles it.
    clearDraggingVisuals();
  }

  function handleDragEnd(): void {
    clearDraggingVisuals();
    clearActiveDragIds();
  }

  node.addEventListener('dragstart', handleDragStart);
  node.addEventListener('dragover', handleDragOver);
  node.addEventListener('dragleave', handleDragLeave);
  // Capture phase ensures row-to-row reorder intercepts drops BEFORE inner
  // daytime-zone / this-evening-section / upcoming-day bubble handlers fire.
  node.addEventListener('drop', handleDrop, { capture: true });
  if (typeof window !== 'undefined') {
    window.addEventListener('dragend', handleDragEnd);
  }

  return {
    update(next: DesktopDndOptions) {
      options = next;
    },
    destroy() {
      clearDraggingVisuals();
      node.removeEventListener('dragstart', handleDragStart);
      node.removeEventListener('dragover', handleDragOver);
      node.removeEventListener('dragleave', handleDragLeave);
      node.removeEventListener('drop', handleDrop, { capture: true });
      if (typeof window !== 'undefined') {
        window.removeEventListener('dragend', handleDragEnd);
      }
    },
  };
}
