import { SvelteSet } from 'svelte/reactivity';
import {
  localTodayIso,
  type DispatchOptions,
  type DispatchResult,
  type DomainAction,
  type EngineClient,
  type EngineEvent,
  type Snapshot,
  type StoredSnapshot,
  type SyncSnapshotInstall,
  type TagSyncMetadata,
} from '../engine/client';
import { computeBackoffMs, type BackoffOptions } from './backoff';
import { SyncOutbox, type SyncOutboxOptions } from './outbox';
import { PresenceManager } from './presence.svelte';
import { TabCoordinator } from './tabCoordinator';
import {
  RealtimeClient,
  type EventSourceConstructorLike,
  type WebSocketConstructorLike,
} from './realtime';
import {
  applyRemoteOpsToEngine,
  buildMergeEnvelopesFromSnapshot,
  evictRevokedScope,
  isActivelyTyping,
  reconcileSnapshotWithOutbox,
  serverSnapshotToCoreSnapshot,
} from './reconcile';
import {
  SyncAuthError,
  SyncGoneError,
  SyncHttpError,
  SyncHttpTransport,
  SyncNetworkError,
  type FetchLike,
} from './transport';
import {
  DEFAULT_CLIENT_PULL_LIMIT,
  MAX_CLIENT_PUSH_BATCH,
  PROTOCOL_VERSION,
  type LiveDeltaEvent,
  type OpEnvelope,
  type PushResponse,
  type RealtimeTransportState,
  type RejectedOpRecord,
  type RemoteSyncConfig,
  type ScopeRevokedEvent,
  type ServerOpRecord,
  type SyncSnapshotResponse,
  type SyncState,
  type SyncStatusSnapshot,
} from './types';

export interface SyncRuntimeOptions {
  outbox?: SyncOutbox;
  outboxOptions?: SyncOutboxOptions;
  transport?: SyncHttpTransport;
  fetch?: FetchLike;
  WebSocket?: WebSocketConstructorLike | null;
  EventSource?: EventSourceConstructorLike | null;
  pushDebounceMs?: number;
  backoff?: BackoffOptions;
  now?: () => number;
  document?: Document | null;
  window?: Window | null;
  isOnline?: () => boolean;
  presenceRenewIntervalMs?: number;
  presenceTabId?: string;
}

const APPLIED_OP_CACHE_LIMIT = 5_000;
type TagAwareSnapshot = SyncSnapshotResponse & { tag_sync?: TagSyncMetadata };

export class SyncRuntime {
  status = $state<SyncState>({ kind: 'local_only' });
  pendingOps = $state<number>(0);
  lastSyncedAt = $state<number | null>(null);
  cursor = $state<number>(0);
  deviceId = $state<string>('');
  transport = $state<RealtimeTransportState>('disconnected');
  rejectedOps = $state<RejectedOpRecord[]>([]);
  remoteConfigured = $state<boolean>(false);
  deferredRemoteCount = $state<number>(0);

  readonly presence: PresenceManager;

  private readonly outbox: SyncOutbox;
  private readonly localWriteCoordinator: TabCoordinator;
  private readonly localWrites = new SvelteSet<Promise<unknown>>();
  private readonly http: SyncHttpTransport;
  private readonly realtime: RealtimeClient;
  private readonly pushDebounceMs: number;
  private readonly backoffOptions: BackoffOptions;
  private readonly now: () => number;
  private readonly docOverride?: Document | null;
  private readonly winOverride?: Window | null;
  private readonly isOnlineFn: () => boolean;

  private rawEngine: EngineClient | null = null;
  private remoteConfig: RemoteSyncConfig | null = null;
  private wrappedListeners: Array<(event: EngineEvent) => void> = [];
  private scopeRevokedListeners: Array<(event: ScopeRevokedEvent) => void> = [];
  private appliedOpIds: Record<string, true> = Object.create(null) as Record<string, true>;
  private appliedOpOrder: string[] = [];

  private rawUnsubscribe: (() => void) | null = null;
  private configGeneration = 0;
  private bootstrapped = false;
  private forceSnapshot = false;
  private lastRemoteScope: string | null = null;
  private readonly resolvedTagDeletes = new SvelteSet<string>();
  private suppressEngineNotifications = false;
  private syncInFlight: Promise<void> | null = null;
  private syncLockTail = Promise.resolve();
  private tabCoordinator: TabCoordinator | null = null;
  private syncAgainRequested = false;
  private pushDebounceTimer: ReturnType<typeof setTimeout> | null = null;
  private retryTimer: ReturnType<typeof setTimeout> | null = null;
  private retryAttempt = 0;

  private deferredRemoteOps: ServerOpRecord[] = [];
  private deferredLatestSeq = 0;
  private deferredSnapshot: SyncSnapshotResponse | null = null;
  private deferredRefreshPending = false;
  private flushFocusTimer: ReturnType<typeof setTimeout> | null = null;
  private lifecycleAttached = false;
  private disposed = false;
  private teardown: Promise<void> | null = null;

  constructor(options: SyncRuntimeOptions = {}) {
    this.outbox = options.outbox ?? new SyncOutbox(options.outboxOptions);
    this.localWriteCoordinator = new TabCoordinator(this.outbox.dbName);
    this.http = options.transport ?? new SyncHttpTransport({ fetch: options.fetch });
    this.pushDebounceMs = options.pushDebounceMs ?? 200;
    this.backoffOptions = options.backoff ?? {};
    this.now = options.now ?? (() => Date.now());
    this.docOverride = options.document;
    this.winOverride = options.window;
    this.isOnlineFn =
      options.isOnline ??
      (() => (typeof navigator === 'undefined' ? true : navigator.onLine !== false));

    this.realtime = new RealtimeClient({
      WebSocket: options.WebSocket,
      EventSource: options.EventSource,
      backoff: this.backoffOptions,
      onEvent: (event) => {
        void this.handleRealtimeEvent(event);
      },
      onTransportChange: (next) => {
        this.transport = next;
      },
      onOpen: () => {
        this.presence.resetRemoteState();
        this.presence.resendActive();
        // Catch up any deltas missed while disconnected.
        if (this.remoteConfig && this.status.kind !== 'auth_expired') {
          void this.triggerSync();
        }
      },
    });

    this.presence = new PresenceManager({
      getDeviceId: () => this.deviceId || this.outbox.getDeviceId(),
      tabId: options.presenceTabId,
      sendWsJson: (payload) => this.realtime.sendJson(payload),
      getRemoteConfig: () => this.remoteConfig,
      isOnline: () => this.isOnlineFn(),
      fetch: options.fetch,
      renewIntervalMs: options.presenceRenewIntervalMs,
      now: this.now,
    });
  }

  private getDoc(): Document | null {
    if (this.docOverride !== undefined) return this.docOverride;
    return typeof document !== 'undefined' ? document : null;
  }

