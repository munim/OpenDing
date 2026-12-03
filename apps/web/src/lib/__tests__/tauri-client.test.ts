import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  createEmptySnapshot,
  createEngineClient,
  isTauriRuntime,
  TAURI_EVENT_STATE_CHANGED,
  TAURI_EVENT_SYNC_STATUS,
  TauriEngineClient,
  WasmEngineClient,
  type DesktopStateChangedEvent,
  type DesktopSyncStatus,
  type DispatchResult,
  type EngineEvent,
  type ImportSummary,
  type QuickEntryParsed,
  type ViewSnapshot,
} from '../engine';
import { createFakeEngineClient } from '../../test-utils/fakeEngine';
import { WorkspaceStore } from '../workspace/workspaceStore.svelte';

interface MockTauriHost {
  invoke: ReturnType<typeof vi.fn>;
  transformCallback: ReturnType<typeof vi.fn>;
  unregisterCallback: ReturnType<typeof vi.fn>;
  emitEvent: (eventName: string, payload: unknown) => void;
  listeners: Map<string, Set<{ eventId: number; handlerId: number }>>;
}

function installMockTauriInternals(
  handler: (cmd: string, args?: Record<string, unknown>) => unknown,
): MockTauriHost {
  let nextCallbackId = 1;
  let nextEventId = 1;
  const callbacks = new Map<number, (payload: unknown) => void>();
  const listeners = new Map<string, Set<{ eventId: number; handlerId: number }>>();

  const transformCallback = vi.fn((cb?: (payload: unknown) => void) => {
    const id = nextCallbackId++;
    if (cb) {
      callbacks.set(id, cb);
    }
    return id;
  });

  const unregisterCallback = vi.fn((id: number) => {
    callbacks.delete(id);
  });

  const invoke = vi.fn(async (cmd: string, args?: Record<string, unknown>) => {
    if (cmd === 'plugin:event|listen') {
      const eventName = String(args?.event ?? '');
      const handlerId = Number(args?.handler ?? 0);
      const eventId = nextEventId++;
      const set = listeners.get(eventName) ?? new Set();
      set.add({ eventId, handlerId });
      listeners.set(eventName, set);
      return eventId;
    }
    if (cmd === 'plugin:event|unlisten') {
      const eventName = String(args?.event ?? '');
      const eventId = Number(args?.eventId ?? 0);
      const set = listeners.get(eventName);
      if (set) {
        for (const entry of set) {
          if (entry.eventId === eventId) {
            set.delete(entry);
          }
        }
      }
      return null;
    }
    return handler(cmd, args);
  });

  const win = window as unknown as {
    __TAURI_INTERNALS__?: {
      invoke: typeof invoke;
      transformCallback: typeof transformCallback;
      unregisterCallback: typeof unregisterCallback;
    };
  };
  win.__TAURI_INTERNALS__ = {
    invoke,
    transformCallback,
    unregisterCallback,
  };

  return {
    invoke,
    transformCallback,
    unregisterCallback,
    listeners,
    emitEvent(eventName: string, payload: unknown) {
      const set = listeners.get(eventName);
      if (!set) return;
      for (const entry of set) {
        callbacks.get(entry.handlerId)?.({
          event: eventName,
          id: entry.eventId,
          payload,
        });
      }
    },
  };
}

afterEach(() => {
  const win = window as unknown as { __TAURI_INTERNALS__?: unknown };
  delete win.__TAURI_INTERNALS__;
});

