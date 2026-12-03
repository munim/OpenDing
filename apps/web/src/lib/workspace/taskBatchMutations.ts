import {
  executeBatchComplete, executeBatchDuplicate, executeBatchEvening,
  executeBatchMove, executeBatchTrash, executeBatchWhen, type BatchContext,
} from '../../features/batch-dock/batchOps';
import {
  buildOrderMapForContext, computeReorderInversePositions, computeReorderPositions,
  resolveOrderContextForRoute, type HeadingDropPayload, type RowReorderPayload, type TodayDropZone,
} from '../../features/dnd';
import type { DragDropTarget } from '../../features/mobile-interactions/gestures';
import type { SidebarDropTarget } from '../../features/sidebar';
import type { ExtendedDomainAction } from '../../features/task-editor/model';
import type { UndoEntry } from '../../features/task-editor/undo';
import { computeTaskOverdueState, isTaskEvening, offsetIsoDate } from '../../features/views/model';
import type { PlanningBucket, ProcessingState, TaskParent } from '../engine/client';
import type { WorkspaceStore } from './workspaceStore.svelte';
import type { WorkspaceMutationOptions } from './taskMutations';

interface BatchServices {
  getBatchContext(): BatchContext | null;
  getCurrentActorId(): string;
  refreshSnapshot(): Promise<void>;
  isTaskReadOnly(taskId: string): boolean;
  blockReadOnlyRoute(): boolean;
  blockReadOnlyTarget(parent: TaskParent | null): boolean;
  filterEditableTaskIds(ids: readonly string[]): string[];
  handleEditorSelectWhen(taskId: string, planning: PlanningBucket, evening: boolean): Promise<boolean>;
  handlePushUndo(entry: UndoEntry): void;
  peekUndo(): UndoEntry | undefined;
  undoToast(entry: UndoEntry | undefined): Parameters<WorkspaceMutationOptions['notify']>[1];
  clearLoggedTask(taskId: string): void;
  reportFailure(operation: string, error: unknown): void;
}

