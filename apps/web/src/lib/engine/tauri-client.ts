/**
 * Tauri v2 IPC EngineClient bridging the desktop webview directly to the native
 * Rust `opending-core` engine, SQLite WAL storage, and background sync daemon.
 *
 * Uses Tauri v2's `window.__TAURI_INTERNALS__` invoke & event plugin bridge with
 * zero additional runtime package dependencies.
 */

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
  type ViewQuery,
  type ViewSnapshot,
} from './client';

/** Tauri event emitted by Rust whenever SQLite workspace state changes. */
export const TAURI_EVENT_STATE_CHANGED = 'opending://state-changed';
/** Tauri event emitted by Rust whenever background sync status updates. */
export const TAURI_EVENT_SYNC_STATUS = 'opending://sync-status';

export type DesktopStateChangeSource = 'local' | 'remote' | 'import' | 'snapshot_recovery';

export interface DesktopStateChangedEvent {
  source: DesktopStateChangeSource;
  op_id?: string | null;
  affected_ids: string[];
  cursor: number;
  timestamp_ms: number;
}

export type DesktopSyncLifecycleState =
  | { kind: 'local_only' }
  | { kind: 'syncing'; pending_ops: number; last_synced_at: number | null }
  | { kind: 'synced'; last_synced_at: number }
  | { kind: 'offline'; pending_ops: number; last_synced_at: number | null }
  | {
      kind: 'auth_expired';
      pending_ops: number;
      last_synced_at: number | null;
      message: string;
    }
  | {
      kind: 'error';
      message: string;
      retry_at: number | null;
      pending_ops: number;
      last_synced_at: number | null;
    };

export type DesktopRealtimeTransportState = 'disconnected' | 'connecting' | 'websocket';

export interface DesktopRejectedOpSummary {
  op_id: string;
  code: string;
  reason: string;
  rejected_at: number;
}

export interface DesktopSyncStatus {
  state: DesktopSyncLifecycleState;
  pending_ops: number;
  last_synced_at: number | null;
  cursor: number;
  device_id: string;
  transport: DesktopRealtimeTransportState;
  rejected_ops: DesktopRejectedOpSummary[];
  remote_configured: boolean;
  server_url?: string | null;
}

export interface DesktopSyncConfig {
  server_url?: string | null;
  access_token?: string | null;
  user_id?: string | null;
  disconnect?: boolean;
}

interface EngineInitResponse {
  user_id: string;
  device_id: string;
  version: string;
}

interface TauriEventEnvelope<T> {
  event: string;
  id: number;
  payload: T;
}

interface TauriInternals {
  invoke: <T = unknown>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
  transformCallback?: <T = unknown>(callback?: (response: T) => void, once?: boolean) => number;
  unregisterCallback?: (id: number) => void;
}

interface TauriEventPluginInternals {
  unregisterListener?: (event: string, eventId: number) => void;
}

interface TauriWindow extends Window {
  __TAURI_INTERNALS__?: TauriInternals;
  __TAURI_EVENT_PLUGIN_INTERNALS__?: TauriEventPluginInternals;
}

interface ActiveEventSubscription {
  eventName: string;
  eventId: number;
  handlerId: number;
}

const EMPTY_IMPORT_SUMMARY: ImportSummary = {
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
};

function generateUuid(): string {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return crypto.randomUUID();
  }
  return 'xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx'.replace(/[xy]/g, (c) => {
    const r = Math.floor(Math.random() * 16);
    const v = c === 'x' ? r : (r & 0x3) | 0x8;
    return v.toString(16);
  });
}

function getTauriInternals(): TauriInternals {
  if (typeof window === 'undefined') {
    throw new Error('TauriEngineClient requires a browser/webview window');
  }
  const internals = (window as TauriWindow).__TAURI_INTERNALS__;
  if (!internals || typeof internals.invoke !== 'function') {
    throw new Error('Tauri runtime (__TAURI_INTERNALS__.invoke) is unavailable');
  }
  return internals;
}

function parseJsonOrValue<T>(raw: unknown): T {
  if (typeof raw === 'string') {
    return JSON.parse(raw) as T;
  }
  return raw as T;
}

export class TauriEngineClient implements EngineClient {
  private readonly listeners = new Set<(event: EngineEvent) => void>();
  private readonly stateChangedListeners = new Set<(event: DesktopStateChangedEvent) => void>();
  private readonly syncStatusListeners = new Set<(status: DesktopSyncStatus) => void>();
  private readonly recentLocalOpIds = new Set<string>();
  private readonly activeEventSubs: ActiveEventSubscription[] = [];

