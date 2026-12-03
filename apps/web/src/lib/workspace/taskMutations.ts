import { createSubscriber } from 'svelte/reactivity';
import type { BatchContext } from '../../features/batch-dock/batchOps';
import type { SelectionStore } from '../../features/batch-dock/selectionStore.svelte';
import type { MobileProjectAction } from '../../features/mobile-shell';
import { dispatchCompleteProject, dispatchTrashProject } from '../../features/projects/actions';
import type { sharingStore } from '../../features/sharing/sharingStore.svelte';
import {
  buildRepeatCadence, cleanTagName, getLocalTimezone,
  type ExtendedDomainAction, type RepeatCadencePreset, type RepeatModeOption,
} from '../../features/task-editor/model';
import { TaskUndoStack, type UndoEntry } from '../../features/task-editor/undo';
import type { ProcessedInboxItem } from '../../features/views/InboxView.svelte';
import { getTaskHeadingId, isTaskOpen, offsetIsoDate, type LogMode, type RepeatTemplateEntity } from '../../features/views/model';
import type { AppRoute } from '../../features/views/router.svelte';
import { createScopedSaveQueue } from '../drafts';
import type { DomainAction, EngineClient, PlanningBucket, ProcessingState, Snapshot, Task, TaskParent } from '../engine/client';
import type { OverdueStyle } from '../ui/overdueStyle.svelte';
import type { ToastAction } from '../ui/toastStore.svelte';
import { createTaskBatchMutations } from './taskBatchMutations';
import type { WorkspaceSnapshot, WorkspaceStore } from './workspaceStore.svelte';

type ToastOptions = { action?: ToastAction; duration?: number };

/** Live shell state and UI effects; commands own dispatch, permissions, undo and feedback. */
export interface WorkspaceMutationOptions {
  state: Readonly<{
    route: AppRoute;
    todayIso: string;
    logMode: LogMode;
    editingTaskId: string | null;
    mobileSelectedIds: readonly string[];
    capturePreset: 'inbox' | 'today' | 'evening' | 'someday';
    overdueStyle: OverdueStyle;
  }>;
  sharing: Pick<typeof sharingStore, 'getTaskSharingState' | 'getUserRole' | 'resolveAssigneeLabel'>;
  selection: Pick<SelectionStore, 'ids' | 'hasSelection' | 'isSelected' | 'toggle' | 'clear'>;
  notify(message: string, options?: ToastOptions): void;
  getAuthUserId(): string | undefined;
  getActiveDragIds(): readonly string[];
  resolveRowDropOrder(targetTaskId: string): string[];
  resolveTaskRepeatTemplate(task: Task): RepeatTemplateEntity | undefined;
  rememberRepeatTemplate(taskId: string, templateId: string): void;
  recordProcessedInboxItem(item: ProcessedInboxItem): void;
  cancelEditingTask(): void;
  exitMobileSelectMode(): void;
  requestProjectAddHeading(): void;
  navigateTo(route: AppRoute): void;
  openProject(id: string): void;
  openArea(id: string): void;
  openInbox(): void;
  resetCapturePreset(): void;
}

type MutationWorkspace = Pick<WorkspaceStore,
  'engineClient' | 'engineUserId' | 'activeUserId' | 'snapshot' | 'planByTask' | 'refreshSnapshot' | 'setEngineError'>;

export type DeepLinkAddEventPayload = {
  action: 'add';
  title: string;
  notes?: string;
  when?: string;
  deadline?: string;
  tags?: readonly string[];
  list?: string;
  checklist?: readonly string[];
  source_url?: string;
  requires_confirmation?: boolean;
};

const VIEWER_LOCK_TOAST = 'Read-only (Viewer) — shared items cannot be modified';

