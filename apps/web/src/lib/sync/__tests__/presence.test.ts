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
        client_seq: 1,
        field: 'title',
      },
    ]);
    expect(fetchMock).not.toHaveBeenCalled();

    // Renewal after 15s carries monotonically increasing client_seq
    vi.advanceTimersByTime(15_000);
    expect(wsSent).toHaveLength(2);
    expect((wsSent[1] as { client_seq: number }).client_seq).toBe(2);

    // Explicit reconnect resend
    pm.resendActive();
    expect(wsSent).toHaveLength(3);
    expect((wsSent[2] as { client_seq: number }).client_seq).toBe(3);

    // End editing sends presence_clear with next client_seq, stops timer, and cleans up entity tracking
    pm.endEditing('task', 'task-42');
    expect(wsSent[3]).toEqual({
      type: 'presence_clear',
      entity_kind: 'task',
      entity_id: 'task-42',
      client_id: 'dev-1:tab-1',
      client_seq: 4,
    });
    expect(pm.getTrackedEntityStateCount()).toBe(0);

    vi.advanceTimersByTime(60_000);
    expect(wsSent).toHaveLength(4);
    pm.destroy();
  });

  it('aborts stalled/superseded HTTP heartbeats, enforces timeout, coalesces renewals, and preserves client_seq ordering', async () => {
    const events: string[] = [];
    const signals: AbortSignal[] = [];
    let wsOpen = false;
    const fetchMock = vi.fn((_input: RequestInfo | URL, init?: RequestInit) => {
      const body = JSON.parse(String(init?.body)) as {
        action: string;
        field?: string;
        client_seq?: number;
      };
      events.push(`http:${body.action}:${body.field ?? ''}:seq=${body.client_seq}`);
      const signal = init?.signal;
      if (signal) signals.push(signal);

      // Simulate a stalled HTTP request that only settles when aborted.
      return new Promise<Response>((_resolve, reject) => {
        signal?.addEventListener('abort', () => {
          events.push(`aborted:seq=${body.client_seq}`);
          reject(new DOMException('Aborted', 'AbortError'));
        });
      });
    });

    const pm = new PresenceManager({
      getDeviceId: () => 'dev-sse',
      tabId: 'tab-9',
      getRemoteConfig: () => CONFIG,
      isOnline: () => true,
      sendWsJson: (payload) => {
        if (!wsOpen) return false;
        const p = payload as { type: string; client_seq?: number };
        events.push(`ws:${p.type}:seq=${p.client_seq}`);
        return true;
      },
      fetch: fetchMock,
      renewIntervalMs: 1_000,
      httpTimeoutMs: 5_000,
    });

    // 1. Stalled HTTP heartbeat #1 starts.
    pm.beginEditing('project', 'proj-7', 'title');
    expect(events).toEqual(['http:heartbeat:title:seq=1']);
    expect(signals[0].aborted).toBe(false);

    // 2. Multiple renewal ticks fire while #1 is stalled -> coalesced (zero extra fetches appended!).
    vi.advanceTimersByTime(3_000);
    expect(fetchMock).toHaveBeenCalledTimes(1);

    // 3. Before 5s timeout, user calls endEditing (with WS open) -> stalled HTTP heartbeat #1
    //    is IMMEDIATELY aborted and sequenced clear dispatches synchronously with client_seq=2!
    wsOpen = true;
    pm.endEditing('project', 'proj-7');
    await vi.advanceTimersByTimeAsync(0);
    expect(signals[0].aborted).toBe(true);
    expect(events).toEqual([
      'http:heartbeat:title:seq=1',
      'aborted:seq=1',
      'ws:presence_clear:seq=2',
    ]);
    expect(pm.getTrackedEntityStateCount()).toBe(0);

    // 4. Stalled HTTP heartbeat followed by clearAll() / destroy() STILL dispatches keepalive clear
    //    synchronously BEFORE dropping transport state (never discarded behind in-flight heartbeat!).
    wsOpen = false;
    pm.beginEditing('project', 'proj-teardown', 'notes');
    expect(signals[1].aborted).toBe(false);
    pm.clearAll();
    expect(signals[1].aborted).toBe(true);
    expect(events).toContain('http:clear::seq=4');
    expect(pm.getTrackedEntityStateCount()).toBe(0);

    // 5. Stalled HTTP heartbeat with no clear is automatically aborted at httpTimeoutMs (5000ms).
    pm.beginEditing('project', 'proj-timeout', 'notes');
    expect(signals[3].aborted).toBe(false);
    await vi.advanceTimersByTimeAsync(5_000);
    expect(signals[3].aborted).toBe(true);

    // 6. Tauri native HTTP proxy fallback enforces the same httpTimeoutMs deadline!
    let tauriCalls = 0;
    const pmTauri = new PresenceManager({
      getDeviceId: () => 'dev-tauri',
      tabId: 'tab-tauri',
      getRemoteConfig: () => ({ baseUrl: 'https://sync.example.com', userId: 'user-self' }),
      isOnline: () => true,
      sendWsJson: () => false,
      tauriHttpProxy: vi.fn(
        () =>
          new Promise<Response | null>(() => {
            tauriCalls += 1;
            // Intentionally never settles to verify timeout deadline frees transport slot.
          }),
      ),
      httpTimeoutMs: 5_000,
    });
    pmTauri.beginEditing('task', 'task-tauri', 'title');
    expect(tauriCalls).toBe(1);
    expect(pmTauri.getTrackedEntityStateCount()).toBe(1);
    await vi.advanceTimersByTimeAsync(5_000);
    expect(pmTauri.getTrackedEntityStateCount()).toBe(0);
    pmTauri.destroy();

    // 7. Verify keepalive: true when clearing over HTTP with no in-flight op.
    const httpCalls: Array<{ init: RequestInit; body: Record<string, unknown> }> = [];
    const pmHttp = new PresenceManager({
      getDeviceId: () => 'dev-sse',
      tabId: 'tab-10',
      getRemoteConfig: () => CONFIG,
      isOnline: () => true,
      sendWsJson: () => false,
      fetch: vi.fn(async (_url, init) => {
        if (init) {
          httpCalls.push({
            init,
            body: JSON.parse(String(init.body)) as Record<string, unknown>,
          });
        }
        return new Response(null, { status: 204 });
      }),
    });
    pmHttp.beginEditing('project', 'proj-8', 'notes');
    await vi.advanceTimersByTimeAsync(0);
    pmHttp.endEditing('project', 'proj-8');
    await vi.advanceTimersByTimeAsync(0);
    expect(httpCalls).toHaveLength(2);
    expect(httpCalls[0].init.keepalive).toBeUndefined();
    expect(httpCalls[0].body.client_seq).toBe(1);
    expect(httpCalls[1].init.keepalive).toBe(true);
    expect(httpCalls[1].body.client_seq).toBe(2);
    expect(pmHttp.getTrackedEntityStateCount()).toBe(0);

    pm.destroy();
    pmHttp.destroy();
  });

  it('requires resolved userId before projecting notices so self is never shown as another editor', () => {
    const pm = new PresenceManager({
      getDeviceId: () => 'shared-dev',
      tabId: 'same-tab',
      getRemoteConfig: () => ({ baseUrl: 'https://sync.example.com' }), // userId intentionally unset
      now: () => Date.now(),
    });

    pm.handleEvent({
      type: 'presence_update',
      entity_kind: 'task',
      entity_id: 'task-collision',
      revision: 1,
      server_time_ms: 100_000,
      editors: [
        makeRecord({
          entity_id: 'task-collision',
          user_id: 'user-other',
          display_name: 'Other User',
          client_id: 'shared-dev:same-tab',
          expires_at_ms: 130_000,
        }),
      ],
    });

    // Without resolved userId, never project notices (prevents self from showing as another editor).
    expect(pm.getActiveEditors('task', 'task-collision')).toEqual([]);
    expect(pm.formatEditingNotice('task', 'task-collision')).toBeNull();

    // When caller supplies a different userId, remote user sharing client_id IS visible.
    expect(pm.getActiveEditors('task', 'task-collision', 'user-self')).toHaveLength(1);
    expect(pm.formatEditingNotice('task', 'task-collision', 'user-self')).toBe(
      'Other User is editing',
    );

    // When caller supplies matching userId, exact (user_id, client_id) self is filtered out cleanly.
    expect(pm.getActiveEditors('task', 'task-collision', 'user-other')).toEqual([]);
    expect(pm.formatEditingNotice('task', 'task-collision', 'user-other')).toBeNull();

    pm.destroy();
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