  private userId = '';
  private deviceId = '';
  private actorType: ActorType = 'human';
  private initialized = false;
  private initPromise: Promise<void> | null = null;
  private initGeneration = 0;
  private mutationQueue: Promise<unknown> = Promise.resolve();

  init(config: EngineInitConfig = {}): Promise<void> {
    if (this.initialized) {
      return Promise.resolve();
    }
    if (this.initPromise) {
      return this.initPromise;
    }

    const generation = ++this.initGeneration;
    const pending = (async () => {
      const internals = getTauriInternals();
      this.actorType = config.actorType ?? 'human';

      const initPayload = config.userId ? JSON.stringify({ user_id: config.userId }) : null;
      const rawInit = await internals.invoke<string | EngineInitResponse>('engine_init', {
        configJson: initPayload,
      });

      if (this.initGeneration !== generation) {
        return;
      }

      const parsedInit = parseJsonOrValue<EngineInitResponse>(rawInit);
      this.userId = parsedInit.user_id || config.userId || generateUuid();
      this.deviceId = parsedInit.device_id ?? '';

      await this.registerTauriEventListeners(internals, generation);
      if (this.initGeneration !== generation) {
        await this.teardownTauriEventListeners();
        return;
      }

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

  getDeviceId(): string {
    return this.deviceId;
  }

  subscribe(listener: (event: EngineEvent) => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  subscribeStateChanged(listener: (event: DesktopStateChangedEvent) => void): () => void {
    this.stateChangedListeners.add(listener);
    return () => {
      this.stateChangedListeners.delete(listener);
    };
  }

  subscribeSyncStatus(listener: (status: DesktopSyncStatus) => void): () => void {
    this.syncStatusListeners.add(listener);
    return () => {
      this.syncStatusListeners.delete(listener);
    };
  }

  async dispatch(action: DomainAction, options: DispatchOptions = {}): Promise<DispatchResult> {
    const run = async (): Promise<DispatchResult> => {
      const internals = this.requireReady();
      const opId = options.opId ?? generateUuid();
      const envelope = {
        action,
        meta: {
          op_id: opId,
          actor_id: options.actorId ?? this.userId,
          actor_type: options.actorType ?? this.actorType,
          timestamp_ms: options.timestampMs ?? Date.now(),
        },
        capabilities: options.capabilities ?? { allow_permanent_purge: false },
        today: options.today ?? localTodayIso(),
      };

      this.trackLocalOpId(opId);
      const raw = await internals.invoke<string | DispatchResult>('engine_dispatch', {
        actionJson: JSON.stringify(envelope),
      });
      const result = parseJsonOrValue<DispatchResult>(raw);
      this.emit({ type: 'mutation_committed', result });
      return result;
    };

    const next = this.mutationQueue.then(run, run);
    this.mutationQueue = next.then(
      () => undefined,
      () => undefined,
    );
    return next;
  }

  async queryView(view: ViewQuery): Promise<ViewSnapshot> {
    const internals = this.requireReady();
    const query = {
      view: view.view,
      today: view.today ?? localTodayIso(),
      user_id: view.user_id ?? this.userId,
    };
    const raw = await internals.invoke<string | ViewSnapshot>('engine_query_view', {
      queryJson: JSON.stringify(query),
    });
    return parseJsonOrValue<ViewSnapshot>(raw);
  }

  async exportJson(): Promise<string> {
    const internals = this.requireReady();
    const raw = await internals.invoke<string>('engine_export_json');
    return typeof raw === 'string' ? raw : JSON.stringify(raw);
  }

  async importJson(payload: string): Promise<ImportSummary> {
    const run = async (): Promise<ImportSummary> => {
      const internals = this.requireReady();
      const raw = await internals.invoke<string | ImportSummary>('engine_import_json', {
        payload,
      });
      const summary = parseJsonOrValue<ImportSummary>(raw);
      this.emit({ type: 'snapshot_imported', summary });
      return summary;
    };

    const next = this.mutationQueue.then(run, run);
    this.mutationQueue = next.then(
      () => undefined,
      () => undefined,
    );
    return next;
  }

  async parseQuickEntry(input: string, todayIso?: string): Promise<QuickEntryParsed> {
    const internals = this.requireReady();
    const raw = await internals.invoke<string | QuickEntryParsed>('engine_parse_quick_entry', {
      input,
      todayIso: todayIso ?? localTodayIso(),
    });
    return parseJsonOrValue<QuickEntryParsed>(raw);
  }

  async configureSync(config: DesktopSyncConfig): Promise<DesktopSyncStatus> {
    const internals = this.requireReady();
    const raw = await internals.invoke<string | DesktopSyncStatus>('sync_configure', {
      configJson: JSON.stringify(config),
    });
    return parseJsonOrValue<DesktopSyncStatus>(raw);
  }

  async triggerSync(): Promise<DesktopSyncStatus> {
    const internals = this.requireReady();
    const raw = await internals.invoke<string | DesktopSyncStatus>('sync_trigger');
    return parseJsonOrValue<DesktopSyncStatus>(raw);
  }

  async getSyncStatus(): Promise<DesktopSyncStatus> {
    const internals = this.requireReady();
    const raw = await internals.invoke<string | DesktopSyncStatus>('sync_status');
    return parseJsonOrValue<DesktopSyncStatus>(raw);
  }

  async close(): Promise<void> {
    this.initialized = false;
    this.initGeneration += 1;
    const pendingInit = this.initPromise;
    this.initPromise = null;

    if (pendingInit) {
      await pendingInit.catch(() => undefined);
    }
    await this.mutationQueue.catch(() => undefined);
    await this.teardownTauriEventListeners();

    this.listeners.clear();
    this.stateChangedListeners.clear();
    this.syncStatusListeners.clear();
    this.recentLocalOpIds.clear();
  }

  private requireReady(): TauriInternals {
    if (!this.initialized) {
      throw new Error('TauriEngineClient has not been initialized; call init() first');
    }
    return getTauriInternals();
  }

  private trackLocalOpId(opId: string): void {
    this.recentLocalOpIds.add(opId);
    if (this.recentLocalOpIds.size > 256) {
      const oldest = this.recentLocalOpIds.values().next().value;
      if (oldest !== undefined) {
        this.recentLocalOpIds.delete(oldest);
      }
    }
  }

  private async registerTauriEventListeners(
    internals: TauriInternals,
    generation: number,
  ): Promise<void> {
    if (typeof internals.transformCallback !== 'function') {
      return;
    }

    const subscribeEvent = async <T>(
      eventName: string,
      onPayload: (payload: T) => void,
    ): Promise<void> => {
      if (typeof internals.transformCallback !== 'function') {
        return;
      }
      const handlerId = internals.transformCallback<TauriEventEnvelope<T> | T>((incoming) => {
        if (this.initGeneration !== generation) {
          return;
        }
        const payload =
          incoming && typeof incoming === 'object' && 'payload' in incoming
            ? (incoming as TauriEventEnvelope<T>).payload
            : (incoming as T);
        onPayload(payload);
      }, false);

      try {
        const eventId = await internals.invoke<number>('plugin:event|listen', {
          event: eventName,
          target: { kind: 'Any' },
          handler: handlerId,
        });
        this.activeEventSubs.push({ eventName, eventId, handlerId });
      } catch {
        internals.unregisterCallback?.(handlerId);
      }
    };

    await subscribeEvent<DesktopStateChangedEvent>(TAURI_EVENT_STATE_CHANGED, (payload) => {
      this.handleStateChangedEvent(payload);
    });
    await subscribeEvent<DesktopSyncStatus>(TAURI_EVENT_SYNC_STATUS, (payload) => {
      for (const listener of this.syncStatusListeners) {
        listener(payload);
      }
    });
  }

  private async teardownTauriEventListeners(): Promise<void> {
    const subs = this.activeEventSubs.splice(0, this.activeEventSubs.length);
    if (subs.length === 0 || typeof window === 'undefined') {
      return;
    }
    const win = window as TauriWindow;
    const internals = win.__TAURI_INTERNALS__;
    for (const sub of subs) {
      try {
        win.__TAURI_EVENT_PLUGIN_INTERNALS__?.unregisterListener?.(sub.eventName, sub.eventId);
        await internals?.invoke?.('plugin:event|unlisten', {
          event: sub.eventName,
          eventId: sub.eventId,
        });
      } catch {
        // Ignore teardown errors during shutdown.
      }
      internals?.unregisterCallback?.(sub.handlerId);
    }
  }

  private handleStateChangedEvent(payload: DesktopStateChangedEvent): void {
    for (const listener of this.stateChangedListeners) {
      listener(payload);
    }

    // Deduplicate local mutations dispatched by this exact webview instance, while
    // forwarding remote sync deltas, snapshot recoveries, and cross-window captures
    // (e.g. Quick Entry HUD -> Main window) to all reactive `EngineClient.subscribe` listeners.
    if (payload.source === 'local' && payload.op_id && this.recentLocalOpIds.has(payload.op_id)) {
      this.recentLocalOpIds.delete(payload.op_id);
      return;
    }
    if (payload.source === 'import') {
      return;
    }

    this.emit({ type: 'snapshot_imported', summary: EMPTY_IMPORT_SUMMARY });
  }

  private emit(event: EngineEvent): void {
    for (const listener of this.listeners) {
      listener(event);
    }
  }
}