  private getWin(): Window | null {
    if (this.winOverride !== undefined) return this.winOverride;
    return typeof window !== 'undefined' ? window : null;
  }

  private rememberAppliedOp(opId: string): void {
    if (this.appliedOpIds[opId]) return;
    this.appliedOpIds[opId] = true;
    this.appliedOpOrder.push(opId);
    if (this.appliedOpOrder.length > APPLIED_OP_CACHE_LIMIT) {
      const oldest = this.appliedOpOrder.shift();
      if (oldest) delete this.appliedOpIds[oldest];
    }
  }

  private getAppliedOpSetAdapter(): Set<string> {
    return {
      has: (opId: string) => Boolean(this.appliedOpIds[opId]),
      add: (opId: string) => {
        this.rememberAppliedOp(opId);
        return this.getAppliedOpSetAdapter();
      },
    } as unknown as Set<string>;
  }

  private isStale(gen: number, config: RemoteSyncConfig): boolean {
    return this.disposed || this.configGeneration !== gen || this.remoteConfig !== config;
  }

  private async advanceCursor(
    seq: number,
    config: RemoteSyncConfig,
    gen: number,
  ): Promise<void> {
    if (this.isStale(gen, config)) return;
    const next = Math.max(0, Math.floor(seq));
    if (next <= this.cursor) return;
    await this.outbox.setCursor(next);
    if (!this.isStale(gen, config)) this.cursor = this.outbox.getCursor();
  }

  private emitToWrappedListeners(event: EngineEvent): void {
    for (const listener of this.wrappedListeners) {
      listener(event);
    }
  }

  private subscribeToEngine(engine: EngineClient): void {
    this.rawUnsubscribe?.();
    this.rawUnsubscribe = engine.subscribe((event) => {
      if (this.disposed || this.suppressEngineNotifications || this.rawEngine !== engine) return;
      this.emitToWrappedListeners(event);
    });
  }

  private reactivate(): void {
    this.disposed = false;
    if (this.rawEngine && !this.rawUnsubscribe) this.subscribeToEngine(this.rawEngine);
  }

  /**
   * Wraps an `EngineClient` without modifying engine internals:
   * - Local `dispatch()` commits locally first (`<15ms`), never waits on network.
   * - When remote sync is configured, durably enqueues an `OpEnvelope` into `op_outbox`
   *   and triggers a debounced `200ms` background push.
   * - In `LocalOnly` mode (`configureRemote(null)`), behaves 100% locally with zero network I/O.
   */
  wrapEngine(engine: EngineClient): EngineClient {
    this.rawEngine = engine;
    this.subscribeToEngine(engine);
    const transformSnapshotJson = engine.transformSnapshotJson?.bind(engine);

    return {
      init: async (config) => {
        const teardown = this.teardown;
        if (this.disposed) await teardown;
        if (teardown !== this.teardown || this.rawEngine !== engine) return;
        this.reactivate();
        const isCurrent = () => !this.disposed && teardown === this.teardown && this.rawEngine === engine;
        await engine.init(config);
        if (!isCurrent()) return;
        await this.outbox.init();
        if (!isCurrent()) return;
        const pending = await this.outbox.count();
        if (isCurrent()) this.syncStateFromOutbox(pending);
      },
      dispatch: (action: DomainAction, options?: DispatchOptions): Promise<DispatchResult> => this.withLocalWriteLock(async () => {
        const config = this.remoteConfig;
        const gen = this.configGeneration;
        const effectiveOptions: DispatchOptions | undefined =
          config?.userId && !options?.actorId ? { ...options, actorId: config.userId } : options;
        const result = await engine.dispatch(action, effectiveOptions);
        this.rememberAppliedOp(result.op.meta.op_id);

        // A dispatch already committed locally must finish enqueueing during shutdown.
        // Native Desktop handles DeleteTag through its own durable sync worker.
        if (config && gen === this.configGeneration && (result.op.action.type !== 'delete_tag' || transformSnapshotJson)) {
          try {
            await this.outbox.enqueue({
              op_id: result.op.meta.op_id,
              actor_id: result.op.meta.actor_id,
              actor_type: result.op.meta.actor_type,
              timestamp_ms: result.op.meta.timestamp_ms,
              action: result.op.action,
            });
            if (this.isStale(gen, config)) return result;
            const pending = await this.outbox.count();
            if (this.isStale(gen, config)) return result;
            this.pendingOps = pending;
            if (!this.isOnlineFn()) {
              this.status = {
                kind: 'offline',
                pendingOps: this.pendingOps,
                lastSyncedAt: this.lastSyncedAt,
              };
            } else if (this.status.kind !== 'auth_expired') {
              this.scheduleDebouncedPush();
            }
          } catch (err) {
            if (this.isStale(gen, config)) return result;
            // The local mutation already committed; surface the sync failure without inviting a repeat edit.
            this.status = {
              kind: 'error',
              message: `Could not persist the sync operation: ${err instanceof Error ? err.message : String(err)}`,
              pendingOps: this.pendingOps,
              lastSyncedAt: this.lastSyncedAt,
              retryAt: null,
            };
          }
        }

        return result;
      }),
      queryView: (view) =>
        engine.queryView(
          this.remoteConfig?.userId && !view.user_id
            ? { ...view, user_id: this.remoteConfig.userId }
            : view,
        ),
      subscribe: (listener) => {
        if (!this.wrappedListeners.includes(listener)) {
          this.wrappedListeners.push(listener);
        }
        return () => {
          this.wrappedListeners = this.wrappedListeners.filter((l) => l !== listener);
        };
      },
      exportJson: () => engine.exportJson(),
      importJson: (payload) => this.withLocalWriteLock(() => engine.importJson(payload)),
      ...(transformSnapshotJson && {
        transformSnapshotJson: (transform: (payload: string) => string) =>
          this.withLocalWriteLock(() => transformSnapshotJson(transform)),
      }),
      parseQuickEntry: (input, todayIso) => engine.parseQuickEntry(input, todayIso),
      getUserId: () => this.remoteConfig?.userId || engine.getUserId(),
      close: async () => {
        try {
          if (this.rawEngine === engine) await this.dispose();
        } finally {
          await engine.close();
        }
      },
    };
  }

  getSyncStatus(): SyncStatusSnapshot {
    return {
      state: this.status,
      pendingOps: this.pendingOps,
      lastSyncedAt: this.lastSyncedAt,
      cursor: this.cursor,
      deviceId: this.deviceId,
      transport: this.transport,
      rejectedOps: [...this.rejectedOps],
      remoteConfigured: this.remoteConfigured,
      deferredRemoteCount: this.deferredRemoteCount,
    };
  }

  onScopeRevoked(listener: (event: ScopeRevokedEvent) => void): () => void {
    if (!this.scopeRevokedListeners.includes(listener)) {
      this.scopeRevokedListeners.push(listener);
    }
    return () => {
      this.scopeRevokedListeners = this.scopeRevokedListeners.filter((l) => l !== listener);
    };
  }

