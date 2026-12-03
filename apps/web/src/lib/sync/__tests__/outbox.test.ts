import { IDBFactory } from 'fake-indexeddb';
import { describe, expect, it } from 'vitest';
import { computeBackoffMs } from '../backoff';
import { SyncOutbox } from '../outbox';
import { MAX_CLIENT_PUSH_BATCH, PROTOCOL_VERSION } from '../types';

function makeCreateTaskInput(idx: number) {
  return {
    op_id: `00000000-0000-4000-8000-${String(idx).padStart(12, '0')}`,
    actor_id: '11111111-1111-4111-8111-111111111111',
    actor_type: 'human' as const,
    timestamp_ms: 1_700_000_000_000 + idx,
    action: {
      type: 'create_task' as const,
      task_id: `22222222-2222-4222-8222-${String(idx).padStart(12, '0')}`,
      title: `Task ${idx}`,
      notes: '',
      processing: 'inbox' as const,
      parent: null,
      deadline: null,
      effort_minutes: null,
      assignee_id: null,
      source_url: null,
      tag_ids: [],
    },
  };
}

describe('SyncOutbox', () => {
  it('persists monotonic client_seq ops and stable device_id in IndexedDB across reloads', async () => {
    const idb = new IDBFactory();
    const outbox1 = new SyncOutbox({ dbName: 'sync_test_idb_1', indexedDB: idb });
    await outbox1.init();

    const deviceId = outbox1.getDeviceId();
    expect(deviceId).toBeTruthy();

    const op1 = await outbox1.enqueue(makeCreateTaskInput(1));
    const op2 = await outbox1.enqueue(makeCreateTaskInput(2));
    expect(op1.protocol_version).toBe(PROTOCOL_VERSION);
    expect(op1.client_seq).toBe(1);
    expect(op2.client_seq).toBe(2);

    await outbox1.setCursor(42);
    await outbox1.setLastSyncedAt(1_700_000_050_000);
    await outbox1.addRejectedOps([
      {
        opId: 'rej-1',
        code: 'permission_denied',
        reason: 'viewer cannot edit shared project',
        actionType: 'update_task_content',
        rejectedAt: 1_700_000_050_000,
      },
    ]);
    outbox1.close();

    // Reopen against same IndexedDB instance
    const outbox2 = new SyncOutbox({ dbName: 'sync_test_idb_1', indexedDB: idb });
    await outbox2.init();
    expect(outbox2.getDeviceId()).toBe(deviceId);
    expect(outbox2.getCursor()).toBe(42);
    expect(outbox2.getLastSyncedAt()).toBe(1_700_000_050_000);
    expect(outbox2.getRejectedOps()).toHaveLength(1);

    const pending = await outbox2.getAll();
    expect(pending.map((o) => o.client_seq)).toEqual([1, 2]);

    const op3 = await outbox2.enqueue(makeCreateTaskInput(3));
    expect(op3.client_seq).toBe(3);

    const removed = await outbox2.removeByOpIds([op1.op_id, op3.op_id]);
    expect(removed).toBe(2);
    expect((await outbox2.getAll()).map((o) => o.client_seq)).toEqual([2]);

    await outbox2.clearRejectedOps();
    expect(outbox2.getRejectedOps()).toHaveLength(0);
    outbox2.close();
  });

  it('drains an opening connection and queued writes on close without implicitly reopening', async () => {
    const indexedDB = new IDBFactory();
    const dbName = 'sync_test_close';
    const outbox = new SyncOutbox({ dbName, indexedDB });
    const initialized = outbox.init();
    const saved = outbox.enqueue(makeCreateTaskInput(1));
    const closed = outbox.close();
    await expect(outbox.count()).rejects.toThrow('closed');
    await initialized;
    await expect(saved).resolves.toMatchObject({ client_seq: 1 });
    await closed;

    // The delete would block if a queued operation leaked an open connection.
    await new Promise<void>((resolve, reject) => {
      const request = indexedDB.deleteDatabase(dbName);
      request.onsuccess = () => resolve();
      request.onerror = () => reject(request.error);
      request.onblocked = () => reject(new Error('Outbox connection was not closed'));
    });
    await outbox.init();
    expect(await outbox.count()).toBe(0);
    await outbox.close();
  });

  it('allocates sequences atomically across connections and aborts a duplicate batch', async () => {
    const indexedDB = new IDBFactory();
    const a = new SyncOutbox({ indexedDB, generateId: () => 'device-a' });
    const b = new SyncOutbox({ indexedDB, generateId: () => 'device-b' });
    try {
      await Promise.all([a.init(), b.init()]);
      expect(a.getDeviceId()).toBe(b.getDeviceId());
      await Promise.all([
        a.enqueueBatch([makeCreateTaskInput(1), makeCreateTaskInput(2)]),
        b.enqueueBatch([makeCreateTaskInput(3), makeCreateTaskInput(4)]),
      ]);
      const ops = await a.getAll();
      expect(ops.map((op) => op.client_seq)).toEqual([1, 2, 3, 4]);
      expect(ops.map((op) => op.op_id).sort()).toEqual([1, 2, 3, 4].map((id) => makeCreateTaskInput(id).op_id));
      await expect(b.enqueueBatch([makeCreateTaskInput(5), makeCreateTaskInput(1)])).rejects.toBeTruthy();
      expect(await a.getAll()).toEqual(ops);
      await a.clearPending();
      await expect(b.enqueue(makeCreateTaskInput(6))).resolves.toMatchObject({ client_seq: 5 });

      await a.setCursor(10);
      await b.setCursor(4);
      expect(b.getCursor()).toBe(10);
    } finally {
      a.close();
      b.close();
    }
  });

  it('caps peekBatch at 200 ops and preserves monotonic order', async () => {
    const idb = new IDBFactory();
    const outbox = new SyncOutbox({ dbName: 'sync_test_batch_cap', indexedDB: idb });
    await outbox.init();

    const inputs = Array.from({ length: 240 }, (_, i) => makeCreateTaskInput(i + 1));
    await outbox.enqueueBatch(inputs);

    expect(await outbox.count()).toBe(240);
    const batch1 = await outbox.peekBatch(500);
    expect(batch1).toHaveLength(MAX_CLIENT_PUSH_BATCH);
    expect(batch1[0].client_seq).toBe(1);
    expect(batch1[199].client_seq).toBe(200);

    await outbox.removeByOpIds(batch1.map((o) => o.op_id));
    const batch2 = await outbox.peekBatch();
    expect(batch2).toHaveLength(40);
    expect(batch2[0].client_seq).toBe(201);
    expect(batch2[39].client_seq).toBe(240);
    outbox.close();
  });

  it('falls back cleanly to localStorage when IndexedDB is unavailable', async () => {
    const store = new Map<string, string>();
    const mockStorage = {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => void store.set(k, v),
      removeItem: (k: string) => void store.delete(k),
      clear: () => store.clear(),
      key: (i: number) => Array.from(store.keys())[i] ?? null,
      get length() {
        return store.size;
      },
    } as Storage;

    const outbox1 = new SyncOutbox({
      dbName: 'sync_test_ls',
      indexedDB: null,
      storage: mockStorage,
    });
    await outbox1.init();
    const deviceId = outbox1.getDeviceId();
    const op = await outbox1.enqueue(makeCreateTaskInput(10));
    outbox1.close();

    const outbox2 = new SyncOutbox({
      dbName: 'sync_test_ls',
      indexedDB: null,
      storage: mockStorage,
    });
    await outbox2.init();
    expect(outbox2.getDeviceId()).toBe(deviceId);
    expect((await outbox2.getAll()).map((o) => o.op_id)).toEqual([op.op_id]);
  });
});

describe('computeBackoffMs', () => {
  it('grows exponentially from 1s to 30s with bounded jitter', () => {
    expect(computeBackoffMs(0, { jitterRatio: 0 })).toBe(1_000);
    expect(computeBackoffMs(1, { jitterRatio: 0 })).toBe(2_000);
    expect(computeBackoffMs(2, { jitterRatio: 0 })).toBe(4_000);
    expect(computeBackoffMs(3, { jitterRatio: 0 })).toBe(8_000);
    expect(computeBackoffMs(4, { jitterRatio: 0 })).toBe(16_000);
    expect(computeBackoffMs(5, { jitterRatio: 0 })).toBe(30_000);
    expect(computeBackoffMs(12, { jitterRatio: 0 })).toBe(30_000);

    // Jitter keeps value in [75%, 100%] of raw delay
    const minJitter = computeBackoffMs(0, { jitterRatio: 0.25, random: () => 1 });
    const maxJitter = computeBackoffMs(0, { jitterRatio: 0.25, random: () => 0 });
    expect(minJitter).toBe(750);
    expect(maxJitter).toBe(1_000);
  });
});
