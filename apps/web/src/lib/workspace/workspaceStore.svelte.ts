import {
  extractChecklistItems,
  sortChecklistItems,
  type ChecklistItemEntity,
} from '../../features/checklists/model';
import { extractReminders, indexRemindersByTask } from '../../features/task-editor/model';
import {
  buildArchivedHeadingIdSet,
  extractHeadings,
  extractRepeatTemplates,
  extractTags,
  getTaskProjectId,
  isTaskInArchivedHeading,
  isTaskOpen,
} from '../../features/views/model';
import {
  createEmptySnapshot,
  localTodayIso,
  type EngineClient,
  type OrderEntry,
  type Snapshot,
  type Task,
  type UserTaskPlan,
  type ViewCounts,
} from '../engine/client';

const emptyCounts: Readonly<ViewCounts> = {
  inbox: 0,
  today: 0,
  upcoming: 0,
  anytime: 0,
  someday: 0,
  logbook: 0,
  trash: 0,
};

function append<T>(map: Map<string, T[]>, id: string, value: T): void {
  const bucket = map.get(id);
  if (bucket) bucket.push(value);
  else map.set(id, [value]);
}

function indexChecklists(
  items: ChecklistItemEntity[],
  orders: OrderEntry[],
): Readonly<Record<string, ChecklistItemEntity[]>> {
  const byTask = new Map<string, ChecklistItemEntity[]>();
  const ordersByTask = new Map<string, OrderEntry[]>();
  for (const item of items) append(byTask, item.task_id, item);
  for (const order of orders) {
    if (order.context !== null && typeof order.context === 'object' && 'checklist' in order.context) {
      append(ordersByTask, order.context.checklist, order);
    }
  }
  return Object.fromEntries(
    Array.from(byTask, ([id, bucket]) => [id, sortChecklistItems(id, bucket, ordersByTask.get(id))]),
  );
}

function indexSnapshot(full: Snapshot) {
  const allTasks = [...full.tasks].sort(
    (a, b) => a.created_at - b.created_at || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0),
  );
  const allHeadings = extractHeadings(full.headings);
  const archivedHeadingIds = buildArchivedHeadingIdSet(allHeadings);
  const activeAllTasks: Task[] = [];
  /* eslint-disable svelte/prefer-svelte-reactivity -- Build plain indexes off-state; $state.raw publishes them as a unit. */
  const tasksByProject = new Map<string, Task[]>();
  const openCountByProject = new Map<string, number>();
  const tagCountById = new Map<string, number>();
  /* eslint-enable svelte/prefer-svelte-reactivity */
  for (const task of allTasks) {
    const projectId = getTaskProjectId(task);
    // Keep every project task in the bucket: progress and open counts use different rules.
    if (projectId !== null) append(tasksByProject, projectId, task);
    if (!isTaskInArchivedHeading(task, archivedHeadingIds)) {
      activeAllTasks.push(task);
      if (projectId !== null && isTaskOpen(task)) {
        openCountByProject.set(projectId, (openCountByProject.get(projectId) ?? 0) + 1);
      }
    }
    // The mobile tag strip counted Direct Tags once per non-trashed task, even in history.
    if (!task.trashed_at) {
      for (const tagId of new Set(task.tag_ids)) {
        tagCountById.set(tagId, (tagCountById.get(tagId) ?? 0) + 1);
      }
    }
  }

  const allChecklistItems = extractChecklistItems(full.checklist_items);
  const allOrderEntries = full.order_entries ?? [];
  const allReminders = extractReminders(full.reminders);
  /* eslint-disable svelte/prefer-svelte-reactivity -- User changes select an existing index without mutating it. */
  const unscopedPlans = new Map<string, UserTaskPlan>();
  const plansByUser = new Map<string, Map<string, UserTaskPlan>>();
  /* eslint-enable svelte/prefer-svelte-reactivity */
  for (const plan of full.user_task_plans) {
    unscopedPlans.set(plan.task_id, plan);
    const userPlans = plansByUser.get(plan.user_id);
    if (userPlans) userPlans.set(plan.task_id, plan);
    else plansByUser.set(plan.user_id, new Map([[plan.task_id, plan]]));
  }

  return {
    snapshot: {
      allTasks,
      allPlans: full.user_task_plans,
      allProjects: full.projects,
      allAreas: full.areas,
      allTags: extractTags(full.tags),
      allHeadings,
      allChecklistItems,
      allOrderEntries,
      allReminders,
      allRepeatTemplates: extractRepeatTemplates(full.repeat_templates),
      archivedHeadingIds,
      activeAllTasks,
      projectById: Object.fromEntries(full.projects.map((project) => [project.id, project])),
      areaById: Object.fromEntries(full.areas.map((area) => [area.id, area])),
      checklistByTask: indexChecklists(allChecklistItems, allOrderEntries),
      reminderByTask: indexRemindersByTask(allReminders),
      tasksByProject: tasksByProject as ReadonlyMap<string, readonly Task[]>,
      openCountByProject: openCountByProject as ReadonlyMap<string, number>,
      tagCountById: tagCountById as ReadonlyMap<string, number>,
    },
    plansByUser,
    unscopedPlans,
  };
}

