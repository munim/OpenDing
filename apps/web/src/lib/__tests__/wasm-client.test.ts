import { IDBFactory } from 'fake-indexeddb';
import { beforeAll, describe, expect, it, vi } from 'vitest';
import {
  createEmptySnapshot,
  createEngineClient,
  isTauriRuntime,
  TauriEngineClient,
  WasmEngineClient,
  type EngineEvent,
  type WasmEngineInstance,
  type WasmRuntimeAdapter,
} from '../engine';
import {
  IndexedDbStorage,
  StorageBlockedError,
  StorageQuotaError,
} from '../storage/indexeddb';
import { SyncOutbox } from '../sync/outbox';
import { SyncRuntime } from '../sync/runtime.svelte';
import { dispatchCreateHeading, dispatchRenameHeading, dispatchArchiveHeading } from '../../features/projects/actions';

let realWasmRuntime: WasmRuntimeAdapter;

beforeAll(async () => {
  const nodeProcess = (
    globalThis as {
      process?: {
        cwd(): string;
        getBuiltinModule?(id: string): { readFileSync(path: string): Uint8Array };
      };
    }
  ).process;
  const fs = nodeProcess?.getBuiltinModule?.('node:fs');
  if (!fs || !nodeProcess) {
    throw new Error('Node builtin fs module unavailable in Vitest environment');
  }
  const wasmPath = `${nodeProcess.cwd()}/src/lib/wasm-pkg/opending_wasm_bg.wasm`;
  const wasmBytes = fs.readFileSync(wasmPath);
  const wasmMod = await import('../wasm-pkg/opending_wasm.js');
  wasmMod.initSync({ module: wasmBytes });

  realWasmRuntime = {
    async createEngine(snapshotJson?: string | null): Promise<WasmEngineInstance> {
      return new wasmMod.WasmEngine(snapshotJson ?? null);
    },
    async coreVersion(): Promise<string> {
      return wasmMod.core_version();
    },
  };
});

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((settle) => {
    resolve = settle;
  });
  return { promise, resolve };
}

