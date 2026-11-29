import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import appSource from '../../../App.svelte?raw';
import type { OrderEntry, Task } from '../../../lib/engine/client';
import projectViewSource from '../../projects/ProjectView.svelte?raw';
import Sidebar from '../../sidebar/Sidebar.svelte';
import {
  clearActiveDragIds,
  computeDropEdge,
  computeReorderInversePositions,
  computeReorderPositions,
  desktopDnd,
  DND_MIME_TYPE,
  generateKeyBetween,
  generateNKeysBetween,
  isValidOrderKey,
  parseTransferTaskIds,
  prepareTaskDragTransfer,
  resolveDragTaskIds,
  resolveOrderContextForRoute,
  sortTasksByOrderContext,
} from '../index';

afterEach(() => {
  cleanup();
  clearActiveDragIds();
});

function makeTask(id: string, title: string): Task {
  return {
    id,
    title,
    notes: '',
    processing: 'processed',
    parent: null,
    deadline: null,
    effort_minutes: null,
    lifecycle: { status: 'open' },
    logged_at: null,
    trashed_at: null,
    assignee_id: null,
    created_by: 'u1',
    updated_by: 'u1',
    completed_by: null,
    repeat_occurrence: null,
    source_url: null,
    tag_ids: [],
    created_at: 1,
    updated_at: 1,
  };
}

describe('base-62 fractional OrderKey midpoint generation', () => {
  it('generates strictly ordered valid base-62 keys for empty, head, tail, and adjacent bounds', () => {
    const initial = generateKeyBetween(null, null);
    expect(isValidOrderKey(initial)).toBe(true);
    expect(initial.endsWith('0')).toBe(false);

    // Prepend repeatedly (including edge cases near '1' and '01')
    let head = '1';
    for (let i = 0; i < 25; i += 1) {
      const nextHead = generateKeyBetween(null, head);
      expect(isValidOrderKey(nextHead)).toBe(true);
      expect(nextHead.endsWith('0')).toBe(false);
      expect(nextHead < head).toBe(true);
      head = nextHead;
    }

    // Append repeatedly (including past 'z')
    let tail = 'z';
    for (let i = 0; i < 25; i += 1) {
      const nextTail = generateKeyBetween(tail, null);
      expect(isValidOrderKey(nextTail)).toBe(true);
      expect(nextTail.endsWith('0')).toBe(false);
      expect(tail < nextTail).toBe(true);
      tail = nextTail;
    }

    // Repeated midpoints between adjacent characters ('a' and 'b', 'az' and 'b')
    let lo = 'a';
    const hi = 'b';
    for (let i = 0; i < 30; i += 1) {
      const mid = generateKeyBetween(lo, hi);
      expect(isValidOrderKey(mid)).toBe(true);
      expect(lo < mid && mid < hi).toBe(true);
      lo = mid;
    }

    const afterAz = generateKeyBetween('az', 'b');
    expect('az' < afterAz && afterAz < 'b').toBe(true);
  });

  it('generates N strictly ascending keys between bounds', () => {
    const keys = generateNKeysBetween('F', 'V', 5);
    expect(keys).toHaveLength(5);
    for (let i = 0; i < keys.length; i += 1) {
      expect(isValidOrderKey(keys[i]!)).toBe(true);
      expect('F' < keys[i]! && keys[i]! < 'V').toBe(true);
      if (i > 0) {
        expect(keys[i - 1]! < keys[i]!).toBe(true);
      }
    }
  });
});

