import { fetchViaTauriHttpProxy, hasTauriHttpProxy } from '../engine/tauri-http-proxy';
import { normalizeBaseUrl, type FetchLike } from './transport';
import type {
  EditingPresenceRecord,
  LiveDeltaEvent,
  PresenceEntityKind,
  RemoteSyncConfig,
} from './types';

export const DEFAULT_PRESENCE_RENEW_INTERVAL_MS = 15_000;
export const DEFAULT_PRESENCE_PRUNE_INTERVAL_MS = 5_000;
export const DEFAULT_PRESENCE_HTTP_TIMEOUT_MS = 5_000;

export interface PresenceManagerOptions {
  getDeviceId?: () => string;
  tabId?: string;
  sendWsJson?: (payload: unknown) => boolean;
  getRemoteConfig?: () => RemoteSyncConfig | null;
  isOnline?: () => boolean;
  fetch?: FetchLike;
  renewIntervalMs?: number;
  pruneIntervalMs?: number;
  httpTimeoutMs?: number;
  now?: () => number;
}

interface ActiveEditTarget {
  entityKind: PresenceEntityKind;
  entityId: string;
  field?: string;
  timer: ReturnType<typeof setInterval> | null;
}

interface PendingEntityOp {
  kind: 'heartbeat' | 'clear';
  run: (controller: AbortController | null) => Promise<void> | void;
}

interface EntityTransportState {
  running: boolean;
  inFlightKind: 'heartbeat' | 'clear' | null;
  inFlightAbort: AbortController | null;
  pendingOp: PendingEntityOp | null;
}

function generateTabId(): string {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return crypto.randomUUID().slice(0, 8);
  }
  return Math.random().toString(16).slice(2, 10).padEnd(8, '0');
}

export function presenceEntityKey(entityKind: PresenceEntityKind, entityId: string): string {
  return `${entityKind}:${entityId}`;
}

/**
 * Manages ephemeral soft editing presence for collaborative tasks and projects:
 * - Maintains a reactive map of remote active editors keyed by `task:<id>` / `project:<id>`.
 * - Distinguishes same-user multi-tab / multi-device sessions via `${deviceId}:${tabId}`.
 * - Rejects stale out-of-order frames via monotonic server `revision`.
 * - Tags every WS and HTTP mutation with a monotonic `client_seq` and bounds HTTP requests
 *   with `AbortController` timeouts + superseded-heartbeat abort & renewal coalescing.
 * - Never blocks or locks local-first writes (ADR 0004).
 */
export class PresenceManager {
  entriesByKey = $state<Record<string, EditingPresenceRecord[]>>({});

  readonly tabId: string;

  private readonly getDeviceIdFn?: () => string;
  private readonly sendWsJsonFn?: (payload: unknown) => boolean;
  private readonly getRemoteConfigFn?: () => RemoteSyncConfig | null;
  private readonly isOnlineFn: () => boolean;
  private readonly fetchImpl: FetchLike;
  private readonly hasCustomFetch: boolean;
  private readonly renewIntervalMs: number;
  private readonly pruneIntervalMs: number;
  private readonly httpTimeoutMs: number;
  private readonly now: () => number;

  private readonly fallbackDeviceId: string;
  private readonly activeEdits = new Map<string, ActiveEditTarget>();
  private readonly entityTransport = new Map<string, EntityTransportState>();
  private readonly lastEntityRevision = new Map<string, number>();
  private nextClientSeq = 0;
  private lastSnapshotRevision = 0;
  private pruneTimer: ReturnType<typeof setInterval> | null = null;
  private clockOffsetMs = 0;
  private hasServerClock = false;
  private destroyed = false;

