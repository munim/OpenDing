/**
 * Browser IndexedDB StoragePort adapter (`opending_v1`, v1).
 *
 * Design invariants:
 * - Zero reliance on SharedArrayBuffer, OPFS, or COOP/COEP headers.
 * - All 5 object stores: `entities`, `user_plans`, `orders`, `op_outbox`, `meta`.
 * - Durable commit barrier: mutation Promises resolve ONLY inside `tx.oncomplete`.
 * - Typed errors (`StorageBlockedError`, `StorageQuotaError`, `StorageDuplicateOpError`)
 *   so callers never mistake failed persistence for success.
 */

import {
  createEmptySnapshot,
  publicSnapshot,
  type EntityDeltas,
  type EntityRecord,
  type OpLogEntry,
  type OrderContext,
  type OrderContextRecord,
  type OrderEntry,
  type Snapshot,
  type StoredSnapshot,
  type TagSyncMetadata,
  type UserTaskPlan,
} from '../engine/client';

export const DEFAULT_DB_NAME = 'opending_v1';
export const DB_VERSION = 1;
const SNAPSHOT_REVISION = 'snapshot_revision';
const TAG_STATE_V1 = 'tag_state_v1';

export const STORES = {
  ENTITIES: 'entities',
  USER_PLANS: 'user_plans',
  ORDERS: 'orders',
  OP_OUTBOX: 'op_outbox',
  META: 'meta',
} as const;

export const ALL_STORE_NAMES = [
  STORES.ENTITIES,
  STORES.USER_PLANS,
  STORES.ORDERS,
  STORES.OP_OUTBOX,
  STORES.META,
] as const;

export interface OpOutboxRecord {
  seq?: number;
  op_id: string;
  meta: OpLogEntry['meta'];
  action: OpLogEntry['action'];
  synced: boolean;
}

export interface MetaRecord {
  key: string;
  value: unknown;
}

export interface MutationCommit {
  op: OpLogEntry;
  deltas: EntityDeltas;
}

export interface CommitReceipt {
  opId: string;
  seq: number;
}

export interface IndexedDbStorageOptions {
  dbName?: string;
  indexedDB?: IDBFactory | null;
}

export class StorageError extends Error {
  readonly causeError?: unknown;

  constructor(message: string, causeError?: unknown) {
    super(message);
    this.name = 'StorageError';
    this.causeError = causeError;
  }
}

export class StorageSnapshotConflictError extends StorageError {
  constructor() {
    super('Another tab changed the snapshot before this write committed');
    this.name = 'StorageSnapshotConflictError';
  }
}

export class StorageBlockedError extends StorageError {
  constructor(message = 'IndexedDB storage is unavailable or blocked by browser policy', causeError?: unknown) {
    super(message, causeError);
    this.name = 'StorageBlockedError';
  }
}

export class StorageQuotaError extends StorageError {
  constructor(message = 'IndexedDB storage quota exceeded', causeError?: unknown) {
    super(message, causeError);
    this.name = 'StorageQuotaError';
  }
}

export class StorageDuplicateOpError extends StorageError {
  constructor(message = 'Duplicate op_id rejected by op_outbox unique index', causeError?: unknown) {
    super(message, causeError);
    this.name = 'StorageDuplicateOpError';
  }
}

export function classifyStorageError(err: unknown, fallbackMessage = 'IndexedDB operation failed'): StorageError {
  if (err instanceof StorageError) {
    return err;
  }

  const name =
    typeof err === 'object' && err !== null && 'name' in err
      ? String((err as { name?: unknown }).name)
      : '';
  const message =
    typeof err === 'object' && err !== null && 'message' in err
      ? String((err as { message?: unknown }).message)
      : String(err ?? fallbackMessage);

  if (
    name === 'QuotaExceededError' ||
    name === 'NS_ERROR_DOM_QUOTA_REACHED' ||
    /quota/i.test(message)
  ) {
    return new StorageQuotaError(message || 'IndexedDB storage quota exceeded', err);
  }

  if (
    name === 'SecurityError' ||
    name === 'InvalidStateError' ||
    name === 'VersionError' ||
    /security|blocked|denied|unavailable|private/i.test(message)
  ) {
    return new StorageBlockedError(message || 'IndexedDB storage is blocked', err);
  }

  if (name === 'ConstraintError' || /uniqueness|constraint|duplicate/i.test(message)) {
    return new StorageDuplicateOpError(message || 'Duplicate op_id constraint violation', err);
  }

  return new StorageError(message || fallbackMessage, err);
}

