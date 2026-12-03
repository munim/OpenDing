import { IDBFactory } from 'fake-indexeddb';
import { beforeAll, describe, expect, it, vi } from 'vitest';
import {
  createEmptySnapshot,
  createEngineClient,
  isTauriRuntime,
  localTodayIso,
  TauriEngineClient,
  WasmEngineClient,
  type DispatchResult,
  type DomainAction,
  type EngineEvent,
  type Snapshot,
  type WasmEngineInstance,
  type WasmRuntimeAdapter,
} from '../engine';
import type { TagSyncMetadata } from '../engine/client';
import {
  IndexedDbStorage,
  StorageBlockedError,
  StorageQuotaError,
} from '../storage/indexeddb';
import { SyncOutbox } from '../sync/outbox';
import { SyncRuntime } from '../sync/runtime.svelte';
import { installTabApis } from '../sync/__tests__/tabCoordinator.fixtures';
import { PROTOCOL_VERSION, type PullResponse, type PushRequest, type PushResponse, type SyncSnapshotResponse } from '../sync/types';
import { dispatchCreateHeading, dispatchRenameHeading, dispatchArchiveHeading } from '../../features/projects/actions';
import { wrapEngineWithQuotaMonitor } from '../../features/pwa/pwaStore.svelte';
import { WorkspaceStore } from '../workspace/workspaceStore.svelte';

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

const SHARED_TASK = '01936c8a-0000-7000-8000-000000008001';

function createTabTask(title: string, taskId = SHARED_TASK): Extract<DomainAction, { type: 'create_task' }> {
  return {
    type: 'create_task', task_id: taskId, title, notes: '', processing: 'inbox',
    parent: null, deadline: null, effort_minutes: null, assignee_id: null, source_url: null, tag_ids: [],
  };
}

function editTabTask(title: string | null, notes: string | null, taskId = SHARED_TASK): DomainAction {
  return { type: 'update_task_content', task_id: taskId, title, notes, assignee_id: 'unchanged', source_url: 'unchanged' };
}

function browserTab(indexedDB: IDBFactory, dbName: string) {
  const storage = new IndexedDbStorage({ indexedDB, dbName });
  return { storage, client: new WasmEngineClient({ storage, wasmRuntime: realWasmRuntime }) };
}

const OWNER = '01936c8a-0000-7000-8000-000000008100';
const OTHER_OWNER = '01936c8a-0000-7000-8000-000000008101';
const ROOT_TAG = '01936c8a-0000-7000-8000-000000008110';
const DELETED_TAG = '01936c8a-0000-7000-8000-000000008111';
const CHILD_TAG = '01936c8a-0000-7000-8000-000000008112';
const DELETE_OP = '01936c8a-0000-7000-8000-000000008120';
const DELETE_TAG = { type: 'delete_tag', tag_id: DELETED_TAG } as const;

function upsertTag(tag_id: string, parent_id: string | null): DomainAction {
  return { type: 'upsert_tag', tag_id, parent_id, name: tag_id, shortcut_slot: null };
}

async function exportSnapshot(client: WasmEngineClient): Promise<Snapshot> {
  return JSON.parse(await client.exportJson()) as Snapshot;
}

