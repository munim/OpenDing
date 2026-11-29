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

  it('handles presence_snapshot & presence_update, excludes own clientId, and prunes expired entries', () => {
    const pm = new PresenceManager({
      getDeviceId: () => 'dev-self',
      tabId: 'tab-self',
      pruneIntervalMs: 1_000,
      now: () => Date.now(),
    });

    pm.handleEvent({
      type: 'presence_snapshot',
      server_time_ms: 100_000,
      entries: [
        makeRecord({
          entity_kind: 'task',
          entity_id: 'task-1',
          user_id: 'user-self',
          display_name: 'Me',
          client_id: 'dev-self:tab-self', // own tab -> must be excluded
          expires_at_ms: 130_000,
        }),
        makeRecord({
          entity_kind: 'task',
          entity_id: 'task-1',
          user_id: 'user-alice',
          display_name: 'Alice',
          client_id: 'dev-alice:tab1',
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
      server_time_ms: 111_000,
      editors: [],
    });
    expect(pm.getActiveEditors('task', 'task-2')).toEqual([]);
    expect(pm.entriesByKey['task:task-2']).toBeUndefined();

    pm.destroy();
  });

  it('formats editing notices for 1, 2, 3+ remote users and same-user other device', () => {
    const pm = new PresenceManager({
      getDeviceId: () => 'dev-self',
      tabId: 'tab-self',
      now: () => Date.now(),
    });

    // Empty -> null
    expect(pm.formatEditingNotice('task', 't1', 'user-self')).toBeNull();

    // Only same user on another device -> "Editing on another device"
    pm.handleEvent({
      type: 'presence_update',
      entity_kind: 'task',
      entity_id: 't1',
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

  it('falls back to HTTP POST /api/v1/realtime/presence when WS is unavailable and uses keepalive on clear', () => {
    const fetchCalls: Array<{ url: string; init?: RequestInit }> = [];
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      fetchCalls.push({ url: String(input), init });
      return new Response(null, { status: 204 });
    });

    const pm = new PresenceManager({
      getDeviceId: () => 'dev-sse',
      tabId: 'tab-9',
      getRemoteConfig: () => CONFIG,
      isOnline: () => true,
      sendWsJson: () => false, // SSE mode or WS closed
      fetch: fetchMock,
      renewIntervalMs: 15_000,
    });

    pm.beginEditing('project', 'proj-7', 'notes');
    expect(fetchCalls).toHaveLength(1);
    expect(fetchCalls[0].url).toBe('https://sync.example.com/api/v1/realtime/presence');
    expect(fetchCalls[0].init?.method).toBe('POST');
    expect(fetchCalls[0].init?.keepalive).toBeUndefined();
    expect(JSON.parse(String(fetchCalls[0].init?.body))).toEqual({
      action: 'heartbeat',
      entity_kind: 'project',
      entity_id: 'proj-7',
      client_id: 'dev-sse:tab-9',
      field: 'notes',
    });

    pm.endEditing('project', 'proj-7');
    expect(fetchCalls).toHaveLength(2);
    expect(fetchCalls[1].init?.keepalive).toBe(true);
    expect(JSON.parse(String(fetchCalls[1].init?.body))).toEqual({
      action: 'clear',
      entity_kind: 'project',
      entity_id: 'proj-7',
      client_id: 'dev-sse:tab-9',
    });

    pm.destroy();
  });

  it('is a no-op when offline or remote sync is unconfigured', () => {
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

    pm.clearAll();
    expect(pm.entriesByKey).toEqual({});
    pm.destroy();
  });
});
