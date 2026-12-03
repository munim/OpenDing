import {
  MAX_CLIENT_PUSH_BATCH,
  PROTOCOL_VERSION,
  type OpEnvelope,
  type RejectedOpRecord,
} from './types';
import { TabCoordinator } from './tabCoordinator';

export const DEFAULT_SYNC_DB_NAME = 'opending_sync_v1';
const SYNC_DB_VERSION = 1;
const STORE_OUTBOX = 'op_outbox';
const STORE_META = 'sync_meta';

const META_DEVICE_ID = 'device_id';
const META_LAST_CLIENT_SEQ = 'last_client_seq';
const META_SERVER_CURSOR = 'server_cursor';
const META_LAST_SYNCED_AT = 'last_synced_at';
const META_REJECTED_OPS = 'rejected_ops';

export type EnqueueOpInput = Omit<OpEnvelope, 'protocol_version' | 'client_seq'>;

export interface SyncOutboxOptions {
  dbName?: string;
  indexedDB?: IDBFactory | null;
  storage?: Storage | null;
  generateId?: () => string;
}

interface OutboxBackend {
  init(): Promise<void>;
  getMeta<T>(key: string): Promise<T | undefined>;
  updateMeta<T>(key: string, update: (value: T | undefined) => T): Promise<T>;
  enqueueOps(inputs: readonly EnqueueOpInput[]): Promise<OpEnvelope[]>;
  getAllOps(): Promise<OpEnvelope[]>;
  deleteByOpIds(opIds: readonly string[]): Promise<number>;
  clearOps(): Promise<void>;
  close(): void;
}

function defaultGenerateUuid(): string {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return crypto.randomUUID();
  }
  return 'xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx'.replace(/[xy]/g, (c) => {
    const r = Math.floor(Math.random() * 16);
    const v = c === 'x' ? r : (r & 0x3) | 0x8;
    return v.toString(16);
  });
}

function createEnvelopes(inputs: readonly EnqueueOpInput[], lastSeq: number): OpEnvelope[] {
  return inputs.map((input, index) => ({
    ...input,
    protocol_version: PROTOCOL_VERSION,
    client_seq: lastSeq + index + 1,
  }));
}

class IndexedDbOutboxBackend implements OutboxBackend {
  private readonly dbName: string;
  private readonly factory: IDBFactory;
  private db: IDBDatabase | null = null;
  private opening: Promise<IDBDatabase> | null = null;

  constructor(dbName: string, factory: IDBFactory) {
    this.dbName = dbName;
    this.factory = factory;
  }

  async init(): Promise<void> {
    await this.open();
  }

  private open(): Promise<IDBDatabase> {
    if (this.db) return Promise.resolve(this.db);
    if (this.opening) return this.opening;

    this.opening = new Promise<IDBDatabase>((resolve, reject) => {
      let req: IDBOpenDBRequest;
      try {
        req = this.factory.open(this.dbName, SYNC_DB_VERSION);
      } catch (err) {
        this.opening = null;
        reject(err);
        return;
      }

      req.onupgradeneeded = () => {
        const db = req.result;
        if (!db.objectStoreNames.contains(STORE_OUTBOX)) {
          const store = db.createObjectStore(STORE_OUTBOX, { keyPath: 'client_seq' });
          store.createIndex('op_id', 'op_id', { unique: true });
        }
        if (!db.objectStoreNames.contains(STORE_META)) {
          db.createObjectStore(STORE_META, { keyPath: 'key' });
        }
      };

      req.onsuccess = () => {
        this.db = req.result;
        this.opening = null;
        resolve(this.db);
      };

      req.onerror = () => {
        this.opening = null;
        reject(req.error ?? new Error('Failed to open sync outbox IndexedDB'));
      };
    });

    return this.opening;
  }

  async getMeta<T>(key: string): Promise<T | undefined> {
    const db = await this.open();
    return new Promise<T | undefined>((resolve, reject) => {
      const tx = db.transaction([STORE_META], 'readonly');
      let result: T | undefined;
      tx.oncomplete = () => resolve(result);
      tx.onerror = () => reject(tx.error);
      tx.onabort = () => reject(tx.error ?? new Error('Sync meta read aborted'));
      const req = tx.objectStore(STORE_META).get(key) as IDBRequest<
        { key: string; value: T } | undefined
      >;
      req.onsuccess = () => {
        result = req.result?.value;
      };
    });
  }

