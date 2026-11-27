import {
  createEmptySnapshot,
  type Area,
  type LifecycleState,
  type OrderEntry,
  type PlanningBucket,
  type Project,
  type Snapshot,
  type Task,
  type TaskParent,
  type UserTaskPlan,
} from '../../lib/engine/client';

export interface BackupPreviewCounts {
  tasks: number;
  projects: number;
  areas: number;
  tags: number;
  headings: number;
  checklistItems: number;
}

export type BackupValidationResult =
  | {
      ok: true;
      snapshot: Snapshot;
      normalizedJson: string;
      counts: BackupPreviewCounts;
    }
  | {
      ok: false;
      error: string;
    };

const REQUIRED_COLLECTION_KEYS = ['tasks', 'projects', 'areas', 'user_task_plans'] as const;

const OPTIONAL_COLLECTION_KEYS = [
  'headings',
  'checklist_items',
  'tags',
  'reminders',
  'repeat_templates',
  'order_entries',
  'external_refs',
  'share_grants',
] as const;

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function isNonEmptyString(value: unknown): value is string {
  return typeof value === 'string' && value.trim().length > 0;
}

function isFiniteNumber(value: unknown): value is number {
  return typeof value === 'number' && Number.isFinite(value);
}

function isNullableString(value: unknown): value is string | null {
  return value === null || typeof value === 'string';
}

function isNullableNumber(value: unknown): value is number | null {
  return value === null || isFiniteNumber(value);
}

function isStringArray(value: unknown): value is string[] {
  return Array.isArray(value) && value.every((item) => typeof item === 'string');
}

function isValidPlanningBucket(value: unknown): value is PlanningBucket {
  if (value === 'active' || value === 'someday') return true;
  if (isPlainObject(value) && typeof value.scheduled === 'string' && value.scheduled.length >= 8) {
    return true;
  }
  return false;
}

function isValidLifecycleState(value: unknown): value is LifecycleState {
  if (!isPlainObject(value)) return false;
  if (value.status === 'open') return true;
  if (value.status === 'completed' || value.status === 'canceled') {
    return isFiniteNumber(value.at);
  }
  return false;
}

function isValidTaskParent(value: unknown): value is TaskParent | null {
  if (value === null) return true;
  if (!isPlainObject(value)) return false;
  if (typeof value.area === 'string' && value.area.length > 0) return true;
  if (
    isPlainObject(value.project) &&
    isNonEmptyString(value.project.project_id) &&
    isNullableString(value.project.heading_id)
  ) {
    return true;
  }
  return false;
}

function validateTask(raw: unknown, index: number): string | null {
  if (!isPlainObject(raw)) return `tasks[${index}] must be an object`;
  if (!isNonEmptyString(raw.id)) return `tasks[${index}].id must be a non-empty string`;
  if (typeof raw.title !== 'string') return `tasks[${index}].title must be a string`;
  if (typeof raw.notes !== 'string') return `tasks[${index}].notes must be a string`;
  if (raw.processing !== 'inbox' && raw.processing !== 'processed') {
    return `tasks[${index}].processing must be "inbox" or "processed"`;
  }
  if (!isValidTaskParent(raw.parent)) return `tasks[${index}].parent is invalid`;
  if (!isNullableString(raw.deadline)) return `tasks[${index}].deadline must be string or null`;
  if (!isNullableNumber(raw.effort_minutes)) {
    return `tasks[${index}].effort_minutes must be number or null`;
  }
  if (!isValidLifecycleState(raw.lifecycle)) return `tasks[${index}].lifecycle is invalid`;
  if (!isNullableNumber(raw.logged_at)) return `tasks[${index}].logged_at must be number or null`;
  if (!isNullableNumber(raw.trashed_at)) {
    return `tasks[${index}].trashed_at must be number or null`;
  }
  if (!isNullableString(raw.assignee_id)) {
    return `tasks[${index}].assignee_id must be string or null`;
  }
  if (!isNonEmptyString(raw.created_by)) {
    return `tasks[${index}].created_by must be a non-empty string`;
  }
  if (!isNonEmptyString(raw.updated_by)) {
    return `tasks[${index}].updated_by must be a non-empty string`;
  }
  if (!isNullableString(raw.completed_by)) {
    return `tasks[${index}].completed_by must be string or null`;
  }
  if (!isNullableString(raw.source_url)) {
    return `tasks[${index}].source_url must be string or null`;
  }
  if (!isStringArray(raw.tag_ids)) return `tasks[${index}].tag_ids must be an array of strings`;
  if (!isFiniteNumber(raw.created_at)) return `tasks[${index}].created_at must be a finite number`;
  if (!isFiniteNumber(raw.updated_at)) return `tasks[${index}].updated_at must be a finite number`;
  return null;
}

