import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { Task } from '../../../lib/engine/client';
import ImportWizard from '../../import-export/ImportWizard.svelte';
import Sidebar from '../../sidebar/Sidebar.svelte';
import EditorTaskRow from '../../task-editor/TaskRow.svelte';
import type { TaskRowContext } from '../../views/model';
import ViewsTaskRow from '../../views/TaskRow.svelte';
import TodayView from '../../views/TodayView.svelte';
import UpcomingView from '../../views/UpcomingView.svelte';
import {
  clearActiveDragIds,
  clearActiveHeadingDrag,
  desktopDnd,
  DND_MIME_TYPE,
  finishHeadingDrag,
  finishTaskDrag,
  getActiveDragIds,
  getActiveHeadingDrag,
  hasHeadingDragPayload,
  hasTaskDragPayload,
  HEADING_DND_MIME_TYPE,
  isDragBlockedTarget,
  isHeadingDragActive,
  isHeadingDragBlockedTarget,
  isTaskDragActive,
  parseTransferTaskIds,
  prepareHeadingDragTransfer,
  prepareTaskDragTransfer,
  setActiveDragIds,
} from '../index';

afterEach(() => {
  cleanup();
  finishTaskDrag();
  clearActiveDragIds();
  finishHeadingDrag();
  clearActiveHeadingDrag();
});

function makeTask(overrides: Partial<Task> & { id: string; title: string }): Task {
  return {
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
    ...overrides,
  };
}

function makeMockDataTransfer(initial?: {
  store?: Record<string, string>;
  types?: string[];
  files?: File[];
  items?: Array<{ kind: string; getAsFile: () => File | null }>;
}) {
  const store: Record<string, string> = { ...(initial?.store ?? {}) };
  const typesList = initial?.types;
  return {
    store,
    dt: {
      setData: (type: string, val: string) => {
        store[type] = val;
      },
      getData: (type: string) => store[type] ?? '',
      get types() {
        return typesList ?? Object.keys(store);
      },
      files: initial?.files ?? [],
      items: initial?.items ?? [],
      effectAllowed: 'uninitialized',
      dropEffect: 'none',
    } as unknown as DataTransfer,
  };
}

function dispatchDrag(
  el: EventTarget,
  type: 'dragstart' | 'dragenter' | 'dragover' | 'dragleave' | 'drop',
  dt: DataTransfer,
  extra?: { clientY?: number; relatedTarget?: EventTarget | null },
): Event {
  const ev = new MouseEvent(type, {
    bubbles: true,
    cancelable: true,
    clientY: extra?.clientY ?? 0,
    relatedTarget: extra?.relatedTarget ?? null,
  });
  Object.defineProperty(ev, 'dataTransfer', { value: dt });
  el.dispatchEvent(ev);
  flushSync();
  return ev;
}