function resolveIndexedDbFactory(override?: IDBFactory | null): IDBFactory {
  if (override !== undefined) {
    if (override === null) {
      throw new StorageBlockedError('IndexedDB factory is unavailable');
    }
    return override;
  }

  if (typeof globalThis === 'undefined' || !('indexedDB' in globalThis) || !globalThis.indexedDB) {
    throw new StorageBlockedError('IndexedDB is unavailable in this environment');
  }

  try {
    return globalThis.indexedDB;
  } catch (err) {
    throw classifyStorageError(err, 'IndexedDB access blocked');
  }
}

function orderContextKey(context: OrderContext): string {
  if (context === 'inbox') return 'inbox';
  if (context === 'tags') return 'tags';
  if ('area' in context) return `area:${context.area}`;
  if ('project' in context) return `project:${context.project}`;
  if ('heading' in context) return `heading:${context.heading}`;
  if ('checklist' in context) return `checklist:${context.checklist}`;
  return `personal_today:${context.personal_today}`;
}

function shareGrantId(grant: Record<string, unknown>): string {
  const scope = JSON.stringify(grant.scope ?? '');
  const userId = String(grant.user_id ?? '');
  return `${scope}:${userId}`;
}

function normalizeHeadingTrashLinks(raw: unknown): Record<string, string[]> {
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) {
    return {};
  }
  const normalized: Record<string, string[]> = {};
  for (const [headingId, value] of Object.entries(raw as Record<string, unknown>)) {
    if (!headingId || !Array.isArray(value)) continue;
    const taskIds = value.filter((tid): tid is string => typeof tid === 'string' && tid.length > 0);
    if (taskIds.length > 0) {
      normalized[headingId] = taskIds;
    }
  }
  return normalized;
}

function snapshotToRecords(snapshot: Snapshot): {
  entities: EntityRecord[];
  userPlans: UserTaskPlan[];
  orders: OrderContextRecord[];
} {
  const entities: EntityRecord[] = [];
  const pushAll = (kind: string, items: Array<Record<string, unknown>>, idFn?: (item: Record<string, unknown>) => string) => {
    for (const item of items) {
      const id = idFn ? idFn(item) : String(item.id);
      entities.push({ kind, id, data: item });
    }
  };

  pushAll('task', snapshot.tasks as unknown as Array<Record<string, unknown>>);
  pushAll('project', snapshot.projects as unknown as Array<Record<string, unknown>>);
  pushAll('area', snapshot.areas as unknown as Array<Record<string, unknown>>);
  pushAll('heading', snapshot.headings);
  pushAll('checklist_item', snapshot.checklist_items);
  pushAll('tag', snapshot.tags);
  pushAll('reminder', snapshot.reminders);
  pushAll('repeat_template', snapshot.repeat_templates);
  pushAll('external_ref', snapshot.external_refs);
  pushAll('share_grant', snapshot.share_grants, shareGrantId);

  const headingTrashLinks = normalizeHeadingTrashLinks(snapshot.heading_trash_links);
  for (const [headingId, taskIds] of Object.entries(headingTrashLinks)) {
    entities.push({
      kind: 'heading_trash_link',
      id: headingId,
      data: { heading_id: headingId, task_ids: taskIds },
    });
  }

  const groupedOrders = new Map<string, OrderContextRecord>();
  for (const entry of snapshot.order_entries) {
    const key = orderContextKey(entry.context);
    const existing = groupedOrders.get(key);
    if (existing) {
      existing.entries.push(entry);
    } else {
      groupedOrders.set(key, {
        context_key: key,
        context: entry.context,
        entries: [entry],
      });
    }
  }

  return {
    entities,
    userPlans: snapshot.user_task_plans,
    orders: Array.from(groupedOrders.values()),
  };
}