describe('workspace delta stream', () => {
  it('patches real WASM edits before dispatch returns and preserves visibility and badge counts without exporting', async () => {
    const { client } = browserTab(new IDBFactory(), 'workspace-deltas');
    const workspace = new WorkspaceStore();
    const projectId = '01936c8a-0000-7000-8000-000000008130';
    const headingId = '01936c8a-0000-7000-8000-000000008131';
    const itemId = '01936c8a-0000-7000-8000-000000008132';
    const secondItemId = '01936c8a-0000-7000-8000-000000008133';
    const reminderId = '01936c8a-0000-7000-8000-000000008134';
    const today = localTodayIso();
    let timestampMs = 0;
    const dispatch = (action: DomainAction) => client.dispatch(action, { today, timestampMs: ++timestampMs });
    try {
      await client.init({ userId: OWNER });
      await workspace.onEngineReady(client);
      const exportJson = vi.spyOn(client, 'exportJson');
      await dispatch({ type: 'create_project', project_id: projectId, title: 'Project', notes: '',
        area_id: null, planning: 'active', deadline: null, tag_ids: [] });
      await dispatch({ type: 'create_heading', project_id: projectId, heading_id: headingId, title: 'Phase' });
      await dispatch(createTabTask('Original'));
      await workspace.refreshSnapshot();
      expect(workspace.engineCounts).toEqual({ inbox: 1, today: 0, upcoming: 0, anytime: 0, someday: 0, logbook: 0, trash: 0 });

      await dispatch({ type: 'move_task', task_id: SHARED_TASK, processing: 'processed',
        parent: { project: { project_id: projectId, heading_id: headingId } } });
      expect(workspace.snapshot.openCountByProject.get(projectId)).toBe(1);
      await dispatch(editTabTask('Edited', null));
      expect(workspace.snapshot.tasksByProject.get(projectId)?.[0].title).toBe('Edited');
      await dispatch(upsertTag(ROOT_TAG, null));
      await dispatch({ type: 'set_item_tags', target: { task: SHARED_TASK }, tag_ids: [ROOT_TAG] });
      expect(workspace.snapshot.allTags[0].id).toBe(ROOT_TAG);
      expect(workspace.snapshot.tagCountById.get(ROOT_TAG)).toBe(1);

      const tasks = workspace.snapshot.allTasks;
      for (const id of [itemId, secondItemId]) {
        await dispatch({ type: 'upsert_checklist_item', item_id: id, task_id: SHARED_TASK, text: id, completed: false });
      }
      await dispatch({ type: 'toggle_checklist_item', item_id: secondItemId, completed: true });
      await dispatch({ type: 'reorder_item', context: { checklist: SHARED_TASK }, item_id: secondItemId, position: 'A' });
      expect(workspace.snapshot.checklistByTask[SHARED_TASK].map(({ id, completed }) => [id, completed]))
        .toEqual([[secondItemId, true], [itemId, false]]);
      await dispatch({ type: 'delete_checklist_item', item_id: itemId });
      expect(workspace.snapshot.checklistByTask[SHARED_TASK].map(({ id }) => id)).toEqual([secondItemId]);
      expect(workspace.snapshot.allTasks).toBe(tasks);
      await dispatch({ type: 'upsert_reminder', reminder_id: reminderId, task_id: SHARED_TASK,
        time: '09:00', timezone: 'UTC' });
      expect(workspace.snapshot.reminderByTask.get(SHARED_TASK)?.id).toBe(reminderId);
      await dispatch({ type: 'dismiss_reminder', reminder_id: reminderId });
      expect(workspace.snapshot.reminderByTask.has(SHARED_TASK)).toBe(false);

      const assign = (planning: Extract<DomainAction, { type: 'assign_personal_plan' }>['planning'], evening_intent = false) =>
        dispatch({ type: 'assign_personal_plan', task_id: SHARED_TASK, user_id: OWNER,
          planning, evening_intent, today_order: 'unchanged' });
      await assign({ scheduled: '9999-12-31' });
      await workspace.refreshSnapshot();
      expect(workspace.engineCounts).toMatchObject({ inbox: 0, upcoming: 1, today: 0, anytime: 0 });
      await assign('someday');
      await workspace.refreshSnapshot();
      expect(workspace.engineCounts).toMatchObject({ upcoming: 0, someday: 1, anytime: 0 });
      await assign({ scheduled: today }, true);
      expect(workspace.planByTask.get(SHARED_TASK)).toMatchObject({ evening_intent: true, planning: { scheduled: today } });
      await workspace.refreshSnapshot();
      expect(workspace.engineCounts).toMatchObject({ someday: 0, today: 1, anytime: 1 });

      await dispatch({ type: 'archive_heading', heading_id: headingId });
      expect(workspace.snapshot.activeAllTasks).toEqual([]);
      expect(workspace.snapshot.openCountByProject.has(projectId)).toBe(false);
      expect(workspace.snapshot.tasksByProject.get(projectId)).toHaveLength(1);
      expect(workspace.snapshot.tagCountById.get(ROOT_TAG)).toBe(1);
      await dispatch({ type: 'unarchive_heading', heading_id: headingId });
      expect(workspace.snapshot.activeAllTasks).toHaveLength(1);
      expect(workspace.snapshot.openCountByProject.get(projectId)).toBe(1);
      await dispatch({ type: 'complete_task', task_id: SHARED_TASK, completed_by: OWNER });
      expect(workspace.snapshot.openCountByProject.has(projectId)).toBe(false);
      await dispatch({ type: 'log_completed', task_ids: [SHARED_TASK], project_ids: [] });
      await workspace.refreshSnapshot();
      expect(workspace.engineCounts).toMatchObject({ today: 0, anytime: 0, logbook: 1, trash: 0 });
      expect(workspace.snapshot.tagCountById.get(ROOT_TAG)).toBe(1);
      await dispatch({ type: 'trash_task', task_id: SHARED_TASK });
      await workspace.refreshSnapshot();
      expect(workspace.engineCounts).toMatchObject({ logbook: 0, trash: 1 });
      expect(workspace.snapshot.tagCountById.has(ROOT_TAG)).toBe(false);
      expect(workspace.engineReady).toBe(true);
      expect(exportJson).not.toHaveBeenCalled();
    } finally {
      workspace.detachEngine();
      await client.close();
    }
  });
});