describe('WasmEngineClient + IndexedDB integration', () => {
  it('overlaps WASM preload with IndexedDB reads, previews the snapshot, and queues mutation until ready', async () => {
    const storage = new IndexedDbStorage({ indexedDB: new IDBFactory() });
    const db = await storage.open();
    const userId = '01936c8a-0000-7000-8000-000000000101';
    const areaId = '01936c8a-0000-7000-8000-000000000102';
    const snapshot = createEmptySnapshot();
    const openGate = deferred<IDBDatabase>();
    const snapshotGate = deferred<typeof snapshot>();
    const userGate = deferred<string>();
    const preloadGate = deferred<void>();
    const engineGate = deferred<void>();
    const engineStarted = deferred<void>();
    const preview = deferred<typeof snapshot>();
    const open = vi.spyOn(storage, 'open').mockReturnValueOnce(openGate.promise);
    const loadSnapshot = vi.spyOn(storage, 'loadSnapshot').mockReturnValueOnce(snapshotGate.promise);
    const getMeta = vi.spyOn(storage, 'getMeta').mockReturnValueOnce(userGate.promise);
    const commit = vi.spyOn(storage, 'commitMutation');
    const preload = vi.fn(() => preloadGate.promise);
    const createEngine = vi.fn(async (snapshotJson?: string | null) => {
      engineStarted.resolve();
      await engineGate.promise;
      return realWasmRuntime.createEngine(snapshotJson);
    });
    const client = new WasmEngineClient({
      storage,
      wasmRuntime: { ...realWasmRuntime, preload, createEngine },
    });
    const events: string[] = [];
    client.subscribe((evt) => events.push(evt.type));
    const init = client.init({
      onHydratedSnapshot(value, id) {
        expect(id).toBe(userId);
        preview.resolve(value);
      },
    });

    expect(open).toHaveBeenCalledOnce();
    expect(preload).toHaveBeenCalledOnce();
    openGate.resolve(db);
    await Promise.resolve();
    expect(loadSnapshot).toHaveBeenCalledOnce();
    expect(getMeta).toHaveBeenCalledWith('user_id');
    snapshotGate.resolve(snapshot);
    userGate.resolve(userId);
    expect(await preview.promise).toBe(snapshot);
    expect(createEngine).not.toHaveBeenCalled();

    const mutation = client.dispatch({
      type: 'create_area',
      area_id: areaId,
      name: 'Queued at boot',
      tag_ids: [],
    });
    preloadGate.resolve();
    await engineStarted.promise;
    expect(createEngine).toHaveBeenCalledWith(JSON.stringify(snapshot));
    expect(commit).not.toHaveBeenCalled();
    expect(events).toEqual([]);
    await expect(client.queryView({ view: 'all' })).rejects.toThrow(/not been initialized/);

    engineGate.resolve();
    await init;
    expect((await mutation).affected_ids).toEqual([areaId]);
    expect(commit).toHaveBeenCalledOnce();
    expect(events).toEqual(['initialized', 'mutation_committed']);
    await client.close();
  });

  it('does not deliver a stale preview or queued import after closing during snapshot read', async () => {
    const storage = new IndexedDbStorage({ indexedDB: new IDBFactory() });
    const reading = deferred<void>();
    const snapshotGate = deferred<ReturnType<typeof createEmptySnapshot>>();
    vi.spyOn(storage, 'loadSnapshot').mockImplementationOnce(() => {
      reading.resolve();
      return snapshotGate.promise;
    });
    const replaceSnapshot = vi.spyOn(storage, 'replaceSnapshot');
    const createEngine = vi.fn(realWasmRuntime.createEngine);
    const client = new WasmEngineClient({
      storage,
      wasmRuntime: { ...realWasmRuntime, createEngine },
    });
    const onHydratedSnapshot = vi.fn();
    const init = client.init({ onHydratedSnapshot });
    await reading.promise;
    const rejectedImport = expect(client.importJson('{}')).rejects.toThrow(/closed before/);
    const close = client.close();
    const reopen = client.init();
    snapshotGate.resolve(createEmptySnapshot());

    await Promise.all([init, close, reopen, rejectedImport]);
    expect(onHydratedSnapshot).not.toHaveBeenCalled();
    expect(replaceSnapshot).not.toHaveBeenCalled();
    expect(createEngine).toHaveBeenCalledOnce();
    await client.close();
  });

  it('still creates the engine after a failed speculative preload', async () => {
    const client = new WasmEngineClient({
      storage: new IndexedDbStorage({ indexedDB: new IDBFactory() }),
      wasmRuntime: {
        ...realWasmRuntime,
        preload: vi.fn().mockRejectedValue(new Error('speculative fetch failed')),
      },
    });
    await client.init();
    await expect(client.queryView({ view: 'all' })).resolves.toMatchObject({ tasks: [] });
    await client.close();
  });

  it('persists mutations through real opending-wasm and survives close + reopen reload', async () => {
    const idb = new IDBFactory();
    const dbName = 'opending_wasm_roundtrip';
    const userId = '01936c8a-0000-7000-8000-000000001001';
    const taskId = '01936c8a-0000-7000-8000-000000001002';

    const client1 = new WasmEngineClient({
      storage: new IndexedDbStorage({ dbName, indexedDB: idb }),
      wasmRuntime: realWasmRuntime,
    });

    const events: EngineEvent[] = [];
    client1.subscribe((evt) => events.push(evt));

    await client1.init({ dbName, userId });
    expect(events[0]?.type).toBe('initialized');

    const parsed = await client1.parseQuickEntry(
      'Verify WASM bridge #wasm !2026-12-10 ~30m tonight',
      '2026-11-27',
    );
    expect(parsed.title).toBe('Verify WASM bridge');
    expect(parsed.tags).toEqual(['wasm']);
    expect(parsed.deadline).toBe('2026-12-10');
    expect(parsed.effort_minutes).toBe(30);
    expect(parsed.evening_intent).toBe(true);

    const createRes = await client1.dispatch(
      {
        type: 'create_task',
        task_id: taskId,
        title: parsed.title,
        notes: 'Real WASM + IDB',
        processing: 'inbox',
        parent: null,
        deadline: parsed.deadline,
        effort_minutes: parsed.effort_minutes,
        assignee_id: null,
        source_url: null,
        tag_ids: [],
      },
      { today: '2026-11-27' },
    );
    expect(createRes.affected_ids).toEqual([taskId]);

    await client1.dispatch(
      {
        type: 'assign_personal_plan',
        user_id: userId,
        task_id: taskId,
        planning: { scheduled: '2026-11-27' },
        evening_intent: true,
        today_order: { set: 'a0' },
      },
      { today: '2026-11-27' },
    );

    const todayBefore = await client1.queryView({ view: 'today', today: '2026-11-27' });
    expect(todayBefore.tasks).toHaveLength(1);
    expect(todayBefore.user_task_plans[0]?.evening_intent).toBe(true);
    await client1.close();

    // Simulate full browser reload with brand new WasmEngineClient + IndexedDbStorage
    const client2 = new WasmEngineClient({
      storage: new IndexedDbStorage({ dbName, indexedDB: idb }),
      wasmRuntime: realWasmRuntime,
    });
    await client2.init({ dbName });
    expect(client2.getUserId()).toBe(userId);

    const todayAfter = await client2.queryView({ view: 'today', today: '2026-11-27' });
    expect(todayAfter.tasks).toHaveLength(1);
    expect(todayAfter.tasks[0]?.title).toBe('Verify WASM bridge');
    expect(todayAfter.user_task_plans[0]?.evening_intent).toBe(true);

    // Export and import into a separate DB
    const exported = await client2.exportJson();
    await client2.close();

    const client3 = new WasmEngineClient({
      storage: new IndexedDbStorage({ dbName: 'opending_wasm_imported', indexedDB: idb }),
      wasmRuntime: realWasmRuntime,
    });
    await client3.init({ dbName: 'opending_wasm_imported' });
    const summary = await client3.importJson(exported);
    expect(summary.tasks).toBe(1);
    expect(summary.user_task_plans).toBe(1);
    await client3.close();
  });

  it('rejects init with StorageBlockedError when IndexedDB is blocked', async () => {
    const blockedFactory = {
      open: () => {
        throw new DOMException('Blocked in private mode', 'SecurityError');
      },
    } as unknown as IDBFactory;

    const client = new WasmEngineClient({
      storage: new IndexedDbStorage({ indexedDB: blockedFactory }),
      wasmRuntime: realWasmRuntime,
    });

    await expect(client.init()).rejects.toBeInstanceOf(StorageBlockedError);
  });

  it('rolls back in-memory WASM state and emits no event when IndexedDB commit hits QuotaExceededError', async () => {
    const idb = new IDBFactory();
    const storage = new IndexedDbStorage({ dbName: 'opending_rollback_test', indexedDB: idb });
    const client = new WasmEngineClient({
      storage,
      wasmRuntime: realWasmRuntime,
    });

    await client.init({ dbName: 'opending_rollback_test' });

    const listener = vi.fn();
    client.subscribe(listener);

    // Inject QuotaExceededError on commitMutation
    vi.spyOn(storage, 'commitMutation').mockRejectedValueOnce(
      new StorageQuotaError('Simulated quota exceeded'),
    );

    await expect(
      client.dispatch({
        type: 'create_task',
        task_id: '01936c8a-0000-7000-8000-000000009999',
        title: 'Must roll back on quota failure',
        notes: '',
        processing: 'inbox',
        parent: null,
        deadline: null,
        effort_minutes: null,
        assignee_id: null,
        source_url: null,
        tag_ids: [],
      }),
    ).rejects.toBeInstanceOf(StorageQuotaError);

    // No subscriber event emitted
    expect(listener).not.toHaveBeenCalled();

    // In-memory WASM engine rolled back cleanly (0 tasks in Inbox)
    const inbox = await client.queryView({ view: 'inbox' });
    expect(inbox.tasks).toHaveLength(0);

    // IndexedDB also has 0 tasks (no state divergence)
    const persisted = await storage.loadSnapshot();
    expect(persisted.tasks).toHaveLength(0);

    await client.close();
  });

  it('deduplicates concurrent init() calls and clears initPromise after failure', async () => {
    const idb = new IDBFactory();
    const createEngineSpy = vi.fn((snapshotJson?: string | null) =>
      realWasmRuntime.createEngine(snapshotJson),
    );
    const runtime: WasmRuntimeAdapter = {
      createEngine: createEngineSpy,
      coreVersion: () => realWasmRuntime.coreVersion(),
    };

    const client = new WasmEngineClient({
      storage: new IndexedDbStorage({ dbName: 'opending_concurrent_init', indexedDB: idb }),
      wasmRuntime: runtime,
    });

    const events: EngineEvent[] = [];
    client.subscribe((evt) => events.push(evt));

    await Promise.all([
      client.init({ dbName: 'opending_concurrent_init' }),
      client.init({ dbName: 'opending_concurrent_init' }),
      client.init({ dbName: 'opending_concurrent_init' }),
    ]);

    expect(createEngineSpy).toHaveBeenCalledTimes(1);
    expect(events.filter((e) => e.type === 'initialized')).toHaveLength(1);
    await client.close();

    // Failed init clears initPromise so a retry can succeed.
    createEngineSpy.mockRejectedValueOnce(new Error('transient init error'));
    await expect(client.init({ dbName: 'opending_concurrent_init' })).rejects.toThrow(
      'transient init error',
    );
    await client.init({ dbName: 'opending_concurrent_init' });
    expect(createEngineSpy).toHaveBeenCalledTimes(3);
    await client.close();
  });

  it('drains in-flight mutation rollback in close() before freeing WasmEngine', async () => {
    const idb = new IDBFactory();
    const storage = new IndexedDbStorage({ dbName: 'opending_close_drain', indexedDB: idb });

    const callOrder: string[] = [];
    let engineFreed = false;

    const trackedRuntime: WasmRuntimeAdapter = {
      async createEngine(snapshotJson?: string | null): Promise<WasmEngineInstance> {
        const inner = await realWasmRuntime.createEngine(snapshotJson);
        return {
          apply_action: (json) => inner.apply_action(json),
          query_view: (json) => inner.query_view(json),
          export_snapshot_json: () => inner.export_snapshot_json(),
          import_snapshot_json: (payload) => {
            expect(engineFreed).toBe(false);
            callOrder.push('rollback');
            return inner.import_snapshot_json(payload);
          },
          parse_quick_entry: (input, todayIso) => inner.parse_quick_entry(input, todayIso),
          free: () => {
            engineFreed = true;
            callOrder.push('free');
            inner.free?.();
          },
        };
      },
      coreVersion: () => realWasmRuntime.coreVersion(),
    };

    const client = new WasmEngineClient({
      storage,
      wasmRuntime: trackedRuntime,
    });
    await client.init({ dbName: 'opending_close_drain' });

    let rejectCommit!: (err: unknown) => void;
    vi.spyOn(storage, 'commitMutation').mockImplementationOnce(
      () =>
        new Promise((_resolve, reject) => {
          rejectCommit = reject;
        }),
    );

    const inFlightDispatch = client.dispatch({
      type: 'create_task',
      task_id: '01936c8a-0000-7000-8000-000000008888',
      title: 'In-flight task during close',
      notes: '',
      processing: 'inbox',
      parent: null,
      deadline: null,
      effort_minutes: null,
      assignee_id: null,
      source_url: null,
      tag_ids: [],
    });

    // Wait a microtask so dispatch enters commitMutation.
    await Promise.resolve();

    const closePromise = client.close();
    // Engine must not be freed while commitMutation is still pending,
    // and new calls are rejected immediately once close() starts.
    expect(engineFreed).toBe(false);
    await expect(client.queryView({ view: 'inbox' })).rejects.toThrow(/not been initialized/i);

    rejectCommit(new StorageQuotaError('Quota exceeded during close'));

    await expect(inFlightDispatch).rejects.toBeInstanceOf(StorageQuotaError);
    await closePromise;

    expect(callOrder).toEqual(['rollback', 'free']);
  });

  it('selects WasmEngineClient in browser and TauriEngineClient when __TAURI_INTERNALS__ exists', () => {
    expect(isTauriRuntime()).toBe(false);
    expect(createEngineClient()).toBeInstanceOf(WasmEngineClient);

    const win = window as unknown as Record<string, unknown>;
    win.__TAURI_INTERNALS__ = {};
    try {
      expect(isTauriRuntime()).toBe(true);
      expect(createEngineClient()).toBeInstanceOf(TauriEngineClient);
    } finally {
      delete win.__TAURI_INTERNALS__;
    }
  });

  it('dispatches heading lifecycle actions through real opending-wasm and enqueues create_heading before move_task into sync outbox', async () => {
    const idb = new IDBFactory();
    const dbName = 'opending_wasm_heading_sync';
    const userId = '01936c8a-0000-7000-8000-000000002001';
    const projectId = '01936c8a-0000-7000-8000-000000002002';
    const headingId = '01936c8a-0000-7000-8000-000000002003';
    const taskId = '01936c8a-0000-7000-8000-000000002004';

    const rawClient = new WasmEngineClient({
      storage: new IndexedDbStorage({ dbName, indexedDB: idb }),
      wasmRuntime: realWasmRuntime,
    });
    const outbox = new SyncOutbox({ dbName: `${dbName}_sync`, indexedDB: idb });
    const runtime = new SyncRuntime({
      outbox,
      isOnline: () => false,
      WebSocket: null,
      EventSource: null,
    });
    const wrapped = runtime.wrapEngine(rawClient);

    await wrapped.init({ dbName, userId });
    await runtime.configureRemote({
      baseUrl: 'https://sync.example.test',
      userId,
    });

    await wrapped.dispatch({
      type: 'create_project',
      project_id: projectId,
      title: 'Roadmap',
      notes: '',
      area_id: null,
      planning: 'active',
      deadline: null,
      tag_ids: [],
    });

    await wrapped.dispatch({
      type: 'create_task',
      task_id: taskId,
      title: 'Ship heading sync fix',
      notes: '',
      processing: 'processed',
      parent: { project: { project_id: projectId, heading_id: null } },
      deadline: null,
      effort_minutes: null,
      assignee_id: null,
      source_url: null,
      tag_ids: [],
    });

    const created = await dispatchCreateHeading(wrapped, {
      headingId,
      projectId,
      title: 'Milestone 1',
    });
    expect(created).toBe(true);

    await wrapped.dispatch({
      type: 'move_task',
      task_id: taskId,
      parent: { project: { project_id: projectId, heading_id: headingId } },
      processing: 'processed',
    });

    await dispatchRenameHeading(wrapped, { headingId, title: 'Milestone One' });
    await dispatchArchiveHeading(wrapped, headingId);

    const queuedOps = await outbox.peekBatch(20);
    expect(queuedOps.map((o) => o.action.type)).toEqual([
      'create_project',
      'create_task',
      'create_heading',
      'move_task',
      'rename_heading',
      'archive_heading',
    ]);
    expect(queuedOps[2]?.action).toEqual({
      type: 'create_heading',
      heading_id: headingId,
      project_id: projectId,
      title: 'Milestone 1',
    });
    expect(queuedOps[3]?.action).toEqual({
      type: 'move_task',
      task_id: taskId,
      parent: { project: { project_id: projectId, heading_id: headingId } },
      processing: 'processed',
    });

    await runtime.dispose();
    await rawClient.close();

    // Verify heading and task parent persist across reload in IndexedDB.
    const reloaded = new WasmEngineClient({
      storage: new IndexedDbStorage({ dbName, indexedDB: idb }),
      wasmRuntime: realWasmRuntime,
    });
    await reloaded.init({ dbName });
    const snap = JSON.parse(await reloaded.exportJson()) as {
      headings: Array<{ id: string; title: string; archived_at: number | null }>;
      tasks: Array<{ id: string; parent: { project?: { project_id: string; heading_id: string | null } } | null }>;
    };
    expect(snap.headings).toHaveLength(1);
    expect(snap.headings[0]?.id).toBe(headingId);
    expect(snap.headings[0]?.title).toBe('Milestone One');
    expect(snap.headings[0]?.archived_at).not.toBeNull();
    expect(snap.tasks[0]?.parent).toEqual({
      project: { project_id: projectId, heading_id: headingId },
    });
    await reloaded.close();
  });

  it('round-trips trash_heading, restore_heading, heading_trash_links, and purge_trashed heading across reload', async () => {
    const idb = new IDBFactory();
    const dbName = 'opending_heading_trash_wasm_roundtrip';
    const userId = '01936c8a-0000-7000-8000-000000004001';
    const projectId = '01936c8a-0000-7000-8000-000000004002';
    const headingId = '01936c8a-0000-7000-8000-000000004003';
    const taskId = '01936c8a-0000-7000-8000-000000004004';

    const client1 = new WasmEngineClient({
      storage: new IndexedDbStorage({ dbName, indexedDB: idb }),
      wasmRuntime: realWasmRuntime,
    });
    await client1.init({ dbName, userId });

    await client1.dispatch(
      {
        type: 'create_project',
        project_id: projectId,
        title: 'Launch Plan',
        notes: '',
        area_id: null,
        planning: 'active',
        deadline: null,
        tag_ids: [],
      },
      { timestampMs: 1_000 },
    );
    await client1.dispatch(
      {
        type: 'create_heading',
        heading_id: headingId,
        project_id: projectId,
        title: 'Phase Zero',
      },
      { timestampMs: 2_000 },
    );
    await client1.dispatch(
      {
        type: 'create_task',
        task_id: taskId,
        title: 'Verify cascade',
        notes: '',
        processing: 'processed',
        parent: { project: { project_id: projectId, heading_id: headingId } },
        deadline: null,
        effort_minutes: null,
        assignee_id: null,
        source_url: null,
        tag_ids: [],
      },
      { timestampMs: 3_000 },
    );
    await client1.dispatch({ type: 'archive_heading', heading_id: headingId }, { timestampMs: 4_000 });

    const trashRes = await client1.dispatch(
      {
        type: 'trash_heading',
        heading_id: headingId,
        trash_open_tasks: true,
      },
      { timestampMs: 5_000 },
    );
    expect(trashRes.entity_deltas.upserted_heading_trash_links).toEqual([
      { heading_id: headingId, task_ids: [taskId] },
    ]);
    await client1.close();

    // Reload fresh WASM + IndexedDB instance and verify heading.trashed_at + heading_trash_links survive.
    const client2 = new WasmEngineClient({
      storage: new IndexedDbStorage({ dbName, indexedDB: idb }),
      wasmRuntime: realWasmRuntime,
    });
    await client2.init({ dbName });

    const trashedSnap = JSON.parse(await client2.exportJson()) as {
      headings: Array<{ id: string; trashed_at: number | null; archived_at: number | null }>;
      tasks: Array<{ id: string; trashed_at: number | null }>;
      heading_trash_links?: Record<string, string[]>;
    };
    expect(trashedSnap.headings[0]?.trashed_at).toBe(5_000);
    expect(trashedSnap.tasks[0]?.trashed_at).toBe(5_000);
    expect(trashedSnap.heading_trash_links).toEqual({ [headingId]: [taskId] });

    // RestoreHeading after reload must cascade-restore linked task and clear links.
    const restoreRes = await client2.dispatch(
      { type: 'restore_heading', heading_id: headingId },
      { timestampMs: 6_000 },
    );
    expect(restoreRes.entity_deltas.deleted_heading_trash_link_ids).toEqual([headingId]);

    const restoredSnap = JSON.parse(await client2.exportJson()) as {
      headings: Array<{ id: string; trashed_at: number | null; archived_at: number | null }>;
      tasks: Array<{ id: string; trashed_at: number | null }>;
      heading_trash_links?: Record<string, string[]>;
    };
    expect(restoredSnap.headings[0]?.trashed_at).toBeNull();
    expect(restoredSnap.headings[0]?.archived_at).not.toBeNull();
    expect(restoredSnap.tasks[0]?.trashed_at).toBeNull();
    expect(restoredSnap.heading_trash_links).toBeUndefined();

    // Trash again (detach open tasks) and permanently purge heading.
    await client2.dispatch(
      { type: 'trash_heading', heading_id: headingId, trash_open_tasks: false },
      { timestampMs: 7_000 },
    );
    const purgeRes = await client2.dispatch(
      { type: 'purge_trashed', target: { heading: headingId } },
      { timestampMs: 8_000, capabilities: { allow_permanent_purge: true } },
    );
    expect(purgeRes.entity_deltas.deleted_entities).toContainEqual({
      kind: 'heading',
      id: headingId,
    });
    await client2.close();

    // Reload after purge: heading stays gone and child task is detached at project root.
    const client3 = new WasmEngineClient({
      storage: new IndexedDbStorage({ dbName, indexedDB: idb }),
      wasmRuntime: realWasmRuntime,
    });
    await client3.init({ dbName });
    const finalSnap = JSON.parse(await client3.exportJson()) as {
      headings: Array<{ id: string }>;
      tasks: Array<{
        id: string;
        parent: { project?: { project_id: string; heading_id: string | null } } | null;
      }>;
    };
    expect(finalSnap.headings).toHaveLength(0);
    expect(finalSnap.tasks[0]?.parent).toEqual({
      project: { project_id: projectId, heading_id: null },
    });
    await client3.close();
  });
});
