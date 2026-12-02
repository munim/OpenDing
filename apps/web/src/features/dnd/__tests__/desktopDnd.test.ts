import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import appSource from '../../../App.svelte?raw';
import type { OrderEntry, Project, Task } from '../../../lib/engine/client';
import ProjectView from '../../projects/ProjectView.svelte';
import projectViewSource from '../../projects/ProjectView.svelte?raw';
import Sidebar from '../../sidebar/Sidebar.svelte';
import {
  clearActiveDragIds,
  clearActiveHeadingDrag,
  computeDropEdge,
  computeItemReorderInversePositions,
  computeItemReorderPositions,
  computeReorderInversePositions,
  computeReorderPositions,
  desktopDnd,
  DND_MIME_TYPE,
  finishHeadingDrag,
  finishTaskDrag,
  generateKeyBetween,
  generateNKeysBetween,
  hasHeadingDragPayload,
  hasTaskDragPayload,
  HEADING_DND_MIME_TYPE,
  isTaskDragActive,
  isValidOrderKey,
  parseTransferHeadingDrag,
  parseTransferTaskIds,
  prepareHeadingDragTransfer,
  prepareTaskDragTransfer,
  resolveDragTaskIds,
  resolveHeadingDropTarget,
  resolveOrderContextForRoute,
  setActiveDragIds,
  sortHeadingsByOrderContext,
  sortTasksByOrderContext,
} from '../index';