  async updateMeta<T>(key: string, update: (value: T | undefined) => T): Promise<T> {
    const db = await this.open();
    return new Promise<T>((resolve, reject) => {
      const tx = db.transaction([STORE_META], 'readwrite');
      const meta = tx.objectStore(STORE_META);
      let value: T;
      tx.oncomplete = () => resolve(value);
      tx.onerror = () => reject(tx.error);
      tx.onabort = () => reject(tx.error ?? new Error('Sync meta write aborted'));
      const req = meta.get(key) as IDBRequest<{ value: T } | undefined>;
      req.onsuccess = () => {
        try {
          value = update(req.result?.value);
          meta.put({ key, value });
        } catch (err) {
          reject(err);
          tx.abort();
        }
      };
    });
  }

  async enqueueOps(inputs: readonly EnqueueOpInput[]): Promise<OpEnvelope[]> {
    const db = await this.open();
    return new Promise((resolve, reject) => {
      // IndexedDB serializes overlapping read/write transactions across connections.
      // Allocate the sequence and add the rows together (never overwrite a sibling's row).
      const tx = db.transaction([STORE_OUTBOX, STORE_META], 'readwrite');
      const store = tx.objectStore(STORE_OUTBOX);
      const meta = tx.objectStore(STORE_META);
      let envelopes: OpEnvelope[] = [];
      tx.oncomplete = () => resolve(envelopes);
      tx.onerror = (event) => reject((event.target as IDBRequest).error ?? tx.error);
      tx.onabort = () => reject(tx.error ?? new Error('Sync outbox write aborted'));
      const seq = meta.get(META_LAST_CLIENT_SEQ) as IDBRequest<{ value: number } | undefined>;
      const newest = store.openKeyCursor(null, 'prev');
      newest.onsuccess = () => {
        const lastSeq = Math.max(seq.result?.value ?? 0, Number(newest.result?.key ?? 0));
        envelopes = createEnvelopes(inputs, lastSeq);
        try {
          for (const op of envelopes) store.add(op);
          meta.put({ key: META_LAST_CLIENT_SEQ, value: lastSeq + envelopes.length });
        } catch (err) {
          reject(err);
          tx.abort();
        }
      };
    });
  }

  async getAllOps(): Promise<OpEnvelope[]> {
    const db = await this.open();
    return new Promise<OpEnvelope[]>((resolve, reject) => {
      const tx = db.transaction([STORE_OUTBOX], 'readonly');
      let rows: OpEnvelope[] = [];
      tx.oncomplete = () => {
        rows.sort((a, b) => a.client_seq - b.client_seq);
        resolve(rows);
      };
      tx.onerror = () => reject(tx.error);
      tx.onabort = () => reject(tx.error ?? new Error('Sync outbox read aborted'));
      const req = tx.objectStore(STORE_OUTBOX).getAll() as IDBRequest<OpEnvelope[]>;
      req.onsuccess = () => {
        rows = req.result ?? [];
      };
    });
  }

  async deleteByOpIds(opIds: readonly string[]): Promise<number> {
    if (opIds.length === 0) return 0;
    const db = await this.open();
    const idSet = new Set(opIds);
    return new Promise<number>((resolve, reject) => {
      const tx = db.transaction([STORE_OUTBOX], 'readwrite');
      let removed = 0;
      tx.oncomplete = () => resolve(removed);
      tx.onerror = () => reject(tx.error);
      tx.onabort = () => reject(tx.error ?? new Error('Sync outbox delete aborted'));
      const store = tx.objectStore(STORE_OUTBOX);
      const req = store.getAll() as IDBRequest<OpEnvelope[]>;
      req.onsuccess = () => {
        for (const row of req.result ?? []) {
          if (idSet.has(row.op_id)) {
            store.delete(row.client_seq);
            removed += 1;
          }
        }
      };
    });
  }

  async clearOps(): Promise<void> {
    const db = await this.open();
    return new Promise<void>((resolve, reject) => {
      const tx = db.transaction([STORE_OUTBOX], 'readwrite');
      tx.oncomplete = () => resolve();
      tx.onerror = () => reject(tx.error);
      tx.onabort = () => reject(tx.error ?? new Error('Sync outbox clear aborted'));
      tx.objectStore(STORE_OUTBOX).clear();
    });
  }

  close(): void {
    if (this.db) {
      this.db.close();
      this.db = null;
    }
    this.opening = null;
  }
}

interface FallbackState {
  meta: Record<string, unknown>;
  ops: OpEnvelope[];
}

class StorageFallbackOutboxBackend implements OutboxBackend {
  private readonly prefix: string;
  private readonly coordinator: TabCoordinator;
  private state: FallbackState = { meta: {}, ops: [] };

  constructor(dbName: string, private readonly storage: Storage | null) {
    this.prefix = `opending_sync_fb:${dbName}:`;
    this.coordinator = new TabCoordinator(dbName);
  }

  async init(): Promise<void> {
    // No database connection to open.
  }

