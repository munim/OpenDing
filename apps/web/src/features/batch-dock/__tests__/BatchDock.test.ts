import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { DomainAction, EngineClient, Task, UserTaskPlan } from '../../../lib/engine/client';
import { TaskUndoStack } from '../../task-editor/undo';
import BatchDock from '../BatchDock.svelte';
import {
  executeBatchComplete,
  executeBatchDuplicate,
  executeBatchEvening,
  executeBatchMove,
  executeBatchTrash,
  executeBatchWhen,
} from '../batchOps';
import { createSelectionStore } from '../selectionStore.svelte';

const TODAY = '2026-11-27';

function makeTask(id: string, title: string, overrides: Partial<Task> = {}): Task {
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
    ...overrides,
  };
}

function createMockClient() {
  const dispatched: DomainAction[] = [];
  const client = {
    dispatch: vi.fn(async (action: DomainAction) => {
      dispatched.push(action);
      return {};
    }),
    getUserId: () => 'u1',
  } as unknown as EngineClient;
  return { client, dispatched };
}

afterEach(() => {
  cleanup();
});

describe('selectionStore (Shift+Click, Mod+Click, Mod+A, Esc)', () => {
  const visible = ['t1', 't2', 't3', 't4', 't5'];

  it('supports Shift+Click contiguous range, Mod+Click toggle, Mod+A select all, and Esc clear', () => {
    const store = createSelectionStore();

    // Single select sets anchor
    store.handleRowClick('t2', {}, visible);
    expect(store.ids).toEqual(['t2']);
    expect(store.count).toBe(1);

    // Shift+Click forward selects contiguous range t2..t4
    store.handleRowClick('t4', { shiftKey: true }, visible);
    expect(store.ids).toEqual(['t2', 't3', 't4']);
    expect(store.count).toBe(3);

    // Shift+Click backward from original anchor t2 selects t1..t2
    store.handleRowClick('t1', { shiftKey: true }, visible);
    expect(store.ids).toEqual(['t1', 't2']);

    // Cmd/Ctrl+Click toggles individual items in and out
    store.handleRowClick('t5', { metaKey: true }, visible);
    expect(store.ids).toEqual(['t1', 't2', 't5']);
    store.handleRowClick('t2', { ctrlKey: true }, visible);
    expect(store.ids).toEqual(['t1', 't5']);

    // Cmd+A selects all visible IDs
    store.selectAll(visible);
    expect(store.ids).toEqual(visible);
    expect(store.count).toBe(5);

    // Prune drops missing IDs cleanly
    store.prune(new Set(['t1', 't3']));
    expect(store.ids).toEqual(['t1', 't3']);

    // Esc clears selection
    store.clear();
    expect(store.ids).toEqual([]);
    expect(store.hasSelection).toBe(false);
  });
});