afterEach(() => {
  cleanup();
  finishTaskDrag();
  clearActiveDragIds();
  finishHeadingDrag();
  clearActiveHeadingDrag();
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
      <div class="proj-heading-group">
        <div class="sec-head"><h2 class="project-heading">Milestone A</h2></div>
        <p class="quiet-hint" data-heading-dropzone>No active tasks under this heading.</p>
      </div>
    `;
    document.body.appendChild(container);

    const row1 = container.querySelector<HTMLElement>('[data-task-id="t1"]')!;
    const row2 = container.querySelector<HTMLElement>('[data-task-id="t2"]')!;
    const eveningSection = container.querySelector<HTMLElement>('[data-drop-evening="1"]')!;
    const secHead = container.querySelector<HTMLElement>('.sec-head')!;
    const headingDropzone = container.querySelector<HTMLElement>('[data-heading-dropzone]')!;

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

    // Heading title bar (.sec-head) must NOT highlight or accept drops
    const start2 = new Event('dragstart', { bubbles: true, cancelable: true });
    Object.defineProperty(start2, 'dataTransfer', { value: mockDt });
    row1.dispatchEvent(start2);

    const overHead = new MouseEvent('dragover', { bubbles: true, cancelable: true });
    Object.defineProperty(overHead, 'dataTransfer', { value: mockDt });
    secHead.dispatchEvent(overHead);
    expect(overHead.defaultPrevented).toBe(false);
    expect(secHead.classList.contains('drop-target-active')).toBe(false);

    const dropHead = new MouseEvent('drop', { bubbles: true, cancelable: true });
    Object.defineProperty(dropHead, 'dataTransfer', { value: mockDt });
    secHead.dispatchEvent(dropHead);
    expect(onDropHeading).not.toHaveBeenCalled();

    // Drag onto empty heading body ([data-heading-dropzone]) resolves heading and accepts drop
    const overZone = new MouseEvent('dragover', { bubbles: true, cancelable: true });
    Object.defineProperty(overZone, 'dataTransfer', { value: mockDt });
    headingDropzone.dispatchEvent(overZone);
    expect(overZone.defaultPrevented).toBe(true);
    expect(headingDropzone.classList.contains('drop-target-active')).toBe(true);

    const dropZone = new MouseEvent('drop', { bubbles: true, cancelable: true });
    Object.defineProperty(dropZone, 'dataTransfer', { value: mockDt });
    headingDropzone.dispatchEvent(dropZone);
    expect(onDropHeading).toHaveBeenCalledWith({
      draggedIds: ['t1'],
      headingId: 'h1',
    });

    action.destroy();
    container.remove();
  });

  it('disallows heading headers as drop targets, highlights empty heading dropzones, and clears highlight on leave or drop', () => {
    const container = document.createElement('div');
    const hintCopy = 'No active tasks under this heading.';
    container.innerHTML = `
      <div data-testid="engine-task-row" data-task-id="t1" draggable="true">Task 1</div>
      <div class="proj-heading-group" data-heading-id="h1">
        <div class="sec-head proj-sec-head">
          <h2>Launch</h2>
          <span data-heading-dropzone>Nested header child</span>
        </div>
        <p class="quiet-hint" data-heading-dropzone>${hintCopy}</p>
      </div>
    `;
    document.body.appendChild(container);
    const row = container.querySelector('[data-task-id="t1"]')!;
    const group = container.querySelector('.proj-heading-group')!;
    const header = group.querySelector('.proj-sec-head')!;
    const title = header.querySelector('h2')!;
    const nestedHeaderDropzone = header.querySelector('[data-heading-dropzone]')!;
    const hint = group.querySelector('p[data-heading-dropzone]')!;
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

      // Heading title bar (even with nested [data-heading-dropzone]) is strictly excluded
      expect(resolveHeadingDropTarget(header)).toBeNull();
      expect(resolveHeadingDropTarget(title)).toBeNull();
      expect(resolveHeadingDropTarget(nestedHeaderDropzone)).toBeNull();
      expect(drag('dragenter', title).defaultPrevented).toBe(false);
      expect(drag('dragover', header).defaultPrevented).toBe(false);
      expect(drag('dragover', nestedHeaderDropzone).defaultPrevented).toBe(false);
      expect(header).not.toHaveClass('drop-target-active');
      expect(nestedHeaderDropzone).not.toHaveClass('drop-target-active');
      expect(drag('drop', header).defaultPrevented).toBe(false);
      expect(drag('drop', nestedHeaderDropzone).defaultPrevented).toBe(false);
      expect(onDropHeading).not.toHaveBeenCalled();

      expect(drag('dragover', hint).defaultPrevented).toBe(true);
      expect(taskTransfer.dropEffect).toBe('move');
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

  it('removes heading header drop-target styling and uses paint-only styles for empty heading dropzones', () => {
    // Heading title bars must not carry drop-target highlight rules.
    expect(appSource).not.toMatch(/\.sec-head\.drop-target-active/);
    expect(appSource).not.toMatch(/\.proj-sec-head\.drop-target-active/);
    expect(projectViewSource).not.toMatch(/\.proj-sec-head\.drop-target-active/);

    // JSDOM cannot measure geometry; guard the CSS properties changed by drag classes for zero layout shift.
    const readyStyle = projectViewSource.match(/\.quiet-hint\.heading-drop-ready\s*\{([^}]+)\}/)?.[1];
    const activeStyle = projectViewSource.match(/\.quiet-hint:global\(\.drop-target-active\)\s*\{([^}]+)\}/)?.[1];

    expect(readyStyle?.match(/[\w-]+(?=:)/g)).toEqual(['color', 'background', 'outline-color']);
    expect(activeStyle?.match(/[\w-]+(?=:)/g)).toEqual(['color', 'background', 'outline-color']);
  });

  it('shows "Drop here" in empty project headings during active task drag, respects read-only, and cleans up on end/drop', async () => {
    const project: Project = {
      id: 'p1',
      title: 'Website Refresh',
      notes: '',
      area_id: null,
      planning: 'active',
      deadline: null,
      evening_intent: false,
      lifecycle: { status: 'open' },
      logged_at: null,
      trashed_at: null,
      tag_ids: [],
      created_by: 'u1',
      updated_by: 'u1',
      created_at: 1,
      updated_at: 1,
    };
    const headings = [
      { id: 'h-nonempty', project_id: 'p1', title: 'Design', archived_at: null },
      { id: 'h-empty', project_id: 'p1', title: 'Launch', archived_at: null },
    ];
    const tasks: Task[] = [
      {
        ...makeTask('t-root', 'Top-level task'),
        parent: { project: { project_id: 'p1', heading_id: null } },
      },
      {
        ...makeTask('t-design', 'Wireframe'),
        parent: { project: { project_id: 'p1', heading_id: 'h-nonempty' } },
      },
    ];

    const onDropHeading = vi.fn();
    const onReorderRow = vi.fn();
    const { container, rerender } = render(ProjectView, {
      props: {
        project,
        tasks,
        plans: [],
        projects: [project],
        areas: [],
        tags: [],
        headings,
        todayIso: '2026-11-29',
        userId: 'u1',
        shareRole: 'editor',
      },
    });
    const action = desktopDnd(container, {
      getSelectedIds: () => [],
      getProjectHeadings: () => headings,
      onReorderRow,
      onDropHeading,
    });

    const emptySection = screen.getByTestId('project-heading-section-h-empty');
    const emptyHeader = emptySection.querySelector<HTMLElement>('.proj-sec-head')!;
    const emptyDropzone = emptySection.querySelector<HTMLElement>('[data-heading-dropzone]')!;
    const nonEmptyRow = screen
      .getByTestId('project-heading-section-h-nonempty')
      .querySelector<HTMLElement>('[data-testid="engine-task-row"][data-task-id="t-design"]')!;
    const rootRow = container.querySelector<HTMLElement>(
      '[data-testid="engine-task-row"][data-task-id="t-root"]',
    )!;
    nonEmptyRow.getBoundingClientRect = () =>
      ({ top: 100, bottom: 140, height: 40, left: 0, right: 300, width: 300, x: 0, y: 100, toJSON: () => ({}) }) as DOMRect;

    const store: Record<string, string> = {};
    const dt = {
      types: [DND_MIME_TYPE],
      setData: (type: string, val: string) => {
        store[type] = val;
      },
      getData: (type: string) => store[type] ?? '',
      effectAllowed: 'move',
      dropEffect: 'move',
    };
    const dispatch = (type: string, target: Element, clientY = 120) => {
      const ev = new MouseEvent(type, { bubbles: true, cancelable: true, clientY });
      Object.defineProperty(ev, 'dataTransfer', { value: dt });
      target.dispatchEvent(ev);
      return ev;
    };

    try {
      // Idle state
      expect(emptyDropzone).toHaveTextContent('No active tasks under this heading.');
      expect(emptyDropzone).not.toHaveClass('heading-drop-ready');

      // Active task drag shows "Drop here"
      dispatch('dragstart', rootRow);
      await tick();
      expect(emptyDropzone).toHaveTextContent('Drop here');
      expect(emptyDropzone).toHaveClass('heading-drop-ready');

      // Dragging over heading header does not highlight or drop
      expect(dispatch('dragover', emptyHeader).defaultPrevented).toBe(false);
      expect(emptyHeader).not.toHaveClass('drop-target-active');
      dispatch('drop', emptyHeader);
      expect(onDropHeading).not.toHaveBeenCalled();

      // Dragging over and dropping onto empty heading body assigns to heading and cleans up
      expect(dispatch('dragover', emptyDropzone).defaultPrevented).toBe(true);
      expect(emptyDropzone).toHaveClass('drop-target-active');
      expect(dispatch('drop', emptyDropzone).defaultPrevented).toBe(true);
      await tick();
      expect(onDropHeading).toHaveBeenCalledExactlyOnceWith({
        draggedIds: ['t-root'],
        headingId: 'h-empty',
      });
      expect(emptyDropzone).toHaveTextContent('No active tasks under this heading.');
      expect(emptyDropzone).not.toHaveClass('heading-drop-ready');
      expect(emptyDropzone).not.toHaveClass('drop-target-active');

      // Non-empty heading still accepts drops onto its task row
      dispatch('dragstart', rootRow);
      await tick();
      expect(dispatch('dragover', nonEmptyRow, 132).defaultPrevented).toBe(true);
      expect(dispatch('drop', nonEmptyRow, 132).defaultPrevented).toBe(true);
      await tick();
      expect(onReorderRow).toHaveBeenCalledWith(
        expect.objectContaining({
          draggedIds: ['t-root'],
          targetTaskId: 't-design',
          edge: 'below',
        }),
      );
      expect(emptyDropzone).toHaveTextContent('No active tasks under this heading.');

      // Canceling drag via dragend reverts "Drop here"
      dispatch('dragstart', rootRow);
      await tick();
      expect(emptyDropzone).toHaveTextContent('Drop here');
      dispatch('dragend', rootRow);
      await tick();
      expect(emptyDropzone).toHaveTextContent('No active tasks under this heading.');
      expect(emptyDropzone).not.toHaveClass('heading-drop-ready');

      // Read-only (viewer) project never shows "Drop here" or accepts drops
      await rerender({
        project,
        tasks,
        plans: [],
        projects: [project],
        areas: [],
        tags: [],
        headings,
        todayIso: '2026-11-29',
        userId: 'u1',
        shareRole: 'viewer',
      });
      setActiveDragIds(['t-root']);
      document.body.classList.add('is-dragging-task');
      await tick();
      expect(emptyDropzone).toHaveTextContent('No active tasks under this heading.');
      expect(emptyDropzone).not.toHaveClass('heading-drop-ready');
      expect(dispatch('dragover', emptyDropzone).defaultPrevented).toBe(false);
      expect(emptyDropzone).not.toHaveClass('drop-target-active');
      expect(dispatch('drop', emptyDropzone).defaultPrevented).toBe(false);
      expect(onDropHeading).toHaveBeenCalledTimes(1);
    } finally {
      action.destroy();
    }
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

    // ProjectView heading body drop resolves heading ID from data-testid="project-heading-section-<id>"
    // while heading header (.proj-sec-head) rejects drops
    const container = document.createElement('div');
    container.innerHTML = `
      <div class="proj-heading-group" data-testid="project-heading-section-h-launch">
        <div class="sec-head proj-sec-head"><h2 class="project-heading">Launch</h2></div>
        <p class="quiet-hint" data-heading-dropzone>No active tasks under this heading.</p>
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
    expect(onDropHeading).not.toHaveBeenCalled();

    const dropzone = container.querySelector<HTMLElement>('[data-heading-dropzone]')!;
    const dropBody = new MouseEvent('drop', { bubbles: true, cancelable: true });
    Object.defineProperty(dropBody, 'dataTransfer', { value: dt });
    dropzone.dispatchEvent(dropBody);
    expect(onDropHeading).toHaveBeenCalledWith({
      draggedIds: ['t1', 't2', 't3'],
      headingId: 'h-launch',
    });

    action.destroy();
    container.remove();
  });

  it('enforces cross-divider TodayDropZone rules for Carried over and Today sections', () => {
    const container = document.createElement('div');
    container.innerHTML = `
      <div data-drop-carried-over="1">
        <ul class="spine-list">
          <li data-testid="engine-task-row" data-task-id="co1" draggable="true">Carried 1</li>
          <li data-testid="engine-task-row" data-task-id="co2" draggable="true">Carried 2</li>
        </ul>
      </div>
      <div data-drop-daytime="1">
        <ul class="spine-list">
          <li data-testid="engine-task-row" data-task-id="td1" draggable="true">Today 1</li>
        </ul>
      </div>
    `;
    document.body.appendChild(container);

    const co1 = container.querySelector<HTMLElement>('[data-task-id="co1"]')!;
    const co2 = container.querySelector<HTMLElement>('[data-task-id="co2"]')!;
    const td1 = container.querySelector<HTMLElement>('[data-task-id="td1"]')!;

    const mockRect = (top: number) =>
      ({
        top,
        bottom: top + 40,
        height: 40,
        left: 0,
        right: 300,
        width: 300,
        x: 0,
        y: top,
        toJSON: () => ({}),
      }) as DOMRect;
    co2.getBoundingClientRect = () => mockRect(100);
    td1.getBoundingClientRect = () => mockRect(200);

    const onReorderRow = vi.fn();
    let selected: string[] = [];
    const action = desktopDnd(container, {
      getSelectedIds: () => selected,
      onReorderRow,
    });

    const makeDt = () => {
      const store: Record<string, string> = {};
      return {
        setData: (type: string, val: string) => {
          store[type] = val;
        },
        getData: (type: string) => store[type] ?? '',
        effectAllowed: 'move',
        dropEffect: 'move',
      };
    };

    try {
      // 1. Within Carried over -> allowed with targetZone: 'carried_over'
      const dt1 = makeDt();
      const startCo = new Event('dragstart', { bubbles: true, cancelable: true });
      Object.defineProperty(startCo, 'dataTransfer', { value: dt1 });
      co1.dispatchEvent(startCo);

      const overCo2 = new MouseEvent('dragover', { bubbles: true, cancelable: true, clientY: 132 });
      Object.defineProperty(overCo2, 'dataTransfer', { value: dt1 });
      co2.dispatchEvent(overCo2);
      expect(overCo2.defaultPrevented).toBe(true);
      expect(co2.classList.contains('drop-below')).toBe(true);

      const dropCo2 = new MouseEvent('drop', { bubbles: true, cancelable: true, clientY: 132 });
      Object.defineProperty(dropCo2, 'dataTransfer', { value: dt1 });
      co2.dispatchEvent(dropCo2);
      expect(onReorderRow).toHaveBeenCalledWith({
        draggedIds: ['co1'],
        targetTaskId: 'co2',
        edge: 'below',
        orderedIds: ['co1', 'co2'],
        targetZone: 'carried_over',
      });

      // 2. Carried over -> Today row -> allowed with targetZone: 'daytime'
      const dt2 = makeDt();
      const startCoToToday = new Event('dragstart', { bubbles: true, cancelable: true });
      Object.defineProperty(startCoToToday, 'dataTransfer', { value: dt2 });
      co1.dispatchEvent(startCoToToday);

      const overTd1 = new MouseEvent('dragover', { bubbles: true, cancelable: true, clientY: 206 });
      Object.defineProperty(overTd1, 'dataTransfer', { value: dt2 });
      td1.dispatchEvent(overTd1);
      expect(overTd1.defaultPrevented).toBe(true);
      expect(td1.classList.contains('drop-above')).toBe(true);

      const dropTd1 = new MouseEvent('drop', { bubbles: true, cancelable: true, clientY: 206 });
      Object.defineProperty(dropTd1, 'dataTransfer', { value: dt2 });
      td1.dispatchEvent(dropTd1);
      expect(onReorderRow).toHaveBeenCalledWith({
        draggedIds: ['co1'],
        targetTaskId: 'td1',
        edge: 'above',
        orderedIds: ['td1'],
        targetZone: 'daytime',
      });

      // 3. Today -> Carried over -> DISALLOWED (no indicator, drop ignored)
      onReorderRow.mockClear();
      const dt3 = makeDt();
      const startTd = new Event('dragstart', { bubbles: true, cancelable: true });
      Object.defineProperty(startTd, 'dataTransfer', { value: dt3 });
      td1.dispatchEvent(startTd);

      const overCoDisallowed = new MouseEvent('dragover', {
        bubbles: true,
        cancelable: true,
        clientY: 110,
      });
      Object.defineProperty(overCoDisallowed, 'dataTransfer', { value: dt3 });
      co2.dispatchEvent(overCoDisallowed);
      expect(overCoDisallowed.defaultPrevented).toBe(false);
      expect(co2.classList.contains('drop-above')).toBe(false);
      expect(co2.classList.contains('drop-below')).toBe(false);

      const dropCoDisallowed = new MouseEvent('drop', {
        bubbles: true,
        cancelable: true,
        clientY: 110,
      });
      Object.defineProperty(dropCoDisallowed, 'dataTransfer', { value: dt3 });
      co2.dispatchEvent(dropCoDisallowed);
      expect(onReorderRow).not.toHaveBeenCalled();

      // 4. Mixed multi-select (carried-over + Today) -> Carried over -> DISALLOWED
      selected = ['co1', 'td1'];
      const dt4 = makeDt();
      const startMixed = new Event('dragstart', { bubbles: true, cancelable: true });
      Object.defineProperty(startMixed, 'dataTransfer', { value: dt4 });
      co1.dispatchEvent(startMixed);

      const overCoMixed = new MouseEvent('dragover', {
        bubbles: true,
        cancelable: true,
        clientY: 132,
      });
      Object.defineProperty(overCoMixed, 'dataTransfer', { value: dt4 });
      co2.dispatchEvent(overCoMixed);
      expect(overCoMixed.defaultPrevented).toBe(false);
      expect(co2.classList.contains('drop-below')).toBe(false);

      const dropCoMixed = new MouseEvent('drop', {
        bubbles: true,
        cancelable: true,
        clientY: 132,
      });
      Object.defineProperty(dropCoMixed, 'dataTransfer', { value: dt4 });
      co2.dispatchEvent(dropCoMixed);
      expect(onReorderRow).not.toHaveBeenCalled();
    } finally {
      action.destroy();
      container.remove();
    }
  });

  it('sorts headings in OrderContext::Project parity with opending-core and computes generic item reorder keys', () => {
    const headings = [
      { id: 'h-c', project_id: 'p1', title: 'Third', archived_at: null, created_at: 300 },
      { id: 'h-b', project_id: 'p1', title: 'Second', archived_at: null, created_at: 200 },
      { id: 'h-a', project_id: 'p1', title: 'First', archived_at: null, created_at: 200 },
    ];

    // Unpositioned headings fall back to created_at ascending, then id ascending
    expect(sortHeadingsByOrderContext(headings, [], 'p1').map((h) => h.id)).toEqual([
      'h-a',
      'h-b',
      'h-c',
    ]);

    // Explicit OrderContext::Project entries take precedence over unpositioned headings (and ignore other projects)
    const entries: OrderEntry[] = [
      { context: { project: 'p1' }, item_id: 'h-c', position: 'V', updated_at: 1 },
      { context: { project: 'other' }, item_id: 'h-b', position: '0', updated_at: 1 },
    ];
    expect(sortHeadingsByOrderContext(headings, entries, 'p1').map((h) => h.id)).toEqual([
      'h-c',
      'h-a',
      'h-b',
    ]);

    // computeItemReorderPositions moves h-a after h-b with fractional keys and supports inverse restoration
    const orderedIds = ['h-a', 'h-b', 'h-c'];
    const updates = computeItemReorderPositions({
      orderedIds,
      draggedIds: ['h-a'],
      targetItemId: 'h-b',
      edge: 'below',
      existingPositions: new Map(),
    });
    expect(updates.length).toBeGreaterThanOrEqual(3);
    const applied: OrderEntry[] = updates.map((u) => ({
      context: { project: 'p1' },
      item_id: u.itemId,
      position: u.position,
      updated_at: 2,
    }));
    expect(sortHeadingsByOrderContext(headings, applied, 'p1').map((h) => h.id)).toEqual([
      'h-b',
      'h-a',
      'h-c',
    ]);

    const inverse = computeItemReorderInversePositions({ orderedIds, updates });
    const restored: OrderEntry[] = inverse.map((inv) => ({
      context: { project: 'p1' },
      item_id: inv.itemId,
      position: inv.position,
      updated_at: 3,
    }));
    expect(sortHeadingsByOrderContext(headings, restored, 'p1').map((h) => h.id)).toEqual([
      'h-a',
      'h-b',
      'h-c',
    ]);
  });

  it('keeps heading drag payload strictly isolated from task drag and desktopDnd row/dropzone handlers', () => {
    const container = document.createElement('div');
    container.innerHTML = `
      <ul class="spine-list">
        <li data-testid="engine-task-row" data-task-id="t1" draggable="true">Task 1</li>
      </ul>
      <div class="proj-heading-group" data-heading-id="h2">
        <div class="sec-head proj-sec-head"><h2 class="project-heading">Launch</h2></div>
        <p class="quiet-hint" data-heading-dropzone>No active tasks under this heading.</p>
      </div>
    `;
    document.body.appendChild(container);
    const row = container.querySelector<HTMLElement>('[data-task-id="t1"]')!;
    const dropzone = container.querySelector<HTMLElement>('[data-heading-dropzone]')!;
    const onReorderRow = vi.fn();
    const onDropHeading = vi.fn();
    const action = desktopDnd(container, {
      getSelectedIds: () => ['t1'],
      onReorderRow,
      onDropHeading,
    });

    try {
      const store: Record<string, string> = {};
      const types: string[] = [];
      const headingDt = {
        get types() {
          return types;
        },
        setData: (type: string, val: string) => {
          store[type] = val;
          if (!types.includes(type)) types.push(type);
        },
        getData: (type: string) => store[type] ?? '',
        effectAllowed: 'move',
        dropEffect: 'none',
      } as unknown as DataTransfer;

      const startEv = new Event('dragstart', { bubbles: true, cancelable: true }) as DragEvent;
      Object.defineProperty(startEv, 'dataTransfer', { value: headingDt });
      prepareHeadingDragTransfer('h1', 'p1', startEv);

      expect(store[HEADING_DND_MIME_TYPE]).toBe(JSON.stringify({ headingId: 'h1', projectId: 'p1' }));
      expect(store[DND_MIME_TYPE]).toBeUndefined();
      expect(store['text/plain']).toBeUndefined();
      expect(hasHeadingDragPayload(headingDt)).toBe(true);
      expect(hasTaskDragPayload(headingDt)).toBe(false);
      expect(parseTransferTaskIds(headingDt)).toEqual([]);
      expect(parseTransferHeadingDrag(headingDt)).toEqual({ headingId: 'h1', projectId: 'p1' });
      expect(isTaskDragActive()).toBe(false);

      // desktopDnd must ignore heading drags over task rows and empty heading dropzones
      const overRow = new MouseEvent('dragover', { bubbles: true, cancelable: true, clientY: 10 });
      Object.defineProperty(overRow, 'dataTransfer', { value: headingDt });
      row.dispatchEvent(overRow);
      expect(overRow.defaultPrevented).toBe(false);
      expect(row.classList.contains('drop-above')).toBe(false);
      expect(row.classList.contains('drop-below')).toBe(false);

      const overZone = new MouseEvent('dragover', { bubbles: true, cancelable: true });
      Object.defineProperty(overZone, 'dataTransfer', { value: headingDt });
      dropzone.dispatchEvent(overZone);
      expect(overZone.defaultPrevented).toBe(false);
      expect(dropzone.classList.contains('drop-target-active')).toBe(false);

      const dropZone = new MouseEvent('drop', { bubbles: true, cancelable: true });
      Object.defineProperty(dropZone, 'dataTransfer', { value: headingDt });
      dropzone.dispatchEvent(dropZone);
      expect(onReorderRow).not.toHaveBeenCalled();
      expect(onDropHeading).not.toHaveBeenCalled();
    } finally {
      finishHeadingDrag();
      action.destroy();
      container.remove();
    }
  });
});