describe('browser tabs with shared IndexedDB', () => {
  it('converges offline across concurrent edits and an overlapping import without touching another database', async () => {
    const apis = installTabApis();
    const indexedDB = new IDBFactory();
    const { client: a, storage } = browserTab(indexedDB, 'local');
    const { client: b } = browserTab(indexedDB, 'local');
    const { client: other } = browserTab(indexedDB, 'other');
    const workspace = new WorkspaceStore();
    const releaseImport = deferred<void>();
    try {
      await Promise.all([a.init(), b.init(), other.init()]);
      await workspace.onEngineReady(b);
      expect(a.getUserId()).toBe(b.getUserId());
      const aEvents = vi.fn();
      const bEvents = vi.fn();
      const otherEvents = vi.fn();
      a.subscribe(aEvents);
      b.subscribe(bEvents);
      other.subscribe(otherEvents);
      await a.dispatch(createTabTask('Original'));
      await expect.poll(async () => (await exportSnapshot(b)).tasks[0]?.title).toBe('Original');
      expect(aEvents.mock.calls.map(([event]) => event.type)).toEqual(['mutation_committed']);
      expect(aEvents).toHaveBeenCalledWith(expect.objectContaining({
        revision: 1,
        deltas: expect.objectContaining({ upserted_entities: [expect.objectContaining({ id: SHARED_TASK })] }),
      }));
      expect(bEvents).toHaveBeenCalledOnce();

      await Promise.all([
        a.dispatch(editTabTask('Edited title', null)),
        b.dispatch(editTabTask(null, 'Edited notes')),
      ]);
      await expect.poll(async () => (await exportSnapshot(a)).tasks[0]).toMatchObject({ title: 'Edited title', notes: 'Edited notes' });
      expect((await storage.loadSnapshot()).tasks[0]).toMatchObject({ title: 'Edited title', notes: 'Edited notes' });

      const payload = await storage.loadSnapshot();
      const importedTask = '01936c8a-0000-7000-8000-000000008002';
      payload.tasks[0] = { ...payload.tasks[0], id: importedTask, title: 'Imported' };
      const importStarted = deferred<void>();
      const replaceSnapshot = storage.replaceSnapshot.bind(storage);
      vi.spyOn(storage, 'replaceSnapshot').mockImplementationOnce(async (...args) => {
        importStarted.resolve();
        await releaseImport.promise;
        await replaceSnapshot(...args);
      });
      const importing = a.importJson(JSON.stringify(payload));
      await importStarted.promise;
      const overlappingEdit = b.dispatch(editTabTask(null, 'After import', importedTask));
      releaseImport.resolve();
      await Promise.all([importing, overlappingEdit]);
      await expect.poll(async () => (await exportSnapshot(a)).tasks).toMatchObject([{ id: importedTask, notes: 'After import' }]);
      await expect.poll(() => workspace.snapshot.allTasks).toMatchObject([{ id: importedTask, notes: 'After import' }]);
      expect((await exportSnapshot(b)).tasks).toMatchObject([{ id: importedTask, notes: 'After import' }]);
      expect((await exportSnapshot(other)).tasks).toEqual([]);
      expect(otherEvents).not.toHaveBeenCalled();
    } finally {
      workspace.detachEngine();
      releaseImport.resolve();
      await Promise.all([a.close(), b.close(), other.close()]);
      apis.restore();
    }
    expect(apis.channels.size).toBe(0);
  });

  it('retries a genuinely stale edit with neither BroadcastChannel nor Web Locks', async () => {
    const apis = installTabApis({ broadcast: false, locks: false });
    const indexedDB = new IDBFactory();
    const { client: a, storage: storageA } = browserTab(indexedDB, 'fallback');
    const storageB = new IndexedDbStorage({ indexedDB, dbName: 'fallback' });
    try {
      await a.init();
      await a.dispatch(createTabTask('Original'));
      const commit = storageA.commitMutation.bind(storageA);
      const writes = vi.spyOn(storageA, 'commitMutation').mockImplementationOnce(async (...args) => {
        // A tab in another JS realm does not share the fallback mutex.
        const { snapshot, revision } = await storageB.loadSnapshotState();
        const sibling = await realWasmRuntime.createEngine(JSON.stringify(snapshot));
        try {
          const result = sibling.apply_action(JSON.stringify({
            action: editTabTask(null, 'Notes B'),
            meta: { op_id: '01936c8a-0000-7000-8000-000000008002', actor_id: a.getUserId(), actor_type: 'human', timestamp_ms: Date.now() },
            capabilities: { allow_permanent_purge: false },
            today: '2026-11-28',
          })) as DispatchResult;
          await storageB.commitMutation({ op: result.op, deltas: result.entity_deltas }, revision);
        } finally {
          sibling.free?.();
        }
        return commit(...args);
      });
      const events: EngineEvent[] = [];
      a.subscribe((event) => events.push(event));
      await a.dispatch(editTabTask('Title A', null));
      expect(events.map(({ type }) => type)).toEqual(['snapshot_imported', 'mutation_committed']);
      expect(events[1]).toMatchObject({ revision: 3 });
      expect(writes).toHaveBeenCalledTimes(2);
      expect((await storageA.loadSnapshot()).tasks).toMatchObject([{ title: 'Title A', notes: 'Notes B' }]);
      expect(await storageB.listOutbox()).toHaveLength(3);
    } finally {
      storageB.close();
      await a.close();
      apis.restore();
    }
  });

  it('commits tag metadata with the delete, rolls it back on abort, and reloads it on CAS retry and reopen', async () => {
    const apis = installTabApis({ broadcast: false, locks: false });
    const indexedDB = new IDBFactory();
    const { client, storage } = browserTab(indexedDB, 'tag-cas');
    const sibling = new IndexedDbStorage({ indexedDB, dbName: storage.dbName });
    try {
      await client.init({ userId: OWNER });
      await client.dispatch(upsertTag(ROOT_TAG, null), { timestampMs: 100 });
      await client.dispatch(upsertTag(DELETED_TAG, ROOT_TAG), { timestampMs: 110 });
      await client.dispatch(upsertTag(CHILD_TAG, DELETED_TAG), { timestampMs: 120 });
      const task = await client.dispatch({ ...createTabTask('Keep me'), tag_ids: [DELETED_TAG, ROOT_TAG] });
      const before = await storage.loadSnapshotState();
      await expect(client.dispatch(DELETE_TAG, { opId: task.op.meta.op_id, timestampMs: 200 })).rejects.toThrow();
      expect(await storage.loadSnapshotState()).toEqual(before);
      expect((await exportSnapshot(client)).tags).toHaveLength(3);

      const commit = storage.commitMutation.bind(storage);
      const writes = vi.spyOn(storage, 'commitMutation').mockImplementationOnce(async (...args) => {
        const { snapshot, revision } = await sibling.loadSnapshotState();
        snapshot.tasks[0].notes = 'Saved in a sibling during delete';
        await sibling.replaceSnapshot(snapshot, revision);
        return commit(...args);
      });
      const result = await client.dispatch(DELETE_TAG, { opId: DELETE_OP, timestampMs: 200 });
      expect(writes).toHaveBeenCalledTimes(2);
      expect(result.entity_deltas.deleted_entities).toEqual([{ kind: 'tag', id: DELETED_TAG }]);
      const { snapshot } = await storage.loadSnapshotState();
      expect(snapshot.tag_state_v1).toMatchObject({
        owner_id: OWNER,
        deletion_clocks: { [DELETED_TAG]: { op_id: DELETE_OP, timestamp_ms: 200 } },
        parent_sources: { [DELETED_TAG]: ROOT_TAG, [CHILD_TAG]: DELETED_TAG },
      });
      expect(snapshot.tasks).toMatchObject([{ tag_ids: [ROOT_TAG], notes: 'Saved in a sibling during delete' }]);
      expect(snapshot.tags).toContainEqual(expect.objectContaining({ id: CHILD_TAG, parent_id: ROOT_TAG }));
      expect((await storage.listOutbox()).filter((op) => op.action.type === 'delete_tag')).toHaveLength(1);
      expect(await storage.exportJson()).not.toContain('tag_state_v1');
      expect(await client.exportJson()).not.toContain('tag_state_v1');

      await client.close();
      const onHydratedSnapshot = vi.fn();
      await client.init({ onHydratedSnapshot });
      expect(onHydratedSnapshot.mock.calls[0][0]).not.toHaveProperty('tag_state_v1');
      await client.dispatch(upsertTag(DELETED_TAG, null), { timestampMs: 300 });
      const reopened = await storage.loadSnapshotState();
      expect(reopened.snapshot.tags.map((tag) => tag.id)).not.toContain(DELETED_TAG);
      expect(reopened.snapshot.tags).toContainEqual(expect.objectContaining({ id: CHILD_TAG, parent_id: null }));
      expect(reopened.snapshot.tag_state_v1?.parent_sources[DELETED_TAG]).toBeNull();
    } finally {
      sibling.close();
      await client.close();
      apis.restore();
    }
  });

  it('retries scope eviction against a concurrent durable snapshot, preserving unrelated edits', async () => {
    const apis = installTabApis({ broadcast: false, locks: false });
    const indexedDB = new IDBFactory();
    const { client, storage } = browserTab(indexedDB, 'eviction');
    const sibling = new IndexedDbStorage({ indexedDB, dbName: storage.dbName });
    const outbox = new SyncOutbox({ indexedDB, dbName: 'eviction-sync' });
    const areaId = '01936c8a-0000-7000-8000-000000008004';
    let online = false;
    const runtime = new SyncRuntime({
      outbox,
      isOnline: () => online,
      WebSocket: null,
      EventSource: null,
      fetch: async () => Response.json({
        protocol_version: PROTOCOL_VERSION, ops: [],
        revoked_scopes: [{ resource_type: 'area', resource_id: areaId }],
        next_seq: 6, next_cursor: 6, latest_seq: 6, has_more: false, server_time_ms: 100,
      }),
    });
    const engine = runtime.wrapEngine(wrapEngineWithQuotaMonitor(client));
    try {
      await engine.init();
      await engine.dispatch(createTabTask('Original'));
      await engine.dispatch({ type: 'create_area', area_id: areaId, name: 'Revoked', tag_ids: [] });
      await outbox.setCursor(5);
      await runtime.configureRemote({ baseUrl: 'https://sync.example.test' });
      const replace = storage.replaceSnapshot.bind(storage);
      const writes = vi.spyOn(storage, 'replaceSnapshot').mockImplementationOnce(async (...args) => {
        const { snapshot, revision } = await sibling.loadSnapshotState();
        snapshot.tasks[0].notes = 'Saved in a sibling during eviction';
        await sibling.replaceSnapshot(snapshot, revision);
        return replace(...args);
      });
      online = true;
      await runtime.triggerSync();
      expect(writes).toHaveBeenCalledTimes(2);
      expect(runtime.getSyncStatus()).toMatchObject({ cursor: 6, state: { kind: 'synced' } });
      expect(await sibling.loadSnapshot()).toMatchObject({
        areas: [], tasks: [{ id: SHARED_TASK, notes: 'Saved in a sibling during eviction' }],
      });
    } finally {
      sibling.close();
      await engine.close();
      apis.restore();
    }
  });

  it('does not refresh or emit into a closed engine after a delayed sibling reload', async () => {
    const apis = installTabApis();
    const indexedDB = new IDBFactory();
    const { client: a } = browserTab(indexedDB, 'closing');
    const { client: b, storage } = browserTab(indexedDB, 'closing');
    const readStarted = deferred<void>();
    const release = deferred<void>();
    try {
      await Promise.all([a.init(), b.init()]);
      const read = storage.loadSnapshotState.bind(storage);
      vi.spyOn(storage, 'loadSnapshotState').mockImplementationOnce(async (knownRevision) => {
        const result = await read(knownRevision);
        readStarted.resolve();
        await release.promise;
        return result;
      });
      const beforeClose = vi.fn();
      b.subscribe(beforeClose);
      await a.dispatch(createTabTask('While closing'));
      await readStarted.promise;
      const close = b.close();
      const afterClose = vi.fn();
      b.subscribe(afterClose);
      const reopen = b.init();
      release.resolve();
      await Promise.all([close, reopen]);
      expect(beforeClose).not.toHaveBeenCalled();
      expect(afterClose.mock.calls.map(([event]) => event.type)).toEqual(['initialized']);
      expect((await exportSnapshot(b)).tasks[0]?.title).toBe('While closing');
    } finally {
      release.resolve();
      await Promise.all([a.close(), b.close()]);
      apis.restore();
    }
    expect(apis.channels.size).toBe(0);
  });

  it('pushes distinct sibling operations once and reconciles the durable cursor before the next tab syncs', async () => {
    const apis = installTabApis();
    const indexedDB = new IDBFactory();
    const pushStarted = deferred<void>();
    const finishPush = deferred<void>();
    const batches: PushRequest[] = [];
    const pulls: URL[] = [];
    let online = false;
    const fetch = async (input: RequestInfo | URL, init?: RequestInit): Promise<Response> => {
      const url = new URL(String(input));
      if (url.pathname.endsWith('/push')) {
        const batch = JSON.parse(String(init?.body)) as PushRequest;
        batches.push(batch);
        pushStarted.resolve();
        await finishPush.promise;
        return Response.json({
          protocol_version: PROTOCOL_VERSION, accepted_op_ids: batch.ops.map((op) => op.op_id),
          duplicate_op_ids: [], rejected: [], acks: [], latest_seq: 9, server_cursor: 9, server_time_ms: 100,
        } satisfies PushResponse);
      }
      if (url.pathname.endsWith('/pull')) {
        pulls.push(url);
        return Response.json({
          protocol_version: PROTOCOL_VERSION, ops: [], revoked_scopes: [], next_seq: 9,
          next_cursor: 9, latest_seq: 9, has_more: false, server_time_ms: 100,
        } satisfies PullResponse);
      }
      return Response.json({}, { status: 500 });
    };
    const outboxA = new SyncOutbox({ indexedDB, dbName: 'shared-sync' });
    const outboxB = new SyncOutbox({ indexedDB, dbName: 'shared-sync' });
    const options = { fetch, isOnline: () => online, WebSocket: null, EventSource: null, now: () => 100 };
    const runtimeA = new SyncRuntime({ ...options, outbox: outboxA });
    const runtimeB = new SyncRuntime({ ...options, outbox: outboxB });
    const a = runtimeA.wrapEngine(browserTab(indexedDB, 'shared-workspace').client);
    const b = runtimeB.wrapEngine(browserTab(indexedDB, 'shared-workspace').client);
    try {
      await Promise.all([a.init(), b.init()]);
      await outboxA.setCursor(5);
      await Promise.all([runtimeA, runtimeB].map((runtime) => runtime.configureRemote({ baseUrl: 'https://sync.example.test' })));
      const edits = await Promise.all([
        a.dispatch(createTabTask('Tab A')),
        b.dispatch(createTabTask('Tab B', '01936c8a-0000-7000-8000-000000008003')),
      ]);
      online = true;
      const syncA = runtimeA.triggerSync();
      await pushStarted.promise;
      await runtimeB.triggerSync();
      expect(batches).toHaveLength(1);
      expect(pulls).toHaveLength(0);
      finishPush.resolve();
      await syncA;
      await expect.poll(() => runtimeB.getSyncStatus()).toMatchObject({ cursor: 9, lastSyncedAt: 100, pendingOps: 0 });
      expect(batches[0].ops.map((op) => op.client_seq)).toEqual([1, 2]);
      expect(batches[0].ops.map((op) => op.op_id).sort()).toEqual(edits.map((edit) => edit.op.meta.op_id).sort());
      await runtimeB.triggerSync();
      expect(batches).toHaveLength(1);
      expect(pulls.map((url) => url.searchParams.get('since'))).toEqual(['5', '9']);
    } finally {
      finishPush.resolve();
      await Promise.all([a.close(), b.close()]);
      apis.restore();
    }
    expect(apis.channels.size).toBe(0);
  });
});