  async clearRejectedOps(): Promise<void> {
    if (this.disposed) return;
    const gen = this.configGeneration;
    const teardown = this.teardown;
    await this.outbox.clearRejectedOps();
    if (!this.disposed && gen === this.configGeneration && teardown === this.teardown) {
      this.rejectedOps = [];
    }
  }

  /**
   * Configures or disables remote synchronization.
   * Passing `null` returns cleanly to `LocalOnly` mode with zero network activity.
   */
  async configureRemote(config: RemoteSyncConfig | null): Promise<void> {
    const teardown = this.teardown;
    if (this.disposed) await teardown;
    if (teardown !== this.teardown) return;
    this.configGeneration += 1;
    const gen = this.configGeneration;
    this.clearTimers();
    this.resolvedTagDeletes.clear();

    if (this.remoteConfig !== null) {
      this.presence.endEditing();
      this.presence.clearAll();
      this.realtime.disconnect();
    }

    if (!config) {
      this.tabCoordinator?.dispose();
      this.tabCoordinator = null;
      this.remoteConfig = null;
      this.remoteConfigured = false;
      this.bootstrapped = false;
      this.forceSnapshot = false;
      this.retryAttempt = 0;
      this.deferredRemoteOps = [];
      this.deferredLatestSeq = 0;
      this.deferredSnapshot = null;
      this.deferredRefreshPending = false;
      this.deferredRemoteCount = 0;
      this.presence.clearAll();
      this.realtime.disconnect();
      this.detachLifecycleListeners();
      this.status = { kind: 'local_only' };
      return;
    }

    this.reactivate();
    this.presence.reset();
    this.remoteConfig = config;
    this.remoteConfigured = true;
    const scope = JSON.stringify([config.baseUrl, config.userId]);
    this.forceSnapshot = Boolean(this.rawEngine?.transformSnapshotJson) &&
      this.lastRemoteScope !== null && this.lastRemoteScope !== scope;
    this.lastRemoteScope = scope;
    this.retryAttempt = 0;
    this.deferredRemoteOps = [];
    this.deferredLatestSeq = 0;
    this.deferredSnapshot = null;
    this.deferredRefreshPending = false;
    this.deferredRemoteCount = 0;

    this.tabCoordinator ??= new TabCoordinator(this.outbox.dbName, (message) => {
      if (message.type === 'sync_completed') void this.handleSiblingSync();
    });
    this.bootstrapped = false;
    try {
      // Explicitly reopen if this config reactivates a disposed runtime.
      await this.outbox.init();
      if (this.isStale(gen, config)) return;
      await this.refreshSharedSyncState(config, gen);
    } catch (err) {
      await this.handleSyncFailure(err, config, gen);
      return;
    }
    if (this.isStale(gen, config)) return;
    this.attachLifecycleListeners();

    // Optional local-only task merge on fresh sign-in (`cursor === 0` with empty outbox).
    if (
      config.mergeLocalOnSignIn &&
      this.cursor === 0 &&
      this.pendingOps === 0 &&
      this.rawEngine
    ) {
      try {
        await this.withSyncLock(config, gen, async () => {
          await this.refreshSharedSyncState(config, gen);
          if (this.isStale(gen, config) || this.cursor > 0 || this.pendingOps > 0 || !this.rawEngine) return;
          const localJson = await this.rawEngine.exportJson();
          if (this.isStale(gen, config)) return;
          const localSnap = JSON.parse(localJson) as Snapshot;
          const actorId = config.userId || this.rawEngine.getUserId();
          const mergeInputs = buildMergeEnvelopesFromSnapshot(localSnap, actorId, 'human', this.now());
          if (mergeInputs.length > 0) {
            const enqueued = await this.outbox.enqueueBatch(mergeInputs);
            if (this.isStale(gen, config)) return;
            for (const env of enqueued) this.rememberAppliedOp(env.op_id);
            const pending = await this.outbox.count();
            if (!this.isStale(gen, config)) this.pendingOps = pending;
          }
        });
      } catch (err) {
        await this.handleSyncFailure(err, config, gen);
        return;
      }
    }

    if (this.isStale(gen, config)) return;

    if (!this.isOnlineFn()) {
      this.status = {
        kind: 'offline',
        pendingOps: this.pendingOps,
        lastSyncedAt: this.lastSyncedAt,
      };
      return;
    }

    await this.triggerSync();
    if (this.isStale(gen, config)) return;

    if (
      this.status.kind !== 'auth_expired' &&
      this.realtime.getState() === 'disconnected'
    ) {
      this.realtime.connect(config);
    }
  }

  /**
   * Forces a fresh snapshot resync (preserving unpushed outbox ops) and reconnects
   * the realtime stream so newly granted shared scopes are subscribed immediately.
   */
  async resyncFromSnapshot(): Promise<void> {
    const config = this.remoteConfig;
    const gen = this.configGeneration;
    if (!config || this.disposed) return;
    this.forceSnapshot = true;
    await this.triggerSync();
    if (!this.isStale(gen, config) && this.status.kind !== 'auth_expired') {
      this.realtime.connect(config);
    }
  }

  /**
   * Triggers an immediate push + pull synchronization pass (coalesced if already running).
   */
  async triggerSync(): Promise<void> {
    if (!this.remoteConfig || this.disposed) {
      return;
    }

    if (this.syncInFlight) {
      this.syncAgainRequested = true;
      return this.syncInFlight;
    }

    const teardown = this.teardown;
    const run = (async () => {
      do {
        this.syncAgainRequested = false;
        await this.performSyncPass();
      } while (teardown === this.teardown && this.syncAgainRequested && this.remoteConfig && !this.disposed);
    })();

    this.syncInFlight = run;
    try {
      await run;
    } finally {
      if (this.syncInFlight === run) this.syncInFlight = null;
    }
  }

  private withSyncLock(
    config: RemoteSyncConfig,
    gen: number,
    work: () => Promise<void>,
    { ifAvailable = false }: { ifAvailable?: boolean } = {},
  ): Promise<void | null> {
    // Wait for this runtime's work to release the lock before trying it. Only a sibling
    // should cause a nonblocking pass to skip. Work under the lock must not enqueue itself.
    const run = this.syncLockTail.then(() => {
      const coordinator = this.tabCoordinator;
      if (!coordinator || this.isStale(gen, config)) return;
      const apply = async () => {
        if (!this.isStale(gen, config)) await work();
      };
      return ifAvailable ? coordinator.withSyncLock('sync', apply) : coordinator.withLock('sync', apply);
    });
    this.syncLockTail = run.then(() => undefined, () => undefined);
    return run;
  }

