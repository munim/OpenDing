import {
  createEmptySnapshot,
  type ActorType,
  type EngineClient,
  type OrderContext,
  type Snapshot,
} from '../engine/client';
import type { EnqueueOpInput } from './outbox';
import type { OpEnvelope, ResourceType, ServerOpRecord, SyncSnapshotResponse } from './types';

function generateUuid(): string {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return crypto.randomUUID();
  }
  return 'xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx'.replace(/[xy]/g, (c) => {
    const r = Math.floor(Math.random() * 16);
    const v = c === 'x' ? r : (r & 0x3) | 0x8;
    return v.toString(16);
  });
}

/**
 * Converts a server `GET /api/v1/sync/snapshot` response into the local engine `Snapshot`.
 */
export function serverSnapshotToCoreSnapshot(resp: SyncSnapshotResponse): Snapshot {
  const base = createEmptySnapshot();
  return {
    tasks: resp.entities?.tasks ?? base.tasks,
    user_task_plans: resp.user_task_plans ?? base.user_task_plans,
    projects: resp.entities?.projects ?? base.projects,
    areas: resp.entities?.areas ?? base.areas,
    headings: resp.entities?.headings ?? base.headings,
    checklist_items: resp.entities?.checklist_items ?? base.checklist_items,
    tags: resp.entities?.tags ?? base.tags,
    reminders: resp.entities?.reminders ?? base.reminders,
    repeat_templates: resp.entities?.repeat_templates ?? base.repeat_templates,
    order_entries: resp.order_entries ?? base.order_entries,
    external_refs: resp.entities?.external_refs ?? base.external_refs,
    share_grants: resp.shares ?? base.share_grants,
  };
}

function isOrderContextEvicted(
  context: OrderContext,
  revokedAreaId: string | null,
  evictedProjectIds: ReadonlySet<string>,
  evictedHeadingIds: ReadonlySet<string>,
  evictedTaskIds: ReadonlySet<string>,
): boolean {
  if (typeof context !== 'object' || context === null) return false;
  if ('area' in context && revokedAreaId !== null) {
    return context.area === revokedAreaId;
  }
  if ('project' in context) {
    return evictedProjectIds.has(context.project);
  }
  if ('heading' in context) {
    return evictedHeadingIds.has(context.heading);
  }
  if ('checklist' in context) {
    return evictedTaskIds.has(context.checklist);
  }
  return false;
}

function isShareGrantEvicted(
  grant: Record<string, unknown>,
  revokedAreaId: string | null,
  evictedProjectIds: ReadonlySet<string>,
): boolean {
  const scope = grant.scope;
  if (scope && typeof scope === 'object') {
    const scopeObj = scope as Record<string, unknown>;
    if (revokedAreaId !== null && scopeObj.area === revokedAreaId) return true;
    if (typeof scopeObj.project === 'string' && evictedProjectIds.has(scopeObj.project)) return true;
  }
  if (revokedAreaId !== null && grant.resource_type === 'area' && grant.resource_id === revokedAreaId) {
    return true;
  }
  if (
    grant.resource_type === 'project' &&
    typeof grant.resource_id === 'string' &&
    evictedProjectIds.has(grant.resource_id)
  ) {
    return true;
  }
  return false;
}

export interface EvictRevokedScopeResult {
  snapshot: Snapshot;
  evictedAreaIds: string[];
  evictedProjectIds: string[];
  evictedHeadingIds: string[];
  evictedTaskIds: string[];
}

/**
 * Evicts a revoked shared `area` or `project` and all of its child projects,
 * headings, tasks, personal task plans, checklist items, reminders, external refs,
 * order entries, and share grants from a local snapshot.
 */
