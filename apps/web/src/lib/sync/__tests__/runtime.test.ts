import { IDBFactory } from 'fake-indexeddb';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  createEmptySnapshot,
  type DispatchOptions,
  type DispatchResult,
  type DomainAction,
  type EngineClient,
  type EngineEvent,
  type ImportSummary,
  type Snapshot,
  type Task,
  type ViewQuery,
  type ViewSnapshot,
} from '../../engine/client';
import { SyncOutbox } from '../outbox';
import type { EventSourceLike, WebSocketLike } from '../realtime';
import {
  evictRevokedScope,
  buildMergeEnvelopesFromSnapshot,
  serverSnapshotToCoreSnapshot,
} from '../reconcile';
import { SyncRuntime } from '../runtime.svelte';
import { TabCoordinator } from '../tabCoordinator';
import { installTabApis } from './tabCoordinator.fixtures';
import {
  PROTOCOL_VERSION,
  type PullResponse,
  type PushRequest,
  type PushResponse,
  type ServerOpRecord,
  type SyncSnapshotResponse,
} from '../types';

const USER_ID = '11111111-1111-4111-8111-111111111111';

function makeTask(id: string, title: string, extra: Partial<Task> = {}): Task {
  return {
    id,
    title,
    notes: '',
    processing: 'inbox',
    parent: null,
    deadline: null,
    effort_minutes: null,
    lifecycle: { status: 'open' },
    logged_at: null,
    trashed_at: null,
    assignee_id: null,
    created_by: USER_ID,
    updated_by: USER_ID,
    completed_by: null,
    repeat_occurrence: null,
    source_url: null,
    tag_ids: [],
    created_at: 1_700_000_000_000,
    updated_at: 1_700_000_000_000,
    ...extra,
  };
}

class InMemoryEngineClient implements EngineClient {
  private snapshot: Snapshot = createEmptySnapshot();
  private readonly listeners = new Set<(event: EngineEvent) => void>();
  private readonly seenOpIds = new Set<string>();
  private readonly userId: string;
  private opCounter = 0;

  constructor(userId = USER_ID, initial?: Partial<Snapshot>) {
    this.userId = userId;
    if (initial) {
      this.snapshot = { ...createEmptySnapshot(), ...initial };
    }
  }

  async init(): Promise<void> {}

  async dispatch(action: DomainAction, options: DispatchOptions = {}): Promise<DispatchResult> {
    this.opCounter += 1;
    const opId = options.opId ?? `op-local-${this.opCounter}`;
    if (this.seenOpIds.has(opId)) {
      const err = new Error('Key already exists in op_log');
      err.name = 'ConstraintError';
      throw err;
    }

    const now = options.timestampMs ?? 1_700_000_000_000 + this.opCounter;
    const actorId = options.actorId ?? this.userId;
    const actorType = options.actorType ?? 'human';

    if (action.type === 'create_task') {
      if (this.snapshot.tasks.some((t) => t.id === action.task_id)) {
        throw new Error(`task ${action.task_id} already exists`);
      }
      this.snapshot.tasks.push(
        makeTask(action.task_id, action.title, {
          notes: action.notes,
          processing: action.processing,
          parent: action.parent,
          deadline: action.deadline,
          effort_minutes: action.effort_minutes,
          assignee_id: action.assignee_id,
          source_url: action.source_url,
          tag_ids: [...action.tag_ids],
          created_by: actorId,
          updated_by: actorId,
          created_at: now,
          updated_at: now,
        }),
      );
    } else if (action.type === 'update_task_content') {
      const t = this.snapshot.tasks.find((item) => item.id === action.task_id);
      if (!t) throw new Error(`task ${action.task_id} not found`);
      if (action.title !== null) t.title = action.title;
      if (action.notes !== null) t.notes = action.notes;
      t.updated_by = actorId;
      t.updated_at = now;
    } else if (action.type === 'complete_task') {
      const t = this.snapshot.tasks.find((item) => item.id === action.task_id);
      if (!t) throw new Error(`task ${action.task_id} not found`);
      t.lifecycle = { status: 'completed', at: now };
      t.completed_by = action.completed_by;
      t.updated_at = now;
    } else if (action.type === 'create_project') {
      if (!this.snapshot.projects.some((p) => p.id === action.project_id)) {
        this.snapshot.projects.push({
          id: action.project_id,
          title: action.title,
          notes: action.notes,
          area_id: action.area_id,
          planning: action.planning,
          deadline: action.deadline,
          evening_intent: false,
          lifecycle: { status: 'open' },
          logged_at: null,
          trashed_at: null,
          tag_ids: [...action.tag_ids],
          created_by: actorId,
          updated_by: actorId,
          created_at: now,
          updated_at: now,
        });
      }
    } else if (action.type === 'create_area') {
      if (!this.snapshot.areas.some((a) => a.id === action.area_id)) {
        this.snapshot.areas.push({
          id: action.area_id,
          name: action.name,
          tag_ids: [...action.tag_ids],
          created_by: actorId,
          updated_by: actorId,
          created_at: now,
          updated_at: now,
        });
      }
    } else if (action.type === 'assign_personal_plan') {
      this.snapshot.user_task_plans = this.snapshot.user_task_plans.filter(
        (p) => !(p.user_id === action.user_id && p.task_id === action.task_id),
      );
      this.snapshot.user_task_plans.push({
        user_id: action.user_id,
        task_id: action.task_id,
        planning: action.planning,
        evening_intent: action.evening_intent,
        today_order:
          typeof action.today_order === 'object' && 'set' in action.today_order
            ? action.today_order.set
            : null,
        updated_at: now,
      });
    }

    this.seenOpIds.add(opId);
    const result: DispatchResult = {
      op: {
        meta: {
          op_id: opId,
          actor_id: actorId,
          actor_type: actorType,
          timestamp_ms: now,
        },
        action,
        synced: false,
      },
      affected_ids: [],
      snapshot_json: JSON.stringify(this.snapshot),
      entity_deltas: {
        upserted_entities: [],
        deleted_entities: [],
        upserted_user_plans: [],
        deleted_user_plans: [],
        upserted_orders: [],
        deleted_order_keys: [],
      },
    };
    for (const listener of this.listeners) {
      listener({ type: 'mutation_committed', result });
    }
    return result;
  }

  async queryView(view: ViewQuery): Promise<ViewSnapshot> {
    return {
      view: view.view,
      tasks: [...this.snapshot.tasks],
      user_task_plans: [...this.snapshot.user_task_plans],
      projects: [...this.snapshot.projects],
      areas: [...this.snapshot.areas],
      counts: {
        inbox: this.snapshot.tasks.filter((t) => t.processing === 'inbox').length,
        today: 0,
        upcoming: 0,
        anytime: 0,
        someday: 0,
        logbook: 0,
        trash: 0,
      },
    };
  }

  subscribe(listener: (event: EngineEvent) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  async exportJson(): Promise<string> {
    return JSON.stringify(this.snapshot);
  }

  async importJson(payload: string): Promise<ImportSummary> {
    this.snapshot = JSON.parse(payload) as Snapshot;
    const summary: ImportSummary = {
      tasks: this.snapshot.tasks.length,
      user_task_plans: this.snapshot.user_task_plans.length,
      projects: this.snapshot.projects.length,
      areas: this.snapshot.areas.length,
      headings: this.snapshot.headings.length,
      checklist_items: this.snapshot.checklist_items.length,
      tags: this.snapshot.tags.length,
      reminders: this.snapshot.reminders.length,
      repeat_templates: this.snapshot.repeat_templates.length,
      order_entries: this.snapshot.order_entries.length,
      external_refs: this.snapshot.external_refs.length,
      share_grants: this.snapshot.share_grants.length,
    };
    for (const listener of this.listeners) {
      listener({ type: 'snapshot_imported', summary });
    }
    return summary;
  }

  async parseQuickEntry(input: string) {
    return {
      title: input,
      tags: [],
      deadline: null,
      effort_minutes: null,
      planning: null,
      evening_intent: false,
    };
  }

  getUserId(): string {
    return this.userId;
  }

  async close(): Promise<void> {}

  getSnapshot(): Snapshot {
    return this.snapshot;
  }
}

class MockWs implements WebSocketLike {
  static instances: MockWs[] = [];
  readyState = 0;
  onopen: ((event: Event) => void) | null = null;
  onmessage: ((event: MessageEvent) => void) | null = null;
  onerror: ((event: Event) => void) | null = null;
  onclose: ((event: CloseEvent) => void) | null = null;
  readonly url: string;
  readonly sentFrames: string[] = [];

