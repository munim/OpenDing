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

import { IndexedDbStorage, StorageSnapshotConflictError } from '../storage/indexeddb';
import { TabCoordinator } from '../sync/tabCoordinator';
import {
  localTodayIso,
  publicSnapshot,
  type ActorType,
  type DispatchOptions,
  type DispatchResult,
  type DomainAction,
  type EngineClient,
  type EngineEvent,
  type EngineInitConfig,
  type ImportSummary,
  type QuickEntryParsed,
  type StoredSnapshot,
  type SyncSnapshotInstall,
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
  private tabCoordinator: TabCoordinator | null = null;
  private snapshotRevision = 0;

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

      // Register before reading so a commit during the preview/WASM boot cannot be missed.
      this.tabCoordinator = new TabCoordinator(storage.dbName, (message) => {
        if (message.type !== 'sync_completed') this.scheduleSnapshotReload(generation);
      });
      const [{ snapshot: persistedSnapshot, revision }, storedUserId] = await Promise.all([
        storage.loadSnapshotState(),
        storage.getMeta<string>('user_id'),
      ]);
      if (this.initGeneration !== generation) return;

      const userId = config.userId ?? storedUserId ?? await storage.getOrSetMeta('user_id', generateUuid());
      if (this.initGeneration !== generation) return;
      config.onHydratedSnapshot?.(publicSnapshot(persistedSnapshot), userId);
      if (this.initGeneration !== generation) return;
      if (config.userId && config.userId !== storedUserId) {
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
      this.snapshotRevision = revision;
      this.userId = userId;
      this.actorType = config.actorType ?? 'human';
      this.initialized = true;
      this.initPromise = null;
      this.emit({ type: 'initialized' });
    })().catch((err) => {
      if (this.initGeneration === generation) {
        this.initPromise = null;
        this.tabCoordinator?.dispose();
        this.tabCoordinator = null;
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
    const opId = options.opId ?? generateUuid();
    const timestampMs = options.timestampMs ?? Date.now();
    return this.commitWithRebase(async ({ engine, storage }, revision) => {
      const envelope = {
        action,
        meta: {
          op_id: opId,
          actor_id: options.actorId ?? this.userId,
          actor_type: options.actorType ?? this.actorType,
          timestamp_ms: timestampMs,
        },
        capabilities: options.capabilities ?? { allow_permanent_purge: false },
        today: options.today ?? localTodayIso(),
      };

      const result = engine.apply_action(JSON.stringify(envelope)) as DispatchResult;

      await storage.commitMutation({ op: result.op, deltas: result.entity_deltas }, revision);
      return result;
    }, (result) => {
      this.tabCoordinator?.broadcast({ type: 'mutation_committed', opId: result.op.meta.op_id });
      if (this.initialized) {
        this.emit({
          type: 'mutation_committed', result, deltas: result.entity_deltas, revision: this.snapshotRevision,
        });
      }
    });
  }

  queryView(view: ViewQuery): Promise<ViewSnapshot> {
    return this.readCommitted((engine) => {
      const query = {
        view: view.view,
        today: view.today ?? localTodayIso(),
        user_id: view.user_id ?? this.userId,
      };
      return engine.query_view(JSON.stringify(query)) as ViewSnapshot;
    });
  }

  exportJson(): Promise<string> {
    return this.readCommitted((engine) => {
      const payload = engine.export_snapshot_json();
      const snapshot = JSON.parse(payload) as StoredSnapshot;
      return snapshot.tag_state_v1 ? JSON.stringify(publicSnapshot(snapshot)) : payload;
    });
  }

  importJson(payload: string): Promise<ImportSummary> {
    return this.replaceSnapshot(() => {
      const snapshot = JSON.parse(payload) as Partial<SyncSnapshotInstall>;
      if (snapshot && typeof snapshot === 'object') {
        delete snapshot.tag_state_v1;
        delete snapshot.sync_replay_v1;
      }
      return snapshot as StoredSnapshot;
    });
  }

  transformSnapshotJson(transform: (payload: string) => string): Promise<ImportSummary> {
    return this.replaceSnapshot((previous) => {
      const next = JSON.parse(transform(JSON.stringify(previous))) as StoredSnapshot;
      // An ordinary transform (such as scope eviction) doesn't replace tag merge state.
      if (next && typeof next === 'object' && !('tag_state_v1' in next)) {
        next.tag_state_v1 = previous.tag_state_v1;
      }
      return next;
    });
  }

  private replaceSnapshot(
    build: (previous: StoredSnapshot) => StoredSnapshot,
  ): Promise<ImportSummary> {
    return this.commitWithRebase(async ({ engine, storage }, revision, previous) => {
      const next = build(JSON.parse(previous) as StoredSnapshot);
      const summary = engine.import_snapshot_json(JSON.stringify(next)) as ImportSummary;
      const normalizedSnapshot = JSON.parse(engine.export_snapshot_json()) as StoredSnapshot;
      await storage.replaceSnapshot(normalizedSnapshot, revision);
      return summary;
    }, (summary) => {
      this.tabCoordinator?.broadcast({ type: 'snapshot_replaced' });
      if (this.initialized) this.emit({ type: 'snapshot_imported', summary });
    });
  }

  private commitWithRebase<T>(
    commit: (ready: ReturnType<WasmEngineClient['requireReady']>, revision: number, previous: string) => Promise<T>,
    notify: (result: T) => void,
  ): Promise<T> {
    const generation = this.initGeneration;
    return this.enqueueMutation((ready) => ready.coordinator.withLock('snapshot', async () => {
      // Web Locks avoid contention. The IndexedDB revision check is still required:
      // a tab without Web Locks can write concurrently and broadcasts can be lost.
      for (let attempt = 0; ; attempt += 1) {
        await this.reloadSnapshot(ready, generation);
        this.requireGeneration(generation);
        const revision = this.snapshotRevision;
        const previous = ready.engine.export_snapshot_json();
        let result: T;
        try {
          result = await commit(ready, revision, previous);
        } catch (err) {
          ready.engine.import_snapshot_json(previous);
          if (err instanceof StorageSnapshotConflictError && attempt < 4) continue;
          throw err;
        }
        this.snapshotRevision = revision + 1;
        // Siblings still need the invalidation if close started during a durable commit.
        notify(result);
        return result;
      }
    }));
  }

  private async reloadSnapshot(
    { engine, storage }: ReturnType<WasmEngineClient['requireReady']>,
    generation: number,
  ): Promise<void> {
    this.requireGeneration(generation);
    const { revision, snapshot } = await storage.loadSnapshotState(this.snapshotRevision);
    this.requireGeneration(generation);
    if (!snapshot) return;
    const summary = engine.import_snapshot_json(JSON.stringify(snapshot)) as ImportSummary;
    this.snapshotRevision = revision;
    // Even a CAS rebase (with no tab broadcast) changes the base of subsequent deltas.
    this.emit({ type: 'snapshot_imported', summary });
  }

  private scheduleSnapshotReload(generation: number): void {
    if (this.initGeneration !== generation) return;
    void this.enqueueMutation((ready) => this.reloadSnapshot(ready, generation)).catch((err: unknown) => {
      if (this.initGeneration === generation) console.error('Could not reload the local snapshot', err);
    });
  }

  private requireGeneration(generation: number): void {
    if (this.initGeneration !== generation) {
      throw new Error('WasmEngineClient closed before the mutation could run');
    }
  }

  private enqueueMutation<T>(
    mutate: (ready: ReturnType<WasmEngineClient['requireReady']>) => Promise<T>,
  ): Promise<T> {
    const generation = this.initGeneration;
    const pendingInit = this.initPromise;
    const run = async (): Promise<T> => {
      if (pendingInit) await pendingInit;
      this.requireGeneration(generation);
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
      this.tabCoordinator?.dispose();
      this.tabCoordinator = null;
      this.engine?.free?.();
      this.engine = null;
      this.storage?.close();
    })().finally(() => {
      this.closePromise = null;
    });
    return this.closePromise;
  }

  private async readCommitted<T>(read: (engine: WasmEngineInstance) => T): Promise<T> {
    const { engine } = this.requireReady();
    const generation = this.initGeneration;
    // A snapshot read must not adopt a speculative mutation that can still roll back.
    await this.mutationQueue;
    this.requireGeneration(generation);
    return read(engine);
  }

  private requireReady(): { engine: WasmEngineInstance; storage: IndexedDbStorage; coordinator: TabCoordinator } {
    if (!this.initialized || !this.engine || !this.storage || !this.tabCoordinator) {
      throw new Error('WasmEngineClient has not been initialized; call init() first');
    }
    return { engine: this.engine, storage: this.storage, coordinator: this.tabCoordinator };
  }

  private emit(event: EngineEvent): void {
    for (const listener of this.listeners) {
      listener(event);
    }
  }
}