export function evictRevokedScope(
  snapshot: Snapshot,
  resourceType: ResourceType,
  resourceId: string,
): EvictRevokedScopeResult {
  const revokedAreaId = resourceType === 'area' ? resourceId : null;
  const evictedAreaIds = revokedAreaId ? [revokedAreaId] : [];

  const evictedProjectSet = new Set<string>();
  if (resourceType === 'project') {
    evictedProjectSet.add(resourceId);
  } else {
    for (const project of snapshot.projects) {
      if (project.area_id === resourceId) {
        evictedProjectSet.add(project.id);
      }
    }
  }

  const evictedHeadingSet = new Set<string>();
  for (const heading of snapshot.headings) {
    const projectId = typeof heading.project_id === 'string' ? heading.project_id : null;
    const headingId = typeof heading.id === 'string' ? heading.id : null;
    if (projectId && evictedProjectSet.has(projectId) && headingId) {
      evictedHeadingSet.add(headingId);
    }
  }

  const evictedTaskSet = new Set<string>();
  for (const task of snapshot.tasks) {
    if (!task.parent) continue;
    if ('area' in task.parent && revokedAreaId !== null && task.parent.area === revokedAreaId) {
      evictedTaskSet.add(task.id);
    } else if ('project' in task.parent && evictedProjectSet.has(task.parent.project.project_id)) {
      evictedTaskSet.add(task.id);
    }
  }

  const nextSnapshot: Snapshot = {
    areas:
      revokedAreaId === null
        ? [...snapshot.areas]
        : snapshot.areas.filter((a) => a.id !== revokedAreaId),
    projects: snapshot.projects.filter((p) => !evictedProjectSet.has(p.id)),
    headings: snapshot.headings.filter((h) => {
      const id = typeof h.id === 'string' ? h.id : '';
      const pid = typeof h.project_id === 'string' ? h.project_id : '';
      return !evictedHeadingSet.has(id) && !evictedProjectSet.has(pid);
    }),
    tasks: snapshot.tasks.filter((t) => !evictedTaskSet.has(t.id)),
    user_task_plans: snapshot.user_task_plans.filter((p) => !evictedTaskSet.has(p.task_id)),
    checklist_items: snapshot.checklist_items.filter((item) => {
      const taskId = typeof item.task_id === 'string' ? item.task_id : '';
      return !evictedTaskSet.has(taskId);
    }),
    reminders: snapshot.reminders.filter((rem) => {
      const taskId = typeof rem.task_id === 'string' ? rem.task_id : '';
      return !evictedTaskSet.has(taskId);
    }),
    external_refs: snapshot.external_refs.filter((ref) => {
      const taskId = typeof ref.task_id === 'string' ? ref.task_id : '';
      return !evictedTaskSet.has(taskId);
    }),
    tags: [...snapshot.tags],
    repeat_templates: [...snapshot.repeat_templates],
    order_entries: snapshot.order_entries.filter((entry) => {
      if (
        isOrderContextEvicted(
          entry.context,
          revokedAreaId,
          evictedProjectSet,
          evictedHeadingSet,
          evictedTaskSet,
        )
      ) {
        return false;
      }
      if (
        evictedTaskSet.has(entry.item_id) ||
        evictedProjectSet.has(entry.item_id) ||
        evictedHeadingSet.has(entry.item_id) ||
        (revokedAreaId !== null && entry.item_id === revokedAreaId)
      ) {
        return false;
      }
      return true;
    }),
    share_grants: snapshot.share_grants.filter(
      (g) => !isShareGrantEvicted(g, revokedAreaId, evictedProjectSet),
    ),
  };

  return {
    snapshot: nextSnapshot,
    evictedAreaIds,
    evictedProjectIds: Array.from(evictedProjectSet),
    evictedHeadingIds: Array.from(evictedHeadingSet),
    evictedTaskIds: Array.from(evictedTaskSet),
  };
}

/**
 * Converts a local-only snapshot into idempotent `OpEnvelope` inputs so local
 * tasks/projects/areas/plans can be cleanly merged into a newly signed-in account.
 */