describe('tag deletion through browser sync', () => {
  it.each(['accepted', 'rejected'] as const)('holds on legacy, renegotiates on account switch, then reconciles an %s delete', async (outcome) => {
    const indexedDB = new IDBFactory();
    const { client, storage } = browserTab(indexedDB, `tag-sync-${outcome}`);
    const outbox = new SyncOutbox({ indexedDB, dbName: `tag-outbox-${outcome}` });
    let online = true;
    let modern = true;
    let deletePushed = false;
    let latestSeq = 10;
    const trace: string[] = [];
    const tag = { id: DELETED_TAG, parent_id: null, name: 'Victim', shortcut_slot: null, created_at: 20, updated_at: 20 };
    const fetch = async (input: RequestInfo | URL, init?: RequestInit): Promise<Response> => {
      const url = new URL(String(input));
      const other = url.hostname === 'other.example.test';
      const owner_id = other ? OTHER_OWNER : OWNER;
      if (url.pathname.endsWith('/snapshot')) {
        const supported = modern || other;
        trace.push(`snapshot:${owner_id}:${supported}`);
        const deleted = !other && deletePushed && outcome === 'accepted';
        const snapshot: SyncSnapshotResponse & { tag_sync?: TagSyncMetadata } = {
          protocol_version: PROTOCOL_VERSION,
          entities: { tasks: [], projects: [], areas: [], headings: [], checklist_items: [], tags: other || deleted ? [] : [tag], reminders: [], repeat_templates: [], external_refs: [] },
          user_task_plans: [], order_entries: [], shares: [], latest_seq: latestSeq,
          compaction_watermark: 0, server_time_ms: 100,
          ...(supported && { tag_sync: {
            owner_id, parent_clocks: {}, parent_sources: deleted ? { [DELETED_TAG]: null } : {},
            deletion_clocks: deleted ? { [DELETED_TAG]: { actor_id: OWNER, op_id: DELETE_OP, timestamp_ms: 200, logical: 0, node_id: 0 } } : {},
          } }),
        };
        return Response.json(snapshot);
      }
      if (url.pathname.endsWith('/push')) {
        const { ops } = JSON.parse(String(init?.body)) as PushRequest;
        trace.push(...ops.map((op) => `push:${owner_id}:${op.action.type}`));
        const deletion = ops.find((op) => op.action.type === 'delete_tag');
        if (deletion) {
          expect(modern && !other).toBe(true);
          expect(deletion.op_id).toBe(DELETE_OP);
          deletePushed = true;
        }
        latestSeq += 1;
        const rejected = deletion && outcome === 'rejected' ? [{ op_id: DELETE_OP, code: 'permission_denied', reason: 'Shared scope' }] : [];
        return Response.json({
          protocol_version: PROTOCOL_VERSION, accepted_op_ids: ops.filter((op) => !rejected.some((r) => r.op_id === op.op_id)).map((op) => op.op_id),
          duplicate_op_ids: [], rejected, acks: [], latest_seq: latestSeq, server_cursor: latestSeq, server_time_ms: 100,
        } satisfies PushResponse);
      }
      return Response.json({
        protocol_version: PROTOCOL_VERSION, ops: [], revoked_scopes: [], next_seq: latestSeq,
        next_cursor: latestSeq, latest_seq: latestSeq, has_more: false, server_time_ms: 100,
      } satisfies PullResponse);
    };
    const runtime = new SyncRuntime({ outbox, fetch, isOnline: () => online, WebSocket: null, EventSource: null, document: null });
    const engine = runtime.wrapEngine(wrapEngineWithQuotaMonitor(client));
    const home = { baseUrl: 'https://home.example.test', userId: OWNER };
    try {
      await engine.init({ userId: OWNER });
      await runtime.configureRemote(home);
      expect(trace).toEqual([`snapshot:${OWNER}:true`]);
      trace.length = 0;
      // Same URL, but no longer the same server capability. Prior metadata is not proof.
      modern = false;
      online = false;
      await engine.dispatch(DELETE_TAG, { opId: DELETE_OP, timestampMs: 200 });
      await engine.dispatch(createTabTask('This write must not wait'));
      online = true;
      await runtime.triggerSync();
      expect(trace).toEqual([`snapshot:${OWNER}:false`, `push:${OWNER}:create_task`]);
      expect((await outbox.getAll()).map((op) => op.op_id)).toEqual([DELETE_OP]);
      expect((await storage.loadSnapshotState()).snapshot.tag_state_v1?.deletion_clocks[DELETED_TAG]?.op_id).toBe(DELETE_OP);

      await runtime.configureRemote(null);
      await runtime.configureRemote({ baseUrl: 'https://other.example.test', userId: OTHER_OWNER });
      expect(trace.at(-1)).toBe(`snapshot:${OTHER_OWNER}:true`);
      expect((await outbox.getAll()).map((op) => op.op_id)).toEqual([DELETE_OP]);
      expect((await storage.loadSnapshotState()).snapshot.tag_state_v1).toMatchObject({ owner_id: OTHER_OWNER, deletion_clocks: {} });

      modern = true;
      await runtime.configureRemote(home);
      expect(trace.slice(-3)).toEqual([`snapshot:${OWNER}:true`, `push:${OWNER}:delete_tag`, `snapshot:${OWNER}:true`]);
      expect(await outbox.getAll()).toEqual([]);
      const { snapshot } = await storage.loadSnapshotState();
      expect(snapshot.tags).toEqual(outcome === 'accepted' ? [] : [tag]);
      expect(Object.keys(snapshot.tag_state_v1?.deletion_clocks ?? {})).toEqual(outcome === 'accepted' ? [DELETED_TAG] : []);
      expect(runtime.getSyncStatus().rejectedOps).toHaveLength(outcome === 'accepted' ? 0 : 1);
      // Only the original local operation was logged, not a synthetic replay.
      expect((await storage.listOutbox()).filter((op) => op.action.type === 'delete_tag')).toHaveLength(1);
    } finally {
      await engine.close();
    }
  });
});

