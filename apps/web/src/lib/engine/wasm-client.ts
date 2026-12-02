/**
 * Browser EngineClient implementation pairing `opending-wasm` with IndexedDB.
 *
 * Durability invariant:
 * - Every mutation commits durably in IndexedDB (`tx.oncomplete`) BEFORE
 *   `dispatch()` resolves or notifies subscribers.
 * - If IndexedDB fails (e.g. StorageQuotaError, StorageBlockedError, duplicate op),
 *   in-memory WASM state is rolled back to the pre-mutation snapshot and no event
 *   is emitted.
 */

import { IndexedDbStorage } from '../storage/indexeddb';
import {
  localTodayIso,
  type ActorType,
  type DispatchOptions,
  type DispatchResult,
  type DomainAction,
  type EngineClient,
  type EngineEvent,
  type EngineInitConfig,
  type ImportSummary,
  type QuickEntryParsed,
  type Snapshot,
  type ViewQuery,
  type ViewSnapshot,
} from './client';
import {
  createBrowserWasmRuntime,
  type WasmEngineInstance,
  type WasmRuntimeAdapter,
} from './wasm-loader';

export interface WasmEngineClientOptions {
  storage?: IndexedDbStorage;
  wasmRuntime?: WasmRuntimeAdapter;
}

function generateUuid(): string {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return crypto.randomUUID();
  }
  // RFC 4122 v4 fallback for environments without crypto.randomUUID.
  return 'xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx'.replace(/[xy]/g, (c) => {
    const r = Math.floor(Math.random() * 16);
    const v = c === 'x' ? r : (r & 0x3) | 0x8;
    return v.toString(16);
  });
}

export class WasmEngineClient implements EngineClient {
  private storage: IndexedDbStorage | null;
  private readonly wasmRuntime: WasmRuntimeAdapter;
  private engine: WasmEngineInstance | null = null;
  private readonly listeners = new Set<(event: EngineEvent) => void>();
  private userId = '';
  private actorType: ActorType = 'human';
  private initialized = false;
  private initPromise: Promise<void> | null = null;
  private closePromise: Promise<void> | null = null;
  private initGeneration = 0;
  private mutationQueue: Promise<unknown> = Promise.resolve();

  constructor(options: WasmEngineClientOptions = {}) {
    this.storage = options.storage ?? null;
    this.wasmRuntime = options.wasmRuntime ?? createBrowserWasmRuntime();
  }

  init(config: EngineInitConfig = {}): Promise<void> {
    if (this.closePromise) {
      return this.closePromise.then(() => this.init(config));
    }
    if (this.initialized) {
      return Promise.resolve();
    }
    if (this.initPromise) {
      return this.initPromise;
    }

    const generation = ++this.initGeneration;
    const pending = (async () => {
      const storage = (this.storage ??= new IndexedDbStorage({ dbName: config.dbName }));
      const preload = this.wasmRuntime.preload?.().catch(() => undefined);
      await storage.open();
      if (this.initGeneration !== generation) return;

      const [persistedSnapshot, storedUserId] = await Promise.all([
        storage.loadSnapshot(),
        storage.getMeta<string>('user_id'),
      ]);
      if (this.initGeneration !== generation) return;

      const userId = config.userId ?? storedUserId ?? generateUuid();
      config.onHydratedSnapshot?.(persistedSnapshot, userId);
      if (this.initGeneration !== generation) return;
      if (!storedUserId || (config.userId && config.userId !== storedUserId)) {
        await storage.setMeta('user_id', userId);
      }

      await preload;
      if (this.initGeneration !== generation) return;
      const createdEngine = await this.wasmRuntime.createEngine(JSON.stringify(persistedSnapshot));
      if (this.initGeneration !== generation) {
        createdEngine.free?.();
        return;
      }

      this.engine = createdEngine;
      this.userId = userId;
      this.actorType = config.actorType ?? 'human';
      this.initialized = true;
      this.initPromise = null;
      this.emit({ type: 'initialized' });
    })().catch((err) => {
      if (this.initGeneration === generation) {
        this.initPromise = null;
      }
      throw err;
    });

    this.initPromise = pending;
    return pending;
  }