export function buildMergeEnvelopesFromSnapshot(
  snapshot: Snapshot,
  actorId: string,
  actorType: ActorType = 'human',
  nowMs: number = Date.now(),
): EnqueueOpInput[] {
  const ops: EnqueueOpInput[] = [];
  let ts = nowMs;
  const nextTs = () => {
    ts += 1;
    return ts;
  };

  for (const area of snapshot.areas) {
    ops.push({
      op_id: generateUuid(),
      actor_id: actorId,
      actor_type: actorType,
      timestamp_ms: area.created_at || nextTs(),
      action: {
        type: 'create_area',
        area_id: area.id,
        name: area.name,
        tag_ids: [...area.tag_ids],
      },
    });
  }

  for (const project of snapshot.projects) {
    ops.push({
      op_id: generateUuid(),
      actor_id: actorId,
      actor_type: actorType,
      timestamp_ms: project.created_at || nextTs(),
      action: {
        type: 'create_project',
        project_id: project.id,
        title: project.title,
        notes: project.notes,
        area_id: project.area_id,
        planning: project.planning,
        deadline: project.deadline,
        tag_ids: [...project.tag_ids],
      },
    });
    if (project.lifecycle.status === 'completed') {
      ops.push({
        op_id: generateUuid(),
        actor_id: actorId,
        actor_type: actorType,
        timestamp_ms: project.lifecycle.at || nextTs(),
        action: {
          type: 'complete_project',
          project_id: project.id,
        },
      });
    }
  }

  for (const rawTag of snapshot.tags) {
    if (typeof rawTag.id === 'string' && typeof rawTag.name === 'string') {
      ops.push({
        op_id: generateUuid(),
        actor_id: actorId,
        actor_type: actorType,
        timestamp_ms: nextTs(),
        action: {
          type: 'upsert_tag',
          tag_id: rawTag.id,
          name: rawTag.name,
          parent_id: typeof rawTag.parent_id === 'string' ? rawTag.parent_id : null,
          shortcut_slot: typeof rawTag.shortcut_slot === 'number' ? rawTag.shortcut_slot : null,
        },
      });
    }
  }

  for (const task of snapshot.tasks) {
    ops.push({
      op_id: generateUuid(),
      actor_id: actorId,
      actor_type: actorType,
      timestamp_ms: task.created_at || nextTs(),
      action: {
        type: 'create_task',
        task_id: task.id,
        title: task.title,
        notes: task.notes,
        processing: task.processing,
        parent: task.parent,
        deadline: task.deadline,
        effort_minutes: task.effort_minutes,
        assignee_id: task.assignee_id,
        source_url: task.source_url,
        tag_ids: [...task.tag_ids],
      },
    });

    if (task.lifecycle.status === 'completed') {
      ops.push({
        op_id: generateUuid(),
        actor_id: actorId,
        actor_type: actorType,
        timestamp_ms: task.lifecycle.at || nextTs(),
        action: {
          type: 'complete_task',
          task_id: task.id,
          completed_by: actorId,
        },
      });
    } else if (task.lifecycle.status === 'canceled') {
      ops.push({
        op_id: generateUuid(),
        actor_id: actorId,
        actor_type: actorType,
        timestamp_ms: task.lifecycle.at || nextTs(),
        action: {
          type: 'cancel_task',
          task_id: task.id,
        },
      });
    }

    if (task.logged_at !== null) {
      ops.push({
        op_id: generateUuid(),
        actor_id: actorId,
        actor_type: actorType,
        timestamp_ms: task.logged_at || nextTs(),
        action: {
          type: 'log_completed',
          task_ids: [task.id],
          project_ids: [],
        },
      });
    }

    if (task.trashed_at !== null) {
      ops.push({
        op_id: generateUuid(),
        actor_id: actorId,
        actor_type: actorType,
        timestamp_ms: task.trashed_at || nextTs(),
        action: {
          type: 'trash_task',
          task_id: task.id,
        },
      });
    }
  }

  for (const plan of snapshot.user_task_plans) {
    ops.push({
      op_id: generateUuid(),
      actor_id: actorId,
      actor_type: actorType,
      timestamp_ms: plan.updated_at || nextTs(),
      action: {
        type: 'assign_personal_plan',
        user_id: actorId,
        task_id: plan.task_id,
        planning: plan.planning,
        evening_intent: plan.evening_intent,
        today_order: plan.today_order !== null ? { set: plan.today_order } : 'clear',
      },
    });
  }

  for (const order of snapshot.order_entries) {
    const context: OrderContext =
      typeof order.context === 'object' &&
      order.context !== null &&
      'personal_today' in order.context
        ? { personal_today: actorId }
        : order.context;
    ops.push({
      op_id: generateUuid(),
      actor_id: actorId,
      actor_type: actorType,
      timestamp_ms: order.updated_at || nextTs(),
      action: {
        type: 'reorder_item',
        context,
        item_id: order.item_id,
        position: order.position,
      },
    });
  }

  return ops;
}

function isIgnorableReplayError(err: unknown): boolean {
  const message = (err instanceof Error ? err.message : String(err)).toLowerCase();
  const name = err instanceof Error ? err.name.toLowerCase() : '';
  return (
    name.includes('constraint') ||
    message.includes('duplicate') ||
    message.includes('already exists') ||
    message.includes('already completed') ||
    message.includes('already trashed') ||
    message.includes('key already exists')
  );
}

