import type {
  EngineClient,
  FieldPatch,
  OrderContext,
  PlanningBucket,
  Project,
  Task,
} from '../../lib/engine/client';
import type { ItemReorderComputation } from '../dnd/orderKey';
import {
  computeProjectProgress,
  formatShortDate,
  getTaskHeadingId,
  getTaskProjectId,
  isTaskOpen,
  type HeadingEntity,
  type LogMode,
} from '../views/model';
import {
  dispatchUpsertChecklistItem,
  generateChecklistId,
  type ChecklistItemEntity,
} from '../checklists/model';

export interface ProjectHealthSummary {
  completed: number;
  open: number;
  total: number;
  ratio: number;
  percent: number;
  nextTaskTitle: string | null;
  effortMinutes: number;
}

export type ExtendedProjectAction =
  | {
      type: 'create_heading';
      heading_id: string;
      project_id: string;
      title: string;
    }
  | {
      type: 'rename_heading';
      heading_id: string;
      title: string;
    }
  | {
      type: 'archive_heading';
      heading_id: string;
    }
  | {
      type: 'unarchive_heading';
      heading_id: string;
    }
  | {
      type: 'trash_heading';
      heading_id: string;
      trash_open_tasks: boolean;
    }
  | {
      type: 'restore_heading';
      heading_id: string;
    };

export function generateUuid(): string {
  return generateChecklistId();
}

export function computeProjectHealth(
  projectId: string,
  tasks: readonly Task[],
): ProjectHealthSummary {
  const prog = computeProjectProgress(projectId, tasks);
  const openTasks = tasks.filter(
    (task) => isTaskOpen(task) && getTaskProjectId(task) === projectId,
  );
  const effortMinutes = openTasks.reduce(
    (sum, task) => sum + (task.effort_minutes ?? 0),
    0,
  );
  return {
    ...prog,
    percent: Math.round(prog.ratio * 100),
    nextTaskTitle: openTasks[0]?.title ?? null,
    effortMinutes,
  };
}

export function formatProjectPlanLabel(planning: PlanningBucket, todayIso: string): string {
  if (planning === 'someday') return 'Someday';
  if (planning === 'active') return 'Plan';
  if (planning.scheduled <= todayIso) return 'Planned Today';
  return `Scheduled ${formatShortDate(planning.scheduled)}`;
}

async function dispatchHeadingAction(
  engineClient: EngineClient | null | undefined,
  action: ExtendedProjectAction,
): Promise<boolean> {
  if (!engineClient) return false;
  await engineClient.dispatch(action);
  return true;
}

export async function dispatchCreateHeading(
  engineClient: EngineClient | null | undefined,
  params: { headingId: string; projectId: string; title: string },
): Promise<boolean> {
  return dispatchHeadingAction(engineClient, {
    type: 'create_heading',
    heading_id: params.headingId,
    project_id: params.projectId,
    title: params.title,
  });
}

export async function dispatchRenameHeading(
  engineClient: EngineClient | null | undefined,
  params: { headingId: string; title: string },
): Promise<boolean> {
  return dispatchHeadingAction(engineClient, {
    type: 'rename_heading',
    heading_id: params.headingId,
    title: params.title,
  });
}

export async function dispatchArchiveHeading(
  engineClient: EngineClient | null | undefined,
  headingId: string,
): Promise<boolean> {
  return dispatchHeadingAction(engineClient, {
    type: 'archive_heading',
    heading_id: headingId,
  });
}

export async function dispatchUnarchiveHeading(
  engineClient: EngineClient | null | undefined,
  headingId: string,
): Promise<boolean> {
  return dispatchHeadingAction(engineClient, {
    type: 'unarchive_heading',
    heading_id: headingId,
  });
}

export async function dispatchTrashHeading(
  engineClient: EngineClient | null | undefined,
  params: { headingId: string; trashOpenTasks: boolean },
): Promise<boolean> {
  return dispatchHeadingAction(engineClient, {
    type: 'trash_heading',
    heading_id: params.headingId,
    trash_open_tasks: params.trashOpenTasks,
  });
}

export async function dispatchRestoreHeading(
  engineClient: EngineClient | null | undefined,
  params: { headingId: string },
): Promise<boolean> {
  return dispatchHeadingAction(engineClient, {
    type: 'restore_heading',
    heading_id: params.headingId,
  });
}

export async function dispatchReorderHeadings(
  engineClient: EngineClient | null | undefined,
  params: {
    projectId: string;
    updates: readonly ItemReorderComputation[];
  },
): Promise<boolean> {
  if (!engineClient || params.updates.length === 0) return false;
  const context: OrderContext = { project: params.projectId };
  for (const upd of params.updates) {
    await engineClient.dispatch({
      type: 'reorder_item',
      context,
      item_id: upd.itemId,
      position: upd.position,
    });
  }
  return true;
}

export async function dispatchUpdateProject(
  engineClient: EngineClient | null | undefined,
  params: {
    projectId: string;
    title?: string | null;
    notes?: string | null;
    areaId?: FieldPatch<string>;
    planning?: PlanningBucket | null;
    deadline?: FieldPatch<string>;
    eveningIntent?: boolean | null;
  },
): Promise<boolean> {
  if (!engineClient) return false;
  await engineClient.dispatch({
    type: 'update_project',
    project_id: params.projectId,
    title: params.title ?? null,
    notes: params.notes ?? null,
    area_id: params.areaId ?? 'unchanged',
    planning: params.planning ?? null,
    deadline: params.deadline ?? 'unchanged',
    evening_intent: params.eveningIntent ?? null,
  });
  return true;
}

