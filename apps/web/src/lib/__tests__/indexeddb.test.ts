import { IDBFactory } from 'fake-indexeddb';
import { describe, expect, it } from 'vitest';
import {
  ALL_STORE_NAMES,
  DB_VERSION,
  DEFAULT_DB_NAME,
  IndexedDbStorage,
  STORES,
  StorageBlockedError,
  StorageDuplicateOpError,
  StorageQuotaError,
  type MutationCommit,
} from '../storage/indexeddb';
import type { Task } from '../engine/client';

function makeTask(id: string, title: string, ts = 1_764_201_600_000): Task {
  return {
    id,
    title,
    notes: 'Stored in IndexedDB',
    processing: 'inbox',
    parent: null,
    deadline: '2026-12-15',
    effort_minutes: 25,
    lifecycle: { status: 'open' },
    logged_at: null,
    trashed_at: null,
    assignee_id: null,
    created_by: '01936c8a-0000-7000-8000-000000000010',
    updated_by: '01936c8a-0000-7000-8000-000000000010',
    completed_by: null,
    repeat_occurrence: null,
    source_url: null,
    tag_ids: [],
    created_at: ts,
    updated_at: ts,
  };
}

function makeCommit(opId: string, task: Task): MutationCommit {
  return {
    op: {
      meta: {
        op_id: opId,
        actor_id: task.created_by,
        actor_type: 'human',
        timestamp_ms: task.created_at,
      },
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
        tag_ids: task.tag_ids,
      },
      synced: false,
    },
    deltas: {
      upserted_entities: [
        {
          kind: 'task',
          id: task.id,
          data: task as unknown as Record<string, unknown>,
        },
      ],
      deleted_entities: [],
      upserted_user_plans: [],
      deleted_user_plans: [],
      upserted_orders: [],
      deleted_order_keys: [],
    },
  };
}