  constructor(options: PresenceManagerOptions = {}) {
    this.tabId = options.tabId?.trim() || generateTabId();
    this.fallbackDeviceId = `tab-${this.tabId}`;
    this.getDeviceIdFn = options.getDeviceId;
    this.sendWsJsonFn = options.sendWsJson;
    this.getRemoteConfigFn = options.getRemoteConfig;
    this.isOnlineFn =
      options.isOnline ??
      (() => (typeof navigator === 'undefined' ? true : navigator.onLine !== false));
    this.hasCustomFetch = Boolean(options.fetch);
    this.fetchImpl = options.fetch ?? ((input, init) => globalThis.fetch(input, init));
    this.renewIntervalMs = Math.max(100, options.renewIntervalMs ?? DEFAULT_PRESENCE_RENEW_INTERVAL_MS);
    this.pruneIntervalMs = Math.max(100, options.pruneIntervalMs ?? DEFAULT_PRESENCE_PRUNE_INTERVAL_MS);
    this.httpTimeoutMs = Math.max(50, options.httpTimeoutMs ?? DEFAULT_PRESENCE_HTTP_TIMEOUT_MS);
    this.now = options.now ?? (() => Date.now());
  }

  /**
   * Returns the unique per-tab client identifier (`${deviceId}:${tabId}`).
   */
  getClientId(): string {
    const deviceId = this.getDeviceIdFn?.().trim() || this.fallbackDeviceId;
    return `${deviceId}:${this.tabId}`;
  }

  /**
   * Returns active, non-expired remote editors for `(entityKind, entityId)`,
   * excluding this tab's own `(user_id, client_id)` lease when `user_id` is known.
   */
  getActiveEditors(
    entityKind: PresenceEntityKind,
    entityId: string,
    currentUserId?: string | null,
  ): EditingPresenceRecord[] {
    const key = presenceEntityKey(entityKind, entityId);
    const list = this.entriesByKey[key];
    if (!list || list.length === 0) return [];
    const ownClientId = this.getClientId();
    const serverNow = this.serverNow();
    return list.filter(
      (rec) => !this.isSelfRecord(rec, ownClientId, currentUserId) && rec.expires_at_ms > serverNow,
    );
  }

  /**
   * Formats a calm, concise soft-presence indicator string for the given entity:
   * - `"<Display Name> is editing"` for 1 remote collaborator
   * - `"<A> and <B> are editing"` for 2 remote collaborators
   * - `"<A>, <B> and <N> other(s) are editing"` for 3+ remote collaborators
   * - `"Editing on another device"` when only the same user on another `client_id` is active
   * - `null` when no remote editor is active
   */
  formatEditingNotice(
    entityKind: PresenceEntityKind,
    entityId: string,
    currentUserId?: string | null,
  ): string | null {
    const editors = this.getActiveEditors(entityKind, entityId, currentUserId);
    if (editors.length === 0) return null;

    const normalizedSelf = currentUserId?.trim() || this.getRemoteConfigFn?.()?.userId?.trim() || null;
    const otherNames: string[] = [];
    const seenOtherUsers = new Set<string>();
    let hasSameUserOtherDevice = false;

    for (const editor of editors) {
      if (normalizedSelf && editor.user_id === normalizedSelf) {
        hasSameUserOtherDevice = true;
        continue;
      }
      if (!seenOtherUsers.has(editor.user_id)) {
        seenOtherUsers.add(editor.user_id);
        const name = editor.display_name.trim() || 'Someone';
        otherNames.push(name);
      }
    }

    if (otherNames.length === 1) {
      return `${otherNames[0]} is editing`;
    }
    if (otherNames.length === 2) {
      return `${otherNames[0]} and ${otherNames[1]} are editing`;
    }
    if (otherNames.length > 2) {
      const remaining = otherNames.length - 2;
      return `${otherNames[0]}, ${otherNames[1]} and ${remaining} ${remaining === 1 ? 'other' : 'others'} are editing`;
    }

    if (hasSameUserOtherDevice) {
      return 'Editing on another device';
    }

    return null;
  }