describe('computeReorderPositions & sortTasksByOrderContext', () => {
  it('computes midpoint keys for single and multi-selected batch reorders and sorts deterministically', () => {
    const existing = new Map<string, string>([
      ['t1', 'B'],
      ['t2', 'K'],
      ['t3', 'T'],
      ['t4', 'c'],
    ]);

    // Move t4 above t2 (between B and K)
    const singleUpdates = computeReorderPositions({
      orderedIds: ['t1', 't2', 't3', 't4'],
      draggedIds: ['t4'],
      targetTaskId: 't2',
      edge: 'above',
      existingPositions: existing,
    });
    expect(singleUpdates).toHaveLength(1);
    const posT4 = singleUpdates[0]!.position;
    expect('B' < posT4 && posT4 < 'K').toBe(true);

    // Move multi-selected [t3, t4] above t2
    const batchUpdates = computeReorderPositions({
      orderedIds: ['t1', 't2', 't3', 't4'],
      draggedIds: ['t3', 't4'],
      targetTaskId: 't2',
      edge: 'above',
      existingPositions: existing,
    });
    expect(batchUpdates.map((u) => u.taskId)).toEqual(['t3', 't4']);
    expect('B' < batchUpdates[0]!.position).toBe(true);
    expect(batchUpdates[0]!.position < batchUpdates[1]!.position).toBe(true);
    expect(batchUpdates[1]!.position < 'K').toBe(true);

    // Apply updates and verify sortTasksByOrderContext reflects new visual order
    const entries: OrderEntry[] = [
      { context: 'inbox', item_id: 't1', position: 'B', updated_at: 1 },
      { context: 'inbox', item_id: 't2', position: 'K', updated_at: 1 },
      { context: 'inbox', item_id: 't3', position: batchUpdates[0]!.position, updated_at: 2 },
      { context: 'inbox', item_id: 't4', position: batchUpdates[1]!.position, updated_at: 2 },
    ];
    const tasks = [makeTask('t1', '1'), makeTask('t2', '2'), makeTask('t3', '3'), makeTask('t4', '4')];
    const sorted = sortTasksByOrderContext(tasks, entries, 'inbox');
    expect(sorted.map((t) => t.id)).toEqual(['t1', 't3', 't4', 't2']);
  });

  it('synthesizes inverse reorder_item positions for initial reorder of unpositioned tasks', () => {
    const orderedIds = ['t1', 't2', 't3'];
    const emptyPositions = new Map<string, string>();
    const updates = computeReorderPositions({
      orderedIds,
      draggedIds: ['t3'],
      targetTaskId: 't1',
      edge: 'above',
      existingPositions: emptyPositions,
    });
    expect(updates.every((u) => u.previousPosition === null)).toBe(true);

    // Synthesized inverse positions restore the exact pre-drop visual order ['t1', 't2', 't3']
    const inverse = computeReorderInversePositions({ orderedIds, updates });
    expect(inverse.map((inv) => inv.taskId)).toEqual(['t1', 't2', 't3']);
    expect(inverse[0]!.position < inverse[1]!.position).toBe(true);
    expect(inverse[1]!.position < inverse[2]!.position).toBe(true);

    const tasks = [makeTask('t3', '3'), makeTask('t1', '1'), makeTask('t2', '2')];
    const entries: OrderEntry[] = inverse.map((inv) => ({
      context: 'inbox',
      item_id: inv.taskId,
      position: inv.position,
      updated_at: 3,
    }));
    expect(sortTasksByOrderContext(tasks, entries, 'inbox').map((t) => t.id)).toEqual([
      't1',
      't2',
      't3',
    ]);

    // When all updated items had prior positions, exact prior positions are restored
    const existing = new Map<string, string>([
      ['t1', 'B'],
      ['t2', 'K'],
      ['t3', 'T'],
    ]);
    const positionedUpdates = computeReorderPositions({
      orderedIds,
      draggedIds: ['t3'],
      targetTaskId: 't1',
      edge: 'above',
      existingPositions: existing,
    });
    expect(
      computeReorderInversePositions({ orderedIds, updates: positionedUpdates }),
    ).toEqual([{ taskId: 't3', position: 'T' }]);
  });
});