function recordsToSnapshot(
  entities: EntityRecord[],
  userPlans: UserTaskPlan[],
  orders: OrderContextRecord[],
): Snapshot {
  const snapshot = createEmptySnapshot();

  for (const record of entities) {
    switch (record.kind) {
      case 'task':
        snapshot.tasks.push(record.data as unknown as Snapshot['tasks'][number]);
        break;
      case 'project':
        snapshot.projects.push(record.data as unknown as Snapshot['projects'][number]);
        break;
      case 'area':
        snapshot.areas.push(record.data as unknown as Snapshot['areas'][number]);
        break;
      case 'heading':
        snapshot.headings.push(record.data);
        break;
      case 'checklist_item':
        snapshot.checklist_items.push(record.data);
        break;
      case 'tag':
        snapshot.tags.push(record.data);
        break;
      case 'reminder':
        snapshot.reminders.push(record.data);
        break;
      case 'repeat_template':
        snapshot.repeat_templates.push(record.data);
        break;
      case 'external_ref':
        snapshot.external_refs.push(record.data);
        break;
      case 'share_grant':
        snapshot.share_grants.push(record.data);
        break;
      case 'heading_trash_link': {
        const headingId =
          typeof record.data.heading_id === 'string' && record.data.heading_id.length > 0
            ? record.data.heading_id
            : record.id;
        const taskIds = Array.isArray(record.data.task_ids)
          ? record.data.task_ids.filter((tid): tid is string => typeof tid === 'string' && tid.length > 0)
          : [];
        if (headingId && taskIds.length > 0) {
          snapshot.heading_trash_links = snapshot.heading_trash_links ?? {};
          snapshot.heading_trash_links[headingId] = taskIds;
        }
        break;
      }
      default:
        break;
    }
  }

  snapshot.user_task_plans = userPlans;
  const flattenedOrders: OrderEntry[] = [];
  for (const group of orders) {
    if (Array.isArray(group.entries)) {
      flattenedOrders.push(...group.entries);
    }
  }
  snapshot.order_entries = flattenedOrders;

  return snapshot;
}

export class IndexedDbStorage {
  readonly dbName: string;
  private readonly factoryOverride?: IDBFactory | null;
  private db: IDBDatabase | null = null;
  private opening: Promise<IDBDatabase> | null = null;

  constructor(options: IndexedDbStorageOptions = {}) {
    this.dbName = options.dbName ?? DEFAULT_DB_NAME;
    this.factoryOverride = options.indexedDB;
  }

  async open(): Promise<IDBDatabase> {
    if (this.db) {
      return this.db;
    }
    if (this.opening) {
      return this.opening;
    }

    this.opening = new Promise<IDBDatabase>((resolve, reject) => {
      let factory: IDBFactory;
      try {
        factory = resolveIndexedDbFactory(this.factoryOverride);
      } catch (err) {
        this.opening = null;
        reject(err);
        return;
      }

      let request: IDBOpenDBRequest;
      try {
        request = factory.open(this.dbName, DB_VERSION);
      } catch (err) {
        this.opening = null;
        reject(classifyStorageError(err, 'Failed to open IndexedDB'));
        return;
      }

      request.onupgradeneeded = () => {
        const db = request.result;
        if (!db.objectStoreNames.contains(STORES.ENTITIES)) {
          db.createObjectStore(STORES.ENTITIES, { keyPath: ['kind', 'id'] });
        }
        if (!db.objectStoreNames.contains(STORES.USER_PLANS)) {
          db.createObjectStore(STORES.USER_PLANS, { keyPath: ['user_id', 'task_id'] });
        }
        if (!db.objectStoreNames.contains(STORES.ORDERS)) {
          db.createObjectStore(STORES.ORDERS, { keyPath: 'context_key' });
        }
        if (!db.objectStoreNames.contains(STORES.OP_OUTBOX)) {
          const outbox = db.createObjectStore(STORES.OP_OUTBOX, {
            keyPath: 'seq',
            autoIncrement: true,
          });
          outbox.createIndex('by_op_id', 'op_id', { unique: true });
        }
        if (!db.objectStoreNames.contains(STORES.META)) {
          db.createObjectStore(STORES.META, { keyPath: 'key' });
        }
      };

      request.onblocked = () => {
        this.opening = null;
        reject(new StorageBlockedError('IndexedDB open/upgrade is blocked by another connection'));
      };

      request.onerror = () => {
        this.opening = null;
        reject(classifyStorageError(request.error, 'Failed to open IndexedDB'));
      };

      request.onsuccess = () => {
        const db = request.result;
        db.onversionchange = () => {
          db.close();
          if (this.db === db) {
            this.db = null;
          }
        };
        this.db = db;
        this.opening = null;
        resolve(db);
      };
    });

    return this.opening;
  }