  private async performSyncPass(): Promise<void> {
    const config = this.remoteConfig;
    const gen = this.configGeneration;
    if (!config || this.disposed) return;

    this.clearRetryTimer();
    this.clearPushDebounceTimer();

    try {
      const completed = await this.withSyncLock(config, gen, async () => {
        await this.refreshSharedSyncState(config, gen);
        if (this.isStale(gen, config)) return;
        await this.syncWhileLocked(config, gen);
      }, { ifAvailable: true });
      // A sibling may release without syncing newly enqueued work (or on failure).
      if (completed === null && !this.isStale(gen, config)) this.scheduleRetry();
    } catch (err) {
      await this.handleSyncFailure(err, config, gen);
    }
  }

  private async syncWhileLocked(config: RemoteSyncConfig, gen: number): Promise<void> {
    if (!this.isOnlineFn()) {
      this.status = {
        kind: 'offline',
        pendingOps: this.pendingOps,
        lastSyncedAt: this.lastSyncedAt,
      };
      return;
    }

    this.status = {
      kind: 'syncing',
      pendingOps: this.pendingOps,
      lastSyncedAt: this.lastSyncedAt,
    };

    // Capability is pass-local. A persisted clock or a positive response from a
    // previous pass cannot authorize a delete after a downgrade/account switch.
    let tagOwner: string | undefined;
    if (this.forceSnapshot || (!this.bootstrapped && this.cursor === 0 && !this.deferredRefreshPending)) {
      tagOwner = await this.bootstrapFromSnapshot(config, gen);
      if (this.isStale(gen, config)) return;
      this.forceSnapshot = false;
    } else if (!this.deferredRefreshPending && (await this.outbox.getAll()).some((op) =>
      op.action.type === 'delete_tag' && (!config.userId || config.userId === op.actor_id),
    )) {
      if (this.isStale(gen, config)) return;
      try {
        tagOwner = await this.bootstrapFromSnapshot(config, gen, false);
      } catch (err) {
        // A failed optional probe must not block compatible writes.
        if (err instanceof SyncAuthError) throw err;
      }
    }
    if (this.isStale(gen, config)) return;

    // 1. Flush durable outbox in <=200-op batches.
    await this.flushOutbox(config, gen, tagOwner);
    if (this.isStale(gen, config)) return;

    // 2. Paginated pull since cursor (handling 410 Gone transparently while preserving outbox).
    const recoveredTagOwner = await this.pullDeltasWithRecovery(config, gen);
    if (this.isStale(gen, config)) return;

    // 3. If a 410 recovery or merge re-queued pending ops, ensure they are flushed.
    if ((await this.outbox.count()) > 0) {
      if (this.isStale(gen, config)) return;
      await this.flushOutbox(config, gen, recoveredTagOwner);
      if (this.isStale(gen, config)) return;
    }

    const remainingOps = await this.outbox.count();
    if (this.isStale(gen, config)) return;

    this.pendingOps = remainingOps;
    const syncedAt = this.now();
    await this.outbox.setLastSyncedAt(syncedAt);
    if (this.isStale(gen, config)) return;

    this.lastSyncedAt = this.outbox.getLastSyncedAt() ?? syncedAt;
    this.retryAttempt = 0;
    this.status = { kind: 'synced', lastSyncedAt: this.lastSyncedAt };
    this.tabCoordinator?.broadcast({ type: 'sync_completed', cursor: this.cursor });

    if (this.realtime.getState() === 'disconnected') {
      this.realtime.connect(config);
    }
  }

  private async bootstrapFromSnapshot(
    config: RemoteSyncConfig,
    gen: number,
    required = true,
  ): Promise<string | undefined> {
    const serverSnapshot: TagAwareSnapshot = await this.http.fetchSnapshot(config);
    if (this.isStale(gen, config)) return;
    const owner = serverSnapshot.tag_sync?.owner_id;
    if (owner && config.userId && owner !== config.userId) {
      throw new SyncHttpError(409, 'Sync snapshot belongs to a different account');
    }
    if (!required && !owner) return;
    let tagOwner: string | undefined;
    if (this.rawEngine) {
      if (isActivelyTyping(this.getDoc())) {
        // Defer replacing snapshot AND persisting cursor until active text input loses focus
        // so reloading before focusout never loses deferred remote updates.
        this.deferredSnapshot = serverSnapshot;
        this.deferredRefreshPending = true;
        this.deferredLatestSeq = Math.max(this.deferredLatestSeq, serverSnapshot.latest_seq);
        this.deferredRemoteCount = Math.max(1, this.deferredRemoteOps.length + 1);
        return;
      }

      tagOwner = await this.applyServerSnapshot(serverSnapshot, config, gen);
      if (this.isStale(gen, config)) return;
      this.emitSnapshotRefreshed();
      if (this.isStale(gen, config)) return;
    }

    this.deferredSnapshot = null;
    this.deferredRefreshPending = false;
    this.deferredRemoteOps = [];
    this.deferredLatestSeq = 0;
    this.deferredRemoteCount = 0;
    await this.outbox.setCursor(serverSnapshot.latest_seq, true);
    if (this.isStale(gen, config)) return;
    this.cursor = this.outbox.getCursor();
    this.bootstrapped = true;
    return tagOwner;
  }

  private withLocalWriteLock<T>(apply: () => Promise<T>): Promise<T> {
    // Never hold this lock across HTTP. A sync pass may acquire it, but a local write
    // must not acquire the sync lock; it only schedules the next background pass.
    const closedError = () => new Error('Sync runtime closed before the write could start');
    if (this.disposed) return Promise.reject(closedError());
    const teardown = this.teardown;
    return this.localWriteCoordinator.withLock('snapshot-outbox', () => {
      if (this.disposed || teardown !== this.teardown) throw closedError();
      // Track only acquired work; shutdown must not wait on a sibling's lock.
      const work = Promise.resolve().then(() => {
        if (this.disposed) throw closedError();
        return apply();
      });
      this.localWrites.add(work);
      const forget = () => { this.localWrites.delete(work); };
      void work.then(forget, forget);
      return work;
    });
  }