describe('TauriEngineClient & createEngineClient() auto-detection', () => {
  it('auto-detects WasmEngineClient in browser and TauriEngineClient when __TAURI_INTERNALS__ is present', () => {
    expect(isTauriRuntime()).toBe(false);
    expect(createEngineClient()).toBeInstanceOf(WasmEngineClient);

    installMockTauriInternals(() => '{}');
    expect(isTauriRuntime()).toBe(true);
    expect(createEngineClient()).toBeInstanceOf(TauriEngineClient);
  });

  it('reloads the workspace when native dispatch returns only advisory deltas', async () => {
    const userId = '01936c8a-0000-7000-8000-000000009001';
    const fake = createFakeEngineClient();
    let tags: Array<{ id: string; name: string }> = [];
    const host = installMockTauriInternals(async (cmd) => {
      switch (cmd) {
        case 'engine_init': return { user_id: userId };
        case 'engine_query_view': return fake.queryView({ view: 'all' });
        case 'engine_export_json': return JSON.stringify({ ...createEmptySnapshot(), tags });
        case 'engine_dispatch': {
          tags = [{ id: 'tag', name: 'Updated' }];
          // Some native cascades don't report every affected entity, even when the shape is complete.
          return { ...await fake.dispatch({ type: 'delete_tag', tag_id: 'old' }), affected_ids: ['old'] };
        }
        default: return undefined;
      }
    });
    const client = new TauriEngineClient();
    const store = new WorkspaceStore();
    try {
      await client.init();
      await store.onEngineReady(client);
      await client.dispatch({ type: 'delete_tag', tag_id: 'old' });
      await store.refreshSnapshot();
      expect(store.snapshot.allTags).toMatchObject([{ id: 'tag', name: 'Updated' }]);
      expect(host.invoke.mock.calls.filter(([cmd]) => cmd === 'engine_export_json')).toHaveLength(2);
    } finally {
      store.detachEngine();
      await client.close();
    }
  });

  it('implements full EngineClient contract over __TAURI_INTERNALS__.invoke and event bridge', async () => {
    const userId = '01936c8a-0000-7000-8000-000000009001';
    const deviceId = '01936c8a-0000-7000-8000-000000009002';
    const taskId = '01936c8a-0000-7000-8000-000000009003';
    const opId = '01936c8a-0000-7000-8000-000000009004';

    const sampleDispatchResult: DispatchResult = {
      op: {
        meta: {
          op_id: opId,
          actor_id: userId,
          actor_type: 'human',
          timestamp_ms: 1764288000000,
        },
        action: {
          type: 'create_task',
          task_id: taskId,
          title: 'Ship desktop SQLite bridge',
          notes: '',
          processing: 'inbox',
          parent: null,
          deadline: '2026-12-01',
          effort_minutes: 30,
          assignee_id: null,
          source_url: null,
          tag_ids: [],
        },
        synced: false,
      },
      affected_ids: [taskId],
      snapshot_json: '{"tasks":[]}',
      entity_deltas: {
        upserted_entities: [],
        deleted_entities: [],
        upserted_user_plans: [],
        deleted_user_plans: [],
        upserted_orders: [],
        deleted_order_keys: [],
      },
    };

    const sampleView: ViewSnapshot = {
      view: 'inbox',
      tasks: [
        {
          id: taskId,
          title: 'Ship desktop SQLite bridge',
          notes: '',
          processing: 'inbox',
          parent: null,
          deadline: '2026-12-01',
          effort_minutes: 30,
          lifecycle: { status: 'open' },
          logged_at: null,
          trashed_at: null,
          assignee_id: null,
          created_by: userId,
          updated_by: userId,
          completed_by: null,
          repeat_occurrence: null,
          source_url: null,
          tag_ids: [],
          created_at: 1764288000000,
          updated_at: 1764288000000,
        },
      ],
      user_task_plans: [],
      projects: [],
      areas: [],
      counts: {
        inbox: 1,
        today: 0,
        upcoming: 0,
        anytime: 0,
        someday: 0,
        logbook: 0,
        trash: 0,
      },
    };

    const sampleImportSummary: ImportSummary = {
      tasks: 1,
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

    const sampleParsed: QuickEntryParsed = {
      title: 'Ship desktop SQLite bridge',
      tags: ['desktop'],
      deadline: '2026-12-01',
      effort_minutes: 30,
      planning: { scheduled: '2026-11-28' },
      evening_intent: true,
    };

    const sampleSyncStatus: DesktopSyncStatus = {
      state: { kind: 'synced', last_synced_at: 1764288005000 },
      pending_ops: 0,
      last_synced_at: 1764288005000,
      cursor: 12,
      device_id: deviceId,
      transport: 'websocket',
      rejected_ops: [],
      remote_configured: true,
      server_url: 'https://sync.opending.dev',
    };

    const host = installMockTauriInternals((cmd, args) => {
      switch (cmd) {
        case 'engine_init':
          return JSON.stringify({ user_id: userId, device_id: deviceId, version: '0.1.0' });
        case 'engine_dispatch': {
          const env = JSON.parse(String(args?.actionJson)) as {
            meta: { op_id: string; actor_id: string };
            action: { type: string };
          };
          expect(env.meta.op_id).toBe(opId);
          expect(env.meta.actor_id).toBe(userId);
          expect(env.action.type).toBe('create_task');
          return JSON.stringify(sampleDispatchResult);
        }
        case 'engine_query_view': {
          const query = JSON.parse(String(args?.queryJson)) as {
            view: string;
            today: string;
            user_id: string;
          };
          expect(query.view).toBe('inbox');
          expect(query.today).toBe('2026-11-28');
          expect(query.user_id).toBe(userId);
          return JSON.stringify(sampleView);
        }
        case 'engine_export_json':
          return JSON.stringify({ tasks: sampleView.tasks });
        case 'engine_import_json':
          expect(args?.payload).toBe('{"tasks":[]}');
          return JSON.stringify(sampleImportSummary);
        case 'engine_parse_quick_entry':
          expect(args?.input).toBe('Ship desktop SQLite bridge #desktop !2026-12-01 ~30m tonight');
          expect(args?.todayIso).toBe('2026-11-28');
          return JSON.stringify(sampleParsed);
        case 'sync_configure':
        case 'sync_trigger':
        case 'sync_status':
          return JSON.stringify(sampleSyncStatus);
        default:
          throw new Error(`unexpected Tauri command: ${cmd}`);
      }
    });

    const client = createEngineClient();
    expect(client).toBeInstanceOf(TauriEngineClient);
    const tauriClient = client as TauriEngineClient;

    // Methods reject before init()
    await expect(tauriClient.exportJson()).rejects.toThrow(/not been initialized/i);

    const engineEvents: EngineEvent[] = [];
    const stateChangedEvents: DesktopStateChangedEvent[] = [];
    const syncStatusEvents: DesktopSyncStatus[] = [];

    tauriClient.subscribe((evt) => engineEvents.push(evt));
    tauriClient.subscribeStateChanged((evt) => stateChangedEvents.push(evt));
    tauriClient.subscribeSyncStatus((status) => syncStatusEvents.push(status));

    await tauriClient.init({ userId });
    expect(tauriClient.getUserId()).toBe(userId);
    expect(tauriClient.getDeviceId()).toBe(deviceId);
    expect(engineEvents[0]).toEqual({ type: 'initialized' });
    expect(host.listeners.get(TAURI_EVENT_STATE_CHANGED)?.size).toBe(1);
    expect(host.listeners.get(TAURI_EVENT_SYNC_STATUS)?.size).toBe(1);

    const dispatchRes = await tauriClient.dispatch(
      {
        type: 'create_task',
        task_id: taskId,
        title: 'Ship desktop SQLite bridge',
        notes: '',
        processing: 'inbox',
        parent: null,
        deadline: '2026-12-01',
        effort_minutes: 30,
        assignee_id: null,
        source_url: null,
        tag_ids: [],
      },
      { opId, today: '2026-11-28' },
    );
    expect(dispatchRes.affected_ids).toEqual([taskId]);
    expect(engineEvents.at(-1)?.type).toBe('mutation_committed');

    // Echo of our own local op_id via opending://state-changed updates stateChangedListeners
    // without firing a duplicate EngineEvent.
    const countBeforeSelfEcho = engineEvents.length;
    host.emitEvent(TAURI_EVENT_STATE_CHANGED, {
      source: 'local',
      op_id: opId,
      affected_ids: [taskId],
      cursor: 1,
      timestamp_ms: 1764288000100,
    });
    expect(stateChangedEvents).toHaveLength(1);
    expect(engineEvents).toHaveLength(countBeforeSelfEcho);

    // Remote delta or cross-window Quick Entry capture triggers subscriber notification!
    host.emitEvent(TAURI_EVENT_STATE_CHANGED, {
      source: 'remote',
      affected_ids: ['remote-task-1'],
      cursor: 12,
      timestamp_ms: 1764288001000,
    });
    expect(stateChangedEvents).toHaveLength(2);
    expect(engineEvents).toHaveLength(countBeforeSelfEcho + 1);
    expect(engineEvents.at(-1)?.type).toBe('snapshot_imported');

    // Sync status event forwards cleanly to subscribers.
    host.emitEvent(TAURI_EVENT_SYNC_STATUS, sampleSyncStatus);
    expect(syncStatusEvents).toEqual([sampleSyncStatus]);

    const view = await tauriClient.queryView({ view: 'inbox', today: '2026-11-28' });
    expect(view.tasks).toHaveLength(1);
    expect(view.counts.inbox).toBe(1);

    const exported = await tauriClient.exportJson();
    expect(JSON.parse(exported).tasks).toHaveLength(1);

    const summary = await tauriClient.importJson('{"tasks":[]}');
    expect(summary.tasks).toBe(1);
    expect(engineEvents.at(-1)).toEqual({ type: 'snapshot_imported', summary });

    const parsed = await tauriClient.parseQuickEntry(
      'Ship desktop SQLite bridge #desktop !2026-12-01 ~30m tonight',
      '2026-11-28',
    );
    expect(parsed.title).toBe('Ship desktop SQLite bridge');
    expect(parsed.tags).toEqual(['desktop']);
    expect(parsed.evening_intent).toBe(true);

    const configuredStatus = await tauriClient.configureSync({
      server_url: 'https://sync.opending.dev',
      access_token: 'pat_secret',
    });
    expect(configuredStatus.remote_configured).toBe(true);
    expect((await tauriClient.triggerSync()).cursor).toBe(12);
    expect((await tauriClient.getSyncStatus()).transport).toBe('websocket');

    // Close tears down all Tauri event listeners cleanly.
    await tauriClient.close();
    expect(host.listeners.get(TAURI_EVENT_STATE_CHANGED)?.size).toBe(0);
    expect(host.listeners.get(TAURI_EVENT_SYNC_STATUS)?.size).toBe(0);
    expect(host.unregisterCallback).toHaveBeenCalledTimes(2);
  });
});