  close(): void {
    if (this.db) {
      this.db.close();
      this.db = null;
    }
    this.opening = null;
  }

  async getMeta<T = unknown>(key: string): Promise<T | undefined> {
    const db = await this.open();
    return new Promise<T | undefined>((resolve, reject) => {
      let tx: IDBTransaction;
      try {
        tx = db.transaction([STORES.META], 'readonly');
      } catch (err) {
        reject(classifyStorageError(err));
        return;
      }

      let result: T | undefined;
      let settled = false;
      const fail = (err: unknown) => {
        if (!settled) {
          settled = true;
          reject(classifyStorageError(err));
        }
      };

      tx.onerror = () => fail(tx.error);
      tx.onabort = () => fail(tx.error ?? new StorageError('Meta read transaction aborted'));
      tx.oncomplete = () => {
        if (!settled) {
          settled = true;
          resolve(result);
        }
      };

      try {
        const req = tx.objectStore(STORES.META).get(key) as IDBRequest<MetaRecord | undefined>;
        req.onsuccess = () => {
          result = req.result?.value as T | undefined;
        };
        req.onerror = () => fail(req.error);
      } catch (err) {
        fail(err);
      }
    });
  }

  async setMeta(key: string, value: unknown): Promise<void> {
    await this.writeMeta(key, value, false);
  }

  getOrSetMeta<T>(key: string, value: T): Promise<T> {
    return this.writeMeta(key, value, true);
  }

  private async writeMeta<T>(key: string, value: T, onlyIfMissing: boolean): Promise<T> {
    const db = await this.open();
    return new Promise<T>((resolve, reject) => {
      let tx: IDBTransaction;
      try {
        tx = db.transaction([STORES.META], 'readwrite');
      } catch (err) {
        reject(classifyStorageError(err));
        return;
      }

      let settled = false;
      const fail = (err: unknown) => {
        if (!settled) {
          settled = true;
          reject(classifyStorageError(err));
        }
      };

      tx.onerror = () => fail(tx.error);
      tx.onabort = () => fail(tx.error ?? new StorageError('Meta write transaction aborted'));
      let result = value;
      tx.oncomplete = () => {
        if (!settled) {
          settled = true;
          resolve(result);
        }
      };

      try {
        const meta = tx.objectStore(STORES.META);
        if (onlyIfMissing) {
          const read = meta.get(key) as IDBRequest<MetaRecord | undefined>;
          read.onsuccess = () => {
            if (read.result) result = read.result.value as T;
            else meta.add({ key, value } satisfies MetaRecord);
          };
          read.onerror = () => fail(read.error);
        } else {
          const req = meta.put({ key, value } satisfies MetaRecord);
          req.onerror = () => fail(req.error);
        }
      } catch (err) {
        try {
          tx.abort();
        } catch {
          // ignore abort errors if transaction already finished
        }
        fail(err);
      }
    });
  }

  async loadSnapshot(): Promise<Snapshot> {
    return publicSnapshot((await this.loadSnapshotState()).snapshot);
  }