  /**
   * Starts or updates editing presence for `(entityKind, entityId, field)`:
   * sends an immediate heartbeat and renews periodically until `endEditing` is called.
   * No-op when offline or remote sync is unconfigured.
   */
  beginEditing(entityKind: PresenceEntityKind, entityId: string, field?: string): void {
    if (this.destroyed) return;
    const config = this.getRemoteConfigFn?.() ?? null;
    if (!config) return;

    const key = presenceEntityKey(entityKind, entityId);
    const cleanField = field?.trim() || undefined;
    const existing = this.activeEdits.get(key);
    if (existing?.timer !== null && existing?.timer !== undefined) {
      clearInterval(existing.timer);
    }

    const target: ActiveEditTarget = {
      entityKind,
      entityId,
      field: cleanField,
      timer: null,
    };

    target.timer = setInterval(() => {
      if (this.destroyed) {
        this.stopTargetTimer(target);
        return;
      }
      this.scheduleHeartbeat(key, target, true);
    }, this.renewIntervalMs);

    this.activeEdits.set(key, target);
    this.scheduleHeartbeat(key, target, false);
  }

  /**
   * Ends editing presence for a specific entity (or all locally active entities if omitted),
   * clearing renewal timers, aborting any superseded in-flight HTTP heartbeat, and sending
   * `presence_clear` via WS or `keepalive: true` HTTP fallback.
   */
  endEditing(entityKind?: PresenceEntityKind, entityId?: string): void {
    if (entityKind && entityId) {
      const key = presenceEntityKey(entityKind, entityId);
      const existing = this.activeEdits.get(key);
      if (existing) {
        this.stopTargetTimer(existing);
        this.activeEdits.delete(key);
      }
      this.scheduleClear(key, entityKind, entityId);
      return;
    }

    if (this.activeEdits.size === 0) return;
    const snapshot = Array.from(this.activeEdits.values());
    for (const target of snapshot) {
      this.stopTargetTimer(target);
    }
    this.activeEdits.clear();

    const config = this.getRemoteConfigFn?.() ?? null;
    const hasActiveTransport = snapshot.some((t) =>
      this.entityTransport.has(presenceEntityKey(t.entityKind, t.entityId)),
    );

    if (!hasActiveTransport && config && this.isOnlineFn()) {
      const clientId = this.getClientId();
      const clientSeq = ++this.nextClientSeq;
      const sentViaWs = this.sendWsJsonFn?.({
        type: 'presence_clear',
        client_id: clientId,
        client_seq: clientSeq,
      });
      if (sentViaWs) return;
    }

    for (const target of snapshot) {
      const key = presenceEntityKey(target.entityKind, target.entityId);
      this.scheduleClear(key, target.entityKind, target.entityId);
    }
  }

  /**
   * Applies incoming `presence_update` and `presence_snapshot` frames from the realtime stream,
   * rejecting stale updates whose monotonic `revision` is older than already-applied state.
   */
  handleEvent(event: LiveDeltaEvent): void {
    if (this.destroyed) return;
    if (event.type !== 'presence_update' && event.type !== 'presence_snapshot') {
      return;
    }

    this.clockOffsetMs = event.server_time_ms - this.now();
    this.hasServerClock = true;
    const serverNow = this.serverNow();
    const ownClientId = this.getClientId();

    if (event.type === 'presence_update') {
      const key = presenceEntityKey(event.entity_kind, event.entity_id);
      const prevRev = Math.max(this.lastEntityRevision.get(key) ?? 0, this.lastSnapshotRevision);
      if (event.revision < prevRev || (event.revision === prevRev && prevRev > 0)) {
        return;
      }
      this.lastEntityRevision.set(key, event.revision);

      const filtered = event.editors.filter(
        (rec) => !this.isSelfRecord(rec, ownClientId) && rec.expires_at_ms > serverNow,
      );
      if (filtered.length > 0) {
        this.entriesByKey = {
          ...this.entriesByKey,
          [key]: filtered,
        };
      } else if (key in this.entriesByKey) {
        const next = { ...this.entriesByKey };
        delete next[key];
        this.entriesByKey = next;
      }
      this.syncPruneTimer();
      return;
    }

    // `presence_snapshot`: ignore stale snapshots; otherwise replace active remote entries map.
    if (event.revision < this.lastSnapshotRevision) {
      return;
    }
    this.lastSnapshotRevision = event.revision;
    this.lastEntityRevision.clear();

    const grouped: Record<string, EditingPresenceRecord[]> = {};
    for (const rec of event.entries) {
      if (this.isSelfRecord(rec, ownClientId) || rec.expires_at_ms <= serverNow) {
        continue;
      }
      const key = presenceEntityKey(rec.entity_kind, rec.entity_id);
      if (!grouped[key]) {
        grouped[key] = [rec];
      } else {
        grouped[key].push(rec);
      }
    }
    this.entriesByKey = grouped;
    this.syncPruneTimer();
  }