type ProjectCompletionResult =
  | { dispatched: false }
  | { dispatched: true; loggedTaskIds: string[]; logError?: string };

export async function dispatchCompleteProject(
  engineClient: EngineClient | null | undefined,
  project: Project,
  projectTasks: readonly Task[],
  logMode: LogMode = 'immediate',
): Promise<ProjectCompletionResult> {
  if (!engineClient || project.trashed_at !== null || project.lifecycle.status !== 'open') {
    return { dispatched: false };
  }

  // Both runtimes cascade completion in the core reducer. Reopening its child tasks alone
  // would leave them inside a closed project: the wire has no project reopen or unlog action.
  const { entity_deltas } = await engineClient.dispatch({
    type: 'complete_project',
    project_id: project.id,
  });
  const isClosedChild = (task: Task) => task.trashed_at === null &&
    task.lifecycle.status !== 'open' && getTaskProjectId(task) === project.id;
  const taskIdsToLog = new Set<string>();
  if (logMode === 'immediate') {
    for (const task of projectTasks) {
      if (task.logged_at === null && isClosedChild(task)) taskIdsToLog.add(task.id);
    }
  }
  let projectNeedsLogging = project.logged_at === null;
  const loggedTaskIds: string[] = [];
  for (const entity of entity_deltas.upserted_entities) {
    if (entity.kind === 'project' && entity.id === project.id) {
      projectNeedsLogging = entity.data.logged_at === null;
    } else if (entity.kind === 'task') {
      taskIdsToLog.delete(entity.id);
      const task = entity.data as unknown as Task;
      if (!isClosedChild(task)) continue;
      if (task.logged_at !== null) loggedTaskIds.push(task.id);
      else if (logMode === 'immediate') taskIdsToLog.add(task.id);
    }
  }

  if (logMode !== 'immediate' || (!projectNeedsLogging && taskIdsToLog.size === 0)) {
    return { dispatched: true, loggedTaskIds };
  }
  try {
    await engineClient.dispatch({
      type: 'log_completed',
      task_ids: [...taskIdsToLog],
      project_ids: projectNeedsLogging ? [project.id] : [],
    });
    return { dispatched: true, loggedTaskIds: [...loggedTaskIds, ...taskIdsToLog] };
  } catch (error) {
    // Logging is a separate atomic action. Completion has already committed.
    return { dispatched: true, loggedTaskIds, logError: error instanceof Error ? error.message : String(error) };
  }
}

export async function dispatchDuplicateProject(
  engineClient: EngineClient | null | undefined,
  params: {
    project: Project;
    headings: readonly HeadingEntity[];
    tasks: readonly Task[];
    checklistItems: readonly ChecklistItemEntity[];
  },
): Promise<string | null> {
  if (!engineClient) return null;

  const newProjectId = generateUuid();
  await engineClient.dispatch({
    type: 'create_project',
    project_id: newProjectId,
    title: `${params.project.title} (Copy)`,
    notes: params.project.notes,
    area_id: params.project.area_id,
    planning: params.project.planning,
    deadline: params.project.deadline,
    tag_ids: [...params.project.tag_ids],
  });

  const headingMap = new Map<string, string>();
  const activeHeadings = params.headings.filter(
    (h) => h.project_id === params.project.id && h.archived_at === null && !h.trashed_at,
  );
  for (const h of activeHeadings) {
    const nextHeadingId = generateUuid();
    headingMap.set(h.id, nextHeadingId);
    await dispatchCreateHeading(engineClient, {
      headingId: nextHeadingId,
      projectId: newProjectId,
      title: h.title,
    });
  }

  const projectTasks = params.tasks.filter(
    (t) => !t.trashed_at && !t.logged_at && getTaskProjectId(t) === params.project.id,
  );
  for (const t of projectTasks) {
    const nextTaskId = generateUuid();
    const oldHeadingId = getTaskHeadingId(t);
    const nextHeadingId = oldHeadingId ? (headingMap.get(oldHeadingId) ?? null) : null;
    await engineClient.dispatch({
      type: 'create_task',
      task_id: nextTaskId,
      title: t.title,
      notes: t.notes,
      processing: 'processed',
      parent: { project: { project_id: newProjectId, heading_id: nextHeadingId } },
      deadline: t.deadline,
      effort_minutes: t.effort_minutes,
      assignee_id: t.assignee_id,
      source_url: t.source_url,
      tag_ids: [...t.tag_ids],
    });

    const taskSteps = params.checklistItems.filter((c) => c.task_id === t.id);
    for (const step of taskSteps) {
      await dispatchUpsertChecklistItem(engineClient, {
        itemId: generateUuid(),
        taskId: nextTaskId,
        text: step.text,
        completed: false,
      });
    }
  }

  return newProjectId;
}

// The core's project trash/restore helpers are not DomainActions. Trashing only
// the children would not move the project and would bypass recovery links.
export const PROJECT_TRASH_UNAVAILABLE = 'Project Trash is not supported by this engine';

export async function dispatchSetItemTags(
  engineClient: EngineClient | null | undefined,
  target: { project: string } | { area: string },
  tagIds: string[],
): Promise<boolean> {
  if (!engineClient) return false;
  await engineClient.dispatch({
    type: 'set_item_tags',
    target,
    tag_ids: tagIds,
  });
  return true;
}

export async function dispatchUpdateArea(
  engineClient: EngineClient | null | undefined,
  areaId: string,
  name: string,
): Promise<boolean> {
  if (!engineClient) return false;
  await engineClient.dispatch({
    type: 'update_area',
    area_id: areaId,
    name,
  });
  return true;
}