  constructor(url: string) {
    this.url = url;
    MockWs.instances.push(this);
  }

  open(): void {
    this.readyState = 1;
    this.onopen?.(new Event('open'));
  }

  send(data: string): void {
    this.sentFrames.push(data);
  }

  sendJson(payload: unknown): void {
    this.onmessage?.(new MessageEvent('message', { data: JSON.stringify(payload) }));
  }

  close(): void {
    this.readyState = 3;
  }
}

class MockSse implements EventSourceLike {
  readyState = 0;
  onopen: ((event: Event) => void) | null = null;
  onmessage: ((event: MessageEvent) => void) | null = null;
  onerror: ((event: Event) => void) | null = null;
  close(): void {
    this.readyState = 2;
  }
}

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  });
}

function emptyServerSnapshot(latestSeq = 0, tasks: Task[] = []): SyncSnapshotResponse {
  return {
    protocol_version: PROTOCOL_VERSION,
    entities: {
      tasks,
      projects: [],
      areas: [],
      headings: [],
      checklist_items: [],
      tags: [],
      reminders: [],
      repeat_templates: [],
      external_refs: [],
    },
    user_task_plans: [],
    order_entries: [],
    shares: [],
    latest_seq: latestSeq,
    compaction_watermark: 0,
    server_time_ms: 1_700_000_000_000,
  };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((settle) => { resolve = settle; });
  return { promise, resolve };
}

function emptyPull(seq: number): Response {
  return jsonResponse({
    protocol_version: PROTOCOL_VERSION, ops: [], revoked_scopes: [], next_seq: seq,
    next_cursor: seq, latest_seq: seq, has_more: false, server_time_ms: 100,
  } satisfies PullResponse);
}

function makeCreateTaskAction(id: string, title: string): DomainAction {
  return {
    type: 'create_task',
    task_id: id,
    title,
    notes: '',
    processing: 'inbox',
    parent: null,
    deadline: null,
    effort_minutes: null,
    assignee_id: null,
    source_url: null,
    tag_ids: [],
  };
}