describe('TaskRow drag-start gating on interactive controls vs row body / grip', () => {
  const baseContext: TaskRowContext = {
    task: makeTask({
      id: 't1',
      title: 'Ship release',
      processing: 'inbox',
      deadline: '2026-12-01',
      effort_minutes: 30,
      parent: { project: { project_id: 'p1', heading_id: null } },
      tag_ids: ['tag-1'],
    }),
    plan: undefined,
    project: {
      id: 'p1',
      title: 'Launch',
      notes: '',
      area_id: null,
      planning: 'active',
      evening_intent: false,
      deadline: null,
      lifecycle: { status: 'open' },
      logged_at: null,
      trashed_at: null,
      created_by: 'u1',
      updated_by: 'u1',
      tag_ids: [],
      created_at: 1,
      updated_at: 1,
    },
    area: undefined,
    tags: [{ id: 'tag-1', name: 'urgent', parent_id: null, shortcut_slot: null }],
    isToday: false,
    isEvening: false,
    isInbox: true,
    isOverdue: false,
    showProjectBadge: true,
    showTodayStar: false,
    showStartPrefix: false,
    showStopDate: false,
  };

  it('starts drag from row body and ⋮⋮ grip, but cancels dragstart originating on interactive controls in task-editor TaskRow', async () => {
    const onDragTaskStart = vi.fn();
    render(EditorTaskRow, {
      props: {
        context: baseContext,
        todayIso: '2026-11-29',
        allTags: baseContext.tags,
        projects: [baseContext.project!],
        checklistItems: [
          { id: 'c1', task_id: 't1', text: 'Step 1', completed: false },
        ],
        reminder: {
          id: 'rem-1',
          task_id: 't1',
          time: '09:00',
          timezone: 'UTC',
          state: 'pending',
        },
        isShared: true,
        assigneeLabel: 'Alex',
        onScheduleInboxTask: vi.fn(),
        onDragTaskStart,
      },
    });

    const row = screen.getByTestId('engine-task-row');
    const grip = screen.getByTestId('drag-grip-t1');
    const title = screen.getByText('Ship release');
    const checkbox = row.querySelector<HTMLButtonElement>('button.chk')!;
    const chkBadge = screen.getByTestId('inline-chk-btn-t1');
    const effortChip = screen.getByTestId('effort-chip-t1');
    const assigneePill = screen.getByTestId('row-assignee-t1');
    const reminderChip = row.querySelector<HTMLElement>('.te-quiet-chip')!;
    const tagBtn = screen.getByTestId('row-tag-urgent');
    const breadcrumb = screen.getByTestId('row-breadcrumb-t1');
    const deadlineBadge = screen.getByTestId('row-deadline-t1');
    const moreBtn = screen.getByTestId('row-more-btn-t1');
    const inboxPill = screen.getByTestId('inbox-date-pill-t1');

    expect(effortChip).toHaveAttribute('data-no-drag', 'true');
    expect(assigneePill).toHaveAttribute('data-no-drag', 'true');
    expect(reminderChip).toHaveAttribute('data-no-drag', 'true');
    expect(deadlineBadge).toHaveAttribute('data-no-drag', 'true');

    // 1. Interactive controls and non-button badges cancel dragstart even when browser sets dragstart target to parent <li>
    for (const control of [
      checkbox,
      chkBadge,
      effortChip,
      assigneePill,
      reminderChip,
      tagBtn,
      breadcrumb,
      deadlineBadge,
      moreBtn,
      inboxPill,
    ]) {
      const { dt, store } = makeMockDataTransfer();
      await fireEvent.pointerDown(control);
      const ev = dispatchDrag(row, 'dragstart', dt);
      expect(ev.defaultPrevented).toBe(true);
      expect(store[DND_MIME_TYPE]).toBeUndefined();
      expect(getActiveDragIds()).toEqual([]);
      expect(onDragTaskStart).not.toHaveBeenCalled();
    }

    // 2. Also blocks on mousedown-only jitter (e.g. WebKit/legacy mouse sequence)
    {
      const { dt } = makeMockDataTransfer();
      await fireEvent.mouseDown(checkbox);
      const ev = dispatchDrag(row, 'dragstart', dt);
      expect(ev.defaultPrevented).toBe(true);
      expect(onDragTaskStart).not.toHaveBeenCalled();
    }

    // 3. Inline inbox input also blocks dragging so text selection works
    await fireEvent.click(inboxPill);
    const inboxInput = screen.getByTestId('inbox-date-input-t1');
    {
      const { dt } = makeMockDataTransfer();
      await fireEvent.pointerDown(inboxInput);
      const ev = dispatchDrag(row, 'dragstart', dt);
      expect(ev.defaultPrevented).toBe(true);
      expect(onDragTaskStart).not.toHaveBeenCalled();
    }

    // 4. Dragging from row body (title) starts cleanly
    {
      const { dt, store } = makeMockDataTransfer();
      await fireEvent.pointerDown(title);
      const ev = dispatchDrag(row, 'dragstart', dt);
      expect(ev.defaultPrevented).toBe(false);
      expect(store[DND_MIME_TYPE]).toBe('t1');
      expect(store['text/plain']).toBe('t1');
      expect(getActiveDragIds()).toEqual(['t1']);
      expect(onDragTaskStart).toHaveBeenCalledTimes(1);
    }

    clearActiveDragIds();

    // 5. Dragging from ⋮⋮ grip starts cleanly
    {
      const { dt, store } = makeMockDataTransfer();
      await fireEvent.pointerDown(grip);
      const ev = dispatchDrag(row, 'dragstart', dt);
      expect(ev.defaultPrevented).toBe(false);
      expect(store[DND_MIME_TYPE]).toBe('t1');
      expect(getActiveDragIds()).toEqual(['t1']);
      expect(onDragTaskStart).toHaveBeenCalledTimes(2);
    }
  });

  it('prevents dragstart on readOnly and trashed task rows', () => {
    const onDragTaskStart = vi.fn();
    render(EditorTaskRow, {
      props: {
        context: baseContext,
        todayIso: '2026-11-29',
        readOnly: true,
        onDragTaskStart,
      },
    });
    const row = screen.getByTestId('engine-task-row');
    expect(row).toHaveAttribute('draggable', 'false');
    const { dt } = makeMockDataTransfer();
    const ev = dispatchDrag(row, 'dragstart', dt);
    expect(ev.defaultPrevented).toBe(true);
    expect(onDragTaskStart).not.toHaveBeenCalled();
  });

  it('gates dragstart on interactive controls while allowing row body drag in views TaskRow', async () => {
    const onDragTaskStart = vi.fn();
    render(ViewsTaskRow, {
      props: {
        context: baseContext,
        onDragTaskStart,
      },
    });

    const row = screen.getByTestId('engine-task-row');
    const checkbox = row.querySelector<HTMLButtonElement>('button.chk')!;
    const parentLink = row.querySelector<HTMLButtonElement>('button.parent-link')!;
    const deadlineBadge = screen.getByTestId('views-row-deadline-t1');
    const effortBadge = screen.getByTestId('views-row-effort-t1');
    const tagBtn = row.querySelector<HTMLButtonElement>('button.whisper-tag')!;
    const title = screen.getByText('Ship release');

    expect(deadlineBadge).toHaveAttribute('data-no-drag', 'true');
    expect(effortBadge).toHaveAttribute('data-no-drag', 'true');

    for (const control of [checkbox, parentLink, deadlineBadge, effortBadge, tagBtn]) {
      const { dt } = makeMockDataTransfer();
      await fireEvent.pointerDown(control);
      const ev = dispatchDrag(row, 'dragstart', dt);
      expect(ev.defaultPrevented).toBe(true);
      expect(onDragTaskStart).not.toHaveBeenCalled();
    }

    const { dt, store } = makeMockDataTransfer();
    await fireEvent.pointerDown(title);
    const ev = dispatchDrag(row, 'dragstart', dt);
    expect(ev.defaultPrevented).toBe(false);
    expect(store[DND_MIME_TYPE]).toBe('t1');
    expect(onDragTaskStart).toHaveBeenCalledTimes(1);
  });

  it.each(['task-editor', 'views'] as const)('blocks dragstart from the Today badge in %s TaskRow', async (kind) => {
    const onDragTaskStart = vi.fn();
    const props = {
      context: { ...baseContext, isToday: true, showTodayStar: true },
      onDragTaskStart,
    };
    if (kind === 'task-editor') {
      render(EditorTaskRow, { props: { ...props, todayIso: '2026-11-29' } });
    } else {
      render(ViewsTaskRow, { props });
    }

    const badge = screen.getByTestId('today-star-marker');
    await fireEvent.pointerDown(badge.querySelector('svg') ?? badge);
    const { dt, store } = makeMockDataTransfer();
    const event = dispatchDrag(screen.getByTestId('engine-task-row'), 'dragstart', dt);

    expect(event.defaultPrevented).toBe(true);
    expect(store[DND_MIME_TYPE]).toBeUndefined();
    expect(onDragTaskStart).not.toHaveBeenCalled();
  });

  it.each(['task-editor', 'views'] as const)(
    'never hijacks checkbox clicks with 1-2px pointer jitter and toggles completion cleanly in %s TaskRow',
    async (kind) => {
      const onDragTaskStart = vi.fn();
      const onToggleComplete = vi.fn();
      const props = {
        context: baseContext,
        onDragTaskStart,
        onToggleComplete,
      };
      if (kind === 'task-editor') {
        render(EditorTaskRow, { props: { ...props, todayIso: '2026-11-29' } });
      } else {
        render(ViewsTaskRow, { props });
      }

      const row = screen.getByTestId('engine-task-row') as HTMLLIElement;
      const checkbox = row.querySelector<HTMLButtonElement>('button.chk')!;
      const title = screen.getByText('Ship release');

      // Pointerdown on checkbox immediately disarms row draggable and blocks any dragstart from jitter
      await fireEvent.pointerDown(checkbox, { clientX: 20, clientY: 20 });
      expect(row.draggable).toBe(false);

      await fireEvent.pointerMove(checkbox, { clientX: 22, clientY: 21 });
      const { dt: blockedDt } = makeMockDataTransfer();
      const blockedDrag = dispatchDrag(row, 'dragstart', blockedDt);
      expect(blockedDrag.defaultPrevented).toBe(true);
      expect(onDragTaskStart).not.toHaveBeenCalled();

      await fireEvent.pointerUp(checkbox, { clientX: 22, clientY: 21 });
      await fireEvent.click(checkbox);
      expect(onToggleComplete).toHaveBeenCalledTimes(1);
      expect(onToggleComplete).toHaveBeenCalledWith('t1');
      expect(row.draggable).toBe(true);

      // Subsequent drag from row title still works cleanly
      const { dt: bodyDt, store } = makeMockDataTransfer();
      await fireEvent.pointerDown(title);
      expect(row.draggable).toBe(true);
      const bodyDrag = dispatchDrag(row, 'dragstart', bodyDt);
      expect(bodyDrag.defaultPrevented).toBe(false);
      expect(store[DND_MIME_TYPE]).toBe('t1');
      expect(onDragTaskStart).toHaveBeenCalledTimes(1);
    },
  );

  it.each(['task-editor', 'views'] as const)(
    'restores row draggable via window pointerup, pointercancel, and blur when press ends outside %s TaskRow',
    async (kind) => {
      const props = { context: baseContext };
      const view =
        kind === 'task-editor'
          ? render(EditorTaskRow, { props: { ...props, todayIso: '2026-11-29' } })
          : render(ViewsTaskRow, { props });

      const row = screen.getByTestId('engine-task-row') as HTMLLIElement;
      const checkbox = row.querySelector<HTMLButtonElement>('button.chk')!;

      // 1. Pointerdown on checkbox -> release outside row on window
      await fireEvent.pointerDown(checkbox);
      expect(row.draggable).toBe(false);
      window.dispatchEvent(new Event('pointerup'));
      expect(row.draggable).toBe(true);

      // 2. Pointerdown on checkbox -> pointercancel on window
      await fireEvent.pointerDown(checkbox);
      expect(row.draggable).toBe(false);
      window.dispatchEvent(new Event('pointercancel'));
      expect(row.draggable).toBe(true);

      // 3. Pointerdown on checkbox -> window loses focus (blur)
      await fireEvent.pointerDown(checkbox);
      expect(row.draggable).toBe(false);
      window.dispatchEvent(new Event('blur'));
      expect(row.draggable).toBe(true);

      // 4. Unmount mid-press cleanly tears down window listeners without throwing
      await fireEvent.pointerDown(checkbox);
      expect(row.draggable).toBe(false);
      view.unmount();
      expect(() => {
        window.dispatchEvent(new Event('pointerup'));
        window.dispatchEvent(new Event('blur'));
      }).not.toThrow();
    },
  );

  it('handles Text node targets safely in isDragBlockedTarget', () => {
    const btn = document.createElement('button');
    const text = document.createTextNode('Click me');
    btn.appendChild(text);
    expect(isDragBlockedTarget(text)).toBe(true);

    const span = document.createElement('span');
    const titleText = document.createTextNode('Task title');
    span.appendChild(titleText);
    expect(isDragBlockedTarget(titleText)).toBe(false);
  });
});