describe('IndexedDbStorage', () => {
  it('opens opending_v1 with all 5 object stores and op_outbox unique by_op_id index', async () => {
    const idb = new IDBFactory();
    const storage = new IndexedDbStorage({ indexedDB: idb });

    const db = await storage.open();
    expect(db.name).toBe(DEFAULT_DB_NAME);
    expect(db.version).toBe(DB_VERSION);

    for (const storeName of ALL_STORE_NAMES) {
      expect(db.objectStoreNames.contains(storeName)).toBe(true);
    }

    const tx = db.transaction([STORES.OP_OUTBOX], 'readonly');
    const outbox = tx.objectStore(STORES.OP_OUTBOX);
    expect(outbox.autoIncrement).toBe(true);
    expect(outbox.keyPath).toBe('seq');
    const byOpId = outbox.index('by_op_id');
    expect(byOpId.unique).toBe(true);

    storage.close();
  });

  it('persists transactional writes across close and reopen (simulated reload)', async () => {
    const idb = new IDBFactory();
    const dbName = 'opending_test_reload';
    const taskId = '01936c8a-0000-7000-8000-000000000101';
    const opId = '01936c8a-0000-7000-8000-000000000201';
    const task = makeTask(taskId, 'Survives reload');

    const storage1 = new IndexedDbStorage({ dbName, indexedDB: idb });
    const receipt = await storage1.commitMutation(makeCommit(opId, task));
    expect(receipt.opId).toBe(opId);
    expect(receipt.seq).toBeGreaterThanOrEqual(1);
    expect(await storage1.getMeta('last_op_id')).toBe(opId);
    storage1.close();

    // Reopen fresh instance against the same IndexedDB factory
    const storage2 = new IndexedDbStorage({ dbName, indexedDB: idb });
    const snapshot = await storage2.loadSnapshot();
    expect(snapshot.tasks).toHaveLength(1);
    expect(snapshot.tasks[0]?.title).toBe('Survives reload');

    const outbox = await storage2.listOutbox();
    expect(outbox).toHaveLength(1);
    expect(outbox[0]?.op_id).toBe(opId);
    expect(outbox[0]?.synced).toBe(false);
    storage2.close();
  });

  it('enforces unique op_id on op_outbox and aborts duplicate transaction atomically', async () => {
    const idb = new IDBFactory();
    const storage = new IndexedDbStorage({ dbName: 'opending_test_unique', indexedDB: idb });

    const opId = '01936c8a-0000-7000-8000-000000000301';
    const task1 = makeTask('01936c8a-0000-7000-8000-000000000111', 'First task');
    const task2 = makeTask('01936c8a-0000-7000-8000-000000000112', 'Duplicate op task');

    await storage.commitMutation(makeCommit(opId, task1));

    await expect(storage.commitMutation(makeCommit(opId, task2))).rejects.toBeInstanceOf(
      StorageDuplicateOpError,
    );

    // Transaction rollback guarantee: task2 must NOT be persisted in entities store.
    const snapshot = await storage.loadSnapshot();
    expect(snapshot.tasks).toHaveLength(1);
    expect(snapshot.tasks[0]?.id).toBe(task1.id);
    storage.close();
  });

  it('supports lossless exportJson and importJson roundtrip', async () => {
    const idb = new IDBFactory();
    const storageA = new IndexedDbStorage({ dbName: 'opending_export_a', indexedDB: idb });

    const task = makeTask('01936c8a-0000-7000-8000-000000000401', 'Exportable task');
    const commit = makeCommit('01936c8a-0000-7000-8000-000000000501', task);
    commit.deltas.upserted_user_plans.push({
      user_id: task.created_by,
      task_id: task.id,
      planning: { scheduled: '2026-11-27' },
      evening_intent: true,
      today_order: 'a0',
      updated_at: task.created_at,
    });
    commit.deltas.upserted_orders.push({
      context_key: 'inbox',
      context: 'inbox',
      entries: [
        {
          context: 'inbox',
          item_id: task.id,
          position: 'a0',
          updated_at: task.created_at,
        },
      ],
    });
    await storageA.commitMutation(commit);

    const exported = await storageA.exportJson();
    storageA.close();

    const storageB = new IndexedDbStorage({ dbName: 'opending_export_b', indexedDB: idb });
    await storageB.importJson(exported);
    const reloaded = await storageB.loadSnapshot();

    expect(reloaded.tasks).toHaveLength(1);
    expect(reloaded.tasks[0]?.title).toBe('Exportable task');
    expect(reloaded.user_task_plans).toHaveLength(1);
    expect(reloaded.user_task_plans[0]?.evening_intent).toBe(true);
    expect(reloaded.order_entries).toHaveLength(1);
    expect(reloaded.order_entries[0]?.position).toBe('a0');
    storageB.close();
  });

  it('rejects with StorageBlockedError when IndexedDB is unavailable or SecurityError is raised', async () => {
    const unavailable = new IndexedDbStorage({ indexedDB: null });
    await expect(unavailable.open()).rejects.toBeInstanceOf(StorageBlockedError);

    const blockedFactory = {
      open: () => {
        throw new DOMException('The operation is insecure.', 'SecurityError');
      },
    } as unknown as IDBFactory;

    const blocked = new IndexedDbStorage({ indexedDB: blockedFactory });
    await expect(blocked.open()).rejects.toBeInstanceOf(StorageBlockedError);
  });

  it('rejects with StorageQuotaError when commitMutation hits QuotaExceededError', async () => {
    const idb = new IDBFactory();
    const storage = new IndexedDbStorage({ dbName: 'opending_quota_test', indexedDB: idb });
    const db = await storage.open();

    // Wrap db.transaction to simulate QuotaExceededError on write.
    const originalTransaction = db.transaction.bind(db);
    db.transaction = ((storeNames: string | Iterable<string>, mode?: IDBTransactionMode) => {
      const tx = originalTransaction(storeNames, mode);
      if (mode === 'readwrite') {
        const originalObjectStore = tx.objectStore.bind(tx);
        tx.objectStore = ((name: string) => {
          const store = originalObjectStore(name);
          if (name === STORES.ENTITIES) {
            store.put = () => {
              throw new DOMException('Quota exceeded', 'QuotaExceededError');
            };
          }
          return store;
        }) as typeof tx.objectStore;
      }
      return tx;
    }) as typeof db.transaction;

    const task = makeTask('01936c8a-0000-7000-8000-000000000601', 'Too big for quota');
    await expect(
      storage.commitMutation(makeCommit('01936c8a-0000-7000-8000-000000000701', task)),
    ).rejects.toBeInstanceOf(StorageQuotaError);

    storage.close();
  });

  it('persists heading_trash_links deltas across reload and hydrates legacy DBs without links', async () => {
    const idb = new IDBFactory();
    const dbName = 'opending_heading_trash_links';
    const headingId = '01936c8a-0000-7000-8000-000000000801';
    const taskId = '01936c8a-0000-7000-8000-000000000802';
    const task = makeTask(taskId, 'Linked child');

    // Legacy DB with only a task and no heading_trash_links hydrates with empty map.
    const storage1 = new IndexedDbStorage({ dbName, indexedDB: idb });
    await storage1.commitMutation(makeCommit('01936c8a-0000-7000-8000-000000000810', task));
    const legacySnap = await storage1.loadSnapshot();
    expect(legacySnap.heading_trash_links).toEqual({});

    // Commit SetHeadingTrashLinks delta.
    await storage1.commitMutation({
      op: {
        meta: {
          op_id: '01936c8a-0000-7000-8000-000000000811',
          actor_id: task.created_by,
          actor_type: 'human',
          timestamp_ms: task.created_at + 1000,
        },
        action: {
          type: 'trash_heading',
          heading_id: headingId,
          trash_open_tasks: true,
        },
        synced: false,
      },
      deltas: {
        upserted_entities: [],
        deleted_entities: [],
        upserted_user_plans: [],
        deleted_user_plans: [],
        upserted_orders: [],
        deleted_order_keys: [],
        upserted_heading_trash_links: [{ heading_id: headingId, task_ids: [taskId] }],
      },
    });
    storage1.close();

    // Reload and verify heading_trash_links persisted and roundtrips via exportJson/importJson.
    const storage2 = new IndexedDbStorage({ dbName, indexedDB: idb });
    const reloaded = await storage2.loadSnapshot();
    expect(reloaded.heading_trash_links).toEqual({ [headingId]: [taskId] });

    const exported = await storage2.exportJson();
    const storageCopy = new IndexedDbStorage({ dbName: `${dbName}_copy`, indexedDB: idb });
    await storageCopy.importJson(exported);
    expect((await storageCopy.loadSnapshot()).heading_trash_links).toEqual({
      [headingId]: [taskId],
    });
    storageCopy.close();

    // Commit ClearHeadingTrashLinks delta and verify removal persists across reload.
    await storage2.commitMutation({
      op: {
        meta: {
          op_id: '01936c8a-0000-7000-8000-000000000812',
          actor_id: task.created_by,
          actor_type: 'human',
          timestamp_ms: task.created_at + 2000,
        },
        action: {
          type: 'restore_heading',
          heading_id: headingId,
        },
        synced: false,
      },
      deltas: {
        upserted_entities: [],
        deleted_entities: [],
        upserted_user_plans: [],
        deleted_user_plans: [],
        upserted_orders: [],
        deleted_order_keys: [],
        deleted_heading_trash_link_ids: [headingId],
      },
    });
    storage2.close();

    const storage3 = new IndexedDbStorage({ dbName, indexedDB: idb });
    expect((await storage3.loadSnapshot()).heading_trash_links).toEqual({});
    storage3.close();
  });
});