  /**
   * Resets cached remote editor state and revision watermarks while preserving locally active
   * edit sessions. Called on stream reconnect (`onOpen`) so missed clears do not linger when
   * the server omits an empty `presence_snapshot`.
   */
  resetRemoteState(): void {
    this.stopPruneTimer();
    this.entriesByKey = {};
    this.lastEntityRevision.clear();
    this.lastSnapshotRevision = 0;
    this.clockOffsetMs = 0;
    this.hasServerClock = false;
  }

  /**
   * Re-emits heartbeats for all currently active editing sessions (e.g. after WS/SSE reconnect).
   */
  resendActive(): void {
    if (this.destroyed || this.activeEdits.size === 0) return;
    for (const [key, target] of this.activeEdits.entries()) {
      this.scheduleHeartbeat(key, target, false);
    }
  }

  /**
   * Removes expired entries client-side from `entriesByKey`.
   */
  pruneExpired(): void {
    const keys = Object.keys(this.entriesByKey);
    if (keys.length === 0) {
      this.stopPruneTimer();
      return;
    }

    const serverNow = this.serverNow();
    const ownClientId = this.getClientId();
    let changed = false;
    const next: Record<string, EditingPresenceRecord[]> = {};

    for (const key of keys) {
      const list = this.entriesByKey[key];
      const active = list.filter(
        (rec) => !this.isSelfRecord(rec, ownClientId) && rec.expires_at_ms > serverNow,
      );
      if (active.length !== list.length) {
        changed = true;
      }
      if (active.length > 0) {
        next[key] = active;
      } else if (list.length > 0) {
        changed = true;
      }
    }

    if (changed) {
      this.entriesByKey = next;
    }
    this.syncPruneTimer();
  }

  /**
   * Stops all timers, aborts in-flight heartbeats, and clears local active edit targets,
   * transport tracking entries, and remote presence entries without sending network requests.
   */
  clearAll(): void {
    for (const target of this.activeEdits.values()) {
      this.stopTargetTimer(target);
    }
    this.activeEdits.clear();

    for (const state of this.entityTransport.values()) {
      if (state.inFlightKind === 'heartbeat') {
        state.inFlightAbort?.abort();
      }
      state.pendingOp = null;
    }
    this.entityTransport.clear();
    this.resetRemoteState();
  }

  /**
   * Re-enables the presence manager after `destroy()` (e.g. when `SyncRuntime.configureRemote()`
   * reactivates a previously disposed runtime) and clears any prior state.
   */
  reset(): void {
    this.destroyed = false;
    this.clearAll();
  }

  /**
   * Tears down the presence manager, sending best-effort clear notifications and freeing all timers.
   */
  destroy(): void {
    if (this.destroyed) return;
    this.endEditing();
    this.destroyed = true;
    this.clearAll();
  }

  /**
   * Exposes count of tracked per-entity transport states (used to assert leak-free cleanup in tests).
   */
  getTrackedEntityStateCount(): number {
    return this.entityTransport.size;
  }

