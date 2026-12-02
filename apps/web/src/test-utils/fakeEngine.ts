import {
  createEmptySnapshot,
  type ActorType,
  type DispatchOptions,
  type DomainAction,
  type EngineClient,
  type EngineEvent,
  type ImportSummary,
  type Snapshot,
} from '../lib/engine/client';

export interface FakeEngineClient extends EngineClient {
  /** Dispatch arguments are recorded by reference, not snapshotted. */
  readonly dispatchCalls: ReadonlyArray<{ action: DomainAction; options?: DispatchOptions }>;
}

function applyDefinedSeed<T extends Snapshot>(snapshot: T, seed: Partial<T> = {}): T {
  for (const key in seed) {
    if (!Object.hasOwn(seed, key)) continue;
    const value = seed[key];
    if (value !== undefined) snapshot[key] = value;
  }
  return snapshot;
}

/**
 * Fixture engine, usable without init(). Dispatch emits and returns the same
 * result object with the original action and no entity changes. To change the
 * snapshot, seed it or call importJson().
 * Every view returns the fixture collections unfiltered. Inbox counts tasks
 * marked `inbox`; other counts are zero. Quick Entry echoes input as the title.
 */
export function createFakeEngineClient(initial?: Partial<Snapshot>): FakeEngineClient {
  let snapshot = structuredClone(applyDefinedSeed(createEmptySnapshot(), initial));
  let userId = 'fake-user';
  let actorType: ActorType = 'human';
  const dispatchCalls: Array<FakeEngineClient['dispatchCalls'][number]> = [];
  const listeners = new Set<(event: EngineEvent) => void>();

  function emit(event: EngineEvent): void {
    for (const listener of listeners) listener(event);
  }

  return {
    dispatchCalls,

    async init(config) {
      userId = config?.userId ?? userId;
      actorType = config?.actorType ?? actorType;
      emit({ type: 'initialized' });
    },

    async dispatch(action, options) {
      dispatchCalls.push({ action, options });
      const sequence = dispatchCalls.length;
      const result = {
        op: {
          meta: {
            op_id: options?.opId ?? `fake-op-${sequence}`,
            actor_id: options?.actorId ?? userId,
            actor_type: options?.actorType ?? actorType,
            timestamp_ms: options?.timestampMs ?? sequence,
          },
          action,
          synced: false,
        },
        affected_ids: [],
        snapshot_json: JSON.stringify(snapshot),
        entity_deltas: {
          upserted_entities: [],
          deleted_entities: [],
          upserted_user_plans: [],
          deleted_user_plans: [],
          upserted_orders: [],
          deleted_order_keys: [],
        },
      };
      emit({ type: 'mutation_committed', result });
      return result;
    },

    async queryView({ view }) {
      const { tasks, user_task_plans, projects, areas } = snapshot;
      return {
        view,
        ...structuredClone({ tasks, user_task_plans, projects, areas }),
        counts: {
          inbox: tasks.filter((task) => task.processing === 'inbox').length,
          today: 0,
          upcoming: 0,
          anytime: 0,
          someday: 0,
          logbook: 0,
          trash: 0,
        },
      };
    },

    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },

    async exportJson() {
      return JSON.stringify(snapshot);
    },

    async importJson(payload) {
      // Fixture JSON is assumed to contain typed entities; check collection presence before replacing state.
      const next = JSON.parse(payload) as Snapshot;
      function count(key: keyof ImportSummary): number {
        const collection = next?.[key];
        if (!Array.isArray(collection)) throw new TypeError(`Expected snapshot.${key} to be an array`);
        return collection.length;
      }
      const summary: ImportSummary = {
        tasks: count('tasks'),
        user_task_plans: count('user_task_plans'),
        projects: count('projects'),
        areas: count('areas'),
        headings: count('headings'),
        checklist_items: count('checklist_items'),
        tags: count('tags'),
        reminders: count('reminders'),
        repeat_templates: count('repeat_templates'),
        order_entries: count('order_entries'),
        external_refs: count('external_refs'),
        share_grants: count('share_grants'),
      };
      snapshot = next;
      emit({ type: 'snapshot_imported', summary });
      return summary;
    },

    async parseQuickEntry(input) {
      return {
        title: input,
        tags: [],
        deadline: null,
        effort_minutes: null,
        planning: null,
        evening_intent: false,
      };
    },

    getUserId() {
      return userId;
    },

    async close() {
      listeners.clear();
    },
  };
}