  private read(): FallbackState {
    if (!this.storage) return { meta: { ...this.state.meta }, ops: [...this.state.ops] };
    const raw = this.storage.getItem(`${this.prefix}state`);
    if (raw) return JSON.parse(raw) as FallbackState;
    const ops = JSON.parse(this.storage.getItem(`${this.prefix}ops`) ?? '[]') as OpEnvelope[];
    const meta = JSON.parse(this.storage.getItem(`${this.prefix}meta`) ?? '{}') as FallbackState['meta'];
    return { ops: ops.sort((a, b) => a.client_seq - b.client_seq), meta };
  }

  private write<T>(update: (state: FallbackState) => T): Promise<T> {
    return this.coordinator.withLock('outbox-fallback', async () => {
      const state = this.read();
      const result = update(state);
      // Keep rows and sequence in one persisted value in the legacy fallback too.
      this.storage?.setItem(`${this.prefix}state`, JSON.stringify(state));
      this.state = state;
      return result;
    });
  }

  async getMeta<T>(key: string): Promise<T | undefined> {
    return this.read().meta[key] as T | undefined;
  }

  updateMeta<T>(key: string, update: (value: T | undefined) => T): Promise<T> {
    return this.write((state) => {
      const value = update(state.meta[key] as T | undefined);
      state.meta[key] = value;
      return value;
    });
  }

  enqueueOps(inputs: readonly EnqueueOpInput[]): Promise<OpEnvelope[]> {
    return this.write((state) => {
      const lastSeq = Math.max(Number(state.meta[META_LAST_CLIENT_SEQ] ?? 0), state.ops.at(-1)?.client_seq ?? 0);
      const envelopes = createEnvelopes(inputs, lastSeq);
      const ids = new Set(state.ops.map((op) => op.op_id));
      for (const op of envelopes) {
        if (ids.has(op.op_id)) throw new Error('Duplicate sync outbox op_id');
        ids.add(op.op_id);
      }
      state.ops.push(...envelopes);
      state.meta[META_LAST_CLIENT_SEQ] = lastSeq + envelopes.length;
      return envelopes;
    });
  }

  async getAllOps(): Promise<OpEnvelope[]> {
    return this.read().ops.map((op) => ({ ...op }));
  }

  deleteByOpIds(opIds: readonly string[]): Promise<number> {
    const idSet = new Set(opIds);
    return this.write((state) => {
      const before = state.ops.length;
      state.ops = state.ops.filter((op) => !idSet.has(op.op_id));
      return before - state.ops.length;
    });
  }

  clearOps(): Promise<void> {
    return this.write((state) => { state.ops = []; });
  }

  close(): void {
    // Nothing to close for localStorage/memory backend.
  }
}

function resolveDefaultStorage(override?: Storage | null): Storage | null {
  if (override !== undefined) return override;
  if (typeof window !== 'undefined') {
    try {
      return window.localStorage;
    } catch {
      return null;
    }
  }
  return null;
}

function resolveDefaultIndexedDb(override?: IDBFactory | null): IDBFactory | null {
  if (override !== undefined) return override;
  if (typeof globalThis !== 'undefined' && 'indexedDB' in globalThis && globalThis.indexedDB) {
    return globalThis.indexedDB;
  }
  return null;
}

/**
 * Durable offline operation outbox backed by IndexedDB with automatic
 * localStorage / in-memory fallback for restricted environments and unit tests.
 */
export class SyncOutbox {
  readonly dbName: string;
  private backend: OutboxBackend;
  private readonly fallbackStorage: Storage | null;
  private readonly generateId: () => string;

  private initialized = false;
  private initPromise: Promise<void> | null = null;
  private writeQueue: Promise<unknown> = Promise.resolve();

  private deviceId = '';
  private serverCursor = 0;
  private lastSyncedAt: number | null = null;
  private rejectedOps: RejectedOpRecord[] = [];

  constructor(options: SyncOutboxOptions = {}) {
    this.dbName = options.dbName ?? DEFAULT_SYNC_DB_NAME;
    this.fallbackStorage = resolveDefaultStorage(options.storage);
    this.generateId = options.generateId ?? defaultGenerateUuid;

    const idb = resolveDefaultIndexedDb(options.indexedDB);
    this.backend = idb
      ? new IndexedDbOutboxBackend(this.dbName, idb)
      : new StorageFallbackOutboxBackend(this.dbName, this.fallbackStorage);
  }

  init(): Promise<void> {
    if (this.initialized) return Promise.resolve();
    if (this.initPromise) return this.initPromise;

    this.initPromise = (async () => {
      try {
        await this.backend.init();
      } catch {
        // Gracefully degrade to localStorage/in-memory if IndexedDB is blocked.
        this.backend = new StorageFallbackOutboxBackend(this.dbName, this.fallbackStorage);
        await this.backend.init();
      }

      this.deviceId = await this.backend.updateMeta<string>(META_DEVICE_ID, (stored) =>
        stored?.trim() ? stored : this.generateId(),
      );
      await this.readSyncMetadata();
      this.initialized = true;
    })().finally(() => {
      this.initPromise = null;
    });

    return this.initPromise;
  }