  loadSnapshotState(): Promise<{ revision: number; snapshot: StoredSnapshot }>;
  loadSnapshotState(knownRevision: number): Promise<{ revision: number; snapshot: StoredSnapshot | null }>;
  async loadSnapshotState(knownRevision?: number): Promise<{ revision: number; snapshot: StoredSnapshot | null }> {
    const db = await this.open();
    return new Promise((resolve, reject) => {
      let tx: IDBTransaction;
      try {
        tx = db.transaction([STORES.ENTITIES, STORES.USER_PLANS, STORES.ORDERS, STORES.META], 'readonly');
      } catch (err) {
        reject(classifyStorageError(err));
        return;
      }

      let entities: EntityRecord[] = [];
      let userPlans: UserTaskPlan[] = [];
      let orders: OrderContextRecord[] = [];
      let revision = 0;
      let tagState: TagSyncMetadata | undefined;
      let settled = false;

      const fail = (err: unknown) => {
        if (!settled) {
          settled = true;
          reject(classifyStorageError(err));
        }
      };

      tx.onerror = () => fail(tx.error);
      tx.onabort = () => fail(tx.error ?? new StorageError('Snapshot read transaction aborted'));
      tx.oncomplete = () => {
        if (!settled) {
          settled = true;
          const snapshot: StoredSnapshot | null = knownRevision === revision
            ? null : recordsToSnapshot(entities, userPlans, orders);
          if (snapshot && tagState) snapshot.tag_state_v1 = tagState;
          resolve({ revision, snapshot });
        }
      };

      const readSnapshot = () => {
        const tagReq = tx.objectStore(STORES.META).get(TAG_STATE_V1) as IDBRequest<MetaRecord | undefined>;
        tagReq.onsuccess = () => { tagState = tagReq.result?.value as TagSyncMetadata | undefined; };
        tagReq.onerror = () => fail(tagReq.error);

        const entitiesReq = tx.objectStore(STORES.ENTITIES).getAll() as IDBRequest<EntityRecord[]>;
        entitiesReq.onsuccess = () => {
          entities = entitiesReq.result ?? [];
        };
        entitiesReq.onerror = () => fail(entitiesReq.error);

        const plansReq = tx.objectStore(STORES.USER_PLANS).getAll() as IDBRequest<UserTaskPlan[]>;
        plansReq.onsuccess = () => {
          userPlans = plansReq.result ?? [];
        };
        plansReq.onerror = () => fail(plansReq.error);

        const ordersReq = tx
          .objectStore(STORES.ORDERS)
          .getAll() as IDBRequest<OrderContextRecord[]>;
        ordersReq.onsuccess = () => {
          orders = ordersReq.result ?? [];
        };
        ordersReq.onerror = () => fail(ordersReq.error);
      };

      try {
        const req = tx.objectStore(STORES.META).get(SNAPSHOT_REVISION) as IDBRequest<MetaRecord | undefined>;
        req.onsuccess = () => {
          revision = Number(req.result?.value ?? 0);
          if (knownRevision === revision) return;
          try {
            readSnapshot();
          } catch (err) {
            fail(err);
          }
        };
        req.onerror = () => fail(req.error);
      } catch (err) {
        fail(err);
      }
    });
  }

  private writeSnapshotRevision(
    tx: IDBTransaction,
    expectedRevision: number | undefined,
    write: () => void,
    fail: (err: unknown) => void,
  ): void {
    try {
      const meta = tx.objectStore(STORES.META);
      const req = meta.get(SNAPSHOT_REVISION) as IDBRequest<MetaRecord | undefined>;
      req.onerror = () => fail(req.error);
      req.onsuccess = () => {
        const revision = Number(req.result?.value ?? 0);
        if (expectedRevision !== undefined && expectedRevision !== revision) {
          fail(new StorageSnapshotConflictError());
          tx.abort();
          return;
        }
        try {
          meta.put({ key: SNAPSHOT_REVISION, value: revision + 1 } satisfies MetaRecord);
          write();
        } catch (err) {
          fail(err);
          tx.abort();
        }
      };
    } catch (err) {
      fail(err);
    }
  }