function validateProject(raw: unknown, index: number): string | null {
  if (!isPlainObject(raw)) return `projects[${index}] must be an object`;
  if (!isNonEmptyString(raw.id)) return `projects[${index}].id must be a non-empty string`;
  if (typeof raw.title !== 'string') return `projects[${index}].title must be a string`;
  if (typeof raw.notes !== 'string') return `projects[${index}].notes must be a string`;
  if (!isNullableString(raw.area_id)) return `projects[${index}].area_id must be string or null`;
  if (!isValidPlanningBucket(raw.planning)) return `projects[${index}].planning is invalid`;
  if (!isNullableString(raw.deadline)) return `projects[${index}].deadline must be string or null`;
  if (typeof raw.evening_intent !== 'boolean') {
    return `projects[${index}].evening_intent must be a boolean`;
  }
  if (!isValidLifecycleState(raw.lifecycle)) return `projects[${index}].lifecycle is invalid`;
  if (!isNullableNumber(raw.logged_at)) {
    return `projects[${index}].logged_at must be number or null`;
  }
  if (!isNullableNumber(raw.trashed_at)) {
    return `projects[${index}].trashed_at must be number or null`;
  }
  if (!isStringArray(raw.tag_ids)) return `projects[${index}].tag_ids must be an array of strings`;
  if (!isNonEmptyString(raw.created_by)) {
    return `projects[${index}].created_by must be a non-empty string`;
  }
  if (!isNonEmptyString(raw.updated_by)) {
    return `projects[${index}].updated_by must be a non-empty string`;
  }
  if (!isFiniteNumber(raw.created_at)) {
    return `projects[${index}].created_at must be a finite number`;
  }
  if (!isFiniteNumber(raw.updated_at)) {
    return `projects[${index}].updated_at must be a finite number`;
  }
  return null;
}

function validateArea(raw: unknown, index: number): string | null {
  if (!isPlainObject(raw)) return `areas[${index}] must be an object`;
  if (!isNonEmptyString(raw.id)) return `areas[${index}].id must be a non-empty string`;
  if (typeof raw.name !== 'string') return `areas[${index}].name must be a string`;
  if (!isStringArray(raw.tag_ids)) return `areas[${index}].tag_ids must be an array of strings`;
  if (!isNonEmptyString(raw.created_by)) {
    return `areas[${index}].created_by must be a non-empty string`;
  }
  if (!isNonEmptyString(raw.updated_by)) {
    return `areas[${index}].updated_by must be a non-empty string`;
  }
  if (!isFiniteNumber(raw.created_at)) return `areas[${index}].created_at must be a finite number`;
  if (!isFiniteNumber(raw.updated_at)) return `areas[${index}].updated_at must be a finite number`;
  return null;
}

function validateUserPlan(raw: unknown, index: number): string | null {
  if (!isPlainObject(raw)) return `user_task_plans[${index}] must be an object`;
  if (!isNonEmptyString(raw.user_id)) {
    return `user_task_plans[${index}].user_id must be a non-empty string`;
  }
  if (!isNonEmptyString(raw.task_id)) {
    return `user_task_plans[${index}].task_id must be a non-empty string`;
  }
  if (!isValidPlanningBucket(raw.planning)) {
    return `user_task_plans[${index}].planning is invalid`;
  }
  if (typeof raw.evening_intent !== 'boolean') {
    return `user_task_plans[${index}].evening_intent must be a boolean`;
  }
  if (!isNullableString(raw.today_order)) {
    return `user_task_plans[${index}].today_order must be string or null`;
  }
  if (!isFiniteNumber(raw.updated_at)) {
    return `user_task_plans[${index}].updated_at must be a finite number`;
  }
  return null;
}

function validateTag(raw: unknown, index: number): string | null {
  if (!isPlainObject(raw)) return `tags[${index}] must be an object`;
  if (!isNonEmptyString(raw.id)) return `tags[${index}].id must be a non-empty string`;
  if (typeof raw.name !== 'string') return `tags[${index}].name must be a string`;
  if (!isNullableString(raw.parent_id)) return `tags[${index}].parent_id must be string or null`;
  if (!isNullableNumber(raw.shortcut_slot)) {
    return `tags[${index}].shortcut_slot must be number or null`;
  }
  if (!isFiniteNumber(raw.created_at)) return `tags[${index}].created_at must be a finite number`;
  if (!isFiniteNumber(raw.updated_at)) return `tags[${index}].updated_at must be a finite number`;
  return null;
}