describe('batchOps single-step Undo semantics', () => {
  const tasks = [
    makeTask('t1', 'One', { processing: 'inbox' }),
    makeTask('t2', 'Two', { processing: 'processed' }),
    makeTask('t3', 'Three', { processing: 'processed' }),
  ];

  const planByTask = new Map<string, UserTaskPlan>([
    [
      't2',
      {
        user_id: 'u1',
        task_id: 't2',
        planning: { scheduled: TODAY },
        evening_intent: false,
        today_order: null,
        updated_at: 1,
      },
    ],
  ]);

  it('includes personal planning for viewer Inbox tasks without moving them forward or on undo', async () => {
    const { client, dispatched } = createMockClient();
    const undoStack = new TaskUndoStack();
    const result = await executeBatchWhen(
      { client, undoStack, tasks, planByTask, userId: 'u1', canProcessInboxTask: (id) => id !== 't1' },
      ['t1', 't2'],
      { scheduled: TODAY },
      true,
    );
    expect(result.affectedCount).toBe(2);
    await undoStack.undo(client);
    expect(dispatched.map((action) => action.type)).toEqual(Array(4).fill('assign_personal_plan'));
    expect(dispatched.at(-1)).toMatchObject({ task_id: 't1', planning: 'active', evening_intent: false });
  });

  it('executes batch When and reverts all tasks in a single undo step', async () => {
    const { client, dispatched } = createMockClient();
    const undoStack = new TaskUndoStack();

    const res = await executeBatchWhen(
      { client, undoStack, tasks, planByTask, userId: 'u1' },
      ['t1', 't2'],
      { scheduled: '2026-11-28' },
      false,
    );

    expect(res.affectedCount).toBe(2);
    expect(undoStack.canUndo).toBe(true);
    // Single logical entry on undo stack
    const forwardCount = dispatched.length;
    expect(forwardCount).toBe(3); // move_task(t1) + assign_personal_plan(t1) + assign_personal_plan(t2)

    await undoStack.undo(client);
    expect(undoStack.canUndo).toBe(false); // Reverted ENTIRE batch in one press!

    const undoActions = dispatched.slice(forwardCount);
    expect(undoActions).toEqual([
      {
        type: 'assign_personal_plan',
        user_id: 'u1',
        task_id: 't2',
        planning: { scheduled: TODAY },
        evening_intent: false,
        today_order: 'unchanged',
      },
      {
        type: 'assign_personal_plan',
        user_id: 'u1',
        task_id: 't1',
        planning: 'active',
        evening_intent: false,
        today_order: 'unchanged',
      },
      {
        type: 'move_task',
        task_id: 't1',
        parent: null,
        processing: 'inbox',
      },
    ]);
  });

  it('executes batch Evening, Move, Done, Duplicate, and Trash each as one logical undo step', async () => {
    const { client, dispatched } = createMockClient();
    const undoStack = new TaskUndoStack();
    const ctx = { client, undoStack, tasks, planByTask, userId: 'u1' };

    // Evening
    const eveRes = await executeBatchEvening(ctx, ['t2', 't3'], TODAY);
    expect(eveRes.movedToEvening).toBe(true);
    expect(await undoStack.undo(client)).toContain('This Evening');
    expect(undoStack.canUndo).toBe(false);

    // Move
    const moveRes = await executeBatchMove(
      ctx,
      ['t1', 't2'],
      { project: { project_id: 'p1', heading_id: null } },
      'processed',
    );
    expect(moveRes.affectedCount).toBe(2);
    expect(await undoStack.undo(client)).toContain('move 2 items');
    expect(undoStack.canUndo).toBe(false);

    // Done
    const doneRes = await executeBatchComplete(ctx, ['t1', 't2', 't3']);
    expect(doneRes.affectedCount).toBe(3);
    const beforeUndo = dispatched.length;
    await undoStack.undo(client);
    const reopenActions = dispatched.slice(beforeUndo);
    expect(reopenActions.every((a) => a.type === 'reopen_task')).toBe(true);
    expect(reopenActions).toHaveLength(3);
    expect(undoStack.canUndo).toBe(false);

    // Duplicate
    let seq = 0;
    const dupRes = await executeBatchDuplicate(ctx, ['t2', 't3'], () => `copy-${++seq}`);
    expect(dupRes.createdIds).toEqual(['copy-1', 'copy-2']);
    const beforeDupUndo = dispatched.length;
    await undoStack.undo(client);
    const trashCopies = dispatched.slice(beforeDupUndo);
    expect(trashCopies).toEqual([
      { type: 'trash_task', task_id: 'copy-2' },
      { type: 'trash_task', task_id: 'copy-1' },
    ]);

    // Trash
    await executeBatchTrash(ctx, ['t1', 't2']);
    const beforeTrashUndo = dispatched.length;
    await undoStack.undo(client);
    expect(dispatched.slice(beforeTrashUndo)).toEqual([
      { type: 'restore_task', task_id: 't2' },
      { type: 'restore_task', task_id: 't1' },
    ]);
  });

  it('batch-completes with immediate log_completed by default (only newly completed targets) and atomically reopens on Undo', async () => {
    const { client, dispatched } = createMockClient();
    const undoStack = new TaskUndoStack();
    const mixedTasks = [
      makeTask('t1', 'Open One'),
      makeTask('t2', 'Open Two'),
      makeTask('t3', 'Already Completed Unlogged', {
        lifecycle: { status: 'completed', at: 100 },
        logged_at: null,
      }),
    ];
    const ctx = { client, undoStack, tasks: mixedTasks, planByTask, userId: 'u1' };

    // Default logMode is 'immediate': completes t1 & t2, logs ONLY [t1, t2] (never unrelated t3)
    const res = await executeBatchComplete(ctx, ['t1', 't2', 't3']);
    expect(res.completed).toBe(true);
    expect(res.affectedCount).toBe(2);
    expect(dispatched).toEqual([
      { type: 'complete_task', task_id: 't1', completed_by: 'u1' },
      { type: 'complete_task', task_id: 't2', completed_by: 'u1' },
      { type: 'log_completed', task_ids: ['t1', 't2'], project_ids: [] },
    ]);

    // Single Undo entry reopens (and clears logged_at on) both newly completed tasks
    const beforeUndo = dispatched.length;
    await undoStack.undo(client);
    expect(undoStack.canUndo).toBe(false);
    expect(dispatched.slice(beforeUndo)).toEqual([
      { type: 'reopen_task', task_id: 't2' },
      { type: 'reopen_task', task_id: 't1' },
    ]);
  });

  it('respects explicit manual logMode and restores logged state accurately when undoing batch reopen', async () => {
    const { client, dispatched } = createMockClient();
    const undoStack = new TaskUndoStack();
    const ctx = { client, undoStack, tasks, planByTask, userId: 'u1', logMode: 'manual' as const };

    // Manual logMode from ctx skips log_completed
    await executeBatchComplete(ctx, ['t1', 't2']);
    expect(dispatched).toEqual([
      { type: 'complete_task', task_id: 't1', completed_by: 'u1' },
      { type: 'complete_task', task_id: 't2', completed_by: 'u1' },
    ]);

    // Explicit logMode argument overrides ctx.logMode
    dispatched.length = 0;
    await executeBatchComplete(ctx, ['t1'], 'immediate');
    expect(dispatched).toEqual([
      { type: 'complete_task', task_id: 't1', completed_by: 'u1' },
      { type: 'log_completed', task_ids: ['t1'], project_ids: [] },
    ]);

    // Batch reopening already-completed tasks: Undo re-completes all and re-logs ONLY previously logged tasks
    dispatched.length = 0;
    undoStack.clear();
    const completedTasks = [
      makeTask('c1', 'Logged Done', {
        lifecycle: { status: 'completed', at: 100 },
        logged_at: 200,
      }),
      makeTask('c2', 'Manual Done', {
        lifecycle: { status: 'completed', at: 100 },
        logged_at: null,
      }),
    ];
    const reopenRes = await executeBatchComplete(
      { client, undoStack, tasks: completedTasks, planByTask, userId: 'u1' },
      ['c1', 'c2'],
    );
    expect(reopenRes.completed).toBe(false);
    expect(dispatched).toEqual([
      { type: 'reopen_task', task_id: 'c1' },
      { type: 'reopen_task', task_id: 'c2' },
    ]);

    const beforeUndo = dispatched.length;
    await undoStack.undo(client);
    expect(dispatched.slice(beforeUndo)).toEqual([
      { type: 'complete_task', task_id: 'c2', completed_by: 'u1' },
      { type: 'complete_task', task_id: 'c1', completed_by: 'u1' },
      { type: 'log_completed', task_ids: ['c1'], project_ids: [] },
    ]);
  });
});