  /**
   * Atomically commits entity deltas, op-log outbox entry, and metadata in a single
   * `readwrite` IndexedDB transaction. Resolves ONLY inside `tx.oncomplete`.
   */
  async commitMutation(commit: MutationCommit, expectedRevision?: number): Promise<CommitReceipt> {
    const db = await this.open();
    return new Promise<CommitReceipt>((resolve, reject) => {
      let tx: IDBTransaction;
      try {
        tx = db.transaction(ALL_STORE_NAMES as unknown as string[], 'readwrite');
      } catch (err) {
        reject(classifyStorageError(err));
        return;
      }

      let seq = -1;
      let settled = false;
      const fail = (err: unknown) => {
        if (!settled) {
          settled = true;
          reject(classifyStorageError(err));
        }
      };

      tx.onerror = () => fail(tx.error);
      tx.onabort = () => fail(tx.error ?? new StorageError('Mutation transaction aborted'));
      tx.oncomplete = () => {
        if (!settled) {
          settled = true;
          resolve({ opId: commit.op.meta.op_id, seq });
        }
      };

      const write = () => {
        const entitiesStore = tx.objectStore(STORES.ENTITIES);
        const plansStore = tx.objectStore(STORES.USER_PLANS);
        const ordersStore = tx.objectStore(STORES.ORDERS);
        const outboxStore = tx.objectStore(STORES.OP_OUTBOX);
        const metaStore = tx.objectStore(STORES.META);

        for (const entity of commit.deltas.upserted_entities) {
          const req = entitiesStore.put(entity);
          req.onerror = () => fail(req.error);
        }
        for (const key of commit.deltas.deleted_entities) {
          const req = entitiesStore.delete([key.kind, key.id]);
          req.onerror = () => fail(req.error);
        }

        for (const plan of commit.deltas.upserted_user_plans) {
          const req = plansStore.put(plan);
          req.onerror = () => fail(req.error);
        }
        for (const key of commit.deltas.deleted_user_plans) {
          const req = plansStore.delete([key.user_id, key.task_id]);
          req.onerror = () => fail(req.error);
        }

        for (const orderRecord of commit.deltas.upserted_orders) {
          const req = ordersStore.put(orderRecord);
          req.onerror = () => fail(req.error);
        }
        for (const contextKey of commit.deltas.deleted_order_keys) {
          const req = ordersStore.delete(contextKey);
          req.onerror = () => fail(req.error);
        }

        for (const link of commit.deltas.upserted_heading_trash_links ?? []) {
          const taskIds = link.task_ids.filter(
            (tid): tid is string => typeof tid === 'string' && tid.length > 0,
          );
          if (taskIds.length > 0) {
            const req = entitiesStore.put({
              kind: 'heading_trash_link',
              id: link.heading_id,
              data: { heading_id: link.heading_id, task_ids: taskIds },
            } satisfies EntityRecord);
            req.onerror = () => fail(req.error);
          } else {
            const req = entitiesStore.delete(['heading_trash_link', link.heading_id]);
            req.onerror = () => fail(req.error);
          }
        }
        for (const headingId of commit.deltas.deleted_heading_trash_link_ids ?? []) {
          const req = entitiesStore.delete(['heading_trash_link', headingId]);
          req.onerror = () => fail(req.error);
        }

        if (commit.deltas.tag_state_v1) {
          const req = metaStore.put({ key: TAG_STATE_V1, value: commit.deltas.tag_state_v1 } satisfies MetaRecord);
          req.onerror = () => fail(req.error);
        }

        const outboxRecord: OpOutboxRecord = {
          op_id: commit.op.meta.op_id,
          meta: commit.op.meta,
          action: commit.op.action,
          synced: commit.op.synced,
        };
        const outboxReq = outboxStore.add(outboxRecord);
        outboxReq.onsuccess = () => {
          seq = Number(outboxReq.result);
        };
        outboxReq.onerror = () => fail(outboxReq.error);

        const metaOpReq = metaStore.put({
          key: 'last_op_id',
          value: commit.op.meta.op_id,
        } satisfies MetaRecord);
        metaOpReq.onerror = () => fail(metaOpReq.error);

        const metaTsReq = metaStore.put({
          key: 'updated_at',
          value: commit.op.meta.timestamp_ms,
        } satisfies MetaRecord);
        metaTsReq.onerror = () => fail(metaTsReq.error);
      };
      this.writeSnapshotRevision(tx, expectedRevision, write, fail);
    });
  }