describe('desktopDnd action guards, payload filtering, and Upcoming coexistence', () => {
  it.each(['Files type', 'file list', 'file item', 'Files and task MIME'] as const)(
    'rejects explicit file drags identified by %s despite stale task state',
    (signal) => {
      setActiveDragIds(['t-stale']);
      const file = new File(['hello'], 'notes.md', { type: 'text/markdown' });
      const { dt } = makeMockDataTransfer({
        types: signal === 'Files and task MIME' ? ['Files', DND_MIME_TYPE]
          : signal === 'Files type' ? ['Files'] : [],
        files: signal === 'file list' ? [file] : [],
        items: signal === 'file item' ? [{ kind: 'file', getAsFile: () => file }] : [],
        store: signal === 'Files and task MIME' ? { [DND_MIME_TYPE]: 't-stale' } : {},
      });

      expect.soft(hasTaskDragPayload(dt)).toBe(false);
      expect(parseTransferTaskIds(dt)).toEqual([]);
    },
  );

  it('blocks dragstart from interactive children and ignores non-task file drags in dragover/drop', () => {
    const container = document.createElement('div');
    container.innerHTML = `
      <ul class="spine-list">
        <li data-testid="engine-task-row" data-task-id="t1" draggable="true">
          <span class="te-drag-grip">⋮⋮</span>
          <button type="button" class="chk"></button>
          <span class="spine-title">Task 1</span>
        </li>
        <li data-testid="engine-task-row" data-task-id="t2" draggable="true">
          <span class="spine-title">Task 2</span>
        </li>
      </ul>
    `;
    document.body.appendChild(container);

    const row1 = container.querySelector<HTMLElement>('[data-task-id="t1"]')!;
    const row2 = container.querySelector<HTMLElement>('[data-task-id="t2"]')!;
    const chk = row1.querySelector<HTMLButtonElement>('button.chk')!;
    const onReorderRow = vi.fn();

    const action = desktopDnd(container, {
      getSelectedIds: () => ['t1'],
      onReorderRow,
    });

    // Pointerdown on checkbox cancels dragstart at desktopDnd level too
    chk.dispatchEvent(new MouseEvent('mousedown', { bubbles: true }));
    const { dt } = makeMockDataTransfer();
    const blockedStart = dispatchDrag(row1, 'dragstart', dt);
    expect(blockedStart.defaultPrevented).toBe(true);
    expect(document.body.classList.contains('is-dragging-task')).toBe(false);
    expect(row1.classList.contains('dragging')).toBe(false);

    // Non-task file drag over row2 is ignored
    const { dt: fileDt } = makeMockDataTransfer({ types: ['Files'] });
    expect(hasTaskDragPayload(fileDt)).toBe(false);
    const overEv = dispatchDrag(row2, 'dragover', fileDt, { clientY: 10 });
    expect(overEv.defaultPrevented).toBe(false);
    expect(row2.classList.contains('drop-above')).toBe(false);
    expect(row2.classList.contains('drop-below')).toBe(false);

    // Plain-text external drop without task mime type is ignored
    const { dt: textDt } = makeMockDataTransfer({
      store: { 'text/plain': 'external text' },
      types: ['text/plain'],
    });
    expect(parseTransferTaskIds(textDt)).toEqual([]);
    dispatchDrag(row2, 'drop', textDt);
    expect(onReorderRow).not.toHaveBeenCalled();

    action.destroy();
    container.remove();
  });

  it('lets drops onto tasks inside UpcomingView day blocks reach onDropOnDate instead of intercepting as row reorder', () => {
    const onReorderRow = vi.fn();
    const onDropOnDate = vi.fn();

    const host = document.createElement('div');
    document.body.appendChild(host);
    const action = desktopDnd(host, {
      getSelectedIds: () => ['t-day1'],
      onReorderRow,
    });

    render(UpcomingView, {
      target: host,
      props: {
        tasks: [
          makeTask({ id: 't-day1', title: 'Tomorrow task' }),
          makeTask({ id: 't-day3', title: 'Day 3 task' }),
        ],
        plans: [
          {
            user_id: 'u1',
            task_id: 't-day1',
            planning: { scheduled: '2026-11-30' },
            evening_intent: false,
            today_order: null,
            updated_at: 1,
          },
          {
            user_id: 'u1',
            task_id: 't-day3',
            planning: { scheduled: '2026-12-02' },
            evening_intent: false,
            today_order: null,
            updated_at: 1,
          },
        ],
        projects: [],
        areas: [],
        tags: [],
        todayIso: '2026-11-29',
        onDropOnDate,
      },
    });

    const rowDay1 = host.querySelector<HTMLElement>('[data-task-id="t-day1"]')!;
    const rowDay3 = host.querySelector<HTMLElement>('[data-task-id="t-day3"]')!;
    const day3Block = screen.getByTestId('upcoming-day-3');

    const { dt } = makeMockDataTransfer();
    dispatchDrag(rowDay1, 'dragstart', dt);
    expect(getActiveDragIds()).toEqual(['t-day1']);

    // Hovering over rowDay3 highlights the day block without adding row drop-above/below bars
    dispatchDrag(rowDay3, 'dragover', dt);
    expect(rowDay3.classList.contains('drop-above')).toBe(false);
    expect(rowDay3.classList.contains('drop-below')).toBe(false);
    expect(day3Block.classList.contains('drop-hover')).toBe(true);

    // Dragleave into a child inside day3Block does not flicker off drop-hover
    dispatchDrag(day3Block, 'dragleave', dt, { relatedTarget: rowDay3 });
    expect(day3Block.classList.contains('drop-hover')).toBe(true);

    // Dropping directly on rowDay3 reaches UpcomingView onDropOnDate (not swallowed by desktopDnd!)
    dispatchDrag(rowDay3, 'drop', dt);
    expect(onReorderRow).not.toHaveBeenCalled();
    expect(onDropOnDate).toHaveBeenCalledWith('2026-12-02', ['t-day1']);
    expect(day3Block.classList.contains('drop-hover')).toBe(false);
    expect(getActiveDragIds()).toEqual([]);
    expect(document.body.classList.contains('is-dragging-task')).toBe(false);

    action.destroy();
    host.remove();
  });
});