/** Selection and drop commands share the same permission and undo policy as single edits. */
export function createTaskBatchMutations(
  workspace: Pick<WorkspaceStore, 'engineClient' | 'snapshot' | 'planByTask' | 'activeUserId'>,
  options: Pick<WorkspaceMutationOptions, 'state' | 'selection' | 'notify' | 'getActiveDragIds' | 'exitMobileSelectMode' | 'resolveRowDropOrder'>,
  services: BatchServices,
) {
  const { state, selection, notify } = options;
  const {
    getBatchContext, getCurrentActorId, refreshSnapshot, isTaskReadOnly,
    blockReadOnlyRoute, blockReadOnlyTarget, filterEditableTaskIds, handleEditorSelectWhen,
    handlePushUndo, peekUndo, undoToast, clearLoggedTask, reportFailure,
  } = services;

  async function handleMobileSwipeSchedule(
    taskId: string,
    planning: PlanningBucket,
    evening: boolean,
    label?: string,
  ): Promise<void> {
    const task = workspace.snapshot.allTasks.find((t) => t.id === taskId);
    if (task && await handleEditorSelectWhen(taskId, planning, evening)) {
      notify(`Scheduled "${task.title}"${label ? ` for ${label}` : ''}`);
    }
  }

  async function handleMobileTouchDrop(taskId: string, target: DragDropTarget): Promise<void> {
    if (!target || !workspace.engineClient) return;
    if (target.kind === 'evening') {
      await handleMoveToEvening(taskId);
      return;
    }
    if (target.kind === 'daytime') {
      await handleDropDaytime([taskId]);
      return;
    }
    if (target.kind === 'date') {
      if (await handleDropOnDate(target.dateIso, [taskId])) {
        notify(`Scheduled for ${target.dateIso}`);
      }
      return;
    }
    if (target.kind === 'heading') {
      await handleDropHeading({ draggedIds: [taskId], headingId: target.headingId });
      return;
    }
    if (target.kind === 'row') {
      if (target.taskId === taskId) return;
      const targetPlan = workspace.planByTask.get(target.taskId);
      const targetZone: TodayDropZone =
        state.route.kind === 'today'
          ? targetPlan?.evening_intent
            ? 'evening'
            : state.overdueStyle === 'section' && isDaytimeCarriedOverTask(target.taskId)
              ? 'carried_over'
              : 'daytime'
          : null;

      if (targetZone === 'carried_over' && !isDaytimeCarriedOverTask(taskId)) {
        return;
      }

      const orderedIds = options.resolveRowDropOrder(target.taskId);
      const wasCarriedOverToToday =
        targetZone === 'daytime' && isDaytimeCarriedOverTask(taskId);

      const reordered = await handleReorderRow({
        draggedIds: [taskId],
        targetTaskId: target.taskId,
        edge: target.position === 'before' ? 'above' : 'below',
        orderedIds,
        targetZone,
      });
      if (reordered && !wasCarriedOverToToday) {
        notify('Reordered task');
      }
    }
  }

  async function handleMobileBatchWhen(planning: PlanningBucket, evening: boolean): Promise<void> {
    const ctx = getBatchContext();
    if (!ctx || state.mobileSelectedIds.length === 0) return;
    const ids = filterEditableTaskIds(state.mobileSelectedIds);
    if (ids.length === 0) return;
    try {
      const { affectedCount } = await executeBatchWhen(ctx, ids, planning, evening);
      if (affectedCount === 0) return;
      const undoEntry = peekUndo();
      await refreshSnapshot();
      options.exitMobileSelectMode();
      notify(`Scheduled ${affectedCount} ${affectedCount === 1 ? 'task' : 'tasks'}`, undoToast(undoEntry));
    } catch (err) {
      reportFailure('Batch schedule', err);
    }
  }

  async function handleMobileBatchEvening(): Promise<void> {
    const ids = [...state.mobileSelectedIds];
    if (ids.length > 0 && await moveTasksToTodaySlot(ids, true, { offerUndo: true })) {
      options.exitMobileSelectMode();
    }
  }

  async function moveMobileBatchTasks(
    taskIds: readonly string[],
    parent: TaskParent | null,
    processing: ProcessingState,
  ): Promise<boolean> {
    const ctx = getBatchContext();
    if (!ctx || taskIds.length === 0 || blockReadOnlyTarget(parent)) return false;
    const ids = filterEditableTaskIds(taskIds);
    if (ids.length === 0) return false;
    try {
      const { affectedCount } = await executeBatchMove(ctx, ids, parent, processing);
      if (affectedCount === 0) return false;
      const undoEntry = peekUndo();
      await refreshSnapshot();
      notify(`Moved ${affectedCount} ${affectedCount === 1 ? 'task' : 'tasks'}`, undoToast(undoEntry));
      return true;
    } catch (err) {
      reportFailure('Batch move', err);
      return false;
    }
  }

  async function handleMobileBatchMove(parent: TaskParent | null, processing: ProcessingState): Promise<void> {
    if (await moveMobileBatchTasks(state.mobileSelectedIds, parent, processing)) {
      options.exitMobileSelectMode();
    }
  }

  async function handleMobileBatchCreateProjectAndMove(projectTitle: string): Promise<void> {
    const engineClient = workspace.engineClient;
    if (!engineClient || state.mobileSelectedIds.length === 0) return;
    const ids = filterEditableTaskIds(state.mobileSelectedIds);
    if (!workspace.snapshot.allTasks.some((task) => task.trashed_at === null && ids.includes(task.id))) return;
    const cleanTitle = projectTitle.trim();
    if (!cleanTitle) return;
    const projectId = crypto.randomUUID();
    try {
      await engineClient.dispatch({
        type: 'create_project',
        project_id: projectId,
        title: cleanTitle,
        notes: '',
        area_id: null,
        planning: 'active',
        deadline: null,
        tag_ids: [],
      });
      if (workspace.engineClient !== engineClient) return;
      const moved = await moveMobileBatchTasks(
        ids,
        { project: { project_id: projectId, heading_id: null } },
        'processed',
      );
      if (moved) options.exitMobileSelectMode();
      else await refreshSnapshot();
    } catch (err) {
      reportFailure('Create & move', err);
    }
  }

  function clearInstantlyLoggedEditor(ctx: BatchContext, taskIds: readonly string[]): void {
    const taskId = state.editingTaskId;
    if (!taskId || !taskIds.includes(taskId)) return;
    const task = ctx.tasks.find((candidate) => candidate.id === taskId);
    if (task?.trashed_at === null && task.lifecycle.status !== 'completed') {
      clearLoggedTask(taskId);
    }
  }

  async function handleMobileBatchComplete(): Promise<void> {
    const ctx = getBatchContext();
    if (!ctx || state.mobileSelectedIds.length === 0) return;
    const ids = filterEditableTaskIds(state.mobileSelectedIds);
    if (ids.length === 0) return;
    try {
      const result = await executeBatchComplete(ctx, ids);
      if (result.affectedCount === 0) return;
      if (result.completed && ctx.logMode === 'immediate') clearInstantlyLoggedEditor(ctx, ids);
      const undoEntry = peekUndo();
      await refreshSnapshot();
      options.exitMobileSelectMode();
      const verb = result.completed ? 'Completed' : 'Reopened';
      notify(
        `${verb} ${result.affectedCount} ${result.affectedCount === 1 ? 'task' : 'tasks'}`,
        undoToast(undoEntry),
      );
    } catch (err) {
      reportFailure('Batch complete', err);
    }
  }

  async function handleMobileBatchTrash(): Promise<void> {
    const ctx = getBatchContext();
    if (!ctx || state.mobileSelectedIds.length === 0) return;
    const ids = filterEditableTaskIds(state.mobileSelectedIds);
    if (ids.length === 0) return;
    try {
      const { affectedCount } = await executeBatchTrash(ctx, ids);
      if (affectedCount === 0) return;
      const undoEntry = peekUndo();
      await refreshSnapshot();
      options.exitMobileSelectMode();
      notify(`Moved ${affectedCount} ${affectedCount === 1 ? 'task' : 'tasks'} to Trash`, undoToast(undoEntry));
    } catch (err) {
      reportFailure('Batch trash', err);
    }
  }

  async function moveTasksToTodaySlot(
    taskIds: string[], evening: boolean, { offerUndo = false } = {},
  ): Promise<boolean> {
    const ctx = getBatchContext();
    const resolvedIds = taskIds.length > 0 ? taskIds : [...options.getActiveDragIds()];
    if (!ctx || resolvedIds.length === 0) return false;

    try {
      const result = await executeBatchEvening(ctx, resolvedIds, state.todayIso, evening);
      if (result.affectedCount === 0) return false;
      const undoEntry = offerUndo ? peekUndo() : undefined;
      await refreshSnapshot();
      const targetLabel = evening ? 'This Evening' : 'Daytime';
      const single = result.affectedCount === 1
        ? workspace.snapshot.allTasks.find((t) => t.id === resolvedIds[0])
        : undefined;
      const items = single ? `"${single.title}"` : `${result.affectedCount} ${result.affectedCount === 1 ? 'item' : 'items'}`;
      const message = `Moved ${items} to ${targetLabel}`;
      if (offerUndo) notify(message, undoToast(undoEntry));
      else notify(message);
      return true;
    } catch (err) {
      reportFailure('Move', err);
      return false;
    }
  }

  async function handleDropEvening(taskIds: string[]): Promise<void> {
    await moveTasksToTodaySlot(taskIds, true);
  }

  async function handleMoveToEvening(taskId: string): Promise<void> {
    await handleDropEvening([taskId]);
  }

  async function handleMoveToDaytime(taskId: string): Promise<void> {
    await moveTasksToTodaySlot([taskId], false);
  }

  function isDaytimeCarriedOverTask(taskId: string): boolean {
    const task = workspace.snapshot.allTasks.find((t) => t.id === taskId);
    if (!task) return false;
    const plan = workspace.planByTask.get(taskId);
    if (isTaskEvening(task, plan, state.todayIso)) return false;
    return computeTaskOverdueState(task, plan, state.todayIso).carriedOver !== null;
  }

  function canDropOnRow(payload: {
    draggedIds: readonly string[];
    targetTaskId: string;
    targetZone: TodayDropZone;
  }): boolean {
    if (payload.targetZone === 'carried_over') {
      if (payload.draggedIds.length === 0) return false;
      return payload.draggedIds.every((id) => isDaytimeCarriedOverTask(id));
    }
    return true;
  }

  async function handleRescheduleCarriedOver(
    taskIds: string[],
    planning: PlanningBucket,
    targetLabel: string,
  ): Promise<void> {
    const ctx = getBatchContext();
    if (!ctx || taskIds.length === 0) return;
    const editableIds = filterEditableTaskIds(taskIds);
    if (editableIds.length === 0) return;
    const noun = editableIds.length === 1 ? 'task' : 'tasks';
    const verb = planning === 'active' || planning === 'someday' ? 'move' : 'reschedule';
    try {
      const result = await executeBatchWhen(
        ctx,
        editableIds,
        planning,
        false,
        `${verb} ${editableIds.length} ${noun} to ${targetLabel}`,
      );
      if (result.affectedCount === 0) return;
      await refreshSnapshot();
      const count = result.affectedCount;
      const countLabel = count === 1 ? '1 task' : `${count} tasks`;
      if (planning === 'active') {
        notify(`Moved ${countLabel} to Anytime`);
      } else if (planning === 'someday') {
        notify(`Moved ${countLabel} to Someday`);
      } else {
        notify(`Rescheduled ${countLabel} to ${targetLabel}`);
      }
    } catch (err) {
      reportFailure('Reschedule', err);
    }
  }

  async function handleDropDaytime(taskIds: string[]): Promise<void> {
    const resolvedIds = taskIds.length > 0 ? taskIds : [...options.getActiveDragIds()];
    if (resolvedIds.length === 0) return;
    const hasCarriedOver = resolvedIds.some((id) => isDaytimeCarriedOverTask(id));
    if (hasCarriedOver) {
      await handleRescheduleCarriedOver(resolvedIds, { scheduled: state.todayIso }, 'Today');
      return;
    }
    await moveTasksToTodaySlot(resolvedIds, false);
  }

  async function handleBatchWhen(planning: PlanningBucket, evening: boolean): Promise<void> {
    const ctx = getBatchContext();
    if (!ctx || !selection.hasSelection) return;
    try {
      const result = await executeBatchWhen(ctx, selection.ids, planning, evening);
      if (result.affectedCount === 0) return;
      await refreshSnapshot();
      notify(`Scheduled ${result.affectedCount} ${result.affectedCount === 1 ? 'item' : 'items'}`);
    } catch (err) {
      reportFailure('Schedule', err);
    }
  }

  async function handleBatchClearWhen(): Promise<void> {
    await handleBatchWhen('active', false);
  }

  async function handleBatchEvening(): Promise<void> {
    const ctx = getBatchContext();
    if (!ctx || !selection.hasSelection) return;
    try {
      const result = await executeBatchEvening(ctx, selection.ids, state.todayIso);
      if (result.affectedCount === 0) return;
      await refreshSnapshot();
      const dest = result.movedToEvening ? 'This Evening' : 'Daytime';
      notify(
        `Moved ${result.affectedCount} ${result.affectedCount === 1 ? 'item' : 'items'} to ${dest}`,
      );
    } catch (err) {
      reportFailure('Evening move', err);
    }
  }

  function isCurrentBatchContext({ client, userId }: BatchContext): boolean {
    return workspace.engineClient === client && getCurrentActorId() === userId;
  }

  async function moveDesktopBatchTasks(
    taskIds: readonly string[],
    parent: TaskParent | null,
    processing: ProcessingState,
  ): Promise<boolean> {
    const ctx = getBatchContext();
    if (!ctx || taskIds.length === 0 || blockReadOnlyTarget(parent)) return false;
    const editableIds = filterEditableTaskIds(taskIds);
    if (editableIds.length === 0) return false;
    try {
      const result = await executeBatchMove({
        ...ctx,
        undoStack: { push: (entry) => { if (isCurrentBatchContext(ctx)) ctx.undoStack.push(entry); } },
      }, editableIds, parent, processing);
      if (result.affectedCount === 0 || !isCurrentBatchContext(ctx)) return false;
      await refreshSnapshot();
      if (!isCurrentBatchContext(ctx)) return false;
      notify(`Moved ${result.affectedCount} ${result.affectedCount === 1 ? 'item' : 'items'}`);
      return true;
    } catch (err) {
      if (isCurrentBatchContext(ctx)) reportFailure('Move', err);
      return false;
    }
  }

  async function handleBatchMove(parent: TaskParent | null, processing: ProcessingState): Promise<void> {
    await moveDesktopBatchTasks(selection.ids, parent, processing);
  }

  async function handleBatchCreateProjectAndMove(projectTitle: string): Promise<void> {
    const ctx = getBatchContext();
    if (!ctx || !selection.hasSelection) return;
    const ids = filterEditableTaskIds(selection.ids).filter((id) =>
      ctx.tasks.some((task) => task.id === id && task.trashed_at === null),
    );
    if (ids.length === 0) return;
    const cleanTitle = projectTitle.trim();
    if (!cleanTitle) return;
    const projectId = crypto.randomUUID();
    try {
      await ctx.client.dispatch({
        type: 'create_project',
        project_id: projectId,
        title: cleanTitle,
        notes: '',
        area_id: null,
        planning: 'active',
        deadline: null,
        tag_ids: [],
      });
      if (!isCurrentBatchContext(ctx)) return;
      const moved = await moveDesktopBatchTasks(
        ids, { project: { project_id: projectId, heading_id: null } }, 'processed',
      );
      if (!moved && isCurrentBatchContext(ctx)) await refreshSnapshot();
    } catch (err) {
      if (isCurrentBatchContext(ctx)) reportFailure('Create & move', err);
    }
  }

  async function handleBatchDone(): Promise<void> {
    const ctx = getBatchContext();
    if (!ctx || !selection.hasSelection) return;
    const editableIds = filterEditableTaskIds(selection.ids);
    if (editableIds.length === 0) return;
    try {
      const result = await executeBatchComplete(ctx, editableIds);
      if (result.affectedCount === 0) return;
      const undoEntry = peekUndo();
      if (result.completed && ctx.logMode === 'immediate') {
        clearInstantlyLoggedEditor(ctx, editableIds);
        selection.clear();
      }
      await refreshSnapshot();
      const verb = result.completed ? 'Completed' : 'Reopened';
      notify(
        `${verb} ${result.affectedCount} ${result.affectedCount === 1 ? 'item' : 'items'}`,
        undoToast(undoEntry),
      );
    } catch (err) {
      reportFailure('Update', err);
    }
  }

  async function handleBatchDuplicate(): Promise<void> {
    const ctx = getBatchContext();
    if (!ctx || !selection.hasSelection) return;
    const editableIds = filterEditableTaskIds(selection.ids);
    if (editableIds.length === 0) return;
    try {
      const result = await executeBatchDuplicate(ctx, editableIds);
      if (result.affectedCount === 0) return;
      await refreshSnapshot();
      notify(`Duplicated ${result.affectedCount} ${result.affectedCount === 1 ? 'item' : 'items'}`);
    } catch (err) {
      reportFailure('Duplicate', err);
    }
  }

  async function handleBatchTrash(): Promise<void> {
    const ctx = getBatchContext();
    if (!ctx || !selection.hasSelection) return;
    const editableIds = filterEditableTaskIds(selection.ids);
    if (editableIds.length === 0) return;
    try {
      const result = await executeBatchTrash(ctx, editableIds);
      if (result.affectedCount === 0) return;
      selection.clear();
      await refreshSnapshot();
      notify(`Moved ${result.affectedCount} ${result.affectedCount === 1 ? 'item' : 'items'} to Trash`);
    } catch (err) {
      reportFailure('Trash', err);
    }
  }

  async function handleReorderRow(payload: RowReorderPayload): Promise<boolean> {
    const engineClient = workspace.engineClient;
    if (!engineClient || payload.draggedIds.length === 0) return false;
    // Keep the drop's route even if navigation changes while dispatch is in flight.
    const route = state.route;
    if ((route.kind === 'project' || route.kind === 'area') && blockReadOnlyRoute()) return false;
    const targetTask = workspace.snapshot.allTasks.find((t) => t.id === payload.targetTaskId);
    if (!targetTask) return false;

    // Disallow dropping non-carried-over tasks (Today, This Evening, or mixed batches) into Carried over.
    if (
      payload.targetZone === 'carried_over' &&
      !payload.draggedIds.every((id) => isDaytimeCarriedOverTask(id))
    ) {
      return false;
    }

    let effectiveDraggedIds = payload.draggedIds;
    if (payload.targetZone === 'daytime') {
      const hasCarriedOver = payload.draggedIds.some((id) => isDaytimeCarriedOverTask(id));
      if (hasCarriedOver) {
        const editableIds = filterEditableTaskIds(payload.draggedIds);
        if (editableIds.length === 0) return false;
        effectiveDraggedIds = editableIds;
      }
    }

    const inverseActions: ExtendedDomainAction[] = [];
    let rescheduledToTodayCount = 0;

    try {
      // Cross-zone move in Today (Carried over -> Today, Daytime <-> This Evening) when dropping onto a row.
      // Within Carried over (`targetZone === 'carried_over'`), preserve scheduled dates and only update order.
      if (payload.targetZone === 'daytime' || payload.targetZone === 'evening') {
        const wantEvening = payload.targetZone === 'evening';
        for (const id of effectiveDraggedIds) {
          const task = workspace.snapshot.allTasks.find((t) => t.id === id);
          if (!task) continue;
          const prevPlan = workspace.planByTask.get(id);
          const wasEvening = Boolean(prevPlan?.evening_intent);
          const wasCarriedOver =
            !wasEvening && computeTaskOverdueState(task, prevPlan, state.todayIso).carriedOver !== null;
          if (task.processing === 'inbox' && !isTaskReadOnly(task.id)) {
            await engineClient.dispatch({
              type: 'move_task',
              task_id: id,
              parent: task.parent,
              processing: 'processed',
            });
            inverseActions.push({
              type: 'move_task',
              task_id: id,
              parent: task.parent,
              processing: 'inbox',
            });
          }
          if (wasEvening !== wantEvening || (!wantEvening && wasCarriedOver)) {
            await engineClient.dispatch({
              type: 'assign_personal_plan',
              user_id: getCurrentActorId(),
              task_id: id,
              planning: { scheduled: state.todayIso },
              evening_intent: wantEvening,
              today_order: 'unchanged',
            });
            inverseActions.push({
              type: 'assign_personal_plan',
              user_id: getCurrentActorId(),
              task_id: id,
              planning: prevPlan?.planning ?? 'active',
              evening_intent: prevPlan?.evening_intent ?? false,
              today_order: 'unchanged',
            });
            if (!wantEvening && wasCarriedOver) {
              rescheduledToTodayCount += 1;
            }
          }
        }
      }

      // Cross-heading move inside a Project when dropping onto a row under a different heading
      if (route.kind === 'project' && targetTask.parent && 'project' in targetTask.parent) {
        const targetHeadingId = targetTask.parent.project.heading_id;
        for (const id of effectiveDraggedIds) {
          const task = workspace.snapshot.allTasks.find((t) => t.id === id);
          if (!task) continue;
          const prevHeadingId =
            task.parent && 'project' in task.parent ? task.parent.project.heading_id : null;
          if (prevHeadingId !== targetHeadingId) {
            await engineClient.dispatch({
              type: 'move_task',
              task_id: id,
              parent: { project: { project_id: route.id, heading_id: targetHeadingId } },
              processing: 'processed',
            });
            inverseActions.push({
              type: 'move_task',
              task_id: id,
              parent: task.parent,
              processing: task.processing,
            });
          }
        }
      }

      const orderContext = resolveOrderContextForRoute(route, workspace.activeUserId, targetTask);
      if (orderContext) {
        const existingPositions = buildOrderMapForContext(workspace.snapshot.allOrderEntries, orderContext);
        const updates = computeReorderPositions({
          orderedIds: payload.orderedIds,
          draggedIds: effectiveDraggedIds,
          targetTaskId: payload.targetTaskId,
          edge: payload.edge,
          existingPositions,
        });
        for (const upd of updates) {
          await engineClient.dispatch({
            type: 'reorder_item',
            context: orderContext,
            item_id: upd.taskId,
            position: upd.position,
          });
        }
        const inversePositions = computeReorderInversePositions({
          orderedIds: payload.orderedIds,
          updates,
        });
        for (const inv of inversePositions) {
          inverseActions.push({
            type: 'reorder_item',
            context: orderContext,
            item_id: inv.taskId,
            position: inv.position,
          });
        }
      }

      if (inverseActions.length > 0) {
        const undoLabel =
          rescheduledToTodayCount > 0
            ? `reschedule ${rescheduledToTodayCount === 1 ? '1 task' : `${rescheduledToTodayCount} tasks`} to Today`
            : effectiveDraggedIds.length > 1
              ? `reorder ${effectiveDraggedIds.length} items`
              : 'reorder task';
        handlePushUndo({
          label: undoLabel,
          inverseActions: inverseActions.reverse(),
        });
      }
      await refreshSnapshot();
      if (rescheduledToTodayCount > 0) {
        notify(
          `Rescheduled ${rescheduledToTodayCount === 1 ? '1 task' : `${rescheduledToTodayCount} tasks`} to Today`,
        );
      }
      return inverseActions.length > 0;
    } catch (err) {
      reportFailure('Reorder', err);
      return false;
    }
  }

  async function handleDropHeading(payload: HeadingDropPayload): Promise<void> {
    const ctx = getBatchContext();
    if (!ctx || state.route.kind !== 'project' || payload.draggedIds.length === 0) return;
    if (blockReadOnlyRoute()) return;
    const editableIds = filterEditableTaskIds(payload.draggedIds);
    if (editableIds.length === 0) return;
    try {
      const result = await executeBatchMove(
        ctx,
        editableIds,
        { project: { project_id: state.route.id, heading_id: payload.headingId } },
        'processed',
      );
      if (result.affectedCount === 0) return;
      await refreshSnapshot();
      const heading = workspace.snapshot.allHeadings.find((h) => h.id === payload.headingId);
      notify(
        heading
          ? `Moved ${result.affectedCount === 1 ? 'item' : `${result.affectedCount} items`} to "${heading.title}"`
          : `Moved ${result.affectedCount} items`,
      );
    } catch (err) {
      reportFailure('Heading move', err);
    }
  }

  async function handleSidebarDrop(
    target: SidebarDropTarget,
    taskIds: string[],
  ): Promise<void> {
    const ctx = getBatchContext();
    const resolvedIds = taskIds.length > 0 ? taskIds : [...options.getActiveDragIds()];
    if (!ctx || resolvedIds.length === 0) return;
    const engineClient = ctx.client;

    try {
      if (target.kind === 'trash') {
        const editableIds = filterEditableTaskIds(resolvedIds);
        if (editableIds.length === 0) return;
        await executeBatchTrash(ctx, editableIds);
      } else if (target.kind === 'logbook') {
        const editableIds = filterEditableTaskIds(resolvedIds);
        if (editableIds.length === 0) return;
        const logbookIds: string[] = [];
        for (const taskId of editableIds) {
          const task = workspace.snapshot.allTasks.find((t) => t.id === taskId);
          if (!task) continue;
          if (task.lifecycle.status === 'open') {
            await engineClient.dispatch({
              type: 'complete_task',
              task_id: taskId,
              completed_by: getCurrentActorId(),
            });
          }
          logbookIds.push(taskId);
        }
        if (logbookIds.length > 0) {
          await engineClient.dispatch({
            type: 'log_completed',
            task_ids: logbookIds,
            project_ids: [],
          });
        }
      } else if (target.kind === 'inbox') {
        const editableIds = filterEditableTaskIds(resolvedIds);
        if (editableIds.length === 0) return;
        await executeBatchMove(ctx, editableIds, null, 'inbox');
      } else if (target.kind === 'today') {
        await executeBatchWhen(ctx, resolvedIds, { scheduled: state.todayIso }, false);
      } else if (target.kind === 'upcoming') {
        await executeBatchWhen(ctx, resolvedIds, { scheduled: offsetIsoDate(state.todayIso, 1) }, false);
      } else if (target.kind === 'anytime') {
        await executeBatchWhen(ctx, resolvedIds, 'active', false);
      } else if (target.kind === 'someday') {
        await executeBatchWhen(ctx, resolvedIds, 'someday', false);
      } else if (target.kind === 'area' || target.kind === 'project') {
        const targetParent: TaskParent = target.kind === 'area'
          ? { area: target.id }
          : { project: { project_id: target.id, heading_id: null } };
        if (blockReadOnlyTarget(targetParent)) return;
        const editableIds = filterEditableTaskIds(resolvedIds);
        if (editableIds.length === 0) return;
        await executeBatchMove(ctx, editableIds, targetParent, 'processed');
      }
      await refreshSnapshot();
    } catch (err) {
      reportFailure('Move', err);
    }
  }

  async function handleDropOnDate(dateIso: string, taskIds: string[]): Promise<boolean> {
    const ctx = getBatchContext();
    const resolvedIds = taskIds.length > 0 ? taskIds : [...options.getActiveDragIds()];
    if (!ctx || resolvedIds.length === 0) return false;
    try {
      const { affectedCount } = await executeBatchWhen(ctx, resolvedIds, { scheduled: dateIso }, false);
      if (affectedCount === 0) return false;
      await refreshSnapshot();
      return true;
    } catch (err) {
      reportFailure('Schedule', err);
      return false;
    }
  }

  return {
    handleMobileSwipeSchedule,
    handleMobileTouchDrop,
    handleMobileBatchWhen,
    handleMobileBatchEvening,
    handleMobileBatchMove,
    handleMobileBatchCreateProjectAndMove,
    handleMobileBatchComplete,
    handleMobileBatchTrash,
    handleMoveToEvening,
    handleMoveToDaytime,
    canDropOnRow,
    handleRescheduleCarriedOver,
    handleDropDaytime,
    handleDropEvening,
    handleBatchWhen,
    handleBatchClearWhen,
    handleBatchEvening,
    handleBatchMove,
    handleBatchCreateProjectAndMove,
    handleBatchDone,
    handleBatchDuplicate,
    handleBatchTrash,
    handleReorderRow,
    handleDropHeading,
    handleSidebarDrop,
    handleDropOnDate,
  };
}