describe('BatchDock component', () => {
  it('omits selection pill and Heading button, enables batch actions and overflow counts, opens WhenPicker, and triggers New & Undo', async () => {
    const onNewTask = vi.fn();
    const onBatchWhen = vi.fn();
    const onBatchEvening = vi.fn();
    const onBatchDuplicate = vi.fn();
    const onBatchTrash = vi.fn();
    const onUndo = vi.fn();

    const { rerender } = render(BatchDock, {
      props: {
        selectedCount: 0,
        canUndo: false,
        todayIso: TODAY,
        areas: [],
        projects: [],
        headings: [],
        onNewTask,
        onBatchWhen,
        onBatchClearWhen: vi.fn(),
        onBatchEvening,
        onBatchMove: vi.fn(),
        onCreateProjectAndMove: vi.fn(),
        onBatchDone: vi.fn(),
        onBatchDuplicate,
        onBatchTrash,
        onUndo,
      },
    });

    // Zero selection: no selection-count pill, no Heading button, batch buttons + overflow disabled
    expect(screen.queryByTestId('selection-count')).not.toBeInTheDocument();
    expect(screen.queryByTestId('dock-new-heading')).not.toBeInTheDocument();
    expect(screen.getByTestId('dock-new-task')).not.toBeDisabled();
    expect(screen.getByTestId('dock-when')).toBeDisabled();
    expect(screen.getByTestId('dock-more')).toBeDisabled();
    expect(screen.getByTestId('dock-undo')).toBeDisabled();

    await fireEvent.click(screen.getByTestId('dock-new-task'));
    expect(onNewTask).toHaveBeenCalledTimes(1);

    // With 2 selected: still no selection-count pill or Heading button; batch actions & overflow enabled
    await rerender({
      selectedCount: 2,
      canUndo: true,
      todayIso: TODAY,
      areas: [],
      projects: [],
      headings: [],
      onNewTask,
      onBatchWhen,
      onBatchClearWhen: vi.fn(),
      onBatchEvening,
      onBatchMove: vi.fn(),
      onCreateProjectAndMove: vi.fn(),
      onBatchDone: vi.fn(),
      onBatchDuplicate,
      onBatchTrash,
      onUndo,
    });

    expect(screen.queryByTestId('selection-count')).not.toBeInTheDocument();
    expect(screen.queryByTestId('dock-new-heading')).not.toBeInTheDocument();
    expect(screen.getByTestId('dock-when')).not.toBeDisabled();
    expect(screen.getByTestId('dock-more')).not.toBeDisabled();
    expect(screen.getByTestId('dock-undo')).not.toBeDisabled();

    // Overflow menu still surfaces batch counts
    await fireEvent.click(screen.getByTestId('dock-more'));
    expect(screen.getByTestId('dock-duplicate')).toHaveTextContent('Duplicate (2)');
    expect(screen.getByTestId('dock-trash')).toHaveTextContent('Move to Trash (2)');
    await fireEvent.click(screen.getByTestId('dock-duplicate'));
    expect(onBatchDuplicate).toHaveBeenCalledTimes(1);

    // Open anchored WhenPicker and choose Tomorrow
    await fireEvent.click(screen.getByTestId('dock-when'));
    expect(screen.getByTestId('picker-when')).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('when-preset-tomorrow'));
    expect(onBatchWhen).toHaveBeenCalledWith({ scheduled: '2026-11-28' }, false);

    // Evening & Undo buttons
    await fireEvent.click(screen.getByTestId('dock-evening'));
    expect(onBatchEvening).toHaveBeenCalledTimes(1);

    await fireEvent.click(screen.getByTestId('dock-undo'));
    expect(onUndo).toHaveBeenCalledTimes(1);
  });
});