/**
 * Applies server-sequenced remote operations to the underlying `EngineClient`,
 * skipping any `op_id` already applied locally.
 */
export async function applyRemoteOpsToEngine(
  rawEngine: EngineClient,
  ops: readonly ServerOpRecord[],
  appliedOpIds: Set<string>,
): Promise<{ appliedCount: number; needsResync: boolean }> {
  const ordered = [...ops].sort((a, b) => a.server_seq - b.server_seq);
  let appliedCount = 0;
  let needsResync = false;

  for (const record of ordered) {
    const env = record.envelope;
    if (appliedOpIds.has(env.op_id)) {
      continue;
    }

    try {
      await rawEngine.dispatch(env.action, {
        opId: env.op_id,
        actorId: env.actor_id,
        actorType: env.actor_type,
        timestampMs: env.timestamp_ms,
        capabilities: { allow_permanent_purge: true },
      });
      appliedOpIds.add(env.op_id);
      appliedCount += 1;
    } catch (err) {
      if (isIgnorableReplayError(err)) {
        appliedOpIds.add(env.op_id);
        continue;
      }
      // Local state diverged (e.g., missing parent entity); request clean snapshot resync.
      needsResync = true;
      break;
    }
  }

  return { appliedCount, needsResync };
}

/**
 * Replaces the local engine snapshot with an authoritative server snapshot and
 * cleanly replays all pending unpushed `op_outbox` operations on top without
 * colliding with IndexedDB `op_log` unique `op_id` constraints.
 */
export async function reconcileSnapshotWithOutbox(
  rawEngine: EngineClient,
  serverSnapshot: SyncSnapshotResponse,
  pendingOutbox: readonly OpEnvelope[],
  appliedOpIds: Set<string>,
): Promise<void> {
  const coreSnapshot = serverSnapshotToCoreSnapshot(serverSnapshot);
  await rawEngine.importJson(JSON.stringify(coreSnapshot));

  const orderedOutbox = [...pendingOutbox].sort((a, b) => a.client_seq - b.client_seq);
  for (const env of orderedOutbox) {
    try {
      await rawEngine.dispatch(env.action, {
        // Fresh replay opId avoids colliding with local op_log while op_outbox preserves original op_id.
        opId: generateUuid(),
        actorId: env.actor_id,
        actorType: env.actor_type,
        timestampMs: env.timestamp_ms,
        capabilities: { allow_permanent_purge: true },
      });
      appliedOpIds.add(env.op_id);
    } catch (err) {
      if (isIgnorableReplayError(err)) {
        appliedOpIds.add(env.op_id);
        continue;
      }
      // Skip non-applicable local op during replay; server push will return authoritative ACK/rejection.
    }
  }
}

const NON_TEXT_INPUT_TYPES = new Set([
  'button',
  'checkbox',
  'color',
  'file',
  'hidden',
  'image',
  'radio',
  'range',
  'reset',
  'submit',
]);

/**
 * Focus/keystroke preservation check: returns `true` when the user is actively
 * typing inside a text `<input>`, `<textarea>`, or `[contenteditable]` element.
 */
export function isActivelyTyping(doc?: Document | null): boolean {
  const targetDoc = doc !== undefined ? doc : typeof document !== 'undefined' ? document : null;
  if (!targetDoc) return false;

  const active = targetDoc.activeElement as HTMLElement | null;
  if (!active || active === targetDoc.body || active === targetDoc.documentElement) {
    return false;
  }

  const tag = active.tagName?.toUpperCase();
  if (tag === 'TEXTAREA') {
    return !(active as HTMLTextAreaElement).disabled && !(active as HTMLTextAreaElement).readOnly;
  }

  if (tag === 'INPUT') {
    const input = active as HTMLInputElement;
    if (input.disabled || input.readOnly) return false;
    const inputType = (input.type || 'text').toLowerCase();
    return !NON_TEXT_INPUT_TYPES.has(inputType);
  }

  if (active.isContentEditable) {
    return true;
  }

  const contentEditableAttr = active.getAttribute?.('contenteditable');
  if (contentEditableAttr !== null && contentEditableAttr !== undefined) {
    return contentEditableAttr === '' || contentEditableAttr.toLowerCase() === 'true';
  }

  return false;
}