  private async readSyncMetadata(): Promise<void> {
    const [cursor, syncedAt, rejected] = await Promise.all([
      this.backend.getMeta<number>(META_SERVER_CURSOR),
      this.backend.getMeta<number | null>(META_LAST_SYNCED_AT),
      this.backend.getMeta<RejectedOpRecord[]>(META_REJECTED_OPS),
    ]);
    this.serverCursor = typeof cursor === 'number' && cursor >= 0 ? cursor : 0;
    this.lastSyncedAt = typeof syncedAt === 'number' ? syncedAt : null;
    this.rejectedOps = Array.isArray(rejected) ? rejected : [];
  }

  async refresh(): Promise<number> {
    await this.init();
    return this.enqueueWrite(async () => {
      await this.readSyncMetadata();
      return (await this.backend.getAllOps()).length;
    });
  }

  private enqueueWrite<T>(fn: () => Promise<T>): Promise<T> {
    const next = this.writeQueue.then(fn, fn);
    this.writeQueue = next.then(
      () => undefined,
      () => undefined,
    );
    return next;
  }

  getDeviceId(): string {
    return this.deviceId;
  }

  getCursor(): number {
    return this.serverCursor;
  }

  getLastSyncedAt(): number | null {
    return this.lastSyncedAt;
  }

  getRejectedOps(): RejectedOpRecord[] {
    return [...this.rejectedOps];
  }

  async setCursor(cursor: number, replace = false): Promise<void> {
    await this.init();
    return this.enqueueWrite(async () => {
      const next = Math.max(0, Math.floor(cursor));
      this.serverCursor = await this.backend.updateMeta<number>(META_SERVER_CURSOR, (value) =>
        replace ? next : Math.max(value ?? 0, next),
      );
    });
  }

  async setLastSyncedAt(timestampMs: number | null): Promise<void> {
    await this.init();
    return this.enqueueWrite(async () => {
      this.lastSyncedAt = await this.backend.updateMeta<number | null>(META_LAST_SYNCED_AT, (value) =>
        timestampMs === null ? null : Math.max(value ?? 0, timestampMs),
      );
    });
  }

  async addRejectedOps(records: readonly RejectedOpRecord[]): Promise<RejectedOpRecord[]> {
    await this.init();
    if (records.length === 0) return this.getRejectedOps();
    return this.enqueueWrite(async () => {
      this.rejectedOps = await this.backend.updateMeta<RejectedOpRecord[]>(META_REJECTED_OPS, (stored) => {
        const merged = new Map((stored ?? []).map((r) => [r.opId, r]));
        for (const rec of records) {
          if (!merged.has(rec.opId)) merged.set(rec.opId, rec);
        }
        // Keep the most recent 100 rejected diagnostics.
        return [...merged.values()].slice(-100);
      });
      return [...this.rejectedOps];
    });
  }

  async clearRejectedOps(): Promise<void> {
    await this.init();
    return this.enqueueWrite(async () => {
      this.rejectedOps = await this.backend.updateMeta<RejectedOpRecord[]>(META_REJECTED_OPS, () => []);
    });
  }

  async enqueue(input: EnqueueOpInput): Promise<OpEnvelope> {
    const [created] = await this.enqueueBatch([input]);
    return created;
  }

  async enqueueBatch(inputs: readonly EnqueueOpInput[]): Promise<OpEnvelope[]> {
    await this.init();
    if (inputs.length === 0) return [];

    return this.enqueueWrite(() => this.backend.enqueueOps(inputs));
  }

  async peekBatch(limit: number = MAX_CLIENT_PUSH_BATCH): Promise<OpEnvelope[]> {
    await this.init();
    const all = await this.backend.getAllOps();
    const safeLimit = Math.max(1, Math.min(limit, MAX_CLIENT_PUSH_BATCH));
    return all.slice(0, safeLimit);
  }

  async getAll(): Promise<OpEnvelope[]> {
    await this.init();
    return this.backend.getAllOps();
  }

  async count(): Promise<number> {
    await this.init();
    const all = await this.backend.getAllOps();
    return all.length;
  }

  async removeByOpIds(opIds: readonly string[]): Promise<number> {
    await this.init();
    if (opIds.length === 0) return 0;
    return this.enqueueWrite(() => this.backend.deleteByOpIds(opIds));
  }

  async clearPending(): Promise<void> {
    await this.init();
    return this.enqueueWrite(() => this.backend.clearOps());
  }

  close(): void {
    this.backend.close();
    this.initialized = false;
    this.initPromise = null;
  }
}