function validateHeading(raw: unknown, index: number): string | null {
  if (!isPlainObject(raw)) return `headings[${index}] must be an object`;
  if (!isNonEmptyString(raw.id)) return `headings[${index}].id must be a non-empty string`;
  if (!isNonEmptyString(raw.project_id)) {
    return `headings[${index}].project_id must be a non-empty string`;
  }
  if (typeof raw.title !== 'string') return `headings[${index}].title must be a string`;
  if (!isNullableNumber(raw.archived_at)) {
    return `headings[${index}].archived_at must be number or null`;
  }
  if (!isFiniteNumber(raw.created_at)) {
    return `headings[${index}].created_at must be a finite number`;
  }
  if (!isFiniteNumber(raw.updated_at)) {
    return `headings[${index}].updated_at must be a finite number`;
  }
  return null;
}

function validateChecklistItem(raw: unknown, index: number): string | null {
  if (!isPlainObject(raw)) return `checklist_items[${index}] must be an object`;
  if (!isNonEmptyString(raw.id)) return `checklist_items[${index}].id must be a non-empty string`;
  if (!isNonEmptyString(raw.task_id)) {
    return `checklist_items[${index}].task_id must be a non-empty string`;
  }
  if (typeof raw.text !== 'string') return `checklist_items[${index}].text must be a string`;
  if (typeof raw.completed !== 'boolean') {
    return `checklist_items[${index}].completed must be a boolean`;
  }
  if (!isFiniteNumber(raw.created_at)) {
    return `checklist_items[${index}].created_at must be a finite number`;
  }
  if (!isFiniteNumber(raw.updated_at)) {
    return `checklist_items[${index}].updated_at must be a finite number`;
  }
  return null;
}

function checkUniqueIds(
  items: ReadonlyArray<Record<string, unknown>>,
  label: string,
): string | null {
  const seen = new Set<string>();
  for (const item of items) {
    const id = String(item.id);
    if (seen.has(id)) {
      return `Duplicate id "${id}" found in ${label}`;
    }
    seen.add(id);
  }
  return null;
}

/**
 * Strictly validates an OpenDing JSON backup payload WITHOUT mutating IndexedDB
 * or WASM engine state. Returns either a normalized snapshot + preview counts or
 * an actionable error string.
 */
