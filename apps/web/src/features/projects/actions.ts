import type {
  DomainAction,
  EngineClient,
  FieldPatch,
  PlanningBucket,
  Project,
  Snapshot,
  Task,
} from '../../lib/engine/client';
import {
  computeProjectProgress,
  formatShortDate,
  getTaskHeadingId,
  getTaskProjectId,
  isTaskOpen,
  type HeadingEntity,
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

async function fallbackHeadingSnapshotMutation(
  engineClient: EngineClient,
  action: ExtendedProjectAction,
): Promise<boolean> {
  const raw = await engineClient.exportJson();
  const snap = JSON.parse(raw) as Snapshot;
  if (!Array.isArray(snap.headings)) return false;

  const now = Date.now();
  if (action.type === 'create_heading') {
    snap.headings.push({
      id: action.heading_id,
      project_id: action.project_id,
      title: action.title.trim(),
      archived_at: null,
      created_at: now,
      updated_at: now,
    });
  } else if (action.type === 'rename_heading') {
    const idx = snap.headings.findIndex((h) => h.id === action.heading_id);
    if (idx >= 0) {
      snap.headings[idx] = {
        ...snap.headings[idx]!,
        title: action.title.trim(),
        updated_at: now,
      };
    }
  } else if (action.type === 'archive_heading') {
    const idx = snap.headings.findIndex((h) => h.id === action.heading_id);
    if (idx >= 0) {
      snap.headings[idx] = {
        ...snap.headings[idx]!,
        archived_at: now,
        updated_at: now,
      };
    }
  }

  await engineClient.importJson(JSON.stringify(snap));
  return true;
}

async function dispatchHeadingAction(
  engineClient: EngineClient | null | undefined,
  action: ExtendedProjectAction,
): Promise<boolean> {
  if (!engineClient) return false;
  try {
    await engineClient.dispatch(action as unknown as DomainAction);
    return true;
  } catch {
    return fallbackHeadingSnapshotMutation(engineClient, action);
  }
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

export async function dispatchCompleteProject(
  engineClient: EngineClient | null | undefined,
  projectId: string,
): Promise<{
  dispatched: boolean;
  previousSnapshotJson: string | null;
  cascadedTaskIds: string[];
}> {
  if (!engineClient) {
    return { dispatched: false, previousSnapshotJson: null, cascadedTaskIds: [] };
  }
  const previousSnapshotJson = await engineClient.exportJson();
  await engineClient.dispatch({
    type: 'complete_project',
    project_id: projectId,
  });

  // Ensure open, non-trashed child tasks are cascaded even on WASM builds where
  // `complete_project` only updates the project entity itself.
  const cascadedTaskIds: string[] = [];
  const afterJson = await engineClient.exportJson();
  const afterSnap = JSON.parse(afterJson) as Partial<Snapshot>;
  const remainingOpenTasks = Array.isArray(afterSnap.tasks)
    ? afterSnap.tasks.filter(
        (task) =>
          !task.trashed_at &&
          task.lifecycle.status === 'open' &&
          getTaskProjectId(task) === projectId,
      )
    : [];

  const completedBy = engineClient.getUserId();
  for (const task of remainingOpenTasks) {
    await engineClient.dispatch({
      type: 'complete_task',
      task_id: task.id,
      completed_by: completedBy,
    });
    cascadedTaskIds.push(task.id);
  }

  return { dispatched: true, previousSnapshotJson, cascadedTaskIds };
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
    (h) => h.project_id === params.project.id && h.archived_at === null,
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

export async function dispatchTrashProject(
  engineClient: EngineClient | null | undefined,
  projectId: string,
): Promise<{ dispatched: boolean; previousSnapshotJson: string | null }> {
  if (!engineClient) {
    return { dispatched: false, previousSnapshotJson: null };
  }
  const previousSnapshotJson = await engineClient.exportJson();
  const snap = JSON.parse(previousSnapshotJson) as Snapshot;
  const now = Date.now();
  const actor = engineClient.getUserId();

  for (const proj of snap.projects) {
    if (proj.id === projectId && !proj.trashed_at) {
      proj.trashed_at = now;
      proj.updated_at = now;
      proj.updated_by = actor;
    }
  }
  for (const task of snap.tasks) {
    if (!task.trashed_at && getTaskProjectId(task) === projectId) {
      task.trashed_at = now;
      task.updated_at = now;
      task.updated_by = actor;
    }
  }

  await engineClient.importJson(JSON.stringify(snap));
  return { dispatched: true, previousSnapshotJson };
}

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
