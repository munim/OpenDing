import type {
  DomainAction,
  EngineClient,
  PlanningBucket,
  ProcessingState,
  Task,
  TaskParent,
  UserTaskPlan,
} from '../../lib/engine/client';
import type { ExtendedDomainAction } from '../task-editor/model';
import type { TaskUndoStack, UndoEntry } from '../task-editor/undo';
import type { LogMode } from '../views/model';

export interface BatchContext {
  client: EngineClient;
  undoStack: Pick<TaskUndoStack, 'push'>;
  /** Viewer tasks may be planned personally, but their shared Inbox state must not change. */
  canProcessInboxTask?: (taskId: string) => boolean;
  tasks: readonly Task[];
  planByTask: ReadonlyMap<string, UserTaskPlan>;
  userId: string;
  logMode?: LogMode;
}

export interface BatchExecutionResult {
  affectedCount: number;
  label: string;
  createdIds?: string[];
}

function resolveMatchedTasks(taskIds: readonly string[], tasks: readonly Task[]): Task[] {
  const byId = new Map(tasks.map((t) => [t.id, t]));
  const matched: Task[] = [];
  const seen = new Set<string>();
  for (const id of taskIds) {
    if (seen.has(id)) continue;
    const task = byId.get(id);
    if (task && task.trashed_at === null) {
      seen.add(id);
      matched.push(task);
    }
  }
  return matched;
}

function pluralizeItems(n: number): string {
  return n === 1 ? '1 item' : `${n} items`;
}

async function runAtomicBatch(
  client: EngineClient,
  undoStack: BatchContext['undoStack'],
  forwardActions: DomainAction[],
  undoEntry: UndoEntry,
): Promise<void> {
  for (const action of forwardActions) {
    await client.dispatch(action);
  }
  if (undoEntry.inverseActions.length > 0) {
    undoStack.push(undoEntry);
  }
}

/**
 * Batch `When` scheduling: sets `planning` and `evening_intent` across all
 * selected tasks as ONE logical undo entry.
 */
export async function executeBatchWhen(
  ctx: BatchContext,
  taskIds: readonly string[],
  planning: PlanningBucket,
  evening: boolean,
  customLabel?: string,
): Promise<BatchExecutionResult> {
  const matched = resolveMatchedTasks(taskIds, ctx.tasks);
  if (matched.length === 0) return { affectedCount: 0, label: '' };

  const forward: DomainAction[] = [];
  const inverse: ExtendedDomainAction[] = [];

  for (const task of matched) {
    const prevPlan = ctx.planByTask.get(task.id);
    if (task.processing === 'inbox' && (ctx.canProcessInboxTask?.(task.id) ?? true)) {
      forward.push({
        type: 'move_task',
        task_id: task.id,
        parent: task.parent,
        processing: 'processed',
      });
      inverse.push({
        type: 'move_task',
        task_id: task.id,
        parent: task.parent,
        processing: 'inbox',
      });
    }
    forward.push({
      type: 'assign_personal_plan',
      user_id: ctx.userId,
      task_id: task.id,
      planning,
      evening_intent: evening,
      today_order: 'unchanged',
    });
    inverse.push({
      type: 'assign_personal_plan',
      user_id: ctx.userId,
      task_id: task.id,
      planning: prevPlan?.planning ?? 'active',
      evening_intent: prevPlan?.evening_intent ?? false,
      today_order: 'unchanged',
    });
  }

  const label = customLabel ?? `schedule ${pluralizeItems(matched.length)}`;
  await runAtomicBatch(ctx.client, ctx.undoStack, forward, {
    label,
    inverseActions: inverse.reverse(),
  });
  return { affectedCount: matched.length, label };
}

/**
 * Batch `Evening`: moves selected tasks to This Evening (or back to Daytime
 * if every selected task is already planned for This Evening today) in one undo step.
 */
export async function executeBatchEvening(
  ctx: BatchContext,
  taskIds: readonly string[],
  todayIso: string,
  forceEvening?: boolean,
): Promise<BatchExecutionResult & { movedToEvening: boolean }> {
  const matched = resolveMatchedTasks(taskIds, ctx.tasks);
  if (matched.length === 0) {
    return { affectedCount: 0, label: '', movedToEvening: true };
  }

  const allAlreadyEvening = matched.every((task) => {
    const plan = ctx.planByTask.get(task.id);
    return (
      plan?.evening_intent === true &&
      typeof plan.planning === 'object' &&
      plan.planning !== null &&
      'scheduled' in plan.planning &&
      plan.planning.scheduled <= todayIso
    );
  });

  const targetEvening = forceEvening !== undefined ? forceEvening : !allAlreadyEvening;
  const label = targetEvening
    ? `move ${pluralizeItems(matched.length)} to This Evening`
    : `move ${pluralizeItems(matched.length)} to Daytime`;

  const result = await executeBatchWhen(
    ctx,
    matched.map((t) => t.id),
    { scheduled: todayIso },
    targetEvening,
    label,
  );
  return { ...result, movedToEvening: targetEvening };
}

/**
 * Batch `Move`: moves all selected tasks to a Project, Heading, Area, or Inbox
 * in a single logical undo step.
 */