  private applyServerSnapshot(snapshot: TagAwareSnapshot, config: RemoteSyncConfig, gen: number): Promise<string | undefined> {
    return this.withLocalWriteLock(async () => {
      if (this.isStale(gen, config)) return;
      const pending = await this.outbox.getAll();
      const engine = this.rawEngine;
      if (!engine || this.isStale(gen, config)) return;
      const metadata = snapshot.tag_sync;
      const owner = metadata?.owner_id ?? config.userId ?? engine.getUserId();
      const resolvedIds = new SvelteSet(pending.filter((op) =>
        metadata && op.actor_id === owner && this.resolvedTagDeletes.has(op.op_id),
      ).map((op) => op.op_id));
      const overlay = pending.filter((op) => op.action.type !== 'delete_tag' || (
        op.actor_id === owner && !resolvedIds.has(op.op_id)
      ));
      return this.withSuppressedEngineNotifications(async () => {
        if (!engine.transformSnapshotJson) {
          await reconcileSnapshotWithOutbox(engine, snapshot, overlay.filter((op) => op.action.type !== 'delete_tag'), this.getAppliedOpSetAdapter());
          return;
        }
        await engine.transformSnapshotJson((payload) => {
          if (this.isStale(gen, config)) throw new Error('Sync configuration changed during snapshot installation');
          const previous = JSON.parse(payload) as StoredSnapshot;
          const install: SyncSnapshotInstall = {
            ...serverSnapshotToCoreSnapshot(snapshot),
            // Legacy servers cannot supply tombstones. Retain the same owner's existing
            // projection when recovering a cursor; never carry it across owners.
            tag_state_v1: metadata ?? (previous.tag_state_v1?.owner_id === owner ? previous.tag_state_v1 : null),
            sync_replay_v1: {
              today: localTodayIso(),
              pending: overlay.map(({ action, actor_id, actor_type, op_id, timestamp_ms }) => ({
                action,
                meta: { actor_id, actor_type, op_id, timestamp_ms },
                synced: false,
              })),
            },
          };
          return JSON.stringify(install);
        });
        if (this.isStale(gen, config)) return;
        for (const op of overlay) this.rememberAppliedOp(op.op_id);
        if (resolvedIds.size > 0) {
          // Keep the delete retryable across crashes until authoritative state is durable,
          // regardless of whether the server accepted or rejected the optimistic delete.
          await this.outbox.removeByOpIds([...resolvedIds]);
          for (const id of resolvedIds) this.resolvedTagDeletes.delete(id);
        }
        return metadata?.owner_id;
      });
    });
  }

  private async flushOutbox(config: RemoteSyncConfig, gen: number, tagOwner?: string): Promise<void> {
    while (true) {
      if (this.isStale(gen, config)) return;
      const pending = await this.outbox.getAll();
      if (this.isStale(gen, config)) return;
      const batch = pending.filter((op) => op.action.type !== 'delete_tag' || (
        op.actor_id === tagOwner && !this.resolvedTagDeletes.has(op.op_id)
      )).slice(0, MAX_CLIENT_PUSH_BATCH);
      if (batch.length === 0) break;

      const resp = await this.http.pushOps(config, {
        protocol_version: PROTOCOL_VERSION,
        device_id: this.outbox.getDeviceId(),
        ops: batch,
      });
      if (this.isStale(gen, config)) return;

      const deleteResolved = await this.processPushResponse(batch, resp, config, gen);
      if (this.isStale(gen, config)) return;
      if (deleteResolved) {
        // v1 pull/live intentionally never carry DeleteTag. Fetch the resulting snapshot.
        tagOwner = await this.bootstrapFromSnapshot(config, gen, false);
        if (this.isStale(gen, config)) return;
      }
      const pendingCount = await this.outbox.count();
      if (this.isStale(gen, config)) return;
      this.pendingOps = pendingCount;
    }
  }

  private async processPushResponse(
    batch: readonly OpEnvelope[],
    resp: PushResponse,
    config: RemoteSyncConfig,
    gen: number,
  ): Promise<boolean> {
    const byOpId: Record<string, OpEnvelope> = Object.create(null) as Record<string, OpEnvelope>;
    for (const env of batch) {
      byOpId[env.op_id] = env;
    }
    const removableMap: Record<string, true> = Object.create(null) as Record<string, true>;

    for (const id of resp.accepted_op_ids ?? []) {
      removableMap[id] = true;
      this.rememberAppliedOp(id);
    }
    for (const id of resp.duplicate_op_ids ?? []) {
      removableMap[id] = true;
      this.rememberAppliedOp(id);
    }

    const rejectedMap: Record<string, RejectedOpRecord> = Object.create(null) as Record<
      string,
      RejectedOpRecord
    >;
    const nowTs = this.now();

    for (const rej of resp.rejected ?? []) {
      removableMap[rej.op_id] = true;
      const env = byOpId[rej.op_id];
      rejectedMap[rej.op_id] = {
        opId: rej.op_id,
        code: rej.code,
        reason: rej.reason,
        actionType: env?.action.type ?? 'unknown',
        rejectedAt: nowTs,
      };
    }

    for (const ack of resp.acks ?? []) {
      if (ack.status === 'applied' || ack.status === 'duplicate') {
        removableMap[ack.op_id] = true;
        this.rememberAppliedOp(ack.op_id);
      } else if (ack.status === 'rejected') {
        removableMap[ack.op_id] = true;
        if (!rejectedMap[ack.op_id]) {
          const env = byOpId[ack.op_id];
          rejectedMap[ack.op_id] = {
            opId: ack.op_id,
            code: ack.error?.code ?? 'rejected',
            reason: ack.error?.message ?? 'Operation rejected by server',
            actionType: env?.action.type ?? 'unknown',
            rejectedAt: nowTs,
          };
        }
      }
    }

    const rejectedList = Object.values(rejectedMap);
    if (rejectedList.length > 0) {
      const rejectedOps = await this.outbox.addRejectedOps(rejectedList);
      if (this.isStale(gen, config)) return false;
      this.rejectedOps = rejectedOps;
    }

    const acknowledged = batch.filter((op) => removableMap[op.op_id]);
    if (acknowledged.length === 0) {
      throw new SyncHttpError(500, 'Server did not acknowledge pushed operation batch');
    }
    let deleteResolved = false;
    const removableIds: string[] = [];
    for (const op of acknowledged) {
      if (op.action.type === 'delete_tag') {
        this.resolvedTagDeletes.add(op.op_id);
        deleteResolved = true;
      } else {
        removableIds.push(op.op_id);
      }
    }
    if (removableIds.length > 0) await this.outbox.removeByOpIds(removableIds);
    return deleteResolved;
  }

  private async pullDeltasWithRecovery(config: RemoteSyncConfig, gen: number): Promise<string | undefined> {
    // Keep pagination cursor in memory during pull; only persist durable cursor when ops are applied.
    let since = Math.max(this.cursor, this.deferredLatestSeq);
    let hasMore = true;
    let pages = 0;

    while (hasMore && pages < 1_000) {
      if (this.isStale(gen, config)) return;
      pages += 1;
      try {
        const page = await this.http.pullOps(config, since, DEFAULT_CLIENT_PULL_LIMIT);
        if (this.isStale(gen, config)) return;

        // Apply any persisted scope revocations first.
        for (const notice of page.revoked_scopes ?? []) {
          await this.applyScopeRevocation(notice.resource_type, notice.resource_id, config, gen);
          if (this.isStale(gen, config)) return;
        }

        let deferred = this.deferredRefreshPending || this.deferredRemoteOps.length > 0;
        if (page.ops.length > 0) {
          const ingest = await this.ingestRemoteOps(page.ops, page.next_seq, config, gen);
          if (this.isStale(gen, config) || ingest.resynced) {
            return;
          }
          if (ingest.deferred) {
            deferred = true;
          }
        }

        const nextSeq = Math.max(since, page.next_seq ?? page.next_cursor ?? since);
        since = nextSeq;

        if (deferred || this.deferredRefreshPending || this.deferredRemoteOps.length > 0) {
          this.deferredLatestSeq = Math.max(this.deferredLatestSeq, nextSeq);
        } else {
          await this.advanceCursor(nextSeq, config, gen);
          if (this.isStale(gen, config)) return;
        }

        hasMore = Boolean(page.has_more) && nextSeq < (page.latest_seq ?? nextSeq + 1);
      } catch (err) {
        if (this.isStale(gen, config)) return;
        if (err instanceof SyncGoneError) {
          // 410 Gone: re-bootstrap without losing unpushed operations.
          return this.bootstrapFromSnapshot(config, gen);
        }
        throw err;
      }
    }
    return undefined;
  }