describe('Web DnD consumer targets (Sidebar, Today/Evening, ImportWizard)', () => {
  it('Sidebar falls back to activeDragIds on empty dataTransfer, ignores child dragleave, and clears global drag state on drop', async () => {
    const onDropTask = vi.fn();
    render(Sidebar, {
      props: {
        activeRoute: { kind: 'inbox' },
        counts: { inbox: 1, today: 0, upcoming: 0, anytime: 0, someday: 0, logbook: 0, trash: 0 },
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

    const todayBtn = screen.getByTestId('nav-today');
    const labelChild = todayBtn.querySelector('.label')!;

    // Ignore non-task file drag
    const { dt: fileDt } = makeMockDataTransfer({ types: ['Files'] });
    dispatchDrag(todayBtn, 'dragover', fileDt);
    expect(todayBtn.classList.contains('drop-target-active')).toBe(false);

    // Simulate WebKit drag where activeDragIds holds payload even if drop dataTransfer.getData() returns ''
    const { dt: startDt } = makeMockDataTransfer();
    const startEv = new Event('dragstart', { bubbles: true, cancelable: true }) as DragEvent;
    Object.defineProperty(startEv, 'dataTransfer', { value: startDt });
    prepareTaskDragTransfer('t1', ['t1', 't2'], startEv);
    document.body.classList.add('is-dragging-task');

    const { dt: emptyDropDt } = makeMockDataTransfer();
    dispatchDrag(todayBtn, 'dragover', emptyDropDt);
    expect(todayBtn.classList.contains('drop-target-active')).toBe(true);

    // Moving cursor onto child label keeps highlight active
    dispatchDrag(todayBtn, 'dragleave', emptyDropDt, { relatedTarget: labelChild });
    expect(todayBtn.classList.contains('drop-target-active')).toBe(true);

    // Drop reads fallback activeDragIds and cleans up global dragging state even without dragend
    dispatchDrag(todayBtn, 'drop', emptyDropDt);
    expect(onDropTask).toHaveBeenCalledWith({ kind: 'today' }, ['t1', 't2']);
    expect(todayBtn.classList.contains('drop-target-active')).toBe(false);
    expect(getActiveDragIds()).toEqual([]);
    expect(document.body.classList.contains('is-dragging-task')).toBe(false);
  });

  it('rejects explicit file drops on Sidebar Trash even if stale activeDragIds exist and clears payload on row/action teardown', () => {
    const onDropTask = vi.fn();
    render(Sidebar, {
      props: {
        activeRoute: { kind: 'inbox' },
        counts: { inbox: 1, today: 0, upcoming: 0, anytime: 0, someday: 0, logbook: 0, trash: 0 },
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

    // 1. Even with stale activeDragIds present, explicit file transfers are rejected before fallback
    const { dt: startDt } = makeMockDataTransfer();
    const startEv = new Event('dragstart', { bubbles: true, cancelable: true }) as DragEvent;
    Object.defineProperty(startEv, 'dataTransfer', { value: startDt });
    prepareTaskDragTransfer('t-stale', [], startEv);
    expect(getActiveDragIds()).toEqual(['t-stale']);

    const droppedFile = new File(['hello'], 'notes.md', { type: 'text/markdown' });
    const { dt: fileDt } = makeMockDataTransfer({
      types: ['Files'],
      files: [droppedFile],
    });
    expect(hasTaskDragPayload(fileDt)).toBe(false);
    expect(parseTransferTaskIds(fileDt)).toEqual([]);

    const trashBtn = screen.getByTestId('nav-trash');
    const overEv = dispatchDrag(trashBtn, 'dragover', fileDt);
    expect(overEv.defaultPrevented).toBe(false);
    expect(trashBtn.classList.contains('drop-target-active')).toBe(false);
    dispatchDrag(trashBtn, 'drop', fileDt);
    expect(onDropTask).not.toHaveBeenCalled();

    // 2. Unmounting a dragging TaskRow clears activeDragIds even without dragend
    finishTaskDrag();
    const rowView = render(EditorTaskRow, {
      props: {
        context: {
          task: makeTask({ id: 't-unmount', title: 'Disappearing row' }),
          plan: undefined,
          project: undefined,
          area: undefined,
          tags: [],
          isToday: false,
          isEvening: false,
          isInbox: false,
          isOverdue: false,
          showProjectBadge: false,
          showTodayStar: false,
          showStartPrefix: false,
          showStopDate: false,
        },
        todayIso: '2026-11-29',
      },
    });
    const unmountRowEl = rowView.getByTestId('engine-task-row');
    dispatchDrag(unmountRowEl, 'dragstart', makeMockDataTransfer().dt);
    expect(getActiveDragIds()).toEqual(['t-unmount']);
    rowView.unmount();
    expect(getActiveDragIds()).toEqual([]);

    // 3. Destroying desktopDnd action clears activeDragIds
    const host = document.createElement('div');
    host.innerHTML = `<li data-testid="engine-task-row" data-task-id="t-action" draggable="true">Row</li>`;
    document.body.appendChild(host);
    const action = desktopDnd(host, {
      getSelectedIds: () => ['t-action'],
      onReorderRow: vi.fn(),
    });
    dispatchDrag(host.firstElementChild!, 'dragstart', makeMockDataTransfer().dt);
    expect(getActiveDragIds()).toEqual(['t-action']);
    action.destroy();
    expect(getActiveDragIds()).toEqual([]);
    host.remove();
  });

  it('TodayView daytime and This Evening zones support fallback drag payload and clear hover on task-drag cleanup', () => {
    const onDropDaytime = vi.fn();
    const onDropEvening = vi.fn();

    render(TodayView, {
      props: {
        tasks: [makeTask({ id: 't-day', title: 'Morning focus' })],
        plans: [
          {
            user_id: 'u1',
            task_id: 't-day',
            planning: { scheduled: '2026-11-29' },
            evening_intent: false,
            today_order: null,
            updated_at: 1,
          },
        ],
        projects: [],
        areas: [],
        tags: [],
        todayIso: '2026-11-29',
        onDropDaytime,
        onDropEvening,
      },
    });

    const daytimeZone = screen.getByTestId('daytime-zone');
    const eveningSection = screen.getByTestId('this-evening-section');

    const { dt: startDt } = makeMockDataTransfer();
    const startEv = new Event('dragstart', { bubbles: true, cancelable: true }) as DragEvent;
    Object.defineProperty(startEv, 'dataTransfer', { value: startDt });
    prepareTaskDragTransfer('t-day', [], startEv);

    const { dt: emptyDt } = makeMockDataTransfer();
    dispatchDrag(eveningSection, 'dragover', emptyDt);
    expect(eveningSection.classList.contains('drop-hover')).toBe(true);

    // Simulating a capture-phase row drop cleanup resets section hover immediately
    finishTaskDrag();
    flushSync();
    expect(eveningSection.classList.contains('drop-hover')).toBe(false);

    // Dropping on evening section uses activeDragIds fallback
    prepareTaskDragTransfer('t-day', [], startEv);
    dispatchDrag(eveningSection, 'drop', emptyDt);
    expect(onDropEvening).toHaveBeenCalledWith(['t-day']);
    expect(getActiveDragIds()).toEqual([]);

    // Dropping on daytime zone works too
    prepareTaskDragTransfer('t-eve', [], startEv);
    dispatchDrag(daytimeZone, 'dragover', emptyDt);
    expect(daytimeZone.classList.contains('drop-hover')).toBe(true);
    dispatchDrag(daytimeZone, 'drop', emptyDt);
    expect(onDropDaytime).toHaveBeenCalledWith(['t-eve']);
    expect(daytimeZone.classList.contains('drop-hover')).toBe(false);
  });

  it('ImportWizard sets copy dropEffect, preserves drag-active across children, ignores task drags, and supports dataTransfer.items fallback', async () => {
    render(ImportWizard, {
      props: {
        engineClient: null,
        todayIso: '2026-11-29',
        onImported: vi.fn(),
        isAuthenticated: false,
      },
    });

    const dropzone = screen.getByTestId('import-dropzone');
    const copyChild = dropzone.querySelector('.dropzone-copy')!;

    // Task drag should NOT activate file import dropzone
    const { dt: taskDt } = makeMockDataTransfer({ types: [DND_MIME_TYPE, 'text/plain'] });
    const taskOver = dispatchDrag(dropzone, 'dragover', taskDt);
    expect(taskOver.defaultPrevented).toBe(false);
    expect(dropzone.classList.contains('drag-active')).toBe(false);

    // File drag activates dropzone with copy dropEffect and survives dragleave onto child
    const md = '- [ ] Imported item\n';
    const file = new File([md], 'tasks.md', { type: 'text/markdown' });
    Object.defineProperty(file, 'text', { value: async () => md });
    const { dt: fileDt } = makeMockDataTransfer({
      types: ['Files'],
      items: [{ kind: 'file', getAsFile: () => file }],
    });
    const fileOver = dispatchDrag(dropzone, 'dragover', fileDt);
    expect(fileOver.defaultPrevented).toBe(true);
    expect(fileDt.dropEffect).toBe('copy');
    expect(dropzone.classList.contains('drag-active')).toBe(true);

    dispatchDrag(dropzone, 'dragleave', fileDt, { relatedTarget: copyChild });
    expect(dropzone.classList.contains('drag-active')).toBe(true);

    // Dropping with dataTransfer.items fallback (empty files array) ingests the file
    dispatchDrag(dropzone, 'drop', fileDt);
    expect(dropzone.classList.contains('drag-active')).toBe(false);
    expect(await screen.findByText(/Selected: tasks\.md/)).toBeInTheDocument();
  });

  it('excludes .sec-head and .proj-sec-head from heading drop targets while accepting [data-heading-dropzone]', () => {
    const container = document.createElement('div');
    container.innerHTML = `
      <div class="proj-heading-group" data-heading-id="h-phase">
        <div class="sec-head proj-sec-head">
          <h2 class="project-heading">Phase 2</h2>
          <button type="button" class="archive-heading-btn">Archive heading</button>
        </div>
        <p class="quiet-hint" data-heading-dropzone>No active tasks under this heading.</p>
      </div>
    `;
    document.body.appendChild(container);
    const onDropHeading = vi.fn();
    const action = desktopDnd(container, {
      getSelectedIds: () => ['t1'],
      onReorderRow: vi.fn(),
      onDropHeading,
    });

    try {
      const { dt } = makeMockDataTransfer({
        types: [DND_MIME_TYPE],
        store: { [DND_MIME_TYPE]: 't1' },
      });
      const header = container.querySelector<HTMLElement>('.proj-sec-head')!;
      const headingBtn = container.querySelector<HTMLElement>('.archive-heading-btn')!;
      const dropzone = container.querySelector<HTMLElement>('[data-heading-dropzone]')!;

      expect(dispatchDrag(header, 'dragover', dt).defaultPrevented).toBe(false);
      expect(dispatchDrag(headingBtn, 'dragover', dt).defaultPrevented).toBe(false);
      expect(header.classList.contains('drop-target-active')).toBe(false);
      expect(dispatchDrag(header, 'drop', dt).defaultPrevented).toBe(false);
      expect(onDropHeading).not.toHaveBeenCalled();

      expect(dispatchDrag(dropzone, 'dragover', dt).defaultPrevented).toBe(true);
      expect(dropzone.classList.contains('drop-target-active')).toBe(true);
      expect(dispatchDrag(dropzone, 'drop', dt).defaultPrevented).toBe(true);
      expect(onDropHeading).toHaveBeenCalledExactlyOnceWith({
        draggedIds: ['t1'],
        headingId: 'h-phase',
      });
    } finally {
      action.destroy();
      container.remove();
    }
  });

  it('isolates heading drag transfers from Sidebar targets, gates archive/input controls, and cleans up on finishHeadingDrag', () => {
    const onDropTask = vi.fn();
    render(Sidebar, {
      props: {
        activeRoute: { kind: 'inbox' },
        counts: { inbox: 1, today: 0, upcoming: 0, anytime: 0, someday: 0, logbook: 0, trash: 0 },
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

    const { dt } = makeMockDataTransfer();
    const startEv = new Event('dragstart', { bubbles: true, cancelable: true }) as DragEvent;
    Object.defineProperty(startEv, 'dataTransfer', { value: dt });
    prepareHeadingDragTransfer('h-1', 'p-1', startEv);
    document.body.classList.add('is-dragging-heading');

    expect(isHeadingDragActive()).toBe(true);
    expect(isTaskDragActive()).toBe(false);
    expect(getActiveHeadingDrag()).toEqual({ headingId: 'h-1', projectId: 'p-1' });
    expect(hasHeadingDragPayload(dt)).toBe(true);
    expect(hasTaskDragPayload(dt)).toBe(false);
    expect(dt.types).toContain(HEADING_DND_MIME_TYPE);

    const todayBtn = screen.getByTestId('nav-today');
    const overEv = dispatchDrag(todayBtn, 'dragover', dt);
    expect(overEv.defaultPrevented).toBe(false);
    expect(todayBtn.classList.contains('drop-target-active')).toBe(false);
    dispatchDrag(todayBtn, 'drop', dt);
    expect(onDropTask).not.toHaveBeenCalled();

    // Controls inside .proj-sec-head: archive button and rename input are blocked; grip & title allow drag
    const head = document.createElement('div');
    head.innerHTML = `
      <span class="heading-drag-grip"></span>
      <h2 class="project-heading"><button type="button" class="heading-title-btn">Design</button></h2>
      <input class="rename-heading-input" />
      <button type="button" class="archive-heading-btn">Archive heading</button>
    `;
    expect(isHeadingDragBlockedTarget(head.querySelector('.heading-drag-grip'))).toBe(false);
    expect(isHeadingDragBlockedTarget(head.querySelector('.heading-title-btn'))).toBe(false);
    expect(isHeadingDragBlockedTarget(head.querySelector('.rename-heading-input'))).toBe(true);
    expect(isHeadingDragBlockedTarget(head.querySelector('.archive-heading-btn'))).toBe(true);

    finishHeadingDrag();
    expect(isHeadingDragActive()).toBe(false);
    expect(getActiveHeadingDrag()).toBeNull();
    expect(document.body.classList.contains('is-dragging-heading')).toBe(false);
  });
});