export async function executeBatchMove(
  ctx: BatchContext,
  taskIds: readonly string[],
  parent: TaskParent | null,
  processing: ProcessingState,
): Promise<BatchExecutionResult> {
  const matched = resolveMatchedTasks(taskIds, ctx.tasks);
  if (matched.length === 0) return { affectedCount: 0, label: '' };

  const forward: DomainAction[] = [];
  const inverse: ExtendedDomainAction[] = [];

  for (const task of matched) {
    forward.push({
      type: 'move_task',
      task_id: task.id,
      parent,
      processing,
    });
    inverse.push({
      type: 'move_task',
      task_id: task.id,
      parent: task.parent,
      processing: task.processing,
    });
  }

  const label = `move ${pluralizeItems(matched.length)}`;
  await runAtomicBatch(ctx.client, ctx.undoStack, forward, {
    label,
    inverseActions: inverse.reverse(),
  });
  return { affectedCount: matched.length, label };
}

/**
 * Batch `Done`: completes all open selected tasks (or reopens all if every
 * selected task is already completed) as a single logical undo step.
 * When `logMode` is `'immediate'` (default), completed tasks are immediately
 * logged via `log_completed`; Undo atomically reopens & unlogs those tasks.
 */
export async function executeBatchComplete(
  ctx: BatchContext,
  taskIds: readonly string[],
  logMode?: LogMode,
): Promise<BatchExecutionResult & { completed: boolean }> {
  const matched = resolveMatchedTasks(taskIds, ctx.tasks);
  if (matched.length === 0) return { affectedCount: 0, label: '', completed: true };

  const effectiveLogMode: LogMode = logMode ?? ctx.logMode ?? 'immediate';
  const openTasks = matched.filter((t) => t.lifecycle.status !== 'completed');
  const shouldComplete = openTasks.length > 0;
  const targets = shouldComplete ? openTasks : matched;

  const forward: DomainAction[] = [];
  const inverse: ExtendedDomainAction[] = [];

  for (const task of targets) {
    if (shouldComplete) {
      forward.push({
        type: 'complete_task',
        task_id: task.id,
        completed_by: ctx.userId,
      });
      inverse.push({
        type: 'reopen_task',
        task_id: task.id,
      });
    } else {
      forward.push({
        type: 'reopen_task',
        task_id: task.id,
      });
      inverse.push({
        type: 'complete_task',
        task_id: task.id,
        completed_by: ctx.userId,
      });
    }
  }

  if (shouldComplete && effectiveLogMode === 'immediate') {
    forward.push({
      type: 'log_completed',
      task_ids: targets.map((t) => t.id),
      project_ids: [],
    });
  }

  const inverseActions = inverse.reverse();
  if (!shouldComplete) {
    const previouslyLoggedIds = targets
      .filter((t) => t.logged_at !== null)
      .map((t) => t.id);
    if (previouslyLoggedIds.length > 0) {
      inverseActions.push({
        type: 'log_completed',
        task_ids: previouslyLoggedIds,
        project_ids: [],
      });
    }
  }

  const label = shouldComplete
    ? `complete ${pluralizeItems(targets.length)}`
    : `reopen ${pluralizeItems(targets.length)}`;

  await runAtomicBatch(ctx.client, ctx.undoStack, forward, {
    label,
    inverseActions,
  });
  return { affectedCount: targets.length, label, completed: shouldComplete };
}

/**
 * Batch `Duplicate`: clones every selected task (preserving plan, deadline,
 * effort, tags, notes, parent) with a single undo step that trashes all copies.
 */
export async function executeBatchDuplicate(
  ctx: BatchContext,
  taskIds: readonly string[],
  generateId: () => string = () => crypto.randomUUID(),
): Promise<BatchExecutionResult> {
  const matched = resolveMatchedTasks(taskIds, ctx.tasks);
  if (matched.length === 0) return { affectedCount: 0, label: '', createdIds: [] };

  const forward: DomainAction[] = [];
  const inverse: ExtendedDomainAction[] = [];
  const createdIds: string[] = [];

  for (const task of matched) {
    const copyId = generateId();
    createdIds.push(copyId);
    const plan = ctx.planByTask.get(task.id);

    forward.push({
      type: 'create_task',
      task_id: copyId,
      title: `${task.title} (copy)`,
      notes: task.notes,
      processing: task.processing,
      parent: task.parent,
      deadline: task.deadline,
      effort_minutes: task.effort_minutes,
      assignee_id: task.assignee_id,
      source_url: task.source_url,
      tag_ids: [...task.tag_ids],
    });
    if (plan) {
      forward.push({
        type: 'assign_personal_plan',
        user_id: ctx.userId,
        task_id: copyId,
        planning: plan.planning,
        evening_intent: plan.evening_intent,
        today_order: 'unchanged',
      });
    }
    inverse.push({
      type: 'trash_task',
      task_id: copyId,
    });
  }

  const label = `duplicate ${pluralizeItems(matched.length)}`;
  await runAtomicBatch(ctx.client, ctx.undoStack, forward, {
    label,
    inverseActions: inverse.reverse(),
  });
  return { affectedCount: matched.length, label, createdIds };
}

/**
 * Batch `Trash`: moves all selected tasks to Trash in a single logical undo step.
 */
export async function executeBatchTrash(
  ctx: BatchContext,
  taskIds: readonly string[],
): Promise<BatchExecutionResult> {
  const matched = resolveMatchedTasks(taskIds, ctx.tasks);
  if (matched.length === 0) return { affectedCount: 0, label: '' };

  const forward: DomainAction[] = [];
  const inverse: ExtendedDomainAction[] = [];

  for (const task of matched) {
    forward.push({
      type: 'trash_task',
      task_id: task.id,
    });
    inverse.push({
      type: 'restore_task',
      task_id: task.id,
    });
  }

  const label = `trash ${pluralizeItems(matched.length)}`;
  await runAtomicBatch(ctx.client, ctx.undoStack, forward, {
    label,
    inverseActions: inverse.reverse(),
  });
  return { affectedCount: matched.length, label };
}