  /**
   * Atomically replaces all entity, personal-plan, and order stores with `snapshot`.
   * Resolves ONLY inside `tx.oncomplete`.
   */
  async replaceSnapshot(snapshot: StoredSnapshot, expectedRevision?: number): Promise<void> {
    const db = await this.open();
    const { entities, userPlans, orders } = snapshotToRecords(snapshot);

    return new Promise<void>((resolve, reject) => {
      let tx: IDBTransaction;
      try {
        tx = db.transaction(
          [STORES.ENTITIES, STORES.USER_PLANS, STORES.ORDERS, STORES.META],
          'readwrite',
        );
      } catch (err) {
        reject(classifyStorageError(err));
        return;
      }

      let settled = false;
      const fail = (err: unknown) => {
        if (!settled) {
          settled = true;
          reject(classifyStorageError(err));
        }
      };

      tx.onerror = () => fail(tx.error);
      tx.onabort = () => fail(tx.error ?? new StorageError('Snapshot replace transaction aborted'));
      tx.oncomplete = () => {
        if (!settled) {
          settled = true;
          resolve();
        }
      };

      const write = () => {
        const entitiesStore = tx.objectStore(STORES.ENTITIES);
        const plansStore = tx.objectStore(STORES.USER_PLANS);
        const ordersStore = tx.objectStore(STORES.ORDERS);
        const metaStore = tx.objectStore(STORES.META);

        entitiesStore.clear();
        plansStore.clear();
        ordersStore.clear();
        const tagReq = snapshot.tag_state_v1
          ? metaStore.put({ key: TAG_STATE_V1, value: snapshot.tag_state_v1 } satisfies MetaRecord)
          : metaStore.delete(TAG_STATE_V1);
        tagReq.onerror = () => fail(tagReq.error);

        for (const entity of entities) {
          const req = entitiesStore.put(entity);
          req.onerror = () => fail(req.error);
        }
        for (const plan of userPlans) {
          const req = plansStore.put(plan);
          req.onerror = () => fail(req.error);
        }
        for (const order of orders) {
          const req = ordersStore.put(order);
          req.onerror = () => fail(req.error);
        }

        const metaReq = metaStore.put({
          key: 'last_imported_at',
          value: Date.now(),
        } satisfies MetaRecord);
        metaReq.onerror = () => fail(metaReq.error);
      };
      this.writeSnapshotRevision(tx, expectedRevision, write, fail);
    });
  }

  async listOutbox(): Promise<OpOutboxRecord[]> {
    const db = await this.open();
    return new Promise<OpOutboxRecord[]>((resolve, reject) => {
      let tx: IDBTransaction;
      try {
        tx = db.transaction([STORES.OP_OUTBOX], 'readonly');
      } catch (err) {
        reject(classifyStorageError(err));
        return;
      }

      let rows: OpOutboxRecord[] = [];
      let settled = false;
      const fail = (err: unknown) => {
        if (!settled) {
          settled = true;
          reject(classifyStorageError(err));
        }
      };

      tx.onerror = () => fail(tx.error);
      tx.onabort = () => fail(tx.error ?? new StorageError('Outbox read transaction aborted'));
      tx.oncomplete = () => {
        if (!settled) {
          settled = true;
          resolve(rows);
        }
      };

      try {
        const req = tx.objectStore(STORES.OP_OUTBOX).getAll() as IDBRequest<OpOutboxRecord[]>;
        req.onsuccess = () => {
          rows = req.result ?? [];
        };
        req.onerror = () => fail(req.error);
      } catch (err) {
        fail(err);
      }
    });
  }

  async exportJson(): Promise<string> {
    const snapshot = await this.loadSnapshot();
    return JSON.stringify(snapshot, null, 2);
  }

  async importJson(payload: string): Promise<Snapshot> {
    let parsed: unknown;
    try {
      parsed = JSON.parse(payload);
    } catch (err) {
      throw new StorageError('Invalid snapshot JSON payload', err);
    }

    if (typeof parsed !== 'object' || parsed === null) {
      throw new StorageError('Snapshot payload must be a JSON object');
    }

    const base = createEmptySnapshot();
    const record = parsed as Partial<Snapshot>;
    const snapshot: Snapshot = {
      tasks: Array.isArray(record.tasks) ? record.tasks : base.tasks,
      user_task_plans: Array.isArray(record.user_task_plans)
        ? record.user_task_plans
        : base.user_task_plans,
      projects: Array.isArray(record.projects) ? record.projects : base.projects,
      areas: Array.isArray(record.areas) ? record.areas : base.areas,
      headings: Array.isArray(record.headings) ? record.headings : base.headings,
      checklist_items: Array.isArray(record.checklist_items)
        ? record.checklist_items
        : base.checklist_items,
      tags: Array.isArray(record.tags) ? record.tags : base.tags,
      reminders: Array.isArray(record.reminders) ? record.reminders : base.reminders,
      repeat_templates: Array.isArray(record.repeat_templates)
        ? record.repeat_templates
        : base.repeat_templates,
      order_entries: Array.isArray(record.order_entries)
        ? record.order_entries
        : base.order_entries,
      external_refs: Array.isArray(record.external_refs)
        ? record.external_refs
        : base.external_refs,
      share_grants: Array.isArray(record.share_grants) ? record.share_grants : base.share_grants,
      heading_trash_links: normalizeHeadingTrashLinks(record.heading_trash_links),
    };

    await this.replaceSnapshot(snapshot);
    return snapshot;
  }
}
