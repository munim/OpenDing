import {
  MAX_CLIENT_PUSH_BATCH,
  PROTOCOL_VERSION,
  type OpEnvelope,
  type RejectedOpRecord,
} from './types';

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
  setMeta(key: string, value: unknown): Promise<void>;
  putOps(ops: OpEnvelope[]): Promise<void>;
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

  async setMeta(key: string, value: unknown): Promise<void> {
    const db = await this.open();
    return new Promise<void>((resolve, reject) => {
      const tx = db.transaction([STORE_META], 'readwrite');
      tx.oncomplete = () => resolve();
      tx.onerror = () => reject(tx.error);
      tx.onabort = () => reject(tx.error ?? new Error('Sync meta write aborted'));
      tx.objectStore(STORE_META).put({ key, value });
    });
  }

  async putOps(ops: OpEnvelope[]): Promise<void> {
    if (ops.length === 0) return;
    const db = await this.open();
    return new Promise<void>((resolve, reject) => {
      const tx = db.transaction([STORE_OUTBOX], 'readwrite');
      tx.oncomplete = () => resolve();
      tx.onerror = () => reject(tx.error);
      tx.onabort = () => reject(tx.error ?? new Error('Sync outbox write aborted'));
      const store = tx.objectStore(STORE_OUTBOX);
      for (const op of ops) {
        store.put(op);
      }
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

class StorageFallbackOutboxBackend implements OutboxBackend {
  private readonly prefix: string;
  private readonly storage: Storage | null;
  private readonly memMeta = new Map<string, unknown>();
  private memOps: OpEnvelope[] = [];

  constructor(dbName: string, storage: Storage | null) {
    this.prefix = `opending_sync_fb:${dbName}:`;
    this.storage = storage;
  }

  async init(): Promise<void> {
    if (!this.storage) return;
    try {
      const rawOps = this.storage.getItem(`${this.prefix}ops`);
      if (rawOps) {
        const parsed = JSON.parse(rawOps) as OpEnvelope[];
        if (Array.isArray(parsed)) {
          this.memOps = parsed.sort((a, b) => a.client_seq - b.client_seq);
        }
      }
      const rawMeta = this.storage.getItem(`${this.prefix}meta`);
      if (rawMeta) {
        const parsed = JSON.parse(rawMeta) as Record<string, unknown>;
        for (const [k, v] of Object.entries(parsed)) {
          this.memMeta.set(k, v);
        }
      }
    } catch {
      // Ignore corrupt fallback data
    }
  }

  private persistOps(): void {
    if (!this.storage) return;
    try {
      this.storage.setItem(`${this.prefix}ops`, JSON.stringify(this.memOps));
    } catch {
      // Ignore storage quota or private mode failures
    }
  }

  private persistMeta(): void {
    if (!this.storage) return;
    try {
      const obj = Object.fromEntries(this.memMeta.entries());
      this.storage.setItem(`${this.prefix}meta`, JSON.stringify(obj));
    } catch {
      // Ignore storage quota or private mode failures
    }
  }

  async getMeta<T>(key: string): Promise<T | undefined> {
    return this.memMeta.get(key) as T | undefined;
  }

  async setMeta(key: string, value: unknown): Promise<void> {
    this.memMeta.set(key, value);
    this.persistMeta();
  }

  async putOps(ops: OpEnvelope[]): Promise<void> {
    if (ops.length === 0) return;
    const bySeq = new Map<number, OpEnvelope>(this.memOps.map((op) => [op.client_seq, op]));
    for (const op of ops) {
      bySeq.set(op.client_seq, op);
    }
    this.memOps = Array.from(bySeq.values()).sort((a, b) => a.client_seq - b.client_seq);
    this.persistOps();
  }

  async getAllOps(): Promise<OpEnvelope[]> {
    return this.memOps.map((op) => ({ ...op }));
  }

  async deleteByOpIds(opIds: readonly string[]): Promise<number> {
    if (opIds.length === 0) return 0;
    const idSet = new Set(opIds);
    const before = this.memOps.length;
    this.memOps = this.memOps.filter((op) => !idSet.has(op.op_id));
    const removed = before - this.memOps.length;
    if (removed > 0) {
      this.persistOps();
    }
    return removed;
  }

  async clearOps(): Promise<void> {
    this.memOps = [];
    this.persistOps();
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
  private lastClientSeq = 0;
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

      const storedDevice = await this.backend.getMeta<string>(META_DEVICE_ID);
      if (storedDevice && storedDevice.trim().length > 0) {
        this.deviceId = storedDevice;
      } else {
        this.deviceId = this.generateId();
        await this.backend.setMeta(META_DEVICE_ID, this.deviceId);
      }

      const storedSeq = await this.backend.getMeta<number>(META_LAST_CLIENT_SEQ);
      const existingOps = await this.backend.getAllOps();
      const maxOpSeq = existingOps.reduce((max, op) => Math.max(max, op.client_seq), 0);
      this.lastClientSeq = Math.max(typeof storedSeq === 'number' ? storedSeq : 0, maxOpSeq);

      const storedCursor = await this.backend.getMeta<number>(META_SERVER_CURSOR);
      this.serverCursor = typeof storedCursor === 'number' && storedCursor >= 0 ? storedCursor : 0;

      const storedSyncedAt = await this.backend.getMeta<number | null>(META_LAST_SYNCED_AT);
      this.lastSyncedAt = typeof storedSyncedAt === 'number' ? storedSyncedAt : null;

      const storedRejected = await this.backend.getMeta<RejectedOpRecord[]>(META_REJECTED_OPS);
      this.rejectedOps = Array.isArray(storedRejected) ? storedRejected : [];

      this.initialized = true;
      this.initPromise = null;
    })();

    return this.initPromise;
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

  async setCursor(cursor: number): Promise<void> {
    await this.init();
    return this.enqueueWrite(async () => {
      const next = Math.max(0, Math.floor(cursor));
      this.serverCursor = next;
      await this.backend.setMeta(META_SERVER_CURSOR, next);
    });
  }

  async setLastSyncedAt(timestampMs: number | null): Promise<void> {
    await this.init();
    return this.enqueueWrite(async () => {
      this.lastSyncedAt = timestampMs;
      await this.backend.setMeta(META_LAST_SYNCED_AT, timestampMs);
    });
  }

  async addRejectedOps(records: readonly RejectedOpRecord[]): Promise<RejectedOpRecord[]> {
    await this.init();
    if (records.length === 0) return this.getRejectedOps();
    return this.enqueueWrite(async () => {
      const existingIds = new Set(this.rejectedOps.map((r) => r.opId));
      const merged = [...this.rejectedOps];
      for (const rec of records) {
        if (!existingIds.has(rec.opId)) {
          existingIds.add(rec.opId);
          merged.push(rec);
        }
      }
      // Keep the most recent 100 rejected diagnostics.
      this.rejectedOps = merged.slice(-100);
      await this.backend.setMeta(META_REJECTED_OPS, this.rejectedOps);
      return [...this.rejectedOps];
    });
  }

  async clearRejectedOps(): Promise<void> {
    await this.init();
    return this.enqueueWrite(async () => {
      this.rejectedOps = [];
      await this.backend.setMeta(META_REJECTED_OPS, []);
    });
  }

  async enqueue(input: EnqueueOpInput): Promise<OpEnvelope> {
    const [created] = await this.enqueueBatch([input]);
    return created;
  }

  async enqueueBatch(inputs: readonly EnqueueOpInput[]): Promise<OpEnvelope[]> {
    await this.init();
    if (inputs.length === 0) return [];

    return this.enqueueWrite(async () => {
      const envelopes: OpEnvelope[] = [];
      for (const input of inputs) {
        this.lastClientSeq += 1;
        envelopes.push({
          protocol_version: PROTOCOL_VERSION,
          op_id: input.op_id,
          actor_id: input.actor_id,
          actor_type: input.actor_type,
          timestamp_ms: input.timestamp_ms,
          client_seq: this.lastClientSeq,
          action: input.action,
        });
      }
      await this.backend.putOps(envelopes);
      await this.backend.setMeta(META_LAST_CLIENT_SEQ, this.lastClientSeq);
      return envelopes;
    });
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