export type WorkspaceSnapshot = Readonly<ReturnType<typeof indexSnapshot>['snapshot']>;

interface EngineConnection {
  client: EngineClient;
  generation: number;
  pending: Promise<void> | null;
  unsubscribe?: () => void;
}

const noPlans: ReadonlyMap<string, UserTaskPlan> = new Map();

/** Owns the engine's read model, not routing, viewport, or auth/sync policy. */
export class WorkspaceStore {
  #indexed = $state.raw(indexSnapshot(createEmptySnapshot()));
  #engineCounts = $state.raw<Readonly<ViewCounts>>(emptyCounts);
  #engineClient = $state.raw<EngineClient | null>(null);
  #initialHydrated = $state(false);
  #engineError = $state<string | null>(null);
  #engineUserId = $state('');
  #authUserId = $state<string | null>(null);
  #connection: EngineConnection | null = null;

  get snapshot(): WorkspaceSnapshot {
    return this.#indexed.snapshot;
  }

  get planByTask(): ReadonlyMap<string, UserTaskPlan> {
    return this.activeUserId
      ? this.#indexed.plansByUser.get(this.activeUserId) ?? noPlans
      : this.#indexed.unscopedPlans;
  }

  get engineCounts(): Readonly<ViewCounts> {
    return this.#engineCounts;
  }

  get engineClient(): EngineClient | null {
    return this.#engineClient;
  }

  get engineReady(): boolean {
    return this.#engineClient !== null;
  }

  get engineError(): string | null {
    return this.#engineError;
  }

  get initialHydrated(): boolean {
    return this.#initialHydrated;
  }

  get engineUserId(): string {
    return this.#engineUserId;
  }

  get activeUserId(): string {
    return this.#authUserId || this.#engineUserId;
  }

  /** Apply the browser's read-only preview before attaching the initialized engine. */
  hydratePreview(snapshot: Snapshot, userId: string): void {
    if (this.#connection) return;
    this.#indexed = indexSnapshot(snapshot);
    this.#engineUserId = userId;
    this.#initialHydrated = true;
  }

  /** The shell owns engine creation/closure; the store owns its snapshot subscription. */
  onEngineReady(client: EngineClient): Promise<void> {
    if (this.#connection?.client === client) return this.refreshSnapshot();
    if (this.#connection) this.detachEngine();
    this.#engineUserId = client.getUserId();
    const connection: EngineConnection = { client, generation: 0, pending: null };
    this.#connection = connection;
    const initialRefresh = this.#requestRefresh(connection, this.#initialHydrated);
    connection.unsubscribe = client.subscribe(() => {
      if (this.#connection === connection) {
        // Refresh errors are already exposed through engineError.
        void this.refreshSnapshot().catch(() => {});
      }
    });
    return initialRefresh;
  }

  /** Pass the effective auth identity (including a retained expired session), or null for local. */
  onAuthUserChanged(userId: string | null): Promise<void> {
    const previous = this.activeUserId;
    this.#authUserId = userId;
    return this.activeUserId !== previous ? this.refreshSnapshot() : Promise.resolve();
  }

  refreshSnapshot(): Promise<void> {
    const connection = this.#connection;
    return connection ? this.#requestRefresh(connection, false) : Promise.resolve();
  }

  setEngineError(error: unknown): void {
    this.#engineError = error instanceof Error ? error.message : String(error);
  }

  detachEngine(): void {
    const connection = this.#connection;
    this.#connection = null;
    connection?.unsubscribe?.();
    this.#engineClient = null;
    this.#engineUserId = '';
    this.#initialHydrated = false;
    this.#engineError = null;
    this.#engineCounts = emptyCounts;
    this.#indexed = indexSnapshot(createEmptySnapshot());
  }

  #requestRefresh(connection: EngineConnection, preview: boolean): Promise<void> {
    connection.generation += 1;
    // Coalesce bursts while a read is in flight. Never publish superseded halves of a read.
    connection.pending ??= Promise.resolve().then(() => this.#drainRefreshes(connection, preview));
    return connection.pending;
  }

  async #drainRefreshes(connection: EngineConnection, preview: boolean): Promise<void> {
    const { client } = connection;
    try {
      while (this.#connection === connection) {
        const generation = connection.generation;
        const countsOnly = preview && generation === 1;
        const [view, exported] = await Promise.allSettled([
          client.queryView({ view: 'all', today: localTodayIso(), user_id: this.activeUserId || undefined }),
          countsOnly ? null : client.exportJson(),
        ]);
        if (this.#connection !== connection) return;
        if (generation !== connection.generation) continue;
        if (view.status === 'rejected') throw view.reason;
        if (exported.status === 'rejected') throw exported.reason;

        if (exported.value !== null) this.#indexed = indexSnapshot(JSON.parse(exported.value) as Snapshot);
        this.#engineCounts = view.value.counts;
        this.#initialHydrated = true;
        this.#engineError = null;
        this.#engineClient = client;
        return;
      }
    } catch (error) {
      this.setEngineError(error);
      throw error;
    } finally {
      connection.pending = null;
    }
  }
}