  private isSelfRecord(
    rec: EditingPresenceRecord,
    ownClientId: string,
    explicitUserId?: string | null,
  ): boolean {
    const ownUserId = explicitUserId?.trim() || this.getRemoteConfigFn?.()?.userId?.trim() || null;
    if (!ownUserId) return false;
    return rec.user_id === ownUserId && rec.client_id === ownClientId;
  }

  private serverNow(): number {
    return this.hasServerClock ? this.now() + this.clockOffsetMs : this.now();
  }

  private stopTargetTimer(target: ActiveEditTarget): void {
    if (target.timer !== null) {
      clearInterval(target.timer);
      target.timer = null;
    }
  }

  private syncPruneTimer(): void {
    const hasEntries = Object.keys(this.entriesByKey).length > 0;
    if (hasEntries && this.pruneTimer === null && !this.destroyed) {
      this.pruneTimer = setInterval(() => {
        this.pruneExpired();
      }, this.pruneIntervalMs);
    } else if (!hasEntries && this.pruneTimer !== null) {
      this.stopPruneTimer();
    }
  }

  private stopPruneTimer(): void {
    if (this.pruneTimer !== null) {
      clearInterval(this.pruneTimer);
      this.pruneTimer = null;
    }
  }

  private scheduleEntityOp(
    key: string,
    op: PendingEntityOp,
    isPeriodicRenewal: boolean,
  ): void {
    let state = this.entityTransport.get(key);
    if (!state) {
      state = {
        running: false,
        inFlightKind: null,
        inFlightAbort: null,
        pendingOp: null,
      };
      this.entityTransport.set(key, state);
    }

    if (state.running) {
      // Coalesce periodic renewals: never pile up renewals while a heartbeat or clear is in flight/queued.
      if (isPeriodicRenewal && (state.inFlightKind === 'heartbeat' || state.pendingOp !== null)) {
        return;
      }
      // Abort a superseded/stalled in-flight HTTP heartbeat immediately when a clear or explicit
      // new edit arrives so a stalled request never blocks clear/renewal.
      if (state.inFlightKind === 'heartbeat') {
        state.inFlightAbort?.abort();
      }
      state.pendingOp = op;
      return;
    }

    this.runEntityOp(key, state, op);
  }

  private runEntityOp(key: string, state: EntityTransportState, op: PendingEntityOp): void {
    const controller = typeof AbortController !== 'undefined' ? new AbortController() : null;
    state.running = true;
    state.inFlightKind = op.kind;
    state.inFlightAbort = controller;

    let result: Promise<void> | void;
    try {
      result = op.run(controller);
    } catch {
      result = undefined;
    }

    if (!result) {
      state.running = false;
      state.inFlightKind = null;
      state.inFlightAbort = null;
      const next = state.pendingOp;
      state.pendingOp = null;
      if (next) {
        this.runEntityOp(key, state, next);
      } else if (this.entityTransport.get(key) === state) {
        this.entityTransport.delete(key);
      }
      return;
    }

    void result.finally(() => {
      state.running = false;
      state.inFlightKind = null;
      state.inFlightAbort = null;
      const next = state.pendingOp;
      state.pendingOp = null;
      if (next && this.entityTransport.get(key) === state) {
        this.runEntityOp(key, state, next);
      } else if (this.entityTransport.get(key) === state) {
        this.entityTransport.delete(key);
      }
    });
  }

