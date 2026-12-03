import type {
  EntityDeltas,
  EntityKey,
  EntityRecord,
  HeadingTrashLinkRecord,
  OrderContext,
  OrderEntry,
  Snapshot,
  UserPlanKey,
  UserTaskPlan,
} from '../engine/client';

// A plain, non-reactive index. Project only when an array consumer needs it.
class IndexedCollection<T, P> {
  readonly #rows = new Map<string, T>();
  #projection: P | undefined;

  constructor(private readonly projectRows: (rows: Iterable<T>) => P) {}

  get(key: string): T | undefined {
    return this.#rows.get(key);
  }

  set(key: string, value: T): void {
    this.#rows.set(key, value);
    this.#projection = undefined;
  }

  delete(key: string): void {
    if (this.#rows.delete(key)) this.#projection = undefined;
  }

  values(): Iterable<T> {
    return this.#rows.values();
  }

  project(): P {
    return (this.#projection ??= this.projectRows(this.values()));
  }
}

const entityFields = {
  task: 'tasks',
  project: 'projects',
  area: 'areas',
  heading: 'headings',
  checklist_item: 'checklist_items',
  tag: 'tags',
  reminder: 'reminders',
  repeat_template: 'repeat_templates',
  external_ref: 'external_refs',
  share_grant: 'share_grants',
} as const satisfies Record<string, keyof Snapshot>;

type EntityKind = keyof typeof entityFields;
type EntityField = (typeof entityFields)[EntityKind];
type HeadingTrashLinks = NonNullable<Snapshot['heading_trash_links']>;

export type IndexedSnapshot = {
  readonly [K in EntityField]: IndexedCollection<Snapshot[K][number], Snapshot[K]>;
} & {
  readonly user_task_plans: IndexedCollection<UserTaskPlan, UserTaskPlan[]>;
  readonly order_entries: IndexedCollection<OrderEntry[], OrderEntry[]>;
  readonly heading_trash_links: IndexedCollection<HeadingTrashLinkRecord, HeadingTrashLinks>;
};

function isEntityKind(kind: string): kind is EntityKind {
  return Object.hasOwn(entityFields, kind);
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function isString(value: unknown): value is string {
  return typeof value === 'string';
}

function isListOf(value: unknown, isValid: (entry: unknown) => boolean): boolean {
  if (!Array.isArray(value)) return false;
  for (const entry of value) if (!isValid(entry)) return false;
  return true;
}

function hasEntityKey(value: unknown): value is EntityKey & Record<string, unknown> {
  return isRecord(value) && isString(value.kind) && isString(value.id) &&
    (value.kind === 'heading_trash_link' || isEntityKind(value.kind));
}

function hasUserPlanKey(value: unknown): boolean {
  return isRecord(value) && isString(value.user_id) && isString(value.task_id);
}

function indexRows<T>(rows: readonly T[], keyOf: (row: T) => string): IndexedCollection<T, T[]> {
  const index = new IndexedCollection<T, T[]>(Array.from);
  for (const row of rows) index.set(keyOf(row), row);
  return index;
}

function entityId(row: { id: string } | EntityRecord['data']): string {
  return String(row.id);
}

export function userPlanKey({ user_id, task_id }: UserPlanKey): string {
  return `${user_id.length}:${user_id}${task_id}`;
}

// Match the primary keys used by IndexedDB and the WASM order delta producer.
function shareGrantId(grant: EntityRecord['data']): string {
  return `${JSON.stringify(grant.scope ?? '')}:${String(grant.user_id ?? '')}`;
}

export function orderContextKey(context: OrderContext): string {
  if (typeof context === 'string') return context;
  if ('area' in context) return `area:${context.area}`;
  if ('project' in context) return `project:${context.project}`;
  if ('heading' in context) return `heading:${context.heading}`;
  if ('checklist' in context) return `checklist:${context.checklist}`;
  return `personal_today:${context.personal_today}`;
}

function putHeadingLink(
  index: IndexedSnapshot['heading_trash_links'],
  key: string,
  headingId: string,
  rawTaskIds: unknown,
): void {
  const taskIds = Array.isArray(rawTaskIds)
    ? rawTaskIds.filter((id): id is string => typeof id === 'string' && id.length > 0)
    : [];
  if (headingId && taskIds.length > 0) index.set(key, { heading_id: headingId, task_ids: taskIds });
  else index.delete(key);
}

/** Hydrate once on a full snapshot replacement. Inputs and projected rows are read-only to callers. */
export function createIndexedSnapshot(snapshot: Snapshot): IndexedSnapshot {
  const orderEntries = new IndexedCollection<OrderEntry[], OrderEntry[]>((groups) =>
    Array.from(groups).flat(),
  );
  for (const entry of snapshot.order_entries) {
    const key = orderContextKey(entry.context);
    const group = orderEntries.get(key);
    if (group) group.push(entry);
    else orderEntries.set(key, [entry]);
  }

  const headingTrashLinks = new IndexedCollection<HeadingTrashLinkRecord, HeadingTrashLinks>(
    (links) => Object.fromEntries(Array.from(links, (link) => [link.heading_id, link.task_ids])),
  );
  for (const [headingId, taskIds] of Object.entries(snapshot.heading_trash_links ?? {})) {
    putHeadingLink(headingTrashLinks, headingId, headingId, taskIds);
  }

  return {
    tasks: indexRows(snapshot.tasks, entityId),
    user_task_plans: indexRows(snapshot.user_task_plans, userPlanKey),
    projects: indexRows(snapshot.projects, entityId),
    areas: indexRows(snapshot.areas, entityId),
    headings: indexRows(snapshot.headings, entityId),
    checklist_items: indexRows(snapshot.checklist_items, entityId),
    tags: indexRows(snapshot.tags, entityId),
    reminders: indexRows(snapshot.reminders, entityId),
    repeat_templates: indexRows(snapshot.repeat_templates, entityId),
    order_entries: orderEntries,
    external_refs: indexRows(snapshot.external_refs, entityId),
    share_grants: indexRows(snapshot.share_grants, shareGrantId),
    heading_trash_links: headingTrashLinks,
  };
}

function putEntity(state: IndexedSnapshot, field: EntityField, id: string, data: EntityRecord['data']): void {
  // IndexedDB also trusts the wire kind to identify the shape of the record.
  switch (field) {
    case 'tasks':
      state.tasks.set(id, data as unknown as Snapshot['tasks'][number]);
      break;
    case 'projects':
      state.projects.set(id, data as unknown as Snapshot['projects'][number]);
      break;
    case 'areas':
      state.areas.set(id, data as unknown as Snapshot['areas'][number]);
      break;
    default:
      state[field].set(id, data);
  }
}

/**
 * Patch the caller-owned index in O(Δ), without projecting arrays or running engine queries.
 * Like IndexedDB, last upsert wins, then deletes win within each pair of delta lists.
 * Missing, unsupported, or malformed deltas return false without writes so the caller can rehydrate.
 */
export function applyEntityDeltas(
  state: IndexedSnapshot,
  deltas?: EntityDeltas & { version?: number },
  beforeWrite?: (deltas: EntityDeltas) => void,
): boolean {
  // The current wire format is unversioned. Treat it as v1; future versions need a full refresh.
  if (!isRecord(deltas) || (deltas.version !== undefined && deltas.version !== 1)) return false;
  // Check list/record shapes and index keys before mutating any collection. Payloads are engine-owned.
  if (
    !isListOf(deltas.upserted_entities, (entity) => hasEntityKey(entity) && isRecord(entity.data)) ||
    !isListOf(deltas.deleted_entities, hasEntityKey) ||
    !isListOf(deltas.upserted_user_plans, hasUserPlanKey) ||
    !isListOf(deltas.deleted_user_plans, hasUserPlanKey) ||
    !isListOf(deltas.upserted_orders, (order) =>
      isRecord(order) && isString(order.context_key) && Array.isArray(order.entries)) ||
    !isListOf(deltas.deleted_order_keys, isString) ||
    (deltas.upserted_heading_trash_links !== undefined &&
      !isListOf(deltas.upserted_heading_trash_links, (link) =>
        isRecord(link) && isString(link.heading_id) && Array.isArray(link.task_ids))) ||
    (deltas.deleted_heading_trash_link_ids !== undefined &&
      !isListOf(deltas.deleted_heading_trash_link_ids, isString))
  ) return false;

  // Other indexes can capture the old rows after validation, without a full projection.
  beforeWrite?.(deltas);
  for (const { kind, id, data } of deltas.upserted_entities) {
    if (kind === 'heading_trash_link') {
      const headingId = typeof data.heading_id === 'string' && data.heading_id ? data.heading_id : id;
      putHeadingLink(state.heading_trash_links, id, headingId, data.task_ids);
    } else if (isEntityKind(kind)) {
      putEntity(state, entityFields[kind], id, data);
    }
  }
  for (const { kind, id } of deltas.deleted_entities) {
    if (kind === 'heading_trash_link') state.heading_trash_links.delete(id);
    else if (isEntityKind(kind)) state[entityFields[kind]].delete(id);
  }

  for (const plan of deltas.upserted_user_plans) state.user_task_plans.set(userPlanKey(plan), plan);
  for (const key of deltas.deleted_user_plans) state.user_task_plans.delete(userPlanKey(key));

  // Each upsert replaces the whole context. Keys and positions are supplied by the engine.
  for (const { context_key, entries } of deltas.upserted_orders) state.order_entries.set(context_key, entries);
  for (const key of deltas.deleted_order_keys) state.order_entries.delete(key);

  // Dedicated link operations run after generic entity writes, as in IndexedDB.
  for (const link of deltas.upserted_heading_trash_links ?? []) {
    putHeadingLink(state.heading_trash_links, link.heading_id, link.heading_id, link.task_ids);
  }
  for (const id of deltas.deleted_heading_trash_link_ids ?? []) state.heading_trash_links.delete(id);
  return true;
}

/**
 * Snapshot-shaped view projection; individual collections can also be projected on demand.
 * Arrays retain index insertion order (order entries are grouped by context), not engine sort order.
 * Treat the cached arrays and records as read-only.
 */
export function projectSnapshot(state: IndexedSnapshot): Snapshot {
  return {
    tasks: state.tasks.project(),
    user_task_plans: state.user_task_plans.project(),
    projects: state.projects.project(),
    areas: state.areas.project(),
    headings: state.headings.project(),
    checklist_items: state.checklist_items.project(),
    tags: state.tags.project(),
    reminders: state.reminders.project(),
    repeat_templates: state.repeat_templates.project(),
    order_entries: state.order_entries.project(),
    external_refs: state.external_refs.project(),
    share_grants: state.share_grants.project(),
    heading_trash_links: state.heading_trash_links.project(),
  };
}