export function validateBackupJson(rawPayload: string): BackupValidationResult {
  if (typeof rawPayload !== 'string' || rawPayload.trim().length === 0) {
    return { ok: false, error: 'Backup file is empty.' };
  }

  let parsed: unknown;
  try {
    parsed = JSON.parse(rawPayload);
  } catch (err) {
    const detail = err instanceof Error ? err.message : 'Invalid JSON syntax';
    return { ok: false, error: `Invalid JSON syntax: ${detail}` };
  }

  if (!isPlainObject(parsed)) {
    return { ok: false, error: 'Backup root must be a JSON object.' };
  }

  // Support optional backup envelope `{ format: 'opending-backup', version: 1, snapshot: {...} }`
  let sourceObj: Record<string, unknown> = parsed;
  if ('snapshot' in parsed || 'format' in parsed || 'version' in parsed || 'schema_version' in parsed) {
    const version = parsed.version ?? parsed.schema_version;
    if (version !== undefined && version !== 1) {
      return {
        ok: false,
        error: `Unsupported backup version "${String(version)}" (expected version 1).`,
      };
    }
    if ('format' in parsed && parsed.format !== 'opending-backup') {
      return {
        ok: false,
        error: `Unsupported backup format "${String(parsed.format)}".`,
      };
    }
    if ('snapshot' in parsed) {
      if (!isPlainObject(parsed.snapshot)) {
        return { ok: false, error: 'Backup "snapshot" field must be an object.' };
      }
      sourceObj = parsed.snapshot;
    }
  }

  for (const key of REQUIRED_COLLECTION_KEYS) {
    if (!(key in sourceObj)) {
      return {
        ok: false,
        error: `Missing required backup collection "${key}".`,
      };
    }
    if (!Array.isArray(sourceObj[key])) {
      return {
        ok: false,
        error: `Backup collection "${key}" must be an array.`,
      };
    }
  }

  for (const key of OPTIONAL_COLLECTION_KEYS) {
    if (key in sourceObj && !Array.isArray(sourceObj[key])) {
      return {
        ok: false,
        error: `Backup collection "${key}" must be an array.`,
      };
    }
  }

  const rawTasks = sourceObj.tasks as unknown[];
  const rawProjects = sourceObj.projects as unknown[];
  const rawAreas = sourceObj.areas as unknown[];
  const rawPlans = sourceObj.user_task_plans as unknown[];
  const rawTags = (sourceObj.tags as unknown[] | undefined) ?? [];
  const rawHeadings = (sourceObj.headings as unknown[] | undefined) ?? [];
  const rawChecklist = (sourceObj.checklist_items as unknown[] | undefined) ?? [];
  const rawReminders = (sourceObj.reminders as unknown[] | undefined) ?? [];
  const rawRepeatTemplates = (sourceObj.repeat_templates as unknown[] | undefined) ?? [];
  const rawOrderEntries = (sourceObj.order_entries as unknown[] | undefined) ?? [];
  const rawExternalRefs = (sourceObj.external_refs as unknown[] | undefined) ?? [];
  const rawShareGrants = (sourceObj.share_grants as unknown[] | undefined) ?? [];

  for (let i = 0; i < rawTasks.length; i += 1) {
    const err = validateTask(rawTasks[i], i);
    if (err) return { ok: false, error: err };
  }
  for (let i = 0; i < rawProjects.length; i += 1) {
    const err = validateProject(rawProjects[i], i);
    if (err) return { ok: false, error: err };
  }
  for (let i = 0; i < rawAreas.length; i += 1) {
    const err = validateArea(rawAreas[i], i);
    if (err) return { ok: false, error: err };
  }
  for (let i = 0; i < rawPlans.length; i += 1) {
    const err = validateUserPlan(rawPlans[i], i);
    if (err) return { ok: false, error: err };
  }
  for (let i = 0; i < rawTags.length; i += 1) {
    const err = validateTag(rawTags[i], i);
    if (err) return { ok: false, error: err };
  }
  for (let i = 0; i < rawHeadings.length; i += 1) {
    const err = validateHeading(rawHeadings[i], i);
    if (err) return { ok: false, error: err };
  }
  for (let i = 0; i < rawChecklist.length; i += 1) {
    const err = validateChecklistItem(rawChecklist[i], i);
    if (err) return { ok: false, error: err };
  }

  for (const [label, arr] of [
    ['reminders', rawReminders],
    ['repeat_templates', rawRepeatTemplates],
    ['order_entries', rawOrderEntries],
    ['external_refs', rawExternalRefs],
    ['share_grants', rawShareGrants],
  ] as const) {
    for (let i = 0; i < arr.length; i += 1) {
      if (!isPlainObject(arr[i])) {
        return { ok: false, error: `${label}[${i}] must be an object` };
      }
    }
  }

  const dupTasks = checkUniqueIds(rawTasks as Array<Record<string, unknown>>, 'tasks');
  if (dupTasks) return { ok: false, error: dupTasks };
  const dupProjects = checkUniqueIds(rawProjects as Array<Record<string, unknown>>, 'projects');
  if (dupProjects) return { ok: false, error: dupProjects };
  const dupAreas = checkUniqueIds(rawAreas as Array<Record<string, unknown>>, 'areas');
  if (dupAreas) return { ok: false, error: dupAreas };
  const dupTags = checkUniqueIds(rawTags as Array<Record<string, unknown>>, 'tags');
  if (dupTags) return { ok: false, error: dupTags };

  const base = createEmptySnapshot();
  const snapshot: Snapshot = {
    tasks: rawTasks as Task[],
    user_task_plans: rawPlans as UserTaskPlan[],
    projects: rawProjects as Project[],
    areas: rawAreas as Area[],
    headings: rawHeadings as Array<Record<string, unknown>>,
    checklist_items: rawChecklist as Array<Record<string, unknown>>,
    tags: rawTags as Array<Record<string, unknown>>,
    reminders: rawReminders as Array<Record<string, unknown>>,
    repeat_templates: rawRepeatTemplates as Array<Record<string, unknown>>,
    order_entries: rawOrderEntries as OrderEntry[],
    external_refs: rawExternalRefs as Array<Record<string, unknown>>,
    share_grants: rawShareGrants as Array<Record<string, unknown>>,
  };

  // Keep empty defaults explicit if optional arrays were omitted
  for (const key of OPTIONAL_COLLECTION_KEYS) {
    if (!Array.isArray(snapshot[key])) {
      (snapshot as unknown as Record<string, unknown>)[key] = base[key];
    }
  }

  return {
    ok: true,
    snapshot,
    normalizedJson: JSON.stringify(snapshot, null, 2),
    counts: {
      tasks: snapshot.tasks.length,
      projects: snapshot.projects.length,
      areas: snapshot.areas.length,
      tags: snapshot.tags.length,
      headings: snapshot.headings.length,
      checklistItems: snapshot.checklist_items.length,
    },
  };
}