  private async handleRealtimeEvent(event: LiveDeltaEvent): Promise<void> {
    const config = this.remoteConfig;
    const gen = this.configGeneration;
    if (!config || this.disposed) return;

    if (event.type === 'heartbeat') {
      return;
    }

    if (event.type === 'presence_update' || event.type === 'presence_snapshot') {
      this.presence.handleEvent(event);
      return;
    }

    if (event.type === 'resync_required') {
      void this.triggerSync();
      return;
    }

    await this.withSyncUpdateLock(config, gen, async () => {
      if (event.type === 'scope_revoked') {
        await this.applyScopeRevocation(event.resource_type, event.resource_id, config, gen);
        return;
      }
      if (event.type !== 'ops_available' || event.latest_seq <= this.cursor) return;
      const ops = event.ops.filter((op) => op.server_seq > this.cursor);
      const ingest = await this.ingestRemoteOps(ops, event.latest_seq, config, gen);
      if (this.isStale(gen, config)) return;
      if (ingest.resynced) return;

      if (ingest.deferred || this.deferredRefreshPending || this.deferredRemoteOps.length > 0) {
        // Keep cursor in memory only until deferred updates are actually applied on focusout.
        this.deferredLatestSeq = Math.max(this.deferredLatestSeq, event.latest_seq);
        return;
      }

      await this.advanceCursor(event.latest_seq, config, gen);
      if (this.isStale(gen, config)) return;
      const syncedAt = this.now();
      await this.outbox.setLastSyncedAt(syncedAt);
      if (this.isStale(gen, config)) return;
      this.lastSyncedAt = this.outbox.getLastSyncedAt() ?? syncedAt;
      if (this.pendingOps === 0 && this.status.kind !== 'auth_expired') {
        this.status = { kind: 'synced', lastSyncedAt: this.lastSyncedAt };
      }
    });
  }

  private async withSyncUpdateLock(
    config: RemoteSyncConfig,
    gen: number,
    apply: () => Promise<void>,
  ): Promise<void> {
    try {
      await this.withSyncLock(config, gen, async () => {
        await this.refreshSharedSyncState(config, gen);
        if (this.isStale(gen, config)) return;
        const before = this.cursor;
        await apply();
        if (!this.isStale(gen, config) && this.cursor !== before) {
          this.tabCoordinator?.broadcast({ type: 'sync_completed', cursor: this.cursor });
        }
      });
    } catch (err) {
      await this.handleSyncFailure(err, config, gen);
    }
  }

  private async ingestRemoteOps(
    ops: readonly ServerOpRecord[],
    latestSeq: number,
    config: RemoteSyncConfig,
    gen: number,
  ): Promise<{ appliedCount: number; deferred: boolean; resynced: boolean }> {
    if (!this.rawEngine) {
      return { appliedCount: 0, deferred: false, resynced: false };
    }

    const unseen = ops.filter((rec) => !this.appliedOpIds[rec.envelope.op_id]);
    if (unseen.length === 0) {
      return { appliedCount: 0, deferred: false, resynced: false };
    }

    // Focus/keystroke preservation invariant: defer remote apply while actively typing
    // (or while an earlier snapshot/ops batch is still deferred to preserve causal order).
    if (isActivelyTyping(this.getDoc()) || this.deferredRefreshPending || this.deferredRemoteOps.length > 0) {
      const queuedIds = new SvelteSet(this.deferredRemoteOps.map((op) => op.envelope.op_id));
      this.deferredRemoteOps.push(...unseen.filter((op) => !queuedIds.has(op.envelope.op_id)));
      this.deferredLatestSeq = Math.max(this.deferredLatestSeq, latestSeq);
      this.deferredRemoteCount = this.deferredRemoteOps.length + (this.deferredRefreshPending ? 1 : 0);
      return { appliedCount: 0, deferred: true, resynced: false };
    }

    const outcome = await this.applyRemoteOps(unseen, config, gen);
    if (this.isStale(gen, config)) {
      return { appliedCount: outcome.appliedCount, deferred: false, resynced: false };
    }

    if (outcome.needsResync) {
      await this.bootstrapFromSnapshot(config, gen);
      return {
        appliedCount: outcome.appliedCount,
        deferred: this.deferredRefreshPending,
        resynced: true,
      };
    }

    if (outcome.appliedCount > 0) {
      this.emitSnapshotRefreshed();
    }

    return { appliedCount: outcome.appliedCount, deferred: false, resynced: false };
  }

  /**
   * Flushes any remote updates that were deferred to protect active typing focus/keystrokes.
   */
  async flushDeferredRemoteUpdates(): Promise<void> {
    this.clearFlushFocusTimer();
    const config = this.remoteConfig;
    const gen = this.configGeneration;
    if (this.disposed || !this.rawEngine || !config || this.deferredRemoteCount === 0) return;
    await this.withSyncUpdateLock(config, gen, () => this.flushDeferredWhileLocked(config, gen));
  }

  private async flushDeferredWhileLocked(config: RemoteSyncConfig, gen: number): Promise<void> {
    if (!this.rawEngine || isActivelyTyping(this.getDoc())) return;

    const deferredSnapshot = this.deferredSnapshot;
    const needsSnapshot = this.deferredRefreshPending;
    const queued = this.deferredRemoteOps;
    const latestSeq = this.deferredLatestSeq;

    if (!deferredSnapshot && !needsSnapshot && queued.length === 0) return;

    this.deferredSnapshot = null;
    this.deferredRefreshPending = false;
    this.deferredRemoteOps = [];
    this.deferredLatestSeq = 0;
    this.deferredRemoteCount = 0;

    if (deferredSnapshot) {
      await this.applyServerSnapshot(deferredSnapshot, config, gen);
      if (this.isStale(gen, config)) return;

      let appliedCursor = deferredSnapshot.latest_seq;
      const postSnapshotOps = queued.filter((rec) => rec.server_seq > deferredSnapshot.latest_seq);
      if (postSnapshotOps.length > 0) {
        const postOutcome = await this.applyRemoteOps(postSnapshotOps, config, gen);
        if (this.isStale(gen, config)) return;
        if (postOutcome.needsResync) {
          await this.bootstrapFromSnapshot(config, gen);
          return;
        }
        appliedCursor = Math.max(appliedCursor, latestSeq);
      }

      this.emitSnapshotRefreshed();
      await this.advanceCursor(appliedCursor, config, gen);
      if (this.isStale(gen, config)) return;
      this.bootstrapped = true;
      if ((await this.outbox.count()) > 0 && !this.isStale(gen, config)) this.scheduleDebouncedPush();
      return;
    }

    if (needsSnapshot) {
      await this.bootstrapFromSnapshot(config, gen);
      return;
    }

    const outcome = await this.applyRemoteOps(queued, config, gen);
    if (this.isStale(gen, config)) return;

    if (outcome.needsResync) {
      await this.bootstrapFromSnapshot(config, gen);
      return;
    }

    await this.advanceCursor(latestSeq, config, gen);
    if (this.isStale(gen, config)) return;

    if (outcome.appliedCount > 0) {
      this.emitSnapshotRefreshed();
    }
  }