describe('WasmEngineClient + IndexedDB integration', () => {
  it('overlaps WASM preload with IndexedDB reads, previews the snapshot, and queues mutation until ready', async () => {
    const storage = new IndexedDbStorage({ indexedDB: new IDBFactory() });
    const db = await storage.open();
    const userId = '01936c8a-0000-7000-8000-000000000101';
    const areaId = '01936c8a-0000-7000-8000-000000000102';
    const snapshot = createEmptySnapshot();
    const openGate = deferred<IDBDatabase>();
    const snapshotGate = deferred<{ snapshot: typeof snapshot; revision: number }>();
    const userGate = deferred<string>();
    const preloadGate = deferred<void>();
    const engineGate = deferred<void>();
    const engineStarted = deferred<void>();
    const preview = deferred<typeof snapshot>();
    const open = vi.spyOn(storage, 'open').mockReturnValueOnce(openGate.promise);
    const loadSnapshot = vi.spyOn(storage, 'loadSnapshotState').mockReturnValueOnce(snapshotGate.promise);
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
    snapshotGate.resolve({ snapshot, revision: 0 });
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
    const snapshotGate = deferred<{ snapshot: ReturnType<typeof createEmptySnapshot>; revision: number }>();
    vi.spyOn(storage, 'loadSnapshotState').mockImplementationOnce(() => {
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
    snapshotGate.resolve({ snapshot: createEmptySnapshot(), revision: 0 });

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

    const committing = deferred<void>();
    const abort = deferred<void>();
    vi.spyOn(storage, 'commitMutation').mockImplementationOnce(async () => {
      committing.resolve();
      await abort.promise;
      throw new StorageQuotaError('Simulated quota exceeded');
    });

    const failed = expect(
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
    await committing.promise;
    const concurrentExport = exportSnapshot(client);
    abort.resolve();
    await failed;
    await expect(concurrentExport).resolves.toMatchObject({ tasks: [] });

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

    const commitStarted = deferred<(err: unknown) => void>();
    vi.spyOn(storage, 'commitMutation').mockImplementationOnce(
      () => new Promise((_resolve, reject) => { commitStarted.resolve(reject); }),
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

    const rejectCommit = await commitStarted.promise;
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