function formatError(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

export type TaskMutations = ReturnType<typeof createTaskMutations>;

export function createTaskMutations(workspace: MutationWorkspace, options: WorkspaceMutationOptions) {
  const { state, selection, notify } = options;
  const undoStack = new TaskUndoStack();
  const projectSaveQueue = createScopedSaveQueue();
  const taskSaveQueue = createScopedSaveQueue();
  let captureBusy = false;

  let updateUndo: (() => void) | undefined;
  const subscribeUndo = createSubscriber((update) => {
    updateUndo = update;
    return () => { updateUndo = undefined; };
  });

  const refreshSnapshot = (): Promise<void> => workspace.refreshSnapshot();
  const peekUndo = (): UndoEntry | undefined => undoStack.peek();

  function getCurrentActorId(): string {
    return options.getAuthUserId() || workspace.engineClient?.getUserId() || workspace.engineUserId;
  }

  function isRouteReadOnly(): boolean {
    const route = state.route;
    if (route.kind === 'project') {
      return isTargetContainerReadOnly({ project: { project_id: route.id, heading_id: null } });
    }
    return route.kind === 'area' && isTargetContainerReadOnly({ area: route.id });
  }

  function undoToast(entry: UndoEntry | undefined, duration?: number): ToastOptions | undefined {
    if (!entry) return undefined;
    return { duration, action: { label: 'Undo', onClick: () => void handleUndoEntry(entry) } };
  }

  function clearLoggedTask(taskId: string): void {
    if (state.route.kind === 'logbook') return;
    if (state.editingTaskId === taskId) options.cancelEditingTask();
    if (selection.isSelected(taskId)) selection.toggle(taskId);
  }

  async function logCompletedSweep(announceEmpty = false): Promise<void> {
    const unlogged = workspace.snapshot.activeAllTasks
      .filter((task) => !task.trashed_at && !task.logged_at && task.lifecycle.status !== 'open')
      .map((task) => task.id);
    if (unlogged.length > 0) await handleLogCompleted(unlogged);
    else if (announceEmpty) notify('No completed items to log');
  }

  function isTaskReadOnly(taskId: string): boolean {
    const task = workspace.snapshot.allTasks.find((t) => t.id === taskId);
    if (!task) return false;
    return options.sharing.getTaskSharingState(task, workspace.snapshot.allProjects, workspace.activeUserId).readOnly;
  }

  function isTargetContainerReadOnly(parent: TaskParent | null): boolean {
    if (!parent) return false;
    if ('project' in parent) {
      const proj = workspace.snapshot.projectById[parent.project.project_id];
      return (
        options.sharing.getUserRole(
          'project',
          parent.project.project_id,
          workspace.activeUserId,
          proj?.area_id ?? null,
        ) === 'viewer'
      );
    }
    return options.sharing.getUserRole('area', parent.area, workspace.activeUserId) === 'viewer';
  }

  function blockReadOnlyTask(taskId: string): boolean {
    if (!isTaskReadOnly(taskId)) return false;
    notify(VIEWER_LOCK_TOAST);
    return true;
  }

  function blockReadOnlyRoute(): boolean {
    if (!isRouteReadOnly()) return false;
    notify(VIEWER_LOCK_TOAST);
    return true;
  }

  function blockReadOnlyTarget(parent: TaskParent | null): boolean {
    if (!isTargetContainerReadOnly(parent)) return false;
    notify(VIEWER_LOCK_TOAST);
    return true;
  }

  function reportFailure(operation: string, error: unknown): void {
    notify(`${operation} failed: ${formatError(error)}`);
  }

  function filterEditableTaskIds(ids: readonly string[]): string[] {
    const editable = ids.filter((id) => !isTaskReadOnly(id));
    if (editable.length < ids.length) {
      notify(VIEWER_LOCK_TOAST);
    }
    return editable;
  }

  async function handleMobileCompleteAndLog(taskId: string): Promise<void> {
    const engineClient = workspace.engineClient;
    if (!engineClient || blockReadOnlyTask(taskId)) return;
    const task = workspace.snapshot.allTasks.find((t) => t.id === taskId);
    if (!task) return;
    const wasOpen = task.lifecycle.status === 'open';
    try {
      if (wasOpen) {
        await engineClient.dispatch({
          type: 'complete_task',
          task_id: taskId,
          completed_by: getCurrentActorId(),
        });
      }
      await engineClient.dispatch({
        type: 'log_completed',
        task_ids: [taskId],
        project_ids: [],
      });
      clearLoggedTask(taskId);
      let undoEntry: UndoEntry | undefined;
      if (wasOpen) {
        undoEntry = {
          label: `complete "${task.title}"`,
          inverseActions: [{ type: 'reopen_task', task_id: taskId }],
        };
        handlePushUndo(undoEntry);
      }
      await refreshSnapshot();
      notify(
        `Completed & logged "${task.title}"`,
        undoToast(undoEntry),
      );
    } catch (err) {
      notify(`Complete & log failed: ${formatError(err)}`);
    }
  }

  async function handleEditorSelectAssignee(
    taskId: string,
    assigneeId: string | null,
  ): Promise<void> {
    const engineClient = workspace.engineClient;
    if (!engineClient || blockReadOnlyTask(taskId)) return;
    const prev = workspace.snapshot.allTasks.find((t) => t.id === taskId);
    if (!prev || prev.assignee_id === assigneeId) return;
    try {
      await engineClient.dispatch({
        type: 'update_task_content',
        task_id: taskId,
        title: null,
        notes: null,
        assignee_id: assigneeId ? { set: assigneeId } : 'clear',
        source_url: 'unchanged',
      });
      await refreshSnapshot();
      const label = assigneeId ? options.sharing.resolveAssigneeLabel(assigneeId) : null;
      notify(label ? `Assigned to ${label}` : 'Cleared assignee');
    } catch (err) {
      notify(`Assignee update failed: ${formatError(err)}`);
    }
  }

  async function handleToggleComplete(taskId: string): Promise<void> {
    const engineClient = workspace.engineClient;
    if (!engineClient || blockReadOnlyTask(taskId)) return;
    const task = workspace.snapshot.allTasks.find((t) => t.id === taskId);
    if (!task) return;
    const isCompleted = task.lifecycle.status === 'completed';
    const actorId = getCurrentActorId();
    try {
      const inverseActions: ExtendedDomainAction[] = [];
      if (isCompleted) {
        await engineClient.dispatch({ type: 'reopen_task', task_id: taskId });
        inverseActions.push({
          type: 'complete_task',
          task_id: taskId,
          completed_by: task.completed_by ?? actorId,
        });
        if (task.logged_at !== null) {
          inverseActions.push({
            type: 'log_completed',
            task_ids: [taskId],
            project_ids: [],
          });
        }
      } else {
        await engineClient.dispatch({
          type: 'complete_task',
          task_id: taskId,
          completed_by: actorId,
        });
        if (state.logMode === 'immediate') {
          await engineClient.dispatch({
            type: 'log_completed',
            task_ids: [taskId],
            project_ids: [],
          });
          clearLoggedTask(taskId);
        }
        inverseActions.push({ type: 'reopen_task', task_id: taskId });
      }
      const undoEntry: UndoEntry = {
        label: isCompleted ? `reopen "${task.title}"` : `complete "${task.title}"`,
        inverseActions,
      };
      handlePushUndo(undoEntry);
      await refreshSnapshot();
      notify(isCompleted ? `Reopened "${task.title}"` : `Completed "${task.title}"`, undoToast(undoEntry));
    } catch (err) {
      notify(`Update failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  function canEditProject(projectId: string): boolean {
    const targetProject = workspace.snapshot.projectById[projectId];
    if (!targetProject) return false;
    return !isTargetContainerReadOnly({ project: { project_id: projectId, heading_id: null } });
  }

  async function executeSaveProjectContent(
    projectId: string,
    patch: { title?: string; notes?: string },
  ): Promise<boolean> {
    const engineClient = workspace.engineClient;
    if (!engineClient) return false;
    const targetProject = workspace.snapshot.projectById[projectId];
    if (!targetProject) return false;
    if (!canEditProject(projectId)) {
      notify(VIEWER_LOCK_TOAST);
      return false;
    }
    const nextTitle =
      patch.title !== undefined && patch.title !== targetProject.title ? patch.title : null;
    const nextNotes =
      patch.notes !== undefined && patch.notes !== targetProject.notes ? patch.notes : null;
    if (nextTitle === null && nextNotes === null) return true;
    try {
      await engineClient.dispatch({
        type: 'update_project',
        project_id: projectId,
        title: nextTitle,
        notes: nextNotes,
        area_id: 'unchanged',
        planning: null,
        deadline: 'unchanged',
        evening_intent: null,
      });
      await refreshSnapshot();
      return true;
    } catch (err) {
      notify(
        nextTitle !== null
          ? `Rename failed: ${formatError(err)}`
          : `Notes save failed: ${formatError(err)}`,
      );
      throw err;
    }
  }

  function handleSaveProjectTitle(
    projectId: string,
    title: string,
    originScope?: string,
  ): Promise<boolean> {
    return projectSaveQueue.enqueue(
      projectId,
      () => executeSaveProjectContent(projectId, { title }),
      originScope,
    );
  }

  function handleSaveProjectNotes(
    projectId: string,
    notes: string,
    originScope?: string,
  ): Promise<boolean> {
    return projectSaveQueue.enqueue(
      projectId,
      () => executeSaveProjectContent(projectId, { notes }),
      originScope,
    );
  }

  function handleProjectNotesChange(
    notes: string,
    projectId?: string,
    originScope?: string,
  ): Promise<boolean> {
    const targetId = projectId ?? (state.route.kind === 'project' ? state.route.id : null);
    if (!targetId) return Promise.resolve(false);
    return handleSaveProjectNotes(targetId, notes, originScope);
  }

  function requestProjectAddHeading(): void {
    const engineClient = workspace.engineClient;
    if (!engineClient || state.route.kind !== 'project' || blockReadOnlyRoute()) return;
    options.requestProjectAddHeading();
  }

  async function handleMobileProjectAction(action: MobileProjectAction): Promise<void> {
    const engineClient = workspace.engineClient;
    if (!engineClient || state.route.kind !== 'project' || blockReadOnlyRoute()) return;
    const project = workspace.snapshot.projectById[state.route.id];
    if (!project) return;
    try {
      if (action === 'add-heading') {
        requestProjectAddHeading();
      } else if (action === 'park-someday') {
        const nextPlanning: PlanningBucket =
          project.planning === 'someday' ? 'active' : 'someday';
        await engineClient.dispatch({
          type: 'update_project',
          project_id: project.id,
          title: null,
          notes: null,
          area_id: 'unchanged',
          planning: nextPlanning,
          deadline: 'unchanged',
          evening_intent: null,
        });
        await refreshSnapshot();
        notify(
          nextPlanning === 'someday'
            ? `Parked "${project.title}" in Someday`
            : `Activated "${project.title}"`,
        );
      } else if (action === 'duplicate') {
        const copyId = crypto.randomUUID();
        await engineClient.dispatch({
          type: 'create_project',
          project_id: copyId,
          title: `${project.title} (Copy)`,
          notes: project.notes,
          area_id: project.area_id,
          planning: project.planning,
          deadline: project.deadline,
          tag_ids: [...project.tag_ids],
        });
        await refreshSnapshot();
        notify(`Duplicated "${project.title}"`);
      } else if (action === 'complete-project') {
        const { dispatched, previousSnapshotJson } = await dispatchCompleteProject(
          engineClient,
          project.id,
          state.logMode,
        );
        if (dispatched) {
          await refreshSnapshot();
          // Keep the existing project undo until #85 supplies inverse actions.
          notify(
            `Completed "${project.title}"`,
            previousSnapshotJson
              ? {
                  duration: 6000,
                  action: {
                    label: 'Undo',
                    onClick: () => {
                      const currentClient = workspace.engineClient;
                      if (!currentClient) return;
                      void currentClient
                        .importJson(previousSnapshotJson)
                        .then(() => refreshSnapshot());
                    },
                  },
                }
              : undefined,
          );
        }
      } else if (action === 'trash-project') {
        if (project.trashed_at !== null) return;
        const { dispatched, previousSnapshotJson } = await dispatchTrashProject(engineClient, project.id);
        if (!dispatched) return;
        await refreshSnapshot();
        options.navigateTo({ kind: 'today' });
        notify(
          `Moved "${project.title}" to Trash`,
          previousSnapshotJson
            ? {
                duration: 6000,
                action: {
                  label: 'Undo',
                  onClick: () => {
                    if (workspace.engineClient !== engineClient) return;
                    void engineClient.importJson(previousSnapshotJson)
                      .then(() => refreshSnapshot())
                      .catch((err) => reportFailure('Undo', err));
                  },
                },
              }
            : undefined,
        );
      }
    } catch (err) {
      notify(`Action failed: ${formatError(err)}`);
    }
  }

  async function handleInboxSchedule(
    taskId: string,
    planning: PlanningBucket,
    evening: boolean,
    label?: string,
  ): Promise<void> {
    const engineClient = workspace.engineClient;
    if (!engineClient || blockReadOnlyTask(taskId)) return;
    const task = workspace.snapshot.allTasks.find((t) => t.id === taskId);
    if (!task) return;
    try {
      await engineClient.dispatch({
        type: 'move_task',
        task_id: taskId,
        parent: task.parent,
        processing: 'processed',
      });
      await engineClient.dispatch({
        type: 'assign_personal_plan',
        user_id: getCurrentActorId(),
        task_id: taskId,
        planning,
        evening_intent: evening,
        today_order: 'unchanged',
      });
      options.recordProcessedInboxItem({ id: task.id, title: task.title, destination: label });
      await refreshSnapshot();
      notify(`Scheduled "${task.title}"${label ? ` for ${label}` : ''}`);
    } catch (err) {
      notify(`Schedule failed: ${formatError(err)}`);
    }
  }

  function getBatchContext(): BatchContext | null {
    const engineClient = workspace.engineClient;
    if (!engineClient) return null;
    return {
      client: engineClient,
      undoStack: { push: handlePushUndo },
      canProcessInboxTask: (taskId: string) => !isTaskReadOnly(taskId),
      tasks: workspace.snapshot.allTasks,
      planByTask: workspace.planByTask,
      userId: getCurrentActorId(),
      logMode: state.logMode,
    };
  }

  async function handleCreateEveningTask(title: string): Promise<boolean> {
    const engineClient = workspace.engineClient;
    if (!engineClient) return false;
    const taskId = crypto.randomUUID();
    try {
      await engineClient.dispatch({
        type: 'create_task',
        task_id: taskId,
        title,
        notes: '',
        processing: 'processed',
        parent: null,
        deadline: null,
        effort_minutes: null,
        assignee_id: null,
        source_url: null,
        tag_ids: [],
      });
      await engineClient.dispatch({
        type: 'assign_personal_plan',
        user_id: getCurrentActorId(),
        task_id: taskId,
        planning: { scheduled: state.todayIso },
        evening_intent: true,
        today_order: 'unchanged',
      });
      await refreshSnapshot();
      notify(`Added "${title}" to This Evening`);
      return true;
    } catch (err) {
      notify(`Save failed: ${formatError(err)}`);
      return false;
    }
  }

  async function handlePlanOnDate(dateIso: string, title: string): Promise<void> {
    const engineClient = workspace.engineClient;
    if (!engineClient) return;
    const taskId = crypto.randomUUID();
    try {
      await engineClient.dispatch({
        type: 'create_task',
        task_id: taskId,
        title,
        notes: '',
        processing: 'processed',
        parent: null,
        deadline: null,
        effort_minutes: null,
        assignee_id: null,
        source_url: null,
        tag_ids: [],
      });
      await engineClient.dispatch({
        type: 'assign_personal_plan',
        user_id: getCurrentActorId(),
        task_id: taskId,
        planning: { scheduled: dateIso },
        evening_intent: false,
        today_order: 'unchanged',
      });
      await refreshSnapshot();
      notify(`Planned "${title}" for ${dateIso}`);
    } catch (err) {
      notify(`Plan failed: ${formatError(err)}`);
    }
  }

  async function handleLogCompleted(taskIds: string[]): Promise<void> {
    const engineClient = workspace.engineClient;
    if (!engineClient || taskIds.length === 0) return;
    const editableIds = filterEditableTaskIds(taskIds);
    if (editableIds.length === 0) return;
    try {
      await engineClient.dispatch({
        type: 'log_completed',
        task_ids: editableIds,
        project_ids: [],
      });
      await refreshSnapshot();
      notify(`Logged ${editableIds.length} ${editableIds.length === 1 ? 'item' : 'items'} to Logbook`);
    } catch (err) {
      notify(`Log failed: ${formatError(err)}`);
    }
  }

  async function handleRestoreTask(taskId: string): Promise<void> {
    const engineClient = workspace.engineClient;
    if (!engineClient) return;
    if (blockReadOnlyTask(taskId)) return;
    try {
      await engineClient.dispatch({ type: 'restore_task', task_id: taskId });
      await refreshSnapshot();
      notify('Restored from Trash');
    } catch (err) {
      notify(`Restore failed: ${formatError(err)}`);
    }
  }

  async function handleRestoreHeading(headingId: string): Promise<void> {
    const engineClient = workspace.engineClient;
    if (!engineClient) return;
    const heading = workspace.snapshot.allHeadings.find((h) => h.id === headingId);
    if (
      heading &&
      isTargetContainerReadOnly({
        project: { project_id: heading.project_id, heading_id: null },
      })
    ) {
      notify(VIEWER_LOCK_TOAST);
      return;
    }
    const beforeOpenUnderHeading = new Set(
      workspace.snapshot.allTasks
        .filter((t) => isTaskOpen(t) && getTaskHeadingId(t) === headingId)
        .map((t) => t.id),
    );
    try {
      await engineClient.dispatch({ type: 'restore_heading', heading_id: headingId });
      await refreshSnapshot();
      const restoredLinkedOpen = workspace.snapshot.allTasks.some(
        (t) =>
          isTaskOpen(t) &&
          getTaskHeadingId(t) === headingId &&
          !beforeOpenUnderHeading.has(t.id),
      );
      const undoEntry: UndoEntry = {
        label: heading ? `restore heading "${heading.title}"` : 'restore heading',
        inverseActions: [
          {
            type: 'trash_heading',
            heading_id: headingId,
            trash_open_tasks: restoredLinkedOpen,
          },
        ],
      };
      handlePushUndo(undoEntry);
      notify(
        heading ? `Restored heading "${heading.title}"` : 'Restored heading from Trash',
        undoToast(undoEntry, 5000),
      );
    } catch (err) {
      notify(`Restore failed: ${formatError(err)}`);
    }
  }

  async function handleEmptyTrash(taskIds: string[], headingIds: string[] = []): Promise<void> {
    const engineClient = workspace.engineClient;
    if (!engineClient) return;
    if (taskIds.length + headingIds.length === 0) return;
    const editableTaskIds = taskIds.filter((id) => !isTaskReadOnly(id));
    const editableHeadingIds = headingIds.filter((id) => {
      const heading = workspace.snapshot.allHeadings.find((h) => h.id === id);
      return (
        !heading ||
        !isTargetContainerReadOnly({
          project: { project_id: heading.project_id, heading_id: null },
        })
      );
    });
    const total = editableTaskIds.length + editableHeadingIds.length;
    if (total === 0) {
      notify(VIEWER_LOCK_TOAST);
      return;
    }
    let anyPurged = false;
    let refreshed = false;
    try {
      for (const id of editableTaskIds) {
        await engineClient.dispatch(
          { type: 'purge_trashed', target: { task: id } },
          { capabilities: { allow_permanent_purge: true } },
        );
        anyPurged = true;
      }
      for (const id of editableHeadingIds) {
        await engineClient.dispatch(
          { type: 'purge_trashed', target: { heading: id } },
          { capabilities: { allow_permanent_purge: true } },
        );
        anyPurged = true;
      }
      await refreshSnapshot();
      refreshed = true;
      notify(`Emptied ${total} ${total === 1 ? 'item' : 'items'} from Trash`);
    } catch (err) {
      notify(`Empty Trash failed: ${formatError(err)}`);
    } finally {
      if (anyPurged && !refreshed) {
        try {
          await refreshSnapshot();
        } catch {
          // Ignore secondary refresh error after partial purge failure.
        }
      }
    }
  }

  async function handleCreateProject(payload: {
    title: string;
    areaId: string | null;
  }): Promise<void> {
    const engineClient = workspace.engineClient;
    if (!engineClient || blockReadOnlyTarget(payload.areaId ? { area: payload.areaId } : null)) return;
    const projectId = crypto.randomUUID();
    try {
      await engineClient.dispatch({
        type: 'create_project',
        project_id: projectId,
        title: payload.title,
        notes: '',
        area_id: payload.areaId,
        planning: 'active',
        deadline: null,
        tag_ids: [],
      });
      await refreshSnapshot();
      options.cancelEditingTask();
      options.openProject(projectId);
      notify(`Created project "${payload.title}"`);
    } catch (err) {
      notify(`Create project failed: ${formatError(err)}`);
    }
  }

  async function handleCreateArea(payload: { name: string }): Promise<void> {
    const engineClient = workspace.engineClient;
    if (!engineClient) return;
    const areaId = crypto.randomUUID();
    try {
      await engineClient.dispatch({
        type: 'create_area',
        area_id: areaId,
        name: payload.name,
        tag_ids: [],
      });
      await refreshSnapshot();
      options.cancelEditingTask();
      options.openArea(areaId);
      notify(`Created area "${payload.name}"`);
    } catch (err) {
      notify(`Create area failed: ${formatError(err)}`);
    }
  }

  async function dispatchAction(engineClient: EngineClient, action: ExtendedDomainAction): Promise<void> {
    await engineClient.dispatch(action as DomainAction);
  }

  function handlePushUndo(entry: UndoEntry): void {
    undoStack.push(entry);
    updateUndo?.();
  }

  async function handleUndo(): Promise<void> {
    const engineClient = workspace.engineClient;
    if (!engineClient || !undoStack.canUndo) return;
    try {
      const pending = undoStack.undo(engineClient);
      updateUndo?.();
      const label = await pending;
      await refreshSnapshot();
      if (label) {
        notify(`Undid ${label}`);
      }
    } catch (err) {
      notify(`Undo failed: ${formatError(err)}`);
    }
  }

  async function handleUndoEntry(entry: UndoEntry): Promise<void> {
    const engineClient = workspace.engineClient;
    if (!engineClient) return;
    try {
      const pending = undoStack.undoEntry(engineClient, entry);
      updateUndo?.();
      const label = await pending;
      if (label) {
        await refreshSnapshot();
        notify(`Undid ${label}`);
      }
    } catch (err) {
      notify(`Undo failed: ${formatError(err)}`);
    }
  }

  async function executeSaveTaskContent(
    taskId: string,
    patch: { title?: string; notes?: string },
  ): Promise<boolean> {
    const engineClient = workspace.engineClient;
    if (!engineClient || blockReadOnlyTask(taskId)) return false;
    const prev = workspace.snapshot.allTasks.find((t) => t.id === taskId);
    if (!prev) return false;
    const nextTitle =
      patch.title !== undefined && patch.title !== prev.title ? patch.title : null;
    const nextNotes =
      patch.notes !== undefined && patch.notes !== prev.notes ? patch.notes : null;
    if (nextTitle === null && nextNotes === null) return true;
    try {
      await engineClient.dispatch({
        type: 'update_task_content',
        task_id: taskId,
        title: nextTitle,
        notes: nextNotes,
        assignee_id: 'unchanged',
        source_url: 'unchanged',
      });
      handlePushUndo({
        label: 'edit task',
        inverseActions: [
          {
            type: 'update_task_content',
            task_id: taskId,
            title: nextTitle !== null ? prev.title : null,
            notes: nextNotes !== null ? prev.notes : null,
            assignee_id: 'unchanged',
            source_url: 'unchanged',
          },
        ],
      });
      await refreshSnapshot();
      return true;
    } catch (err) {
      notify(`Save failed: ${formatError(err)}`);
      throw err;
    }
  }

  function handleSaveTaskContent(
    taskId: string,
    patch: { title?: string; notes?: string },
    originScope?: string,
  ): Promise<boolean> {
    return taskSaveQueue.enqueue(
      taskId,
      () => executeSaveTaskContent(taskId, patch),
      originScope,
    );
  }

  async function handleEditorSelectWhen(
    taskId: string,
    planning: PlanningBucket,
    evening: boolean,
  ): Promise<boolean> {
    const engineClient = workspace.engineClient;
    if (!engineClient) return false;
    const task = workspace.snapshot.allTasks.find((t) => t.id === taskId);
    if (!task) return false;
    const prevPlan = workspace.planByTask.get(taskId);
    try {
      const inverseActions: ExtendedDomainAction[] = [];
      if (task.processing === 'inbox' && !isTaskReadOnly(taskId)) {
        await engineClient.dispatch({
          type: 'move_task',
          task_id: taskId,
          parent: task.parent,
          processing: 'processed',
        });
        inverseActions.push({
          type: 'move_task',
          task_id: taskId,
          parent: task.parent,
          processing: 'inbox',
        });
      }
      await engineClient.dispatch({
        type: 'assign_personal_plan',
        user_id: getCurrentActorId(),
        task_id: taskId,
        planning,
        evening_intent: evening,
        today_order: 'unchanged',
      });
      inverseActions.push({
        type: 'assign_personal_plan',
        user_id: getCurrentActorId(),
        task_id: taskId,
        planning: prevPlan?.planning ?? 'active',
        evening_intent: prevPlan?.evening_intent ?? false,
        today_order: 'unchanged',
      });
      handlePushUndo({ label: 'schedule change', inverseActions });
      await refreshSnapshot();
      return true;
    } catch (err) {
      reportFailure('Schedule', err);
      return false;
    }
  }

  async function handleEditorClearWhen(taskId: string): Promise<void> {
    // Clearing When moves task to Anytime (`planning: 'active'`, `evening_intent: false`)
    // and NEVER touches `deadline`.
    await handleEditorSelectWhen(taskId, 'active', false);
  }

  async function handleEditorSelectDeadline(
    taskId: string,
    deadlineIso: string | null,
  ): Promise<void> {
    const engineClient = workspace.engineClient;
    if (!engineClient || blockReadOnlyTask(taskId)) return;
    const task = workspace.snapshot.allTasks.find((t) => t.id === taskId);
    if (!task) return;
    const prevDeadline = task.deadline;
    try {
      // Clearing or setting deadline NEVER touches start_date / personal plan.
      await engineClient.dispatch({
        type: 'assign_deadline',
        task_id: taskId,
        deadline: deadlineIso,
      });
      handlePushUndo({
        label: 'deadline change',
        inverseActions: [
          {
            type: 'assign_deadline',
            task_id: taskId,
            deadline: prevDeadline,
          },
        ],
      });
      await refreshSnapshot();
    } catch (err) {
      notify(`Deadline update failed: ${formatError(err)}`);
    }
  }

  async function handleEditorMoveTask(
    taskId: string,
    parent: TaskParent | null,
    processing: ProcessingState,
  ): Promise<boolean> {
    const engineClient = workspace.engineClient;
    if (!engineClient || blockReadOnlyTask(taskId) || blockReadOnlyTarget(parent)) return false;
    const task = workspace.snapshot.allTasks.find((t) => t.id === taskId);
    if (!task) return false;
    const prevParent = task.parent;
    const prevProcessing = task.processing;
    try {
      await engineClient.dispatch({
        type: 'move_task',
        task_id: taskId,
        parent,
        processing,
      });
      handlePushUndo({
        label: 'move task',
        inverseActions: [
          {
            type: 'move_task',
            task_id: taskId,
            parent: prevParent,
            processing: prevProcessing,
          },
        ],
      });
      await refreshSnapshot();
      return true;
    } catch (err) {
      reportFailure('Move', err);
      return false;
    }
  }

  async function handleEditorCreateProjectAndMove(
    taskId: string,
    projectTitle: string,
  ): Promise<void> {
    const engineClient = workspace.engineClient;
    if (!engineClient || blockReadOnlyTask(taskId)) return;
    if (!workspace.snapshot.allTasks.some((task) => task.id === taskId && task.trashed_at === null)) return;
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
      const moved = await handleEditorMoveTask(
        taskId,
        { project: { project_id: projectId, heading_id: null } },
        'processed',
      );
      if (moved) notify(`Created "${cleanTitle}" and moved task`);
      else await refreshSnapshot();
    } catch (err) {
      notify(`Create & move failed: ${formatError(err)}`);
    }
  }

  async function handleEditorToggleTag(taskId: string, tagId: string): Promise<void> {
    const engineClient = workspace.engineClient;
    if (!engineClient || blockReadOnlyTask(taskId)) return;
    const task = workspace.snapshot.allTasks.find((t) => t.id === taskId);
    if (!task) return;
    const prevTags = [...task.tag_ids];
    const nextTags = prevTags.includes(tagId)
      ? prevTags.filter((id) => id !== tagId)
      : [...prevTags, tagId];
    try {
      await engineClient.dispatch({
        type: 'set_item_tags',
        target: { task: taskId },
        tag_ids: nextTags,
      });
      handlePushUndo({
        label: 'tag change',
        inverseActions: [
          {
            type: 'set_item_tags',
            target: { task: taskId },
            tag_ids: prevTags,
          },
        ],
      });
      await refreshSnapshot();
    } catch (err) {
      notify(`Tag update failed: ${formatError(err)}`);
    }
  }

  async function handleEditorCreateAndAttachTags(
    taskId: string,
    rawNames: readonly string[],
  ): Promise<void> {
    const engineClient = workspace.engineClient;
    if (!engineClient || rawNames.length === 0 || blockReadOnlyTask(taskId)) return;
    const task = workspace.snapshot.allTasks.find((t) => t.id === taskId);
    if (!task) return;

    const cleanedNames: string[] = [];
    for (const raw of rawNames) {
      const clean = cleanTagName(raw);
      if (clean && !cleanedNames.some((n) => n.toLowerCase() === clean.toLowerCase())) {
        cleanedNames.push(clean);
      }
    }
    if (cleanedNames.length === 0) return;

    try {
      const prevTags = [...task.tag_ids];
      const nextTags = [...prevTags];
      const createdByLower: Record<string, string> = {};

      for (const clean of cleanedNames) {
        const lower = clean.toLowerCase();
        const existing = workspace.snapshot.allTags.find((t) => cleanTagName(t.name).toLowerCase() === lower);
        let tagId = existing?.id ?? createdByLower[lower];
        if (!tagId) {
          tagId = crypto.randomUUID();
          await engineClient.dispatch({
            type: 'upsert_tag',
            tag_id: tagId,
            name: clean,
            parent_id: null,
            shortcut_slot: null,
          });
          createdByLower[lower] = tagId;
        }
        if (!nextTags.includes(tagId)) {
          nextTags.push(tagId);
        }
      }

      if (nextTags.length !== prevTags.length) {
        await engineClient.dispatch({
          type: 'set_item_tags',
          target: { task: taskId },
          tag_ids: nextTags,
        });
        handlePushUndo({
          label: cleanedNames.map((n) => `#${n}`).join(', '),
          inverseActions: [
            {
              type: 'set_item_tags',
              target: { task: taskId },
              tag_ids: prevTags,
            },
          ],
        });
      }
      await refreshSnapshot();
    } catch (err) {
      notify(`Tag attach failed: ${formatError(err)}`);
    }
  }

  async function handleEditorCreateAndAttachTag(
    taskId: string,
    rawName: string,
  ): Promise<void> {
    await handleEditorCreateAndAttachTags(taskId, [rawName]);
  }

  async function handleEditorSetEffort(
    taskId: string,
    minutes: number | null,
  ): Promise<void> {
    const engineClient = workspace.engineClient;
    if (!engineClient || blockReadOnlyTask(taskId)) return;
    const task = workspace.snapshot.allTasks.find((t) => t.id === taskId);
    if (!task) return;
    const prevMinutes = task.effort_minutes;
    try {
      await engineClient.dispatch({
        type: 'set_effort',
        task_id: taskId,
        effort_minutes: minutes,
      });
      handlePushUndo({
        label: 'effort change',
        inverseActions: [
          {
            type: 'set_effort',
            task_id: taskId,
            effort_minutes: prevMinutes,
          },
        ],
      });
      await refreshSnapshot();
    } catch (err) {
      notify(`Effort update failed: ${formatError(err)}`);
    }
  }

  async function handleEditorSetReminder(
    taskId: string,
    time: string | null,
  ): Promise<void> {
    const engineClient = workspace.engineClient;
    if (!engineClient || blockReadOnlyTask(taskId)) return;
    const existing = workspace.snapshot.reminderByTask.get(taskId);
    try {
      if (!time) {
        if (existing) {
          await dispatchAction(engineClient, {
            type: 'dismiss_reminder',
            reminder_id: existing.id,
          });
        }
      } else {
        await dispatchAction(engineClient, {
          type: 'upsert_reminder',
          reminder_id: existing?.id ?? crypto.randomUUID(),
          task_id: taskId,
          time,
          timezone: getLocalTimezone(),
        });
      }
      await refreshSnapshot();
    } catch (err) {
      notify(`Reminder update failed: ${formatError(err)}`);
    }
  }

  async function handleEditorSaveRepeat(
    taskId: string,
    config: { cadence: RepeatCadencePreset; interval: number; mode: RepeatModeOption },
  ): Promise<void> {
    const engineClient = workspace.engineClient;
    if (!engineClient || blockReadOnlyTask(taskId)) return;
    const task = workspace.snapshot.allTasks.find((t) => t.id === taskId);
    if (!task) return;
    const existingTemplate = options.resolveTaskRepeatTemplate(task);
    try {
      if (config.cadence === 'none') {
        if (existingTemplate && existingTemplate.stopped_at === null) {
          await dispatchAction(engineClient, {
            type: 'stop_repeat_template',
            template_id: existingTemplate.id,
          });
        }
      } else {
        const templateId =
          existingTemplate && existingTemplate.stopped_at === null
            ? existingTemplate.id
            : crypto.randomUUID();
        const activeReminder = workspace.snapshot.reminderByTask.get(taskId);
        await dispatchAction(engineClient, {
          type: 'upsert_repeat_template',
          template_id: templateId,
          target_kind: 'task',
          title: task.title,
          notes: task.notes,
          parent: task.parent,
          mode: config.mode,
          cadence: buildRepeatCadence(config.cadence, config.interval, state.todayIso),
          deadline_offset_days: null,
          reminder_time: activeReminder?.time ?? null,
          end_date: null,
        });
        options.rememberRepeatTemplate(taskId, templateId);
      }
      await refreshSnapshot();
    } catch (err) {
      notify(`Repeat update failed: ${formatError(err)}`);
    }
  }

  async function handleEditorPauseRepeat(taskId: string, paused: boolean): Promise<void> {
    const engineClient = workspace.engineClient;
    if (!engineClient || blockReadOnlyTask(taskId)) return;
    const task = workspace.snapshot.allTasks.find((t) => t.id === taskId);
    if (!task) return;
    const existingTemplate = options.resolveTaskRepeatTemplate(task);
    if (!existingTemplate) return;
    try {
      await dispatchAction(engineClient, {
        type: 'pause_repeat_template',
        template_id: existingTemplate.id,
        paused,
      });
      await refreshSnapshot();
      notify(paused ? 'Repeat paused' : 'Repeat resumed');
    } catch (err) {
      notify(`Repeat pause failed: ${formatError(err)}`);
    }
  }

  async function handleEditorStopRepeat(taskId: string): Promise<void> {
    const engineClient = workspace.engineClient;
    if (!engineClient || blockReadOnlyTask(taskId)) return;
    const task = workspace.snapshot.allTasks.find((t) => t.id === taskId);
    if (!task) return;
    const existingTemplate = options.resolveTaskRepeatTemplate(task);
    if (!existingTemplate) return;
    try {
      await dispatchAction(engineClient, {
        type: 'stop_repeat_template',
        template_id: existingTemplate.id,
      });
      await refreshSnapshot();
      notify('Repeat stopped');
    } catch (err) {
      notify(`Repeat stop failed: ${formatError(err)}`);
    }
  }

  async function handleEditorDuplicate(taskId: string): Promise<void> {
    const engineClient = workspace.engineClient;
    if (!engineClient || blockReadOnlyTask(taskId)) return;
    const task = workspace.snapshot.allTasks.find((t) => t.id === taskId);
    if (!task) return;
    const plan = workspace.planByTask.get(taskId);
    const copyId = crypto.randomUUID();
    try {
      await engineClient.dispatch({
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
        await engineClient.dispatch({
          type: 'assign_personal_plan',
          user_id: getCurrentActorId(),
          task_id: copyId,
          planning: plan.planning,
          evening_intent: plan.evening_intent,
          today_order: 'unchanged',
        });
      }
      await refreshSnapshot();
      notify(`Duplicated "${task.title}"`);
    } catch (err) {
      notify(`Duplicate failed: ${formatError(err)}`);
    }
  }

  async function handleEditorConvertToProject(taskId: string): Promise<void> {
    const engineClient = workspace.engineClient;
    if (!engineClient || blockReadOnlyTask(taskId)) return;
    const task = workspace.snapshot.allTasks.find((t) => t.id === taskId);
    if (!task) return;
    const plan = workspace.planByTask.get(taskId);
    const projectId = crypto.randomUUID();
    const areaId =
      task.parent && 'area' in task.parent
        ? task.parent.area
        : task.parent && 'project' in task.parent
          ? (workspace.snapshot.projectById[task.parent.project.project_id]?.area_id ?? null)
          : null;
    try {
      await engineClient.dispatch({
        type: 'create_project',
        project_id: projectId,
        title: task.title,
        notes: task.notes,
        area_id: areaId,
        planning: plan?.planning ?? 'active',
        deadline: task.deadline,
        tag_ids: [...task.tag_ids],
      });
      await engineClient.dispatch({
        type: 'trash_task',
        task_id: taskId,
      });
      await refreshSnapshot();
      options.openProject(projectId);
      notify(`Converted "${task.title}" to Project`);
    } catch (err) {
      notify(`Convert failed: ${formatError(err)}`);
    }
  }

  async function handleEditorToggleCancel(taskId: string): Promise<void> {
    const engineClient = workspace.engineClient;
    if (!engineClient || blockReadOnlyTask(taskId)) return;
    const task = workspace.snapshot.allTasks.find((t) => t.id === taskId);
    if (!task) return;
    const wasCanceled = task.lifecycle.status === 'canceled';
    try {
      const inverseActions: ExtendedDomainAction[] = [];
      if (wasCanceled) {
        await engineClient.dispatch({ type: 'reopen_task', task_id: taskId });
        inverseActions.push({ type: 'cancel_task', task_id: taskId });
        if (task.logged_at !== null) {
          inverseActions.push({
            type: 'log_completed',
            task_ids: [taskId],
            project_ids: [],
          });
        }
      } else {
        await engineClient.dispatch({ type: 'cancel_task', task_id: taskId });
        if (state.logMode === 'immediate') {
          await engineClient.dispatch({
            type: 'log_completed',
            task_ids: [taskId],
            project_ids: [],
          });
          clearLoggedTask(taskId);
        }
        inverseActions.push({ type: 'reopen_task', task_id: taskId });
      }
      const undoEntry: UndoEntry = {
        label: wasCanceled ? `reopen "${task.title}"` : `cancel "${task.title}"`,
        inverseActions,
      };
      handlePushUndo(undoEntry);
      await refreshSnapshot();
      notify(wasCanceled ? `Reopened "${task.title}"` : `Canceled "${task.title}"`, undoToast(undoEntry));
    } catch (err) {
      notify(`Update failed: ${formatError(err)}`);
    }
  }

  async function handleEditorTrash(taskId: string): Promise<void> {
    const engineClient = workspace.engineClient;
    if (!engineClient || blockReadOnlyTask(taskId)) return;
    const task = workspace.snapshot.allTasks.find((t) => t.id === taskId);
    if (!task) return;
    try {
      await engineClient.dispatch({ type: 'trash_task', task_id: taskId });
      handlePushUndo({
        label: 'move to Trash',
        inverseActions: [{ type: 'restore_task', task_id: taskId }],
      });
      await refreshSnapshot();
      notify(`Moved "${task.title}" to Trash`);
    } catch (err) {
      notify(`Trash failed: ${formatError(err)}`);
    }
  }

  async function handleTagManagerCreate(payload: {
    name: string;
    parentId: string | null;
    shortcutSlot: number | null;
  }, onCreated?: () => void): Promise<void> {
    const engineClient = workspace.engineClient;
    if (!engineClient) return;
    const clean = cleanTagName(payload.name);
    if (!clean) return;
    try {
      if (payload.shortcutSlot !== null) {
        for (const existing of workspace.snapshot.allTags) {
          if (existing.shortcut_slot === payload.shortcutSlot) {
            await engineClient.dispatch({
              type: 'upsert_tag',
              tag_id: existing.id,
              name: cleanTagName(existing.name),
              parent_id: existing.parent_id,
              shortcut_slot: null,
            });
          }
        }
      }
      await engineClient.dispatch({
        type: 'upsert_tag',
        tag_id: crypto.randomUUID(),
        name: clean,
        parent_id: payload.parentId,
        shortcut_slot: payload.shortcutSlot,
      });
      onCreated?.();
      await refreshSnapshot();
      notify(`Added tag #${clean}`);
    } catch (err) {
      notify(`Create tag failed: ${formatError(err)}`);
    }
  }

  async function handleTagManagerUpdate(payload: {
    tagId: string;
    name: string;
    parentId: string | null;
    shortcutSlot: number | null;
  }): Promise<void> {
    const engineClient = workspace.engineClient;
    if (!engineClient) return;
    const clean = cleanTagName(payload.name);
    if (!clean) return;
    try {
      if (payload.shortcutSlot !== null) {
        for (const existing of workspace.snapshot.allTags) {
          if (existing.id !== payload.tagId && existing.shortcut_slot === payload.shortcutSlot) {
            await engineClient.dispatch({
              type: 'upsert_tag',
              tag_id: existing.id,
              name: cleanTagName(existing.name),
              parent_id: existing.parent_id,
              shortcut_slot: null,
            });
          }
        }
      }
      await engineClient.dispatch({
        type: 'upsert_tag',
        tag_id: payload.tagId,
        name: clean,
        parent_id: payload.parentId,
        shortcut_slot: payload.shortcutSlot,
      });
      await refreshSnapshot();
    } catch (err) {
      notify(`Update tag failed: ${formatError(err)}`);
    }
  }

  async function handleTagManagerDelete(tagId: string): Promise<void> {
    const engineClient = workspace.engineClient;
    if (!engineClient) return;
    const targetTag = workspace.snapshot.allTags.find((t) => t.id === tagId);
    if (!targetTag) return;
    try {
      await deleteTagLegacy(engineClient, targetTag);
      await refreshSnapshot();
      notify(`Deleted #${cleanTagName(targetTag.name)} (tasks preserved)`);
    } catch (err) {
      notify(`Delete tag failed: ${formatError(err)}`);
    }
  }

  function resolveDeepLinkParent(listName?: string): TaskParent | null {
    const trimmed = listName?.trim();
    if (!trimmed || trimmed.toLowerCase() === 'inbox') return null;
    const lower = trimmed.toLowerCase();
    const matchedProject = workspace.snapshot.allProjects.find(
      (p) => !p.trashed_at && p.title.trim().toLowerCase() === lower,
    );
    if (matchedProject) {
      return { project: { project_id: matchedProject.id, heading_id: null } };
    }
    const matchedArea = workspace.snapshot.allAreas.find((a) => a.name.trim().toLowerCase() === lower);
    if (matchedArea) {
      return { area: matchedArea.id };
    }
    return null;
  }

  function resolveDeepLinkWhen(rawWhen?: string): {
    planning: PlanningBucket | null;
    eveningIntent: boolean;
  } {
    const normalized = rawWhen?.trim().toLowerCase() ?? '';
    if (!normalized) return { planning: null, eveningIntent: false };
    if (normalized === 'today') {
      return { planning: { scheduled: state.todayIso }, eveningIntent: false };
    }
    if (normalized === 'evening' || normalized === 'this evening' || normalized === 'tonight') {
      return { planning: { scheduled: state.todayIso }, eveningIntent: true };
    }
    if (normalized === 'tomorrow') {
      return { planning: { scheduled: offsetIsoDate(state.todayIso, 1) }, eveningIntent: false };
    }
    if (normalized === 'anytime') {
      return { planning: 'active', eveningIntent: false };
    }
    if (normalized === 'someday') {
      return { planning: 'someday', eveningIntent: false };
    }
    if (/^\d{4}-\d{2}-\d{2}$/.test(normalized)) {
      return { planning: { scheduled: normalized }, eveningIntent: false };
    }
    return { planning: null, eveningIntent: false };
  }

  async function resolveDeepLinkTagIds(rawTags?: readonly string[]): Promise<string[]> {
    const engineClient = workspace.engineClient;
    if (!engineClient || !rawTags || rawTags.length === 0) return [];
    const tagIds: string[] = [];
    const createdByLower: Record<string, string> = {};

    for (const raw of rawTags) {
      const clean = cleanTagName(raw);
      if (!clean) continue;
      const lower = clean.toLowerCase();
      const existing = workspace.snapshot.allTags.find((t) => cleanTagName(t.name).toLowerCase() === lower);
      let tagId = existing?.id ?? createdByLower[lower];
      if (!tagId) {
        tagId = crypto.randomUUID();
        await engineClient.dispatch({
          type: 'upsert_tag',
          tag_id: tagId,
          name: clean,
          parent_id: null,
          shortcut_slot: null,
        });
        createdByLower[lower] = tagId;
      }
      if (!tagIds.includes(tagId)) {
        tagIds.push(tagId);
      }
    }
    return tagIds;
  }

  async function createTaskFromDeepLink(payload: DeepLinkAddEventPayload): Promise<void> {
    const engineClient = workspace.engineClient;
    if (!engineClient || captureBusy) return;
    const title = payload.title.trim();
    if (!title) return;

    captureBusy = true;
    try {
      const taskId = crypto.randomUUID();
      let { planning, eveningIntent } = resolveDeepLinkWhen(payload.when);

      if (planning === null && payload.when?.trim()) {
        const parsedWhen = await engineClient.parseQuickEntry(payload.when.trim(), state.todayIso);
        planning = parsedWhen.planning;
        eveningIntent = parsedWhen.evening_intent;
      }

      if (planning === null && state.capturePreset !== 'inbox') {
        if (state.capturePreset === 'today') {
          planning = { scheduled: state.todayIso };
        } else if (state.capturePreset === 'evening') {
          planning = { scheduled: state.todayIso };
          eveningIntent = true;
        } else if (state.capturePreset === 'someday') {
          planning = 'someday';
        }
      }

      const route = state.route;
      const listParent = resolveDeepLinkParent(payload.list);
      const fallbackRouteParent: TaskParent | null =
        route.kind === 'project'
          ? { project: { project_id: route.id, heading_id: null } }
          : route.kind === 'area'
            ? { area: route.id }
            : null;
      const parent = payload.list?.trim() ? listParent : fallbackRouteParent;

      if (blockReadOnlyTarget(parent)) return;

      const processing: ProcessingState =
        parent !== null || planning !== null ? 'processed' : 'inbox';
      const tagIds = await resolveDeepLinkTagIds(payload.tags);

      await engineClient.dispatch({
        type: 'create_task',
        task_id: taskId,
        title,
        notes: payload.notes ?? '',
        processing,
        parent,
        deadline: payload.deadline ?? null,
        effort_minutes: null,
        assignee_id: null,
        source_url: payload.source_url ?? null,
        tag_ids: tagIds,
      });

      if (planning !== null) {
        await engineClient.dispatch({
          type: 'assign_personal_plan',
          user_id: getCurrentActorId(),
          task_id: taskId,
          planning,
          evening_intent: eveningIntent,
          today_order: 'unchanged',
        });
      }

      if (payload.checklist && payload.checklist.length > 0) {
        for (const stepText of payload.checklist) {
          const trimmedStep = stepText.trim();
          if (!trimmedStep) continue;
          await engineClient.dispatch({
            type: 'upsert_checklist_item',
            item_id: crypto.randomUUID(),
            task_id: taskId,
            text: trimmedStep,
            completed: false,
          } as unknown as DomainAction);
        }
      }

      options.resetCapturePreset();
      if (processing === 'inbox' && state.route.kind !== 'inbox') {
        options.openInbox();
      }
      await refreshSnapshot();
      notify(`Captured "${title}"`);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      workspace.setEngineError(msg);
      notify(`Save failed: ${msg}`);
    } finally {
      captureBusy = false;
    }
  }

  // #75: replace this legacy bridge with one delete_tag dispatch at wire cutover.
  async function deleteTagLegacy(
    engineClient: EngineClient,
    targetTag: WorkspaceSnapshot['allTags'][number],
  ): Promise<void> {
    const tagId = targetTag.id;
    // Non-destructive delete: detach tag from all tasks/projects/areas and reparent children.
    for (const task of workspace.snapshot.allTasks) {
      if (task.tag_ids.includes(tagId)) {
        await engineClient.dispatch({
          type: 'set_item_tags',
          target: { task: task.id },
          tag_ids: task.tag_ids.filter((id) => id !== tagId),
        });
      }
    }
    for (const proj of workspace.snapshot.allProjects) {
      if (proj.tag_ids.includes(tagId)) {
        await engineClient.dispatch({
          type: 'set_item_tags',
          target: { project: proj.id },
          tag_ids: proj.tag_ids.filter((id) => id !== tagId),
        });
      }
    }
    for (const area of workspace.snapshot.allAreas) {
      if (area.tag_ids.includes(tagId)) {
        await engineClient.dispatch({
          type: 'set_item_tags',
          target: { area: area.id },
          tag_ids: area.tag_ids.filter((id) => id !== tagId),
        });
      }
    }
    for (const child of workspace.snapshot.allTags) {
      if (child.parent_id === tagId) {
        await engineClient.dispatch({
          type: 'upsert_tag',
          tag_id: child.id,
          name: cleanTagName(child.name),
          parent_id: targetTag.parent_id,
          shortcut_slot: child.shortcut_slot,
        });
      }
    }
    const exported = JSON.parse(await engineClient.exportJson()) as Snapshot;
    exported.tags = exported.tags.filter((raw) => raw.id !== tagId);
    await engineClient.importJson(JSON.stringify(exported));
  }

  const batch = createTaskBatchMutations(workspace, options, {
    getBatchContext, getCurrentActorId, refreshSnapshot, isTaskReadOnly,
    blockReadOnlyRoute, blockReadOnlyTarget, filterEditableTaskIds, handleEditorSelectWhen,
    handlePushUndo, peekUndo, undoToast, clearLoggedTask, reportFailure,
  });

  return {
    ...batch,
    get activeRouteReadOnly() { return isRouteReadOnly(); },
    get canUndo() {
      subscribeUndo();
      return undoStack.canUndo;
    },
    logCompletedSweep,
    isTaskReadOnly,
    isTargetContainerReadOnly,
    handleMobileCompleteAndLog,
    handleEditorSelectAssignee,
    handleToggleComplete,
    canEditProject,
    handleSaveProjectTitle,
    handleSaveProjectNotes,
    handleProjectNotesChange,
    requestProjectAddHeading,
    handleMobileProjectAction,
    handleInboxSchedule,
    handleCreateEveningTask,
    handlePlanOnDate,
    handleLogCompleted,
    handleRestoreTask,
    handleRestoreHeading,
    handleEmptyTrash,
    handleCreateProject,
    handleCreateArea,
    handlePushUndo,
    handleUndo,
    handleUndoEntry,
    handleSaveTaskContent,
    handleEditorSelectWhen,
    handleEditorClearWhen,
    handleEditorSelectDeadline,
    handleEditorMoveTask,
    handleEditorCreateProjectAndMove,
    handleEditorToggleTag,
    handleEditorCreateAndAttachTags,
    handleEditorCreateAndAttachTag,
    handleEditorSetEffort,
    handleEditorSetReminder,
    handleEditorSaveRepeat,
    handleEditorPauseRepeat,
    handleEditorStopRepeat,
    handleEditorDuplicate,
    handleEditorConvertToProject,
    handleEditorToggleCancel,
    handleEditorTrash,
    handleTagManagerCreate,
    handleTagManagerUpdate,
    handleTagManagerDelete,
    resolveDeepLinkParent,
    createTaskFromDeepLink,
  };
}