describe('SyncRuntime', () => {
  beforeEach(() => {
    MockWs.instances = [];
  });

  afterEach(() => {
    document.body.innerHTML = '';
    vi.restoreAllMocks();
  });

  it('works 100% locally in LocalOnly mode with zero network requests and <15ms writes', async () => {
    const fetchSpy = vi.fn();
    const raw = new InMemoryEngineClient();
    const runtime = new SyncRuntime({
      outbox: new SyncOutbox({ dbName: 'rt_local_only', indexedDB: new IDBFactory() }),
      fetch: fetchSpy,
      WebSocket: MockWs,
      EventSource: MockSse,
    });
    const engine = runtime.wrapEngine(raw);
    await engine.init();

    expect(runtime.getSyncStatus().state).toEqual({ kind: 'local_only' });

    const start = performance.now();
    await engine.dispatch(makeCreateTaskAction('task-local-1', 'Offline capture'));
    const elapsedMs = performance.now() - start;

    expect(elapsedMs).toBeLessThan(15);
    expect(raw.getSnapshot().tasks).toHaveLength(1);
    expect(fetchSpy).not.toHaveBeenCalled();
    expect(runtime.getSyncStatus().state).toEqual({ kind: 'local_only' });
    runtime.dispose();
  });

  it('queues writes locally <15ms while offline/503, then flushes in <=200 batches and handles partial ACL rejection without blocking valid ops', async () => {
    let online = false;
    let return503 = false;
    const pushedBatches: PushRequest[] = [];
    const acceptedOnServer: string[] = [];

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (return503) {
        return jsonResponse({ code: 'unavailable', message: 'Service Unavailable' }, 503);
      }
      if (url.endsWith('/api/v1/sync/snapshot')) {
        return jsonResponse(emptyServerSnapshot(0));
      }
      if (url.endsWith('/api/v1/sync/push')) {
        const req = JSON.parse(String(init?.body)) as PushRequest;
        pushedBatches.push(req);
        const accepted: string[] = [];
        const rejected: PushResponse['rejected'] = [];
        for (const env of req.ops) {
          if (env.action.type === 'create_task' && env.action.task_id === 'task-acl-denied') {
            rejected.push({
              op_id: env.op_id,
              code: 'permission_denied',
              reason: 'viewer role cannot mutate project',
            });
          } else {
            accepted.push(env.op_id);
            acceptedOnServer.push(env.op_id);
          }
        }
        const resp: PushResponse = {
          protocol_version: PROTOCOL_VERSION,
          accepted_op_ids: accepted,
          duplicate_op_ids: [],
          rejected,
          latest_seq: acceptedOnServer.length,
          acks: [],
          server_cursor: acceptedOnServer.length,
          server_time_ms: Date.now(),
        };
        return jsonResponse(resp);
      }
      if (url.includes('/api/v1/sync/pull')) {
        const resp: PullResponse = {
          protocol_version: PROTOCOL_VERSION,
          ops: [],
          revoked_scopes: [],
          next_seq: acceptedOnServer.length,
          next_cursor: acceptedOnServer.length,
          has_more: false,
          latest_seq: acceptedOnServer.length,
          server_time_ms: Date.now(),
        };
        return jsonResponse(resp);
      }
      return jsonResponse({}, 404);
    });

    const raw = new InMemoryEngineClient();
    const outbox = new SyncOutbox({ dbName: 'rt_offline_batch', indexedDB: new IDBFactory() });
    const runtime = new SyncRuntime({
      outbox,
      fetch: fetchMock,
      WebSocket: MockWs,
      EventSource: MockSse,
      isOnline: () => online,
      pushDebounceMs: 10,
      backoff: { baseMs: 1000, maxMs: 30000, jitterRatio: 0 },
    });
    const engine = runtime.wrapEngine(raw);
    await engine.init();
    await runtime.configureRemote({ baseUrl: 'http://sync.local', accessToken: 'tok' });
    expect(runtime.getSyncStatus().state.kind).toBe('offline');

    // Queue 210 ops offline including one that will be ACL-rejected; verify fast local write
    const t0 = performance.now();
    await engine.dispatch(makeCreateTaskAction('task-acl-denied', 'Forbidden write'));
    expect(performance.now() - t0).toBeLessThan(15);

    for (let i = 1; i <= 209; i += 1) {
      await engine.dispatch(makeCreateTaskAction(`task-${i}`, `Queued ${i}`));
    }
    expect(runtime.getSyncStatus().pendingOps).toBe(210);

    // Come online while server briefly returns 503 -> Error with retryAt, outbox preserved
    online = true;
    return503 = true;
    await runtime.triggerSync();
    expect(runtime.getSyncStatus().state.kind).toBe('error');
    expect(runtime.getSyncStatus().pendingOps).toBe(210);

    // Server recovers -> flush in 2 batches (200 + 10), ACL-rejected op recorded without blocking rest
    return503 = false;
    await runtime.triggerSync();

    expect(pushedBatches).toHaveLength(2);
    expect(pushedBatches[0].ops).toHaveLength(200);
    expect(pushedBatches[1].ops).toHaveLength(10);
    expect(acceptedOnServer).toHaveLength(209);
    expect(runtime.getSyncStatus().pendingOps).toBe(0);
    expect(runtime.getSyncStatus().state.kind).toBe('synced');
    expect(runtime.getSyncStatus().rejectedOps).toHaveLength(1);
    expect(runtime.getSyncStatus().rejectedOps[0].code).toBe('permission_denied');

    runtime.dispose();
  });

  it('recovers from 410 Gone by re-bootstrapping /snapshot while preserving all unpushed outbox ops', async () => {
    let snapshotCalls = 0;
    let pullCalls = 0;
    let pushAllowed = false;
    const pushedOpIds: string[] = [];

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.endsWith('/api/v1/sync/snapshot')) {
        snapshotCalls += 1;
        if (snapshotCalls === 1) {
          return jsonResponse(emptyServerSnapshot(5, [makeTask('server-t1', 'Server Initial')]));
        }
        // Second snapshot (after compaction / 410 Gone)
        return jsonResponse(
          emptyServerSnapshot(50, [
            makeTask('server-t1', 'Server Initial'),
            makeTask('server-t2', 'Server Compacted Task'),
          ]),
        );
      }
      if (url.endsWith('/api/v1/sync/push')) {
        const req = JSON.parse(String(init?.body)) as PushRequest;
        if (!pushAllowed) {
          return jsonResponse({ code: 'unavailable', message: 'retry later' }, 503);
        }
        const ids = req.ops.map((o) => o.op_id);
        pushedOpIds.push(...ids);
        return jsonResponse({
          protocol_version: PROTOCOL_VERSION,
          accepted_op_ids: ids,
          duplicate_op_ids: [],
          rejected: [],
          latest_seq: 51,
          acks: [],
          server_cursor: 51,
          server_time_ms: Date.now(),
        } satisfies PushResponse);
      }
      if (url.includes('/api/v1/sync/pull')) {
        pullCalls += 1;
        if (pullCalls === 1) {
          // Initial sync after snapshot #1
          return jsonResponse({
            protocol_version: PROTOCOL_VERSION,
            ops: [],
            revoked_scopes: [],
            next_seq: 5,
            next_cursor: 5,
            has_more: false,
            latest_seq: 5,
            server_time_ms: Date.now(),
          } satisfies PullResponse);
        }
        if (pullCalls === 2) {
          // Server compacted cursor -> 410 Gone
          return jsonResponse(
            {
              code: 'resync_required',
              message: 'cursor compacted',
              details: { compaction_watermark: 40, latest_seq: 50 },
            },
            410,
          );
        }
        return jsonResponse({
          protocol_version: PROTOCOL_VERSION,
          ops: [],
          revoked_scopes: [],
          next_seq: 51,
          next_cursor: 51,
          has_more: false,
          latest_seq: 51,
          server_time_ms: Date.now(),
        } satisfies PullResponse);
      }
      return jsonResponse({}, 404);
    });

    const raw = new InMemoryEngineClient();
    const outbox = new SyncOutbox({ dbName: 'rt_410_gone', indexedDB: new IDBFactory() });
    const runtime = new SyncRuntime({
      outbox,
      fetch: fetchMock,
      WebSocket: MockWs,
      EventSource: MockSse,
      pushDebounceMs: 10_000,
    });
    const engine = runtime.wrapEngine(raw);
    await engine.init();
    await runtime.configureRemote({ baseUrl: 'http://sync.local' });
    expect(runtime.getSyncStatus().cursor).toBe(5);

    // Queue a local unpushed op directly into outbox (simulating pending offline edit before pull hits 410)
    await engine.dispatch(makeCreateTaskAction('local-unpushed-1', 'Unsynced Offline Work'));
    expect(await outbox.count()).toBe(1);

    // Simulate an unpushed local op created right as /sync/pull returns 410 Gone
    pushAllowed = true;
    const originalFetch = fetchMock.getMockImplementation()!;
    let injectedDuring410 = false;
    fetchMock.mockImplementation(async (input, init) => {
      const url = String(input);
      if (url.includes('/api/v1/sync/pull') && !injectedDuring410) {
        injectedDuring410 = true;
        await engine.dispatch(makeCreateTaskAction('local-unpushed-2', 'Preserved Across 410'));
      }
      return originalFetch(input, init);
    });

    await runtime.triggerSync();

    expect(snapshotCalls).toBe(2);
    expect(runtime.getSyncStatus().cursor).toBe(50);
    expect(runtime.getSyncStatus().pendingOps).toBe(0);
    // Both server compacted task AND local-unpushed-2 exist in local snapshot!
    const titles = raw.getSnapshot().tasks.map((t) => t.title);
    expect(titles).toContain('Server Compacted Task');
    expect(titles).toContain('Preserved Across 410');
    // And local-unpushed-2 was pushed to server after 410 snapshot recovery!
    expect(pushedOpIds).toHaveLength(2);

    runtime.dispose();
  });

  it('transitions to AuthExpired on 401 and stops retrying', async () => {
    const fetchMock = vi.fn(async () =>
      jsonResponse({ code: 'token_expired', message: 'JWT expired' }, 401),
    );
    const raw = new InMemoryEngineClient();
    const runtime = new SyncRuntime({
      outbox: new SyncOutbox({ dbName: 'rt_401', indexedDB: new IDBFactory() }),
      fetch: fetchMock,
      WebSocket: MockWs,
      EventSource: MockSse,
    });
    const engine = runtime.wrapEngine(raw);
    await engine.init();

    await runtime.configureRemote({ baseUrl: 'http://sync.local', accessToken: 'expired' });
    expect(runtime.getSyncStatus().state.kind).toBe('auth_expired');
    expect(runtime.getSyncStatus().transport).toBe('disconnected');
    expect(MockWs.instances).toHaveLength(0);
    runtime.dispose();
  });

  it('queues realtime behind a fallback sync pass and serializes non-CAS eviction with local writes', async () => {
    const apis = installTabApis({ locks: false, broadcast: false });
    const pulling = deferred<void>();
    const finishPull = deferred<void>();
    const exporting = deferred<void>();
    const finishExport = deferred<void>();
    const revoked = deferred<void>();
    let stall = false;
    const raw = new InMemoryEngineClient();
    const runtime = new SyncRuntime({
      outbox: new SyncOutbox({ dbName: 'rt_revoke_fallback', indexedDB: new IDBFactory() }),
      WebSocket: MockWs,
      pushDebounceMs: 60_000,
      fetch: async (input) => {
        if (String(input).endsWith('/snapshot')) {
          return jsonResponse(emptyServerSnapshot(1, [makeTask('shared', 'Shared', { parent: { area: 'revoked' } })]));
        }
        if (stall) {
          pulling.resolve();
          await finishPull.promise;
        }
        return emptyPull(1);
      },
    });
    const engine = runtime.wrapEngine(raw);
    try {
      await engine.init();
      await runtime.configureRemote({ baseUrl: 'http://sync.local' });
      const ws = MockWs.instances[0];
      ws.open();
      await runtime.triggerSync();
      runtime.onScopeRevoked(() => { revoked.resolve(); });
      const exportJson = raw.exportJson.bind(raw);
      const exportSpy = vi.spyOn(raw, 'exportJson').mockImplementationOnce(async () => {
        const snapshot = await exportJson();
        exporting.resolve();
        await finishExport.promise;
        return snapshot;
      });
      stall = true;
      const sync = runtime.triggerSync();
      await pulling.promise;
      ws.sendJson({ type: 'scope_revoked', resource_type: 'area', resource_id: 'revoked' });
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(exportSpy).not.toHaveBeenCalled();
      finishPull.resolve();
      await sync;
      await exporting.promise;
      const write = engine.dispatch(makeCreateTaskAction('private', 'Private'));
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(raw.getSnapshot().tasks.map((task) => task.id)).toEqual(['shared']);
      finishExport.resolve();
      await Promise.all([revoked.promise, write]);
      expect(raw.getSnapshot().tasks.map((task) => task.id)).toEqual(['private']);
    } finally {
      finishPull.resolve();
      finishExport.resolve();
      await engine.close();
      apis.restore();
    }
  });

  it('drains an active local write without waiting on HTTP or applying queued stale updates', async () => {
    const apis = installTabApis({ locks: false, broadcast: false });
    const writing = deferred<void>();
    const finishWrite = deferred<void>();
    const finishSiblingWrite = deferred<void>();
    const pulling = deferred<void>();
    const finishPull = deferred<void>();
    let stall = false;
    const indexedDB = new IDBFactory();
    const outbox = new SyncOutbox({ dbName: 'rt_close', indexedDB });
    const raw = new InMemoryEngineClient();
    const runtime = new SyncRuntime({
      outbox,
      WebSocket: MockWs,
      fetch: async (input) => {
        if (String(input).endsWith('/snapshot')) return jsonResponse(emptyServerSnapshot(1));
        if (!stall) return emptyPull(1);
        pulling.resolve();
        await finishPull.promise;
        return jsonResponse({ message: 'Old request failed' }, 503);
      },
    });
    const engine = runtime.wrapEngine(raw);
    const reopened = new SyncOutbox({ dbName: outbox.dbName, indexedDB });
    const barrier = new TabCoordinator(outbox.dbName);
    try {
      await engine.init();
      await runtime.configureRemote({ baseUrl: 'http://sync.local' });
      const ws = MockWs.instances[0];
      ws.open();
      await runtime.triggerSync();
      stall = true;
      const sync = runtime.triggerSync();
      await pulling.promise;
      const revoked = vi.fn();
      runtime.onScopeRevoked(revoked);
      ws.sendJson({ type: 'scope_revoked', resource_type: 'project', resource_id: 'stale' });

      const dispatch = raw.dispatch.bind(raw);
      vi.spyOn(raw, 'dispatch').mockImplementationOnce(async (...args) => {
        writing.resolve();
        await finishWrite.promise;
        return dispatch(...args);
      });
      const write = engine.dispatch(makeCreateTaskAction('before-close', 'Finish writing'));
      await writing.promise;
      const siblingWrite = barrier.withLock('snapshot-outbox', () => finishSiblingWrite.promise);
      const queuedWrite = expect(engine.dispatch(makeCreateTaskAction('queued', 'Do not write'))).rejects.toThrow('closed');
      const closed = engine.close();
      await expect(engine.dispatch(makeCreateTaskAction('after-close', 'Do not write'))).rejects.toThrow('closed');
      finishWrite.resolve();
      const result = await write;
      await closed;
      await expect(outbox.getAll()).rejects.toThrow('closed');
      expect((await reopened.getAll()).map((op) => op.op_id)).toEqual([result.op.meta.op_id]);

      await engine.init();
      finishSiblingWrite.resolve();
      await Promise.all([siblingWrite, queuedWrite]);
      expect(raw.getSnapshot().tasks.map((task) => task.id)).toEqual(['before-close']);

      const status = runtime.getSyncStatus();
      finishPull.resolve();
      await sync;
      await barrier.withLock('sync', async () => {});
      expect(runtime.getSyncStatus()).toEqual(status);
      expect(revoked).not.toHaveBeenCalled();
    } finally {
      finishWrite.resolve();
      finishSiblingWrite.resolve();
      finishPull.resolve();
      await Promise.all([engine.close(), reopened.close()]);
      apis.restore();
    }
  });

  it('cancels a contended retry once a sibling completes sync with no local work left', async () => {
    const apis = installTabApis({ locks: false });
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    const dbName = 'rt_sibling_retry';
    const outbox = new SyncOutbox({ dbName, indexedDB: new IDBFactory() });
    const sibling = new TabCoordinator(dbName, () => {});
    let online = false;
    const fetch = vi.fn(async () => emptyPull(2));
    const runtime = new SyncRuntime({
      outbox, fetch, isOnline: () => online, WebSocket: null, EventSource: null,
      backoff: { baseMs: 1_000, jitterRatio: 0 },
    });
    try {
      await outbox.setCursor(1);
      await runtime.configureRemote({ baseUrl: 'http://sync.local' });
      online = true;
      await sibling.withLock('sync', async () => {
        await runtime.triggerSync();
        expect(vi.getTimerCount()).toBe(1);
        await outbox.setLastSyncedAt(100);
        sibling.broadcast({ type: 'sync_completed', cursor: 1 });
      });
      await sibling.withLock('sync', async () => {});
      expect(runtime.getSyncStatus().state).toEqual({ kind: 'synced', lastSyncedAt: 100 });
      expect(vi.getTimerCount()).toBe(0);
      await vi.advanceTimersByTimeAsync(1_000);
      expect(fetch).not.toHaveBeenCalled();
    } finally {
      await runtime.dispose();
      sibling.dispose();
      apis.restore();
      vi.useRealTimers();
    }
  });

  it('handles ScopeRevoked by evicting shared project/area + children and invoking callback', async () => {
    const initialSnap = emptyServerSnapshot(10);
    initialSnap.entities.areas = [
      {
        id: 'area-shared',
        name: 'Shared Area',
        tag_ids: [],
        created_by: USER_ID,
        updated_by: USER_ID,
        created_at: 1,
        updated_at: 1,
      },
      {
        id: 'area-private',
        name: 'Private Area',
        tag_ids: [],
        created_by: USER_ID,
        updated_by: USER_ID,
        created_at: 1,
        updated_at: 1,
      },
    ];
    initialSnap.entities.projects = [
      {
        id: 'proj-shared',
        title: 'Shared Project',
        notes: '',
        area_id: 'area-shared',
        planning: 'active',
        deadline: null,
        evening_intent: false,
        lifecycle: { status: 'open' },
        logged_at: null,
        trashed_at: null,
        tag_ids: [],
        created_by: USER_ID,
        updated_by: USER_ID,
        created_at: 1,
        updated_at: 1,
      },
      {
        id: 'proj-private',
        title: 'Private Project',
        notes: '',
        area_id: 'area-private',
        planning: 'active',
        deadline: null,
        evening_intent: false,
        lifecycle: { status: 'open' },
        logged_at: null,
        trashed_at: null,
        tag_ids: [],
        created_by: USER_ID,
        updated_by: USER_ID,
        created_at: 1,
        updated_at: 1,
      },
    ];
    initialSnap.entities.headings = [
      { id: 'head-shared', project_id: 'proj-shared', title: 'Phase 1', archived_at: null },
      { id: 'head-private', project_id: 'proj-private', title: 'Phase A', archived_at: null },
    ];
    initialSnap.entities.tasks = [
      makeTask('task-in-shared-proj', 'Shared Proj Task', {
        parent: { project: { project_id: 'proj-shared', heading_id: 'head-shared' } },
      }),
      makeTask('task-in-shared-area', 'Shared Area Task', {
        parent: { area: 'area-shared' },
      }),
      makeTask('task-private', 'Private Task', {
        parent: { project: { project_id: 'proj-private', heading_id: 'head-private' } },
      }),
    ];
    initialSnap.user_task_plans = [
      {
        user_id: USER_ID,
        task_id: 'task-in-shared-proj',
        planning: { scheduled: '2026-11-28' },
        evening_intent: false,
        today_order: null,
        updated_at: 1,
      },
      {
        user_id: USER_ID,
        task_id: 'task-private',
        planning: { scheduled: '2026-11-28' },
        evening_intent: false,
        today_order: null,
        updated_at: 1,
      },
    ];

    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.endsWith('/api/v1/sync/snapshot')) return jsonResponse(initialSnap);
      return jsonResponse({
        protocol_version: PROTOCOL_VERSION,
        ops: [],
        revoked_scopes: [],
        next_seq: 10,
        next_cursor: 10,
        has_more: false,
        latest_seq: 10,
        server_time_ms: Date.now(),
      } satisfies PullResponse);
    });

    const raw = new InMemoryEngineClient();
    const runtime = new SyncRuntime({
      outbox: new SyncOutbox({ dbName: 'rt_revoke', indexedDB: new IDBFactory() }),
      fetch: fetchMock,
      WebSocket: MockWs,
      EventSource: MockSse,
    });
    const engine = runtime.wrapEngine(raw);
    await engine.init();

    const revokedEvents: Array<{ resourceType: string; resourceId: string; evictedProjectIds: string[] }> = [];
    runtime.onScopeRevoked((ev) => revokedEvents.push(ev));

    await runtime.configureRemote({ baseUrl: 'http://sync.local' });
    expect(raw.getSnapshot().tasks).toHaveLength(3);

    // Deliver ScopeRevoked over WS for the shared area
    MockWs.instances[0].open();
    MockWs.instances[0].sendJson({
      type: 'scope_revoked',
      resource_type: 'area',
      resource_id: 'area-shared',
    });

    await vi.waitFor(() => {
      expect(revokedEvents).toHaveLength(1);
    });

    expect(revokedEvents[0]).toEqual({
      resourceType: 'area',
      resourceId: 'area-shared',
      evictedProjectIds: ['proj-shared'],
    });

    const after = raw.getSnapshot();
    expect(after.areas.map((a) => a.id)).toEqual(['area-private']);
    expect(after.projects.map((p) => p.id)).toEqual(['proj-private']);
    expect(after.headings.map((h) => h.id)).toEqual(['head-private']);
    expect(after.tasks.map((t) => t.id)).toEqual(['task-private']);
    expect(after.user_task_plans.map((p) => p.task_id)).toEqual(['task-private']);

    // Direct unit check on project-only eviction helper
    const projEvicted = evictRevokedScope(after, 'project', 'proj-private');
    expect(projEvicted.snapshot.projects).toHaveLength(0);
    expect(projEvicted.snapshot.tasks).toHaveLength(0);
    expect(projEvicted.snapshot.areas).toHaveLength(1);

    runtime.dispose();
  });

  it('preserves focus and unsaved keystrokes while user is actively typing, flushing deferred remote ops on blur', async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.endsWith('/api/v1/sync/snapshot')) return jsonResponse(emptyServerSnapshot(1));
      return jsonResponse({
        protocol_version: PROTOCOL_VERSION,
        ops: [],
        revoked_scopes: [],
        next_seq: 1,
        next_cursor: 1,
        has_more: false,
        latest_seq: 1,
        server_time_ms: Date.now(),
      } satisfies PullResponse);
    });

    const raw = new InMemoryEngineClient();
    const runtime = new SyncRuntime({
      outbox: new SyncOutbox({ dbName: 'rt_focus_guard', indexedDB: new IDBFactory() }),
      fetch: fetchMock,
      WebSocket: MockWs,
      EventSource: MockSse,
    });
    const engine = runtime.wrapEngine(raw);
    await engine.init();

    let uiNotifications = 0;
    engine.subscribe(() => {
      uiNotifications += 1;
    });

    await runtime.configureRemote({ baseUrl: 'http://sync.local' });
    MockWs.instances[0].open();
    const initialNotifications = uiNotifications;

    // Create & focus an active text input with unsaved user keystrokes
    const input = document.createElement('input');
    input.type = 'text';
    input.value = 'My unsaved draft text';
    document.body.appendChild(input);
    input.focus();
    expect(document.activeElement).toBe(input);

    // Remote OpsAvailable arrives while user is actively typing
    const remoteOp: ServerOpRecord = {
      server_seq: 2,
      received_at_ms: Date.now(),
      envelope: {
        protocol_version: PROTOCOL_VERSION,
        op_id: 'remote-op-2',
        actor_id: USER_ID,
        actor_type: 'human',
        timestamp_ms: Date.now(),
        client_seq: 1,
        action: makeCreateTaskAction('remote-task-2', 'From Other Device'),
      },
    };
    MockWs.instances[0].sendJson({
      type: 'ops_available',
      latest_seq: 2,
      ops: [remoteOp],
    });

    await vi.waitFor(() => {
      expect(runtime.getSyncStatus().deferredRemoteCount).toBe(1);
    });

    // Focus and unsaved text are untouched; remote task is deferred, NOT prematurely replacing UI
    expect(document.activeElement).toBe(input);
    expect(input.value).toBe('My unsaved draft text');
    expect(uiNotifications).toBe(initialNotifications);
    expect(raw.getSnapshot().tasks).toHaveLength(0);

    // User finishes typing and blurs input -> deferred remote update flushes cleanly
    input.blur();
    document.dispatchEvent(new FocusEvent('focusout', { bubbles: true }));

    await vi.waitFor(() => {
      expect(raw.getSnapshot().tasks.map((t) => t.title)).toEqual(['From Other Device']);
    });
    expect(runtime.getSyncStatus().deferredRemoteCount).toBe(0);
    expect(uiNotifications).toBeGreaterThan(initialNotifications);

    input.remove();
    runtime.dispose();
  });

  it('triggers immediate catch-up /sync/pull on visibilitychange and online events', async () => {
    let pullCount = 0;
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.endsWith('/api/v1/sync/snapshot')) return jsonResponse(emptyServerSnapshot(1));
      if (url.includes('/api/v1/sync/pull')) {
        pullCount += 1;
        return jsonResponse({
          protocol_version: PROTOCOL_VERSION,
          ops: [],
          revoked_scopes: [],
          next_seq: 1,
          next_cursor: 1,
          has_more: false,
          latest_seq: 1,
          server_time_ms: Date.now(),
        } satisfies PullResponse);
      }
      return jsonResponse({}, 404);
    });

    const raw = new InMemoryEngineClient();
    const runtime = new SyncRuntime({
      outbox: new SyncOutbox({ dbName: 'rt_visibility_online', indexedDB: new IDBFactory() }),
      fetch: fetchMock,
      WebSocket: MockWs,
      EventSource: MockSse,
    });
    const engine = runtime.wrapEngine(raw);
    await engine.init();
    await runtime.configureRemote({ baseUrl: 'http://sync.local' });

    const baselinePulls = pullCount;
    window.dispatchEvent(new Event('online'));
    await vi.waitFor(() => {
      expect(pullCount).toBeGreaterThan(baselinePulls);
    });

    const afterOnline = pullCount;
    Object.defineProperty(document, 'visibilityState', {
      configurable: true,
      value: 'visible',
    });
    document.dispatchEvent(new Event('visibilitychange'));
    await vi.waitFor(() => {
      expect(pullCount).toBeGreaterThan(afterOnline);
    });

    runtime.dispose();
  });

  it('merges local-only tasks into signed-in account when mergeLocalOnSignIn is enabled', async () => {
    const pushed: PushRequest[] = [];
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.endsWith('/api/v1/sync/snapshot')) {
        return jsonResponse(emptyServerSnapshot(3, [makeTask('cloud-1', 'Existing Cloud Task')]));
      }
      if (url.endsWith('/api/v1/sync/push')) {
        const req = JSON.parse(String(init?.body)) as PushRequest;
        pushed.push(req);
        return jsonResponse({
          protocol_version: PROTOCOL_VERSION,
          accepted_op_ids: req.ops.map((o) => o.op_id),
          duplicate_op_ids: [],
          rejected: [],
          latest_seq: 4,
          acks: [],
          server_cursor: 4,
          server_time_ms: Date.now(),
        } satisfies PushResponse);
      }
      return jsonResponse({
        protocol_version: PROTOCOL_VERSION,
        ops: [],
        revoked_scopes: [],
        next_seq: 4,
        next_cursor: 4,
        has_more: false,
        latest_seq: 4,
        server_time_ms: Date.now(),
      } satisfies PullResponse);
    });

    const raw = new InMemoryEngineClient(USER_ID, {
      tasks: [makeTask('local-pre-signin', 'Created Before Sign-In')],
    });
    const runtime = new SyncRuntime({
      outbox: new SyncOutbox({ dbName: 'rt_merge_signin', indexedDB: new IDBFactory() }),
      fetch: fetchMock,
      WebSocket: MockWs,
      EventSource: MockSse,
    });
    const engine = runtime.wrapEngine(raw);
    await engine.init();

    await runtime.configureRemote({
      baseUrl: 'http://sync.local',
      userId: USER_ID,
      mergeLocalOnSignIn: true,
    });

    expect(pushed).toHaveLength(1);
    expect(pushed[0].ops.some((o) => o.action.type === 'create_task' && o.action.task_id === 'local-pre-signin')).toBe(
      true,
    );
    const titles = raw.getSnapshot().tasks.map((t) => t.title);
    expect(titles).toContain('Existing Cloud Task');
    expect(titles).toContain('Created Before Sign-In');
    runtime.dispose();
  });

  it('defers durable outbox cursor persistence until focusout actually applies deferred snapshot and ops', async () => {
    const idb = new IDBFactory();
    const outbox = new SyncOutbox({ dbName: 'rt_defer_cursor', indexedDB: idb });
    let pullCalls = 0;

    const remoteOp2: ServerOpRecord = {
      server_seq: 2,
      received_at_ms: Date.now(),
      envelope: {
        protocol_version: PROTOCOL_VERSION,
        op_id: 'remote-pull-op-2',
        actor_id: USER_ID,
        actor_type: 'human',
        timestamp_ms: Date.now(),
        client_seq: 1,
        action: makeCreateTaskAction('task-pull-2', 'Pulled While Typing'),
      },
    };

    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.endsWith('/api/v1/sync/snapshot')) {
        return jsonResponse(emptyServerSnapshot(1, [makeTask('task-snap-1', 'Snapshot Task 1')]));
      }
      if (url.includes('/api/v1/sync/pull')) {
        pullCalls += 1;
        if (pullCalls === 1) {
          return jsonResponse({
            protocol_version: PROTOCOL_VERSION,
            ops: [],
            revoked_scopes: [],
            next_seq: 1,
            next_cursor: 1,
            has_more: false,
            latest_seq: 1,
            server_time_ms: Date.now(),
          } satisfies PullResponse);
        }
        return jsonResponse({
          protocol_version: PROTOCOL_VERSION,
          ops: [remoteOp2],
          revoked_scopes: [],
          next_seq: 2,
          next_cursor: 2,
          has_more: false,
          latest_seq: 2,
          server_time_ms: Date.now(),
        } satisfies PullResponse);
      }
      return jsonResponse({}, 404);
    });

    const input = document.createElement('input');
    input.type = 'text';
    input.value = 'Drafting...';
    document.body.appendChild(input);
    input.focus();

    const raw = new InMemoryEngineClient();
    const runtime = new SyncRuntime({
      outbox,
      fetch: fetchMock,
      WebSocket: MockWs,
      EventSource: MockSse,
    });
    const engine = runtime.wrapEngine(raw);
    await engine.init();

    // 1. Bootstrap while actively typing: durable cursor MUST stay 0 until focusout flush!
    await runtime.configureRemote({ baseUrl: 'http://sync.local' });
    expect(runtime.getSyncStatus().cursor).toBe(0);
    expect(outbox.getCursor()).toBe(0);
    expect(raw.getSnapshot().tasks).toHaveLength(0);

    // Blur -> deferred snapshot applies AND durable cursor advances to 1
    input.blur();
    await runtime.flushDeferredRemoteUpdates();
    expect(runtime.getSyncStatus().cursor).toBe(1);
    expect(outbox.getCursor()).toBe(1);
    expect(raw.getSnapshot().tasks.map((t) => t.title)).toEqual(['Snapshot Task 1']);

    // 2. Focus again, receive pulled op (seq 2) + WS op (seq 3): cursor MUST remain 1 until focusout!
    input.focus();
    await runtime.triggerSync();
    expect(runtime.getSyncStatus().cursor).toBe(1);
    expect(outbox.getCursor()).toBe(1);

    const remoteOp3: ServerOpRecord = {
      server_seq: 3,
      received_at_ms: Date.now(),
      envelope: {
        protocol_version: PROTOCOL_VERSION,
        op_id: 'remote-ws-op-3',
        actor_id: USER_ID,
        actor_type: 'human',
        timestamp_ms: Date.now(),
        client_seq: 2,
        action: makeCreateTaskAction('task-ws-3', 'WS While Typing'),
      },
    };
    MockWs.instances[0].open();
    MockWs.instances[0].sendJson({
      type: 'ops_available',
      latest_seq: 3,
      ops: [remoteOp3],
    });
    await vi.waitFor(() => {
      expect(runtime.getSyncStatus().deferredRemoteCount).toBe(2);
    });
    expect(runtime.getSyncStatus().cursor).toBe(1);
    expect(outbox.getCursor()).toBe(1);

    // Blur -> both deferred ops apply and durable cursor persists to 3
    input.blur();
    document.dispatchEvent(new FocusEvent('focusout', { bubbles: true }));
    await vi.waitFor(() => {
      expect(runtime.getSyncStatus().cursor).toBe(3);
    });
    expect(outbox.getCursor()).toBe(3);
    expect(raw.getSnapshot().tasks.map((t) => t.title)).toEqual([
      'Snapshot Task 1',
      'Pulled While Typing',
      'WS While Typing',
    ]);

    input.remove();
    runtime.dispose();
  });

  it.each([true, false])('awaits catch-up while its own focusout flush is running (Web Locks=%s)', async (locks) => {
    const apis = installTabApis({ locks, broadcast: false });
    const applying = deferred<void>();
    const finishApply = deferred<void>();
    const outbox = new SyncOutbox({ dbName: 'rt_focus_sync_collision', indexedDB: new IDBFactory() });
    let pullCalls = 0;
    const runtime = new SyncRuntime({
      outbox,
      WebSocket: null,
      EventSource: null,
      fetch: async (request) => {
        if (String(request).endsWith('/snapshot')) return jsonResponse(emptyServerSnapshot(1));
        return emptyPull(++pullCalls);
      },
    });
    const raw = new InMemoryEngineClient();
    const importJson = raw.importJson.bind(raw);
    vi.spyOn(raw, 'importJson').mockImplementationOnce(async (payload) => {
      applying.resolve();
      await finishApply.promise;
      return importJson(payload);
    });
    const engine = runtime.wrapEngine(raw);
    const input = document.createElement('input');
    document.body.appendChild(input);
    input.focus();
    try {
      await engine.init();
      await runtime.configureRemote({ baseUrl: 'http://sync.local' });
      expect(runtime.getSyncStatus().deferredRemoteCount).toBe(1);

      input.blur();
      await applying.promise;
      const sync = runtime.triggerSync();
      finishApply.resolve();
      await sync;

      expect(pullCalls).toBe(2);
      expect(outbox.getCursor()).toBe(2);
    } finally {
      finishApply.resolve();
      await engine.close();
      apis.restore();
    }
  });

  it('aligns wrapped dispatch actor_id and getUserId with remoteConfig.userId', async () => {
    const LOCAL_ANON_ID = '99999999-9999-4999-8999-999999999999';
    const AUTH_USER_ID = 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa';
    const pushed: PushRequest[] = [];

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.endsWith('/api/v1/sync/snapshot')) return jsonResponse(emptyServerSnapshot(0));
      if (url.endsWith('/api/v1/sync/push')) {
        const req = JSON.parse(String(init?.body)) as PushRequest;
        pushed.push(req);
        return jsonResponse({
          protocol_version: PROTOCOL_VERSION,
          accepted_op_ids: req.ops.map((o) => o.op_id),
          duplicate_op_ids: [],
          rejected: [],
          latest_seq: req.ops.length,
          acks: [],
          server_cursor: req.ops.length,
          server_time_ms: Date.now(),
        } satisfies PushResponse);
      }
      return jsonResponse({
        protocol_version: PROTOCOL_VERSION,
        ops: [],
        revoked_scopes: [],
        next_seq: 1,
        next_cursor: 1,
        has_more: false,
        latest_seq: 1,
        server_time_ms: Date.now(),
      } satisfies PullResponse);
    });

    const raw = new InMemoryEngineClient(LOCAL_ANON_ID);
    const runtime = new SyncRuntime({
      outbox: new SyncOutbox({ dbName: 'rt_actor_align', indexedDB: new IDBFactory() }),
      fetch: fetchMock,
      WebSocket: MockWs,
      EventSource: MockSse,
      pushDebounceMs: 10_000,
    });
    const engine = runtime.wrapEngine(raw);
    await engine.init();
    expect(engine.getUserId()).toBe(LOCAL_ANON_ID);

    await runtime.configureRemote({ baseUrl: 'http://sync.local', userId: AUTH_USER_ID });
    expect(engine.getUserId()).toBe(AUTH_USER_ID);

    const res = await engine.dispatch(makeCreateTaskAction('task-actor-1', 'Signed-in task'));
    expect(res.op.meta.actor_id).toBe(AUTH_USER_ID);

    await runtime.triggerSync();
    expect(pushed).toHaveLength(1);
    expect(pushed[0].ops[0].actor_id).toBe(AUTH_USER_ID);
    runtime.dispose();
  });

  it('ignores stale mid-flight performSyncPass completion and failures after configureRemote(null)', async () => {
    let resolveSnapshot!: (resp: Response) => void;
    let rejectSnapshot!: (err: Error) => void;
    let callIdx = 0;

    const fetchMock = vi.fn(() => {
      callIdx += 1;
      if (callIdx === 1) {
        return new Promise<Response>((resolve) => {
          resolveSnapshot = resolve;
        });
      }
      return new Promise<Response>((_resolve, reject) => {
        rejectSnapshot = reject;
      });
    });

    const raw = new InMemoryEngineClient();
    const runtime = new SyncRuntime({
      outbox: new SyncOutbox({ dbName: 'rt_stale_guard', indexedDB: new IDBFactory() }),
      fetch: fetchMock,
      WebSocket: MockWs,
      EventSource: MockSse,
    });
    const engine = runtime.wrapEngine(raw);
    await engine.init();

    // Case 1: configureRemote(null) while snapshot fetch is in flight -> resolved response ignored
    const pending1 = runtime.configureRemote({ baseUrl: 'http://sync.local' });
    await vi.waitFor(() => {
      expect(typeof resolveSnapshot).toBe('function');
    });
    await runtime.configureRemote(null);
    expect(runtime.getSyncStatus().state).toEqual({ kind: 'local_only' });

    resolveSnapshot(jsonResponse(emptyServerSnapshot(5)));
    await pending1;

    expect(runtime.getSyncStatus().state).toEqual({ kind: 'local_only' });
    expect(runtime.getSyncStatus().transport).toBe('disconnected');
    expect(MockWs.instances).toHaveLength(0);

    // Case 2: configureRemote(null) while failing fetch is in flight -> rejection ignored
    const pending2 = runtime.configureRemote({ baseUrl: 'http://sync.local' });
    await vi.waitFor(() => {
      expect(typeof rejectSnapshot).toBe('function');
    });
    await runtime.configureRemote(null);
    rejectSnapshot(new Error('network reset'));
    await pending2;

    expect(runtime.getSyncStatus().state).toEqual({ kind: 'local_only' });
    expect(MockWs.instances).toHaveLength(0);
    runtime.dispose();
  });

  it('stops pull paging early without regressing cursor when ingestRemoteOps triggers needsResync', async () => {
    let snapshotCalls = 0;
    let pullCalls = 0;

    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.endsWith('/api/v1/sync/snapshot')) {
        snapshotCalls += 1;
        if (snapshotCalls === 1) {
          return jsonResponse(emptyServerSnapshot(5));
        }
        return jsonResponse(
          emptyServerSnapshot(50, [makeTask('task-resynced', 'Authoritative After Resync')]),
        );
      }
      if (url.includes('/api/v1/sync/pull')) {
        pullCalls += 1;
        if (pullCalls === 1) {
          return jsonResponse({
            protocol_version: PROTOCOL_VERSION,
            ops: [],
            revoked_scopes: [],
            next_seq: 5,
            next_cursor: 5,
            has_more: false,
            latest_seq: 5,
            server_time_ms: Date.now(),
          } satisfies PullResponse);
        }
        // Page 1 returns an update for a missing task -> triggers needsResync -> snapshot at seq 50
        return jsonResponse({
          protocol_version: PROTOCOL_VERSION,
          ops: [
            {
              server_seq: 10,
              received_at_ms: Date.now(),
              envelope: {
                protocol_version: PROTOCOL_VERSION,
                op_id: 'remote-missing-target-op',
                actor_id: USER_ID,
                actor_type: 'human',
                timestamp_ms: Date.now(),
                client_seq: 1,
                action: {
                  type: 'update_task_content',
                  task_id: 'nonexistent-task',
                  title: 'Will trigger resync',
                  notes: null,
                  assignee_id: 'unchanged',
                  source_url: 'unchanged',
                },
              },
            },
          ],
          revoked_scopes: [],
          next_seq: 10,
          next_cursor: 10,
          has_more: true,
          latest_seq: 50,
          server_time_ms: Date.now(),
        } satisfies PullResponse);
      }
      return jsonResponse({}, 404);
    });

    const raw = new InMemoryEngineClient();
    const outbox = new SyncOutbox({ dbName: 'rt_resync_pull', indexedDB: new IDBFactory() });
    const runtime = new SyncRuntime({
      outbox,
      fetch: fetchMock,
      WebSocket: MockWs,
      EventSource: MockSse,
    });
    const engine = runtime.wrapEngine(raw);
    await engine.init();

    await runtime.configureRemote({ baseUrl: 'http://sync.local' });
    expect(pullCalls).toBe(1);
    expect(runtime.getSyncStatus().cursor).toBe(5);

    await runtime.triggerSync();

    // Must stop after page 1 resync (total 2 pull calls, NOT 3+) and keep cursor at 50 (NOT regressed to 10)
    expect(pullCalls).toBe(2);
    expect(snapshotCalls).toBe(2);
    expect(runtime.getSyncStatus().cursor).toBe(50);
    expect(outbox.getCursor()).toBe(50);
    expect(raw.getSnapshot().tasks.map((t) => t.title)).toEqual(['Authoritative After Resync']);
    runtime.dispose();
  });

  it('emits full local snapshot entities in strict dependency order during mergeLocalOnSignIn', () => {
    const snap: Snapshot = {
      areas: [
        {
          id: 'area-1',
          name: 'Work',
          tag_ids: [],
          created_by: USER_ID,
          updated_by: USER_ID,
          created_at: 10,
          updated_at: 10,
        },
      ],
      projects: [
        {
          id: 'proj-1',
          title: 'Launch',
          notes: '',
          area_id: 'area-1',
          planning: 'active',
          deadline: null,
          evening_intent: false,
          lifecycle: { status: 'open' },
          logged_at: null,
          trashed_at: null,
          tag_ids: [],
          created_by: USER_ID,
          updated_by: USER_ID,
          created_at: 20,
          updated_at: 20,
        },
      ],
      headings: [
        {
          id: 'head-1',
          project_id: 'proj-1',
          title: 'Phase 1',
          archived_at: 25,
          created_at: 22,
          updated_at: 25,
        },
      ],
      tasks: [
        makeTask('task-1', 'Ship v1', {
          parent: { project: { project_id: 'proj-1', heading_id: 'head-1' } },
          processing: 'processed',
        }),
      ],
      checklist_items: [
        {
          id: 'chk-1',
          task_id: 'task-1',
          text: 'Verify checklist',
          completed: true,
          created_at: 30,
          updated_at: 30,
        },
      ],
      tags: [{ id: 'tag-1', name: 'Urgent', parent_id: null, shortcut_slot: 1 }],
      reminders: [
        {
          id: 'rem-1',
          task_id: 'task-1',
          time: '09:00',
          timezone: 'UTC',
          state: { status: 'snoozed', until: 1_700_000_999_000 },
          updated_at: 40,
        },
      ],
      repeat_templates: [
        {
          id: 'rep-1',
          target_kind: 'task',
          title: 'Weekly review',
          notes: '',
          parent: null,
          mode: 'fixed_schedule',
          cadence: { kind: 'weekly', interval: 1, weekdays: ['mon'] },
          deadline_offset_days: null,
          reminder_time: null,
          end_date: null,
          paused: true,
          stopped_at: null,
          created_by: USER_ID,
          updated_at: 50,
        },
      ],
      external_refs: [
        {
          id: 'ext-1',
          task_id: 'task-1',
          provider: 'github',
          external_id: '42',
          external_url: 'https://github.com/org/repo/issues/42',
          remote_status: 'open',
          sync_mode: 'link_only',
          last_synced_at: 60,
        },
      ],
      user_task_plans: [
        {
          user_id: 'old-local-user',
          task_id: 'task-1',
          planning: { scheduled: '2026-11-28' },
          evening_intent: false,
          today_order: 'a0',
          updated_at: 70,
        },
      ],
      order_entries: [
        {
          context: { personal_today: 'old-local-user' },
          item_id: 'task-1',
          position: 'a0',
          updated_at: 80,
        },
      ],
      share_grants: [],
    };

    const ops = buildMergeEnvelopesFromSnapshot(snap, USER_ID);
    const types = ops.map((o) => o.action.type);
    expect(types).toEqual([
      'create_area',
      'create_project',
      'create_heading',
      'archive_heading',
      'create_task',
      'upsert_checklist_item',
      'upsert_tag',
      'upsert_reminder',
      'snooze_reminder',
      'upsert_repeat_template',
      'pause_repeat_template',
      'upsert_external_ref',
      'assign_personal_plan',
      'reorder_item',
    ]);
  });

  it('advances the durable and in-memory cursor through a pull followed by a queued live WS delta', async () => {
    const outbox = new SyncOutbox({ dbName: 'rt_cursor_monotonic', indexedDB: new IDBFactory() });
    let pullCalls = 0;
    let resolveStalePull!: (resp: Response) => void;

    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.endsWith('/api/v1/sync/snapshot')) {
        return jsonResponse(emptyServerSnapshot(1));
      }
      if (url.includes('/api/v1/sync/pull')) {
        pullCalls += 1;
        if (pullCalls === 1) {
          return jsonResponse({
            protocol_version: PROTOCOL_VERSION,
            ops: [],
            revoked_scopes: [],
            next_seq: 1,
            next_cursor: 1,
            has_more: false,
            latest_seq: 1,
            server_time_ms: Date.now(),
          } satisfies PullResponse);
        }
        return new Promise<Response>((resolve) => {
          resolveStalePull = resolve;
        });
      }
      return jsonResponse({}, 404);
    });

    const raw = new InMemoryEngineClient();
    const runtime = new SyncRuntime({
      outbox,
      fetch: fetchMock,
      WebSocket: MockWs,
      EventSource: MockSse,
    });
    const engine = runtime.wrapEngine(raw);
    await engine.init();
    await runtime.configureRemote({ baseUrl: 'http://sync.local' });
    expect(runtime.getSyncStatus().cursor).toBe(1);

    // Start pull #2 (held in flight) via WS open or explicit triggerSync
    const inFlightSync = runtime.triggerSync();
    await vi.waitFor(() => {
      expect(typeof resolveStalePull).toBe('function');
    });

    // While pull #2 is in flight, the live WS delta at cursor 3 must wait.
    const liveOp3: ServerOpRecord = {
      server_seq: 3,
      received_at_ms: Date.now(),
      envelope: {
        protocol_version: PROTOCOL_VERSION,
        op_id: 'live-ws-op-3',
        actor_id: USER_ID,
        actor_type: 'human',
        timestamp_ms: Date.now(),
        client_seq: 1,
        action: makeCreateTaskAction('task-live-3', 'Live WS Task 3'),
      },
    };
    MockWs.instances[0].sendJson({
      type: 'ops_available',
      latest_seq: 3,
      ops: [liveOp3],
    });
    await new Promise((resolve) => setTimeout(resolve, 0));
    const cursorWhilePulling = runtime.getSyncStatus().cursor;
    resolveStalePull(emptyPull(2));
    expect(cursorWhilePulling).toBe(1);
    await inFlightSync;

    await vi.waitFor(() => expect(runtime.getSyncStatus().cursor).toBe(3));
    expect(outbox.getCursor()).toBe(3);
    runtime.dispose();
  });

  it('forwards presence events, resends active presence on WS open, and clears on disconnect', async () => {
    MockWs.instances = [];
    const outbox = new SyncOutbox({ dbName: `presence-rt-${Date.now()}`, indexedDB: new IDBFactory() });
    const raw = new InMemoryEngineClient(USER_ID);
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.endsWith('/api/v1/sync/snapshot')) {
        return jsonResponse({
          protocol_version: PROTOCOL_VERSION,
          entities: {
            tasks: [],
            projects: [],
            areas: [],
            headings: [],
            checklist_items: [],
            tags: [],
            reminders: [],
            repeat_templates: [],
            external_refs: [],
          },
          user_task_plans: [],
          order_entries: [],
          shares: [],
          latest_seq: 1,
          compaction_watermark: 0,
          server_time_ms: Date.now(),
        } satisfies SyncSnapshotResponse);
      }
      if (url.includes('/api/v1/sync/pull')) {
        return jsonResponse({
          protocol_version: PROTOCOL_VERSION,
          ops: [],
          revoked_scopes: [],
          next_seq: 1,
          next_cursor: 1,
          has_more: false,
          latest_seq: 1,
          server_time_ms: Date.now(),
        } satisfies PullResponse);
      }
      return new Response(null, { status: 204 });
    });

    const runtime = new SyncRuntime({
      outbox,
      fetch: fetchMock,
      WebSocket: MockWs,
      EventSource: MockSse,
      presenceTabId: 'tab-rt',
    });
    const engine = runtime.wrapEngine(raw);
    await engine.init();
    await runtime.configureRemote({ baseUrl: 'http://sync.local', userId: USER_ID });

    expect(MockWs.instances).toHaveLength(1);
    const ws = MockWs.instances[0];
    ws.open();

    // Incoming presence_snapshot updates runtime.presence reactively
    const now = Date.now();
    ws.sendJson({
      type: 'presence_snapshot',
      revision: 1,
      server_time_ms: now,
      entries: [
        {
          entity_kind: 'task',
          entity_id: 'task-collab',
          user_id: '22222222-2222-4222-8222-222222222222',
          display_name: 'Bob',
          client_id: 'bob-dev:tab1',
          field: 'title',
          expires_at_ms: now + 30_000,
        },
      ],
    });
    expect(runtime.presence.formatEditingNotice('task', 'task-collab', USER_ID)).toBe(
      'Bob is editing',
    );

    // Begin editing sends heartbeat over WS
    runtime.presence.beginEditing('task', 'task-collab', 'notes');
    expect(ws.sentFrames).toHaveLength(1);
    expect(JSON.parse(ws.sentFrames[0])).toMatchObject({
      type: 'presence_heartbeat',
      entity_kind: 'task',
      entity_id: 'task-collab',
      field: 'notes',
    });

    // WS reconnect (onOpen) resets stale remote editors (in case server omits empty snapshot)
    // while retaining & re-emitting locally active heartbeats!
    ws.open();
    expect(runtime.presence.getActiveEditors('task', 'task-collab')).toEqual([]);
    expect(ws.sentFrames).toHaveLength(2);

    // Switching to another account/server via non-null configureRemote() disconnects old WS
    // and clears presence across account boundaries.
    const OTHER_USER_ID = '33333333-3333-4333-8333-333333333333';
    await runtime.configureRemote({ baseUrl: 'http://other.sync.local', userId: OTHER_USER_ID });
    expect(JSON.parse(ws.sentFrames[2])).toMatchObject({
      type: 'presence_clear',
    });
    expect(ws.readyState).toBe(3); // old socket closed
    expect(MockWs.instances).toHaveLength(2);
    expect(MockWs.instances[1].url).toBe('ws://other.sync.local/api/v1/realtime/ws');

    // Dispose then reactivate via configureRemote() re-enables presence cleanly.
    runtime.dispose();
    await runtime.configureRemote({ baseUrl: 'http://sync.local', userId: USER_ID });
    expect(MockWs.instances).toHaveLength(3);
    const ws3 = MockWs.instances[2];
    ws3.open();
    runtime.presence.beginEditing('task', 'task-after-reactivate', 'title');
    expect(ws3.sentFrames).toHaveLength(1);
    expect(JSON.parse(ws3.sentFrames[0])).toMatchObject({
      type: 'presence_heartbeat',
      entity_id: 'task-after-reactivate',
    });

    // Switching back to LocalOnly sends presence_clear and wipes remote presence state
    await runtime.configureRemote(null);
    expect(JSON.parse(ws3.sentFrames[1])).toMatchObject({
      type: 'presence_clear',
    });
    expect(runtime.presence.getActiveEditors('task', 'task-after-reactivate')).toEqual([]);

    runtime.dispose();
  });

  it('reconciles heading_trash_links across server snapshots, scope eviction, and local merge envelopes', () => {
    const projectShared = 'proj-shared-h';
    const projectPrivate = 'proj-private-h';
    const headingShared = 'head-shared-trashed';
    const headingPrivate = 'head-private-trashed';
    const taskShared = 'task-shared-linked';
    const taskPrivate = 'task-private-linked';

    const serverResp: SyncSnapshotResponse = {
      protocol_version: PROTOCOL_VERSION,
      entities: {
        tasks: [
          makeTask(taskShared, 'Shared linked', {
            parent: { project: { project_id: projectShared, heading_id: headingShared } },
            trashed_at: 5_000,
          }),
          makeTask(taskPrivate, 'Private linked', {
            parent: { project: { project_id: projectPrivate, heading_id: headingPrivate } },
            trashed_at: 6_000,
          }),
        ],
        projects: [
          {
            id: projectShared,
            title: 'Shared',
            notes: '',
            area_id: null,
            planning: 'active',
            deadline: null,
            evening_intent: false,
            lifecycle: { status: 'open' },
            logged_at: null,
            trashed_at: null,
            tag_ids: [],
            created_by: USER_ID,
            updated_by: USER_ID,
            created_at: 1_000,
            updated_at: 1_000,
          },
          {
            id: projectPrivate,
            title: 'Private',
            notes: '',
            area_id: null,
            planning: 'active',
            deadline: null,
            evening_intent: false,
            lifecycle: { status: 'open' },
            logged_at: null,
            trashed_at: null,
            tag_ids: [],
            created_by: USER_ID,
            updated_by: USER_ID,
            created_at: 1_000,
            updated_at: 1_000,
          },
        ],
        areas: [],
        headings: [
          {
            id: headingShared,
            project_id: projectShared,
            title: 'Shared Archived',
            archived_at: 4_000,
            trashed_at: 5_000,
            created_at: 2_000,
            updated_at: 5_000,
          },
          {
            id: headingPrivate,
            project_id: projectPrivate,
            title: 'Private Archived',
            archived_at: 4_500,
            trashed_at: 6_000,
            created_at: 2_500,
            updated_at: 6_000,
          },
        ],
        checklist_items: [],
        tags: [],
        reminders: [],
        repeat_templates: [],
        external_refs: [],
      },
      user_task_plans: [],
      order_entries: [],
      shares: [],
      heading_trash_links: {
        [headingShared]: [taskShared],
        [headingPrivate]: [taskPrivate],
      },
      latest_seq: 10,
      compaction_watermark: 0,
      server_time_ms: 10_000,
    };

    const coreSnap = serverSnapshotToCoreSnapshot(serverResp);
    expect(coreSnap.heading_trash_links).toEqual({
      [headingShared]: [taskShared],
      [headingPrivate]: [taskPrivate],
    });

    const evicted = evictRevokedScope(coreSnap, 'project', projectShared);
    expect(evicted.snapshot.heading_trash_links).toEqual({
      [headingPrivate]: [taskPrivate],
    });

    const mergeOps = buildMergeEnvelopesFromSnapshot(evicted.snapshot, USER_ID);
    const trashHeadingOps = mergeOps.filter((op) => op.action.type === 'trash_heading');
    expect(trashHeadingOps).toHaveLength(1);
    expect(trashHeadingOps[0]?.action).toEqual({
      type: 'trash_heading',
      heading_id: headingPrivate,
      trash_open_tasks: true,
    });
    // Cascade-linked task is trashed by trash_heading rather than duplicate trash_task.
    expect(mergeOps.filter((op) => op.action.type === 'trash_task')).toHaveLength(0);
  });
});
