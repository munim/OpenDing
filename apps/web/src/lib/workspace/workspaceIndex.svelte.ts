import { SvelteMap, SvelteSet } from 'svelte/reactivity';
import { extractChecklistItems, sortChecklistItems, type ChecklistItemEntity } from '../../features/checklists/model';
import { extractReminders, type ReminderEntity } from '../../features/task-editor/model';
import {
  extractHeadings, extractRepeatTemplates, extractTags, getTaskHeadingId, getTaskProjectId,
  isTaskInArchivedHeading, isTaskOpen,
} from '../../features/views/model';
import type { EntityDeltas, OrderEntry, Snapshot, Task, UserTaskPlan } from '../engine/client';
import { applyEntityDeltas, createIndexedSnapshot, userPlanKey } from './deltaPatch';

function taskOrder(a: Task, b: Task): number {
  return a.created_at - b.created_at || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0);
}

class Bucket<T, V> {
  // eslint-disable-next-line svelte/prefer-svelte-reactivity -- Only the whole bucket projection subscribes.
  readonly #rows = new Map<string, T>();
  #version = $state(0);
  readonly value = $derived.by(() => {
    void this.#version;
    return this.project(this.#rows.values());
  });

  constructor(private readonly project: (rows: Iterable<T>) => V) {}

  get size() { return this.#rows.size; }

  set(id: string, row: T) {
    this.#rows.set(id, row);
    this.#version += 1;
  }

  delete(id: string) {
    if (this.#rows.delete(id)) this.#version += 1;
  }
}

/** Each bucket is written by row key and projected only when that bucket is read. */
class Groups<T, V> implements ReadonlyMap<string, V> {
  readonly #buckets = new SvelteMap<string, Bucket<T, V>>();

  constructor(private readonly project: (group: string, rows: Iterable<T>) => V) {}

  update(id: string, from: string | null, to: string | null, row?: T): void {
    if (from !== null && from !== to) {
      const bucket = this.#buckets.get(from);
      bucket?.delete(id);
      if (bucket?.size === 0) this.#buckets.delete(from);
    }
    if (to === null || row === undefined) return;
    let bucket = this.#buckets.get(to);
    if (!bucket) {
      bucket = new Bucket((rows) => this.project(to, rows));
      this.#buckets.set(to, bucket);
    }
    bucket.set(id, row);
  }

  get size() { return this.#buckets.size; }
  has(key: string) { return this.#buckets.has(key); }
  get(key: string) { return this.#buckets.get(key)?.value; }
  keys() { return this.#buckets.keys(); }
  *entries(): MapIterator<[string, V]> {
    for (const [key, bucket] of this.#buckets) yield [key, bucket.value];
  }
  *values(): MapIterator<V> {
    for (const bucket of this.#buckets.values()) yield bucket.value;
  }
  [Symbol.iterator]() { return this.entries(); }
  forEach(fn: (value: V, key: string, map: ReadonlyMap<string, V>) => void, thisArg?: unknown) {
    for (const [key, value] of this) fn.call(thisArg, value, key, this);
  }
}

/** Preserve the Record interface used by row consumers without enumerating other groups. */
function recordView<T>(map: ReadonlyMap<string, T>): Readonly<Record<string, T>> {
  return new Proxy(Object.create(null) as Record<string, T>, {
    get: (_, key) => typeof key === 'string' ? map.get(key) : undefined,
    has: (_, key) => typeof key === 'string' && map.has(key),
    ownKeys: () => [...map.keys()],
    getOwnPropertyDescriptor: (_, key) => typeof key === 'string' && map.has(key)
      ? { configurable: true, enumerable: true, value: map.get(key) } : undefined,
  });
}

function last<T>(rows: Iterable<T>): T {
  let value!: T;
  for (const row of rows) value = row;
  return value;
}

function adjust(counts: Map<string, number>, key: string, change: number): void {
  if (!change) return;
  const next = (counts.get(key) ?? 0) + change;
  if (next === 0) counts.delete(key);
  else counts.set(key, next);
}

// Capture only old rows for keys about to change. Read the final rows after the patch
// so duplicate upserts, and deletes that win over upserts, are handled once.
function touchedRows<T>(source: { get(key: string): T | undefined }, ids?: Iterable<string>) {
  const old = Array.from(ids ?? [], (id) => [id, source.get(id)] as const);
  return function* () {
    for (const [id, before] of old) {
      const after = source.get(id);
      if (before !== after) yield { id, before, after };
    }
  };
}

const noPlans: ReadonlyMap<string, UserTaskPlan> = new Map();

export class WorkspaceIndex {
  readonly #rows;
  #version = $state(0);
  readonly #archivedHeadingIds = new SvelteSet<string>();
  readonly #tasksByProject = new Groups<Task, Task[]>((_, rows) => Array.from(rows).sort(taskOrder));
  readonly #openCountByProject = new SvelteMap<string, number>();
  // Count open tasks by heading and project regardless of archive state. An archive
  // flip changes the project totals without walking the heading's task rows.
  // eslint-disable-next-line svelte/prefer-svelte-reactivity -- Private aggregates, never read by views.
  readonly #openByHeading = new Map<string, Map<string, number>>();
  readonly #tagCountById = new SvelteMap<string, number>();
  readonly #checklistOrders = new SvelteMap<string, OrderEntry[]>();
  readonly #checklists = new Groups<ChecklistItemEntity, ChecklistItemEntity[]>((id, rows) =>
    sortChecklistItems(id, Array.from(rows), this.#checklistOrders.get(id)),
  );
  readonly #reminders = new Groups<ReminderEntity, ReminderEntity>((_, rows) => last(rows));
  readonly #plansByUser = new SvelteMap<string, SvelteMap<string, UserTaskPlan>>();
  readonly #unscopedPlans = new Groups<UserTaskPlan, UserTaskPlan>((_, rows) => last(rows));
  readonly #projectsById = new SvelteMap<string, Snapshot['projects'][number]>();
  readonly #areasById = new SvelteMap<string, Snapshot['areas'][number]>();

  // A version invalidates the raw collection reads; keyed projections retain their
  // identity for untouched collections, and individual arrays are built on demand.
  readonly #tasks = $derived.by(() => this.#project(this.#rows.tasks));
  readonly #allTasks = $derived([...this.#tasks].sort(taskOrder));
  readonly #activeTasks = $derived(this.#allTasks.filter((row) => !isTaskInArchivedHeading(row, this.#archivedHeadingIds)));
  readonly #headings = $derived.by(() => this.#project(this.#rows.headings));
  readonly #allHeadings = $derived(extractHeadings(this.#headings));
  readonly #tags = $derived.by(() => this.#project(this.#rows.tags));
  readonly #allTags = $derived(extractTags(this.#tags));
  readonly #items = $derived.by(() => this.#project(this.#rows.checklist_items));
  readonly #allChecklistItems = $derived(extractChecklistItems(this.#items));
  readonly #reminderRows = $derived.by(() => this.#project(this.#rows.reminders));
  readonly #allReminders = $derived(extractReminders(this.#reminderRows));
  readonly #repeatTemplates = $derived.by(() => this.#project(this.#rows.repeat_templates));
  readonly #allRepeatTemplates = $derived(extractRepeatTemplates(this.#repeatTemplates));
  readonly snapshot = this.#createView();

  #project<T>(collection: { project(): T }): T {
    void this.#version;
    return collection.project();
  }

  #createView() {
    // eslint-disable-next-line @typescript-eslint/no-this-alias -- The facade's getter receiver is not the index.
    const index = this;
    return {
      get allTasks() { return index.#allTasks; },
      get activeAllTasks() { return index.#activeTasks; },
      get allPlans() { return index.#project(index.#rows.user_task_plans); },
      get allProjects() { return index.#project(index.#rows.projects); },
      get allAreas() { return index.#project(index.#rows.areas); },
      get allTags() { return index.#allTags; },
      get allHeadings() { return index.#allHeadings; },
      get allChecklistItems() { return index.#allChecklistItems; },
      get allOrderEntries() { return index.#project(index.#rows.order_entries); },
      get allReminders() { return index.#allReminders; },
      get allRepeatTemplates() { return index.#allRepeatTemplates; },
      archivedHeadingIds: this.#archivedHeadingIds as ReadonlySet<string>,
      projectById: recordView(this.#projectsById),
      areaById: recordView(this.#areasById),
      checklistByTask: recordView(this.#checklists),
      reminderByTask: this.#reminders as ReadonlyMap<string, ReminderEntity>,
      tasksByProject: this.#tasksByProject as ReadonlyMap<string, readonly Task[]>,
      openCountByProject: this.#openCountByProject as ReadonlyMap<string, number>,
      tagCountById: this.#tagCountById as ReadonlyMap<string, number>,
    };
  }

  constructor(full: Snapshot) {
    this.#rows = createIndexedSnapshot(full);
    for (const heading of extractHeadings(full.headings)) {
      if (heading.archived_at !== null) this.#archivedHeadingIds.add(heading.id);
    }
    for (const row of full.tasks) this.#taskChanged(row.id, undefined, row);
    for (const project of full.projects) this.#projectsById.set(project.id, project);
    for (const area of full.areas) this.#areasById.set(area.id, area);
    for (const item of extractChecklistItems(full.checklist_items)) this.#checklists.update(item.id, null, item.task_id, item);
    for (const reminder of extractReminders(full.reminders)) this.#setReminder(reminder.id, undefined, reminder);
    for (const plan of full.user_task_plans) this.#planChanged(userPlanKey(plan), undefined, plan);
    for (const orders of this.#rows.order_entries.values()) {
      const context = orders[0]?.context;
      if (context && typeof context === 'object' && 'checklist' in context) {
        this.#checklistOrders.set(context.checklist, orders);
      }
    }
  }

  plansFor(userId: string): ReadonlyMap<string, UserTaskPlan> {
    return userId ? this.#plansByUser.get(userId) ?? noPlans : this.#unscopedPlans;
  }

  apply(deltas?: EntityDeltas): boolean {
    let finish!: () => void;
    if (!applyEntityDeltas(this.#rows, deltas, (valid) => { finish = this.#captureChanges(valid); })) return false;
    finish();
    this.#version += 1;
    return true;
  }

  #captureChanges(deltas: EntityDeltas): () => void {
    /* eslint-disable svelte/prefer-svelte-reactivity -- Temporary keys, not view state. */
    const keys = new Map<string, Set<string>>();
    for (const changes of [deltas.upserted_entities, deltas.deleted_entities]) {
      for (const { kind, id } of changes) {
        const ids = keys.get(kind);
        if (ids) ids.add(id);
        else keys.set(kind, new Set([id]));
      }
    }
    /* eslint-enable svelte/prefer-svelte-reactivity */
    const rows = this.#rows;
    const tasks = touchedRows(rows.tasks, keys.get('task'));
    const projects = touchedRows(rows.projects, keys.get('project'));
    const areas = touchedRows(rows.areas, keys.get('area'));
    const headings = touchedRows(rows.headings, keys.get('heading'));
    const checklistItems = touchedRows(rows.checklist_items, keys.get('checklist_item'));
    const reminders = touchedRows(rows.reminders, keys.get('reminder'));
    /* eslint-disable svelte/prefer-svelte-reactivity -- Temporary keys, not view state. */
    const plans = touchedRows(rows.user_task_plans, new Set([
      ...deltas.upserted_user_plans.map(userPlanKey), ...deltas.deleted_user_plans.map(userPlanKey),
    ]));
    const orderKeys = new Set([...deltas.upserted_orders.map((row) => row.context_key), ...deltas.deleted_order_keys]);
    /* eslint-enable svelte/prefer-svelte-reactivity */
    return () => {
      for (const { id, before, after } of tasks()) this.#taskChanged(id, before, after);
      // Task moves/lifecycle changes were accounted for against the old archive flags.
      for (const { id, after } of headings()) this.#headingChanged(id, after);
      for (const { id, after } of projects()) {
        if (after) this.#projectsById.set(id, after);
        else this.#projectsById.delete(id);
      }
      for (const { id, after } of areas()) {
        if (after) this.#areasById.set(id, after);
        else this.#areasById.delete(id);
      }
      for (const { id, before, after } of checklistItems()) {
        const old = before && extractChecklistItems([before])[0];
        const next = after && extractChecklistItems([after])[0];
        this.#checklists.update(id, old?.task_id ?? null, next?.task_id ?? null, next);
      }
      for (const { id, before, after } of reminders()) {
        this.#setReminder(id, before && extractReminders([before])[0], after && extractReminders([after])[0]);
      }
      for (const { id, before, after } of plans()) this.#planChanged(id, before, after);
      for (const key of orderKeys) {
        if (!key.startsWith('checklist:')) continue;
        const id = key.slice('checklist:'.length);
        const entries = rows.order_entries.get(key);
        if (entries) this.#checklistOrders.set(id, entries);
        else this.#checklistOrders.delete(id);
      }
    };
  }

  #taskChanged(id: string, before?: Task, after?: Task): void {
    const oldProject = before ? getTaskProjectId(before) : null;
    const newProject = after ? getTaskProjectId(after) : null;
    this.#tasksByProject.update(id, oldProject, newProject, after);

    const oldOpen = before !== undefined && isTaskOpen(before);
    const newOpen = after !== undefined && isTaskOpen(after);
    const oldHeading = before ? getTaskHeadingId(before) : null;
    const newHeading = after ? getTaskHeadingId(after) : null;
    if (oldOpen !== newOpen || oldProject !== newProject || oldHeading !== newHeading) {
      if (oldOpen && oldProject !== null) this.#adjustOpen(oldProject, oldHeading, -1);
      if (newOpen && newProject !== null) this.#adjustOpen(newProject, newHeading, 1);
    }
    // Direct tags count once per non-trashed task, including archived/history tasks.
    /* eslint-disable svelte/prefer-svelte-reactivity -- Temporary sets for the two changed rows. */
    const oldTags = new Set(before?.trashed_at ? [] : before?.tag_ids);
    const newTags = new Set(after?.trashed_at ? [] : after?.tag_ids);
    /* eslint-enable svelte/prefer-svelte-reactivity */
    for (const tag of oldTags) if (!newTags.has(tag)) adjust(this.#tagCountById, tag, -1);
    for (const tag of newTags) if (!oldTags.has(tag)) adjust(this.#tagCountById, tag, 1);
  }

  #adjustOpen(project: string, heading: string | null, change: number): void {
    if (heading === null || !this.#archivedHeadingIds.has(heading)) adjust(this.#openCountByProject, project, change);
    if (heading === null) return;
    let counts = this.#openByHeading.get(heading);
    if (!counts) {
      // eslint-disable-next-line svelte/prefer-svelte-reactivity -- Private aggregates, never read by views.
      counts = new Map();
      this.#openByHeading.set(heading, counts);
    }
    adjust(counts, project, change);
    if (counts.size === 0) this.#openByHeading.delete(heading);
  }

  #headingChanged(id: string, row?: Record<string, unknown>): void {
    const heading = row && extractHeadings([row])[0];
    const archived = heading !== undefined && heading.archived_at !== null;
    if (archived === this.#archivedHeadingIds.has(id)) return;
    if (archived) this.#archivedHeadingIds.add(id);
    else this.#archivedHeadingIds.delete(id);
    for (const [project, count] of this.#openByHeading.get(id) ?? []) {
      adjust(this.#openCountByProject, project, archived ? -count : count);
    }
  }

  #setReminder(id: string, before?: ReminderEntity, after?: ReminderEntity): void {
    this.#reminders.update(id, before?.state !== 'dismissed' ? before?.task_id ?? null : null,
      after?.state !== 'dismissed' ? after?.task_id ?? null : null, after);
  }

  #planChanged(id: string, before?: UserTaskPlan, after?: UserTaskPlan): void {
    this.#unscopedPlans.update(id, before?.task_id ?? null, after?.task_id ?? null, after);
    if (!after) {
      if (!before) return;
      const user = this.#plansByUser.get(before.user_id);
      user?.delete(before.task_id);
      if (user?.size === 0) this.#plansByUser.delete(before.user_id);
      return;
    }
    let user = this.#plansByUser.get(after.user_id);
    if (!user) {
      user = new SvelteMap();
      this.#plansByUser.set(after.user_id, user);
    }
    user.set(after.task_id, after);
  }
}

export type WorkspaceSnapshot = Readonly<WorkspaceIndex['snapshot']>;
