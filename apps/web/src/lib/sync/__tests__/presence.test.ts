import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { PresenceManager } from '../presence.svelte';
import type { EditingPresenceRecord, RemoteSyncConfig } from '../types';

const CONFIG: RemoteSyncConfig = {
  baseUrl: 'https://sync.example.com/',
  accessToken: 'pat_secret',
  userId: 'user-self',
};

function makeRecord(overrides: Partial<EditingPresenceRecord> = {}): EditingPresenceRecord {
  return {
    entity_kind: 'task',
    entity_id: 'task-1',
    user_id: 'user-alice',
    display_name: 'Alice',
    client_id: 'dev-alice:tab1',
    expires_at_ms: 100_000 + 30_000,
    ...overrides,
  };
}

describe('PresenceManager', () => {
  beforeEach(() => {
    vi.useFakeTimers();
    vi.setSystemTime(100_000);
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it('generates per-tab unique clientId combining deviceId and tabId', () => {
    let deviceId = 'device-abc';
    const p1 = new PresenceManager({ getDeviceId: () => deviceId, tabId: 'tab-one' });
    const p2 = new PresenceManager({ getDeviceId: () => deviceId, tabId: 'tab-two' });

    expect(p1.getClientId()).toBe('device-abc:tab-one');
    expect(p2.getClientId()).toBe('device-abc:tab-two');
    expect(p1.getClientId()).not.toBe(p2.getClientId());

    deviceId = 'device-xyz';
    expect(p1.getClientId()).toBe('device-xyz:tab-one');

    p1.destroy();
    p2.destroy();
  });

  it('handles presence_snapshot & presence_update, excludes own (user_id, client_id), and prunes expired entries', () => {
    const pm = new PresenceManager({
      getDeviceId: () => 'dev-self',
      tabId: 'tab-self',
      getRemoteConfig: () => CONFIG,
      pruneIntervalMs: 1_000,
      now: () => Date.now(),
    });

    pm.handleEvent({
      type: 'presence_snapshot',
      revision: 1,
      server_time_ms: 100_000,
      entries: [
        makeRecord({
          entity_kind: 'task',
          entity_id: 'task-1',
          user_id: 'user-self',
          display_name: 'Me',
          client_id: 'dev-self:tab-self', // own (user_id, client_id) -> excluded
          expires_at_ms: 130_000,
        }),
        makeRecord({
          entity_kind: 'task',
          entity_id: 'task-1',
          user_id: 'user-alice',
          display_name: 'Alice',
          client_id: 'dev-self:tab-self', // DIFFERENT user_id with colliding client_id -> MUST NOT be excluded
          expires_at_ms: 110_000,
        }),
        makeRecord({
          entity_kind: 'project',
          entity_id: 'proj-1',
          user_id: 'user-bob',
          display_name: 'Bob',
          client_id: 'dev-bob:tab1',
          expires_at_ms: 100_000, // already expired at server_time_ms -> excluded
        }),
      ],
    });

    expect(pm.getActiveEditors('task', 'task-1')).toHaveLength(1);
    expect(pm.getActiveEditors('task', 'task-1')[0].display_name).toBe('Alice');
    expect(pm.getActiveEditors('project', 'proj-1')).toHaveLength(0);

    // Advance past Alice's expiry (10_000ms) -> client-side pruning removes Alice
    vi.advanceTimersByTime(10_500);
    expect(pm.getActiveEditors('task', 'task-1')).toEqual([]);
    expect(pm.entriesByKey['task:task-1']).toBeUndefined();

    // Presence update replaces entity list and clears on empty editors
    pm.handleEvent({
      type: 'presence_update',
      entity_kind: 'task',
      entity_id: 'task-2',
      revision: 2,
      server_time_ms: 110_500,
      editors: [
        makeRecord({
          entity_id: 'task-2',
          user_id: 'user-carol',
          display_name: 'Carol',
          client_id: 'dev-carol:tab1',
          expires_at_ms: 140_500,
        }),
      ],
    });
    expect(pm.getActiveEditors('task', 'task-2')).toHaveLength(1);

    pm.handleEvent({
      type: 'presence_update',
      entity_kind: 'task',
      entity_id: 'task-2',
      revision: 3,
      server_time_ms: 111_000,
      editors: [],
    });
    expect(pm.getActiveEditors('task', 'task-2')).toEqual([]);
    expect(pm.entriesByKey['task:task-2']).toBeUndefined();

    pm.destroy();
  });

  it('rejects stale out-of-order presence_update frames via monotonic revision', () => {
    const pm = new PresenceManager({
      getDeviceId: () => 'dev-self',
      tabId: 'tab-self',
      getRemoteConfig: () => CONFIG,
      now: () => Date.now(),
    });

    // Clear arrives first at revision 10
    pm.handleEvent({
      type: 'presence_update',
      entity_kind: 'task',
      entity_id: 'task-race',
      revision: 10,
      server_time_ms: 100_000,
      editors: [],
    });
    expect(pm.getActiveEditors('task', 'task-race')).toEqual([]);

    // Older heartbeat from revision 9 arrives late -> MUST NOT resurrect indicator
    pm.handleEvent({
      type: 'presence_update',
      entity_kind: 'task',
      entity_id: 'task-race',
      revision: 9,
      server_time_ms: 100_000,
      editors: [
        makeRecord({
          entity_id: 'task-race',
          user_id: 'user-alice',
          display_name: 'Alice',
          expires_at_ms: 130_000,
        }),
      ],
    });
    expect(pm.getActiveEditors('task', 'task-race')).toEqual([]);

    // Equal revision 10 also rejected
    pm.handleEvent({
      type: 'presence_update',
      entity_kind: 'task',
      entity_id: 'task-race',
      revision: 10,
      server_time_ms: 100_000,
      editors: [
        makeRecord({
          entity_id: 'task-race',
          user_id: 'user-alice',
          display_name: 'Alice',
          expires_at_ms: 130_000,
        }),
      ],
    });
    expect(pm.getActiveEditors('task', 'task-race')).toEqual([]);

    // Newer revision 11 applies cleanly
    pm.handleEvent({
      type: 'presence_update',
      entity_kind: 'task',
      entity_id: 'task-race',
      revision: 11,
      server_time_ms: 100_000,
      editors: [
        makeRecord({
          entity_id: 'task-race',
          user_id: 'user-alice',
          display_name: 'Alice',
          expires_at_ms: 130_000,
        }),
      ],
    });
    expect(pm.getActiveEditors('task', 'task-race')).toHaveLength(1);

    pm.destroy();
  });

  it('formats editing notices for 1, 2, 3+ remote users and same-user other device', () => {
    const pm = new PresenceManager({
      getDeviceId: () => 'dev-self',
      tabId: 'tab-self',
      getRemoteConfig: () => CONFIG,
      now: () => Date.now(),
    });

    // Empty -> null
    expect(pm.formatEditingNotice('task', 't1', 'user-self')).toBeNull();

    // Only same user on another device -> "Editing on another device"
    pm.handleEvent({
      type: 'presence_update',
      entity_kind: 'task',
      entity_id: 't1',
      revision: 1,
      server_time_ms: 100_000,
      editors: [
        makeRecord({
          entity_id: 't1',
          user_id: 'user-self',
          display_name: 'Me',
          client_id: 'dev-phone:tab-other',
          expires_at_ms: 130_000,
        }),
      ],
    });
    expect(pm.formatEditingNotice('task', 't1', 'user-self')).toBe('Editing on another device');

    // Single collaborator -> "<Name> is editing" (deduped across multiple devices of Alice)
    pm.handleEvent({
      type: 'presence_update',
      entity_kind: 'task',
      entity_id: 't1',
      revision: 2,
      server_time_ms: 100_000,
      editors: [
        makeRecord({
          entity_id: 't1',
          user_id: 'user-alice',
          display_name: 'Alice',
          client_id: 'dev-alice:tab1',
          expires_at_ms: 130_000,
        }),
        makeRecord({
          entity_id: 't1',
          user_id: 'user-alice',
          display_name: 'Alice',
          client_id: 'dev-alice:tab2',
          expires_at_ms: 130_000,
        }),
      ],
    });
    expect(pm.formatEditingNotice('task', 't1', 'user-self')).toBe('Alice is editing');

    // Two collaborators -> "<A> and <B> are editing"
    pm.handleEvent({
      type: 'presence_update',
      entity_kind: 'task',
      entity_id: 't1',
      revision: 3,
      server_time_ms: 100_000,
      editors: [
        makeRecord({
          entity_id: 't1',
          user_id: 'user-alice',
          display_name: 'Alice',
          client_id: 'dev-alice:tab1',
          expires_at_ms: 130_000,
        }),
        makeRecord({
          entity_id: 't1',
          user_id: 'user-bob',
          display_name: 'Bob',
          client_id: 'dev-bob:tab1',
          expires_at_ms: 130_000,
        }),
      ],
    });
    expect(pm.formatEditingNotice('task', 't1', 'user-self')).toBe('Alice and Bob are editing');

    // Three collaborators
    pm.handleEvent({
      type: 'presence_update',
      entity_kind: 'task',
      entity_id: 't1',
      revision: 4,
      server_time_ms: 100_000,
      editors: [
        makeRecord({ entity_id: 't1', user_id: 'u1', display_name: 'Alice', client_id: 'c1', expires_at_ms: 130_000 }),
        makeRecord({ entity_id: 't1', user_id: 'u2', display_name: 'Bob', client_id: 'c2', expires_at_ms: 130_000 }),
        makeRecord({ entity_id: 't1', user_id: 'u3', display_name: 'Carol', client_id: 'c3', expires_at_ms: 130_000 }),
      ],
    });
    expect(pm.formatEditingNotice('task', 't1', 'user-self')).toBe(
      'Alice, Bob and 1 other are editing',
    );

    pm.destroy();
  });

  it('sends WS heartbeats on beginEditing, renews periodically, resends on reconnect, and clears on endEditing', () => {
    const wsSent: unknown[] = [];
    const fetchMock = vi.fn(async () => new Response(null, { status: 204 }));

    const pm = new PresenceManager({
      getDeviceId: () => 'dev-1',
      tabId: 'tab-1',
      getRemoteConfig: () => CONFIG,
      isOnline: () => true,
      sendWsJson: (payload) => {
        wsSent.push(payload);
        return true;
      },
      fetch: fetchMock,
      renewIntervalMs: 15_000,
    });

    pm.beginEditing('task', 'task-42', 'title');
    expect(wsSent).toEqual([
      {
        type: 'presence_heartbeat',
        entity_kind: 'task',
        entity_id: 'task-42',
        client_id: 'dev-1:tab-1',
        field: 'title',
      },
    ]);
    expect(fetchMock).not.toHaveBeenCalled();

    // Renewal after 15s
    vi.advanceTimersByTime(15_000);
    expect(wsSent).toHaveLength(2);

    // Explicit reconnect resend
    pm.resendActive();
    expect(wsSent).toHaveLength(3);

    // End editing sends presence_clear and stops timer
    pm.endEditing('task', 'task-42');
    expect(wsSent[3]).toEqual({
      type: 'presence_clear',
      entity_kind: 'task',
      entity_id: 'task-42',
      client_id: 'dev-1:tab-1',
    });

    vi.advanceTimersByTime(60_000);
    expect(wsSent).toHaveLength(4);
    pm.destroy();
  });

  it('serializes HTTP/WS mutations per entity so a late heartbeat never recreates a cleared lease', async () => {
    let resolveFirstFetch!: () => void;
    const order: string[] = [];
    let wsOpen = false;
    const fetchMock = vi.fn((_input: RequestInfo | URL, init?: RequestInit) => {
      const body = JSON.parse(String(init?.body)) as { action: string; field?: string };
      order.push(`http:${body.action}:${body.field ?? ''}`);
      if (order.length === 1) {
        return new Promise<Response>((resolve) => {
          resolveFirstFetch = () => resolve(new Response(null, { status: 204 }));
        });
      }
      return Promise.resolve(new Response(null, { status: 204 }));
    });

    const pm = new PresenceManager({
      getDeviceId: () => 'dev-sse',
      tabId: 'tab-9',
      getRemoteConfig: () => CONFIG,
      isOnline: () => true,
      sendWsJson: (payload) => {
        if (!wsOpen) return false;
        const p = payload as { type: string };
        order.push(`ws:${p.type}`);
        return true;
      },
      fetch: fetchMock,
      renewIntervalMs: 15_000,
    });

    // 1. Start editing while WS is closed -> HTTP heartbeat #1 is in flight.
    pm.beginEditing('project', 'proj-7', 'title');
    expect(order).toEqual(['http:heartbeat:title']);

    // 2. Renewal timer queues heartbeat #2 while #1 is still in flight.
    vi.advanceTimersByTime(15_000);
    expect(order).toEqual(['http:heartbeat:title']);

    // 3. Before #1 finishes, WS opens and user ends editing -> queued heartbeat #2 MUST be dropped,
    //    and clear MUST wait until HTTP heartbeat #1 settles before firing!
    wsOpen = true;
    pm.endEditing('project', 'proj-7');
    expect(order).toEqual(['http:heartbeat:title']);

    // 4. First HTTP heartbeat finishes -> queued clear executes strictly AFTER it (never before),
    //    and stale heartbeat #2 is skipped completely.
    resolveFirstFetch();
    await vi.advanceTimersByTimeAsync(0);

    expect(order).toEqual(['http:heartbeat:title', 'ws:presence_clear']);

    // Also verify keepalive: true when clearing over HTTP with no in-flight op
    wsOpen = false;
    const httpCalls: RequestInit[] = [];
    const pmHttp = new PresenceManager({
      getDeviceId: () => 'dev-sse',
      tabId: 'tab-10',
      getRemoteConfig: () => CONFIG,
      isOnline: () => true,
      sendWsJson: () => false,
      fetch: vi.fn(async (_url, init) => {
        if (init) httpCalls.push(init);
        return new Response(null, { status: 204 });
      }),
    });
    pmHttp.beginEditing('project', 'proj-8', 'notes');
    await vi.advanceTimersByTimeAsync(0);
    pmHttp.endEditing('project', 'proj-8');
    await vi.advanceTimersByTimeAsync(0);
    expect(httpCalls).toHaveLength(2);
    expect(httpCalls[0].keepalive).toBeUndefined();
    expect(httpCalls[1].keepalive).toBe(true);

    pm.destroy();
    pmHttp.destroy();
  });

  it('is a no-op when offline or remote sync is unconfigured, and reset() reactivates after destroy()', () => {
    let config: RemoteSyncConfig | null = null;
    let online = true;
    const wsSent: unknown[] = [];
    const fetchMock = vi.fn(async () => new Response(null, { status: 204 }));

    const pm = new PresenceManager({
      getDeviceId: () => 'dev-1',
      tabId: 'tab-1',
      getRemoteConfig: () => config,
      isOnline: () => online,
      sendWsJson: (payload) => {
        wsSent.push(payload);
        return true;
      },
      fetch: fetchMock,
    });

    // Unconfigured (LocalOnly)
    pm.beginEditing('task', 'task-1');
    pm.endEditing('task', 'task-1');
    expect(wsSent).toHaveLength(0);
    expect(fetchMock).not.toHaveBeenCalled();

    // Configured but offline
    config = CONFIG;
    online = false;
    pm.beginEditing('task', 'task-1');
    vi.advanceTimersByTime(30_000);
    expect(wsSent).toHaveLength(0);
    expect(fetchMock).not.toHaveBeenCalled();

    // Comes back online -> resendActive emits immediately
    online = true;
    pm.resendActive();
    expect(wsSent).toHaveLength(1);

    // destroy() disables manager, reset() reactivates cleanly
    pm.destroy();
    pm.beginEditing('task', 'task-2');
    expect(wsSent).toHaveLength(2); // 1 heartbeat + 1 clear from destroy; task-2 ignored while destroyed

    pm.reset();
    pm.beginEditing('task', 'task-2');
    expect(wsSent).toHaveLength(3);
    pm.destroy();
  });
});