  getUserId(): string {
    return this.userId;
  }

  subscribe(listener: (event: EngineEvent) => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  async dispatch(action: DomainAction, options: DispatchOptions = {}): Promise<DispatchResult> {
    return this.enqueueMutation(async ({ engine, storage }) => {
      const previousSnapshotJson = engine.export_snapshot_json();
      const envelope = {
        action,
        meta: {
          op_id: options.opId ?? generateUuid(),
          actor_id: options.actorId ?? this.userId,
          actor_type: options.actorType ?? this.actorType,
          timestamp_ms: options.timestampMs ?? Date.now(),
        },
        capabilities: options.capabilities ?? { allow_permanent_purge: false },
        today: options.today ?? localTodayIso(),
      };

      const result = engine.apply_action(JSON.stringify(envelope)) as DispatchResult;

      try {
        await storage.commitMutation({
          op: result.op,
          deltas: result.entity_deltas,
        });
      } catch (storageErr) {
        // Roll back in-memory WASM state so it never diverges from durable IndexedDB.
        engine.import_snapshot_json(previousSnapshotJson);
        throw storageErr;
      }

      this.emit({ type: 'mutation_committed', result });
      return result;
    });
  }

  async queryView(view: ViewQuery): Promise<ViewSnapshot> {
    const { engine } = this.requireReady();
    const query = {
      view: view.view,
      today: view.today ?? localTodayIso(),
      user_id: view.user_id ?? this.userId,
    };
    return engine.query_view(JSON.stringify(query)) as ViewSnapshot;
  }

  async exportJson(): Promise<string> {
    const { engine } = this.requireReady();
    return engine.export_snapshot_json();
  }

  async importJson(payload: string): Promise<ImportSummary> {
    return this.enqueueMutation(async ({ engine, storage }) => {
      const previousSnapshotJson = engine.export_snapshot_json();
      const summary = engine.import_snapshot_json(payload) as ImportSummary;
      const normalizedSnapshot = JSON.parse(engine.export_snapshot_json()) as Snapshot;

      try {
        await storage.replaceSnapshot(normalizedSnapshot);
      } catch (storageErr) {
        engine.import_snapshot_json(previousSnapshotJson);
        throw storageErr;
      }

      this.emit({ type: 'snapshot_imported', summary });
      return summary;
    });
  }

  private enqueueMutation<T>(
    mutate: (ready: ReturnType<WasmEngineClient['requireReady']>) => Promise<T>,
  ): Promise<T> {
    const generation = this.initGeneration;
    const pendingInit = this.initPromise;
    const run = async (): Promise<T> => {
      if (pendingInit) await pendingInit;
      if (this.initGeneration !== generation) {
        throw new Error('WasmEngineClient closed before the mutation could run');
      }
      return mutate(this.requireReady());
    };
    const next = this.mutationQueue.then(run, run);
    this.mutationQueue = next.then(
      () => undefined,
      () => undefined,
    );
    return next;
  }

  async parseQuickEntry(input: string, todayIso?: string): Promise<QuickEntryParsed> {
    const { engine } = this.requireReady();
    return engine.parse_quick_entry(input, todayIso ?? localTodayIso()) as QuickEntryParsed;
  }

  close(): Promise<void> {
    if (this.closePromise) return this.closePromise;
    this.initialized = false;
    this.initGeneration += 1;
    const pendingInit = this.initPromise;
    this.initPromise = null;
    this.listeners.clear();

    this.closePromise = (async () => {
      if (pendingInit) await pendingInit.catch(() => undefined);
      await this.mutationQueue;
      this.engine?.free?.();
      this.engine = null;
      this.storage?.close();
    })().finally(() => {
      this.closePromise = null;
    });
    return this.closePromise;
  }

  private requireReady(): { engine: WasmEngineInstance; storage: IndexedDbStorage } {
    if (!this.initialized || !this.engine || !this.storage) {
      throw new Error('WasmEngineClient has not been initialized; call init() first');
    }
    return { engine: this.engine, storage: this.storage };
  }

  private emit(event: EngineEvent): void {
    for (const listener of this.listeners) {
      listener(event);
    }
  }
}