describe('desktopDnd helpers & DOM action', () => {
  it('resolves batch drag IDs when dragging a selected task and computes drop edges', () => {
    expect(resolveDragTaskIds('t2', ['t1', 't2', 't3'])).toEqual(['t1', 't2', 't3']);
    expect(resolveDragTaskIds('t4', ['t1', 't2', 't3'])).toEqual(['t4']);
    expect(resolveDragTaskIds('t1', ['t1'])).toEqual(['t1']);

    expect(computeDropEdge(105, { top: 100, height: 40 })).toBe('above');
    expect(computeDropEdge(125, { top: 100, height: 40 })).toBe('below');

    expect(resolveOrderContextForRoute({ kind: 'inbox' }, 'u1')).toBe('inbox');
    expect(resolveOrderContextForRoute({ kind: 'today' }, 'u1')).toEqual({
      personal_today: 'u1',
    });
    expect(resolveOrderContextForRoute({ kind: 'project', id: 'p1' }, 'u1')).toEqual({
      project: 'p1',
    });
    expect(resolveOrderContextForRoute({ kind: 'area', id: 'a1' }, 'u1')).toEqual({
      area: 'a1',
    });
  });

  it('shows drop-above/drop-below indicators and emits onReorderRow with evening zone and onDropHeading', () => {
    const container = document.createElement('div');
    container.innerHTML = `
      <div data-drop-evening="1">
        <ul class="spine-list">
          <li data-testid="engine-task-row" data-task-id="t1">Task 1</li>
          <li data-testid="engine-task-row" data-task-id="t2">Task 2</li>
        </ul>
      </div>
      <div class="sec-head"><h2 class="project-heading">Milestone A</h2></div>
    `;
    document.body.appendChild(container);

    const row1 = container.querySelector<HTMLElement>('[data-task-id="t1"]')!;
    const row2 = container.querySelector<HTMLElement>('[data-task-id="t2"]')!;
    const eveningSection = container.querySelector<HTMLElement>('[data-drop-evening="1"]')!;
    const secHead = container.querySelector<HTMLElement>('.sec-head')!;

    row2.getBoundingClientRect = () =>
      ({ top: 100, bottom: 140, height: 40, left: 0, right: 300, width: 300, x: 0, y: 100, toJSON: () => ({}) }) as DOMRect;

    const onReorderRow = vi.fn();
    const onDropHeading = vi.fn();
    const onInnerSectionDrop = vi.fn();
    eveningSection.addEventListener('drop', onInnerSectionDrop);

    const action = desktopDnd(container, {
      getSelectedIds: () => ['t1'],
      getProjectHeadings: () => [
        { id: 'h1', project_id: 'p1', title: 'Milestone A', archived_at: null },
      ],
      onReorderRow,
      onDropHeading,
    });

    const store: Record<string, string> = {};
    const mockDt = {
      setData: (type: string, val: string) => {
        store[type] = val;
      },
      getData: (type: string) => store[type] ?? '',
      effectAllowed: 'move',
      dropEffect: 'move',
    };

    const dragStart = new Event('dragstart', { bubbles: true, cancelable: true });
    Object.defineProperty(dragStart, 'dataTransfer', { value: mockDt });
    row1.dispatchEvent(dragStart);
    expect(store[DND_MIME_TYPE]).toBe('t1');
    expect(row1.classList.contains('dragging')).toBe(true);

    // Drag over lower half of row2 -> drop-below indicator
    const dragOver = new MouseEvent('dragover', { bubbles: true, cancelable: true, clientY: 132 });
    Object.defineProperty(dragOver, 'dataTransfer', { value: mockDt });
    row2.dispatchEvent(dragOver);
    expect(row2.classList.contains('drop-below')).toBe(true);
    expect(row2.dataset.dropEdge).toBe('below');

    // Capture-phase drop on row2 intercepts BEFORE inner eveningSection ondrop fires
    const dropEv = new MouseEvent('drop', { bubbles: true, cancelable: true, clientY: 132 });
    Object.defineProperty(dropEv, 'dataTransfer', { value: mockDt });
    row2.dispatchEvent(dropEv);
    expect(onReorderRow).toHaveBeenCalledWith({
      draggedIds: ['t1'],
      targetTaskId: 't2',
      edge: 'below',
      orderedIds: ['t1', 't2'],
      targetZone: 'evening',
    });
    expect(onInnerSectionDrop).not.toHaveBeenCalled();
    expect(row2.classList.contains('drop-below')).toBe(false);

    // Non-row drop directly on eveningSection still flows through to inner container
    const startSection = new Event('dragstart', { bubbles: true, cancelable: true });
    Object.defineProperty(startSection, 'dataTransfer', { value: mockDt });
    row1.dispatchEvent(startSection);
    const sectionDrop = new MouseEvent('drop', { bubbles: true, cancelable: true });
    Object.defineProperty(sectionDrop, 'dataTransfer', { value: mockDt });
    eveningSection.dispatchEvent(sectionDrop);
    expect(onInnerSectionDrop).toHaveBeenCalledTimes(1);

    // Drag onto project heading section header
    const start2 = new Event('dragstart', { bubbles: true, cancelable: true });
    Object.defineProperty(start2, 'dataTransfer', { value: mockDt });
    row1.dispatchEvent(start2);

    const overHead = new MouseEvent('dragover', { bubbles: true, cancelable: true });
    Object.defineProperty(overHead, 'dataTransfer', { value: mockDt });
    secHead.dispatchEvent(overHead);
    expect(secHead.classList.contains('drop-target-active')).toBe(true);

    const dropHead = new MouseEvent('drop', { bubbles: true, cancelable: true });
    Object.defineProperty(dropHead, 'dataTransfer', { value: mockDt });
    secHead.dispatchEvent(dropHead);
    expect(onDropHeading).toHaveBeenCalledWith({
      draggedIds: ['t1'],
      headingId: 'h1',
    });

    action.destroy();
    container.remove();
  });

  it('highlights an empty heading header or hint and clears the highlight when the task leaves or drops', () => {
    const container = document.createElement('div');
    const hintCopy = 'No active tasks under this heading.';
    container.innerHTML = `
      <div data-testid="engine-task-row" data-task-id="t1" draggable="true">Task 1</div>
      <div class="proj-heading-group" data-heading-id="h1">
        <div class="sec-head proj-sec-head"><h2>Launch</h2></div>
        <p class="quiet-hint" data-heading-dropzone>${hintCopy}</p>
      </div>
    `;
    document.body.appendChild(container);
    const row = container.querySelector('[data-task-id="t1"]')!;
    const group = container.querySelector('.proj-heading-group')!;
    const header = group.querySelector('.proj-sec-head')!;
    const title = header.querySelector('h2')!;
    const hint = group.querySelector('[data-heading-dropzone]')!;
    const onDropHeading = vi.fn();
    const onReorderRow = vi.fn();
    const action = desktopDnd(container, { getSelectedIds: () => [], onDropHeading, onReorderRow });
    const taskTransfer = { setData: vi.fn(), types: [DND_MIME_TYPE], dropEffect: 'none' };
    const fileTransfer = { ...taskTransfer, types: ['Files'] };

    function drag(type: string, target: Element, relatedTarget?: Element, transfer = taskTransfer) {
      const event = new MouseEvent(type, { bubbles: true, cancelable: true, relatedTarget });
      Object.defineProperty(event, 'dataTransfer', { value: transfer });
      target.dispatchEvent(event);
      return event;
    }

    try {
      expect(hint).not.toHaveClass('drop-target-active');
      drag('dragstart', row);
      expect(hint).not.toHaveClass('drop-target-active');

      drag('dragenter', title);
      drag('dragleave', header, title);
      expect(header).toHaveClass('drop-target-active');

      expect(drag('dragover', hint).defaultPrevented).toBe(true);
      expect(taskTransfer.dropEffect).toBe('move');
      drag('dragleave', title, hint);
      expect(header).not.toHaveClass('drop-target-active');
      expect(hint).toHaveClass('drop-target-active');
      expect(hint.textContent).toBe(hintCopy);

      drag('dragleave', hint, group);
      expect(hint).not.toHaveClass('drop-target-active');

      group.setAttribute('data-heading-readonly', '');
      expect(drag('dragover', hint).defaultPrevented).toBe(false);
      expect(drag('drop', hint).defaultPrevented).toBe(false);
      group.removeAttribute('data-heading-readonly');

      // File transfers must not use the still-active task IDs as a fallback.
      drag('dragstart', row);
      expect(drag('dragover', hint, undefined, fileTransfer).defaultPrevented).toBe(false);
      expect(drag('drop', hint, undefined, fileTransfer).defaultPrevented).toBe(false);
      expect(hint).not.toHaveClass('drop-target-active');
      expect(onDropHeading).not.toHaveBeenCalled();

      drag('dragstart', row);
      drag('dragover', hint);
      drag('dragend', row);
      expect(hint).not.toHaveClass('drop-target-active');

      drag('dragstart', row);
      drag('dragover', hint);
      expect(drag('drop', hint).defaultPrevented).toBe(true);
      expect(onDropHeading).toHaveBeenCalledExactlyOnceWith({ draggedIds: ['t1'], headingId: 'h1' });
      expect(onReorderRow).not.toHaveBeenCalled();
      expect(hint).not.toHaveClass('drop-target-active');
      expect(document.body).not.toHaveClass('is-dragging-task');
      expect(hint.textContent).toBe(hintCopy);
    } finally {
      action.destroy();
      container.remove();
    }
  });

  it('uses paint-only styles for active heading headers and empty hint dropzones', () => {
    // JSDOM cannot measure geometry; guard the CSS properties changed by the drag class.
    const headerStyle = appSource.match(
      /:global\(\.sec-head\.drop-target-active\),\s*:global\(\.proj-sec-head\.drop-target-active\)\s*\{([^}]+)\}/,
    )?.[1];
    const hintStyle = projectViewSource.match(/\.quiet-hint:global\(\.drop-target-active\)\s*\{([^}]+)\}/)?.[1];

    expect(headerStyle?.match(/[\w-]+(?=:)/g)).toEqual(['background', 'box-shadow', 'border-radius']);
    expect(hintStyle?.match(/[\w-]+(?=:)/g)).toEqual(['background', 'outline-color']);
  });

  it('transfers multi-selected batch IDs to Sidebar drop targets and resolves heading-section IDs', async () => {
    const onDropTask = vi.fn();
    render(Sidebar, {
      props: {
        activeRoute: { kind: 'today' },
        counts: { inbox: 0, today: 2, upcoming: 0, anytime: 0, someday: 0, logbook: 0, trash: 0 },
        areas: [],
        projects: [],
        tasks: [],
        onNavigate: vi.fn(),
        onOpenQuickFind: vi.fn(),
        onCreateProject: vi.fn(),
        onCreateArea: vi.fn(),
        onToggleTheme: vi.fn(),
        onOpenManageTags: vi.fn(),
        onOpenShortcuts: vi.fn(),
        onOpenPreferences: vi.fn(),
        onDropTask,
      },
    });

    const store: Record<string, string> = {};
    const dt = {
      setData: (type: string, val: string) => {
        store[type] = val;
      },
      getData: (type: string) => store[type] ?? '',
      effectAllowed: 'move',
      dropEffect: 'move',
    } as unknown as DataTransfer;

    const dragEv = new Event('dragstart', { bubbles: true, cancelable: true }) as DragEvent;
    Object.defineProperty(dragEv, 'dataTransfer', { value: dt });

    // Dragging a selected task serializes the full multi-select batch for Sidebar drops
    const dragged = prepareTaskDragTransfer('t2', ['t1', 't2', 't3'], dragEv);
    expect(dragged).toEqual(['t1', 't2', 't3']);
    expect(parseTransferTaskIds(dt)).toEqual(['t1', 't2', 't3']);

    const somedayItem = screen.getByTestId('nav-someday');
    await fireEvent.dragOver(somedayItem, { dataTransfer: dt });
    await fireEvent.drop(somedayItem, { dataTransfer: dt });
    expect(onDropTask).toHaveBeenCalledWith({ kind: 'someday' }, ['t1', 't2', 't3']);

    // ProjectView heading section drop resolves heading ID from data-testid="project-heading-section-<id>"
    const container = document.createElement('div');
    container.innerHTML = `
      <div class="proj-heading-group" data-testid="project-heading-section-h-launch">
        <div class="sec-head proj-sec-head"><h2 class="project-heading">Launch</h2></div>
      </div>
    `;
    document.body.appendChild(container);
    const onDropHeading = vi.fn();
    const action = desktopDnd(container, {
      getSelectedIds: () => ['t1', 't2', 't3'],
      onReorderRow: vi.fn(),
      onDropHeading,
    });
    const secHead = container.querySelector<HTMLElement>('.proj-sec-head')!;
    const dropHead = new MouseEvent('drop', { bubbles: true, cancelable: true });
    Object.defineProperty(dropHead, 'dataTransfer', { value: dt });
    secHead.dispatchEvent(dropHead);
    expect(onDropHeading).toHaveBeenCalledWith({
      draggedIds: ['t1', 't2', 't3'],
      headingId: 'h-launch',
    });

    action.destroy();
    container.remove();
  });
});
