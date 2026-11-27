import { IDBFactory } from 'fake-indexeddb';
import { beforeAll, describe, expect, it, vi } from 'vitest';
import {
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

describe('WasmEngineClient + IndexedDB integration', () => {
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
});