  private applyRemoteOps(ops: readonly ServerOpRecord[], config: RemoteSyncConfig, gen: number) {
    return this.withLocalWriteLock(async () => {
      const engine = this.rawEngine;
      let outcome = { appliedCount: 0, needsResync: false };
      if (!engine || this.isStale(gen, config)) return outcome;
      await this.withSuppressedEngineNotifications(async () => {
        outcome = await applyRemoteOpsToEngine(engine, ops, this.getAppliedOpSetAdapter());
      });
      return outcome;
    });
  }

  private async applyScopeRevocation(
    resourceType: 'area' | 'project',
    resourceId: string,
    config: RemoteSyncConfig,
    gen: number,
  ): Promise<void> {
    let evictedProjectIds: string[] = resourceType === 'project' ? [resourceId] : [];
    try {
      await this.withLocalWriteLock(async () => {
        const engine = this.rawEngine;
        if (!engine || this.isStale(gen, config)) return;

        const evict = (currentJson: string): string => {
          const result = evictRevokedScope(JSON.parse(currentJson) as Snapshot, resourceType, resourceId);
          evictedProjectIds = result.evictedProjectIds;
          return JSON.stringify(result.snapshot);
        };

        await this.withSuppressedEngineNotifications(async () => {
          if (engine.transformSnapshotJson) {
            await engine.transformSnapshotJson((payload) => {
              if (this.isStale(gen, config)) throw new Error('Sync configuration changed during scope eviction');
              return evict(payload);
            });
          } else {
            // Tauri has no browser snapshot CAS. Serialize with wrapped local writes instead.
            const currentJson = await engine.exportJson();
            if (!this.isStale(gen, config)) await engine.importJson(evict(currentJson));
          }
        });
        if (!this.isStale(gen, config)) this.emitSnapshotRefreshed();
      });
    } finally {
      // Notify even if local eviction failed, but don't advance the pull cursor in that case.
      if (!this.isStale(gen, config)) {
        const payload: ScopeRevokedEvent = { resourceType, resourceId, evictedProjectIds };
        for (const listener of this.scopeRevokedListeners) listener(payload);
      }
    }
  }

  private async handleSyncFailure(
    err: unknown,
    config: RemoteSyncConfig,
    gen: number,
  ): Promise<void> {
    if (this.isStale(gen, config)) return;
    try {
      const pendingCount = await this.outbox.count();
      if (this.isStale(gen, config)) return;
      this.pendingOps = pendingCount;
    } catch (outboxError) {
      // Preserve the original failure and last known count when storage is unavailable.
      if (this.isStale(gen, config)) return;
      console.error('Could not read the sync outbox after a sync failure', outboxError);
    }

    if (err instanceof SyncAuthError) {
      this.presence.clearAll({ silent: true });
      this.realtime.disconnect();
      this.clearRetryTimer();
      this.status = {
        kind: 'auth_expired',
        pendingOps: this.pendingOps,
        lastSyncedAt: this.lastSyncedAt,
        message: err.message,
      };
      return;
    }

    if (err instanceof SyncNetworkError || !this.isOnlineFn()) {
      this.status = {
        kind: 'offline',
        pendingOps: this.pendingOps,
        lastSyncedAt: this.lastSyncedAt,
      };
      if (this.isOnlineFn()) {
        this.scheduleRetry();
      }
      return;
    }

    const message = err instanceof Error ? err.message : String(err);
    const retryable = err instanceof SyncHttpError ? err.retryable : true;
    const retryAt = retryable ? this.scheduleRetry() : null;
    this.status = {
      kind: 'error',
      message,
      retryAt,
      pendingOps: this.pendingOps,
      lastSyncedAt: this.lastSyncedAt,
    };
  }

  private scheduleDebouncedPush(): void {
    this.clearPushDebounceTimer();
    this.pushDebounceTimer = setTimeout(() => {
      this.pushDebounceTimer = null;
      void this.triggerSync();
    }, this.pushDebounceMs);
  }

  private scheduleRetry(): number {
    this.clearRetryTimer();
    const delayMs = computeBackoffMs(this.retryAttempt, this.backoffOptions);
    this.retryAttempt += 1;
    const retryAt = this.now() + delayMs;

    this.retryTimer = setTimeout(() => {
      this.retryTimer = null;
      if (!this.disposed && this.remoteConfig && this.status.kind !== 'auth_expired') {
        void this.triggerSync();
      }
    }, delayMs);

    return retryAt;
  }

  private clearPushDebounceTimer(): void {
    if (this.pushDebounceTimer !== null) {
      clearTimeout(this.pushDebounceTimer);
      this.pushDebounceTimer = null;
    }
  }

  private clearRetryTimer(): void {
    if (this.retryTimer !== null) {
      clearTimeout(this.retryTimer);
      this.retryTimer = null;
    }
  }

  private clearFlushFocusTimer(): void {
    if (this.flushFocusTimer !== null) {
      clearTimeout(this.flushFocusTimer);
      this.flushFocusTimer = null;
    }
  }

  private clearTimers(): void {
    this.clearPushDebounceTimer();
    this.clearRetryTimer();
    this.clearFlushFocusTimer();
  }

  private async refreshSharedSyncState(config: RemoteSyncConfig, gen: number): Promise<void> {
    if (this.isStale(gen, config)) return;
    const pending = await this.outbox.refresh();
    if (this.isStale(gen, config)) return;
    const previousCursor = this.cursor;
    this.syncStateFromOutbox(pending);
    if (this.cursor > 0) this.bootstrapped = true;
    if (this.cursor > previousCursor) {
      // Do not apply a queued snapshot or replay ops already persisted by the sibling.
      if (this.deferredSnapshot && this.deferredSnapshot.latest_seq <= this.cursor) {
        this.deferredSnapshot = null;
        this.deferredRefreshPending = false;
      }
      this.deferredRemoteOps = this.deferredRemoteOps.filter((op) => op.server_seq > this.cursor);
      this.deferredRemoteCount = this.deferredRemoteOps.length + (this.deferredRefreshPending ? 1 : 0);
      if (this.deferredRemoteCount === 0) this.deferredLatestSeq = 0;
    }
  }