  private scheduleHeartbeat(
    key: string,
    target: ActiveEditTarget,
    isPeriodicRenewal: boolean,
  ): void {
    const config = this.getRemoteConfigFn?.() ?? null;
    if (!config || !this.isOnlineFn()) return;

    this.scheduleEntityOp(
      key,
      {
        kind: 'heartbeat',
        run: (controller) => {
          if (this.destroyed || this.activeEdits.get(key) !== target) return;
          const activeConfig = this.getRemoteConfigFn?.() ?? null;
          if (!activeConfig || !this.isOnlineFn()) return;

          const clientId = this.getClientId();
          const clientSeq = ++this.nextClientSeq;
          const wsPayload: Record<string, unknown> = {
            type: 'presence_heartbeat',
            entity_kind: target.entityKind,
            entity_id: target.entityId,
            client_id: clientId,
            client_seq: clientSeq,
          };
          if (target.field) {
            wsPayload.field = target.field;
          }

          if (this.sendWsJsonFn?.(wsPayload)) {
            return;
          }

          const httpPayload: Record<string, unknown> = {
            action: 'heartbeat',
            entity_kind: target.entityKind,
            entity_id: target.entityId,
            client_id: clientId,
            client_seq: clientSeq,
          };
          if (target.field) {
            httpPayload.field = target.field;
          }
          return this.sendHttpPresence(activeConfig, httpPayload, false, controller);
        },
      },
      isPeriodicRenewal,
    );
  }

  private scheduleClear(
    key: string,
    entityKind: PresenceEntityKind,
    entityId: string,
  ): void {
    const capturedConfig = this.getRemoteConfigFn?.() ?? null;
    if (!capturedConfig || !this.isOnlineFn()) return;
    const capturedClientId = this.getClientId();

    this.scheduleEntityOp(
      key,
      {
        kind: 'clear',
        run: (controller) => {
          if (!this.isOnlineFn()) return;
          const clientSeq = ++this.nextClientSeq;
          const currentConfig = this.getRemoteConfigFn?.() ?? null;
          const sameTargetConfig =
            currentConfig &&
            currentConfig.baseUrl === capturedConfig.baseUrl &&
            currentConfig.userId === capturedConfig.userId &&
            currentConfig.accessToken === capturedConfig.accessToken;

          if (sameTargetConfig) {
            const sentViaWs = this.sendWsJsonFn?.({
              type: 'presence_clear',
              entity_kind: entityKind,
              entity_id: entityId,
              client_id: capturedClientId,
              client_seq: clientSeq,
            });
            if (sentViaWs) return;
          }

          return this.sendHttpPresence(
            capturedConfig,
            {
              action: 'clear',
              entity_kind: entityKind,
              entity_id: entityId,
              client_id: capturedClientId,
              client_seq: clientSeq,
            },
            true,
            controller,
          );
        },
      },
      false,
    );
  }

  private sendHttpPresence(
    config: RemoteSyncConfig,
    payload: Record<string, unknown>,
    keepalive: boolean,
    controller: AbortController | null,
  ): Promise<void> {
    const url = `${normalizeBaseUrl(config.baseUrl)}/api/v1/realtime/presence`;
    const serializedBody = JSON.stringify(payload);

    if (!this.hasCustomFetch && !config.accessToken?.trim() && hasTauriHttpProxy()) {
      return fetchViaTauriHttpProxy(url, {
        method: 'POST',
        body: serializedBody,
      })
        .then(() => undefined)
        .catch(() => {
          // Presence is ephemeral and best-effort.
        });
    }

    const headers: Record<string, string> = {
      'Content-Type': 'application/json',
      Accept: 'application/json',
    };
    const token = config.accessToken?.trim();
    if (token) {
      headers.Authorization = `Bearer ${token}`;
    }

    let timeoutId: ReturnType<typeof setTimeout> | null = null;
    const init: RequestInit = {
      method: 'POST',
      headers,
      body: serializedBody,
      credentials: config.credentials ?? 'include',
    };
    if (keepalive) {
      init.keepalive = true;
    }
    if (controller) {
      init.signal = controller.signal;
      timeoutId = setTimeout(() => {
        controller.abort();
      }, this.httpTimeoutMs);
    }

    return Promise.resolve(this.fetchImpl(url, init))
      .then(() => undefined)
      .catch(() => {
        // Presence is ephemeral and best-effort (including timeout/abort).
      })
      .finally(() => {
        if (timeoutId !== null) {
          clearTimeout(timeoutId);
        }
      });
  }
}