  private async handleSiblingSync(): Promise<void> {
    const config = this.remoteConfig;
    const gen = this.configGeneration;
    if (!config || this.disposed) return;
    try {
      // Wait until the writer has released the sync lock; message fields are only a hint.
      await this.withSyncLock(config, gen, async () => {
        await this.withLocalWriteLock(async () => {
          await this.refreshSharedSyncState(config, gen);
          if (this.isStale(gen, config) || this.status.kind === 'auth_expired') return;
          if (!this.isOnlineFn()) {
            this.status = { kind: 'offline', pendingOps: this.pendingOps, lastSyncedAt: this.lastSyncedAt };
          } else if (this.pendingOps === 0 && this.lastSyncedAt !== null) {
            if (this.bootstrapped && !this.forceSnapshot && this.deferredRemoteCount === 0) {
              this.clearRetryTimer();
              this.retryAttempt = 0;
            }
            this.status = { kind: 'synced', lastSyncedAt: this.lastSyncedAt };
          }
        });
      });
    } catch (err) {
      await this.handleSyncFailure(err, config, gen);
    }
  }

  private syncStateFromOutbox(pendingCount: number): void {
    this.deviceId = this.outbox.getDeviceId();
    this.cursor = this.outbox.getCursor();
    this.lastSyncedAt = this.outbox.getLastSyncedAt();
    this.rejectedOps = this.outbox.getRejectedOps();
    this.pendingOps = pendingCount;
  }

  private async withSuppressedEngineNotifications<T>(fn: () => Promise<T>): Promise<T> {
    this.suppressEngineNotifications = true;
    try {
      return await fn();
    } finally {
      this.suppressEngineNotifications = false;
    }
  }

  private emitSnapshotRefreshed(): void {
    this.emitToWrappedListeners({
      type: 'snapshot_imported',
      summary: {
        tasks: 0,
        user_task_plans: 0,
        projects: 0,
        areas: 0,
        headings: 0,
        checklist_items: 0,
        tags: 0,
        reminders: 0,
        repeat_templates: 0,
        order_entries: 0,
        external_refs: 0,
        share_grants: 0,
      },
    });
  }

  private readonly handleOnline = (): void => {
    if (!this.remoteConfig || this.disposed || this.status.kind === 'auth_expired') return;
    this.retryAttempt = 0;
    this.realtime.reconnectNow();
    void this.triggerSync();
  };

  private readonly handleOffline = (): void => {
    if (!this.remoteConfig || this.disposed) return;
    this.clearRetryTimer();
    this.status = {
      kind: 'offline',
      pendingOps: this.pendingOps,
      lastSyncedAt: this.lastSyncedAt,
    };
  };

  private readonly handleVisibilityChange = (): void => {
    const doc = this.getDoc();
    if (!doc || doc.visibilityState !== 'visible') return;
    if (!this.remoteConfig || this.disposed || this.status.kind === 'auth_expired') return;
    this.realtime.reconnectNow();
    void this.triggerSync();
  };

  private readonly handleFocusOut = (): void => {
    if (this.deferredRemoteCount === 0) return;
    this.clearFlushFocusTimer();
    // Wait one macrotask so focus moving directly to another input stays deferred.
    this.flushFocusTimer = setTimeout(() => {
      this.flushFocusTimer = null;
      if (!isActivelyTyping(this.getDoc())) void this.flushDeferredRemoteUpdates();
    }, 0);
  };

  private attachLifecycleListeners(): void {
    if (this.lifecycleAttached) return;
    this.lifecycleAttached = true;

    const win = this.getWin();
    const doc = this.getDoc();
    win?.addEventListener('online', this.handleOnline);
    win?.addEventListener('offline', this.handleOffline);
    doc?.addEventListener('visibilitychange', this.handleVisibilityChange);
    doc?.addEventListener('focusout', this.handleFocusOut);
  }

  private detachLifecycleListeners(): void {
    if (!this.lifecycleAttached) return;
    this.lifecycleAttached = false;

    const win = this.getWin();
    const doc = this.getDoc();
    win?.removeEventListener('online', this.handleOnline);
    win?.removeEventListener('offline', this.handleOffline);
    doc?.removeEventListener('visibilitychange', this.handleVisibilityChange);
    doc?.removeEventListener('focusout', this.handleFocusOut);
  }

  dispose(): Promise<void> {
    if (this.disposed && this.teardown) return this.teardown;
    this.disposed = true;
    // Do not wait on HTTP or the sync lock. Drain local engine writes, then the outbox's
    // admitted storage operations. Any remaining sync callbacks check staleness before use.
    this.teardown = Promise.allSettled([...this.localWrites]).then(() => this.outbox.close());
    this.syncInFlight = null;
    this.syncAgainRequested = false;
    this.presence.destroy();
    this.remoteConfig = null;
    this.remoteConfigured = false;
    this.forceSnapshot = false;
    this.lastRemoteScope = null;
    this.resolvedTagDeletes.clear();
    this.deferredRemoteOps = [];
    this.deferredLatestSeq = 0;
    this.deferredSnapshot = null;
    this.deferredRefreshPending = false;
    this.deferredRemoteCount = 0;
    this.status = { kind: 'local_only' };
    this.clearTimers();
    this.realtime.disconnect();
    this.detachLifecycleListeners();
    this.rawUnsubscribe?.();
    this.rawUnsubscribe = null;
    this.tabCoordinator?.dispose();
    this.tabCoordinator = null;
    return this.teardown;
  }
}

export const syncRuntime = new SyncRuntime();

/**
 * Reads an optional remote sync bootstrap configuration injected before mount
 * (used by E2E tests or future sign-in session hydration without blocking LocalOnly mode).
 */
export function readBootstrapRemoteSyncConfig(): RemoteSyncConfig | null {
  if (typeof window === 'undefined') return null;

  const win = window as unknown as {
    __OPENDING_SYNC_CONFIG__?: RemoteSyncConfig | null;
  };
  if (win.__OPENDING_SYNC_CONFIG__ && typeof win.__OPENDING_SYNC_CONFIG__.baseUrl === 'string') {
    return win.__OPENDING_SYNC_CONFIG__;
  }

  try {
    const raw = window.localStorage.getItem('opending-remote-sync-config');
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Partial<RemoteSyncConfig> | null;
    if (parsed && typeof parsed.baseUrl === 'string') {
      return {
        baseUrl: parsed.baseUrl,
        accessToken: parsed.accessToken ?? null,
        userId: parsed.userId,
        mergeLocalOnSignIn: parsed.mergeLocalOnSignIn,
        credentials: parsed.credentials,
      };
    }
  } catch {
    // Ignore malformed stored sync config
  }

  return null;
}
