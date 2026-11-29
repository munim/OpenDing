import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  buildRealtimeUrls,
  parseLiveDeltaEvent,
  RealtimeClient,
  type EventSourceLike,
  type WebSocketLike,
} from '../realtime';
import type { LiveDeltaEvent, RealtimeTransportState } from '../types';

class FakeWebSocket implements WebSocketLike {
  static instances: FakeWebSocket[] = [];
  readyState = 0;
  readonly url: string;
  onopen: ((event: Event) => void) | null = null;
  onmessage: ((event: MessageEvent) => void) | null = null;
  onerror: ((event: Event) => void) | null = null;
  onclose: ((event: CloseEvent) => void) | null = null;
  sent: string[] = [];
  closed = false;

  constructor(url: string) {
    this.url = url;
    FakeWebSocket.instances.push(this);
  }

  send(data: string): void {
    this.sent.push(data);
  }

  triggerOpen(): void {
    this.readyState = 1;
    this.onopen?.(new Event('open'));
  }

  triggerMessage(data: unknown): void {
    this.onmessage?.(new MessageEvent('message', { data: JSON.stringify(data) }));
  }

  triggerError(): void {
    this.onerror?.(new Event('error'));
  }

  triggerClose(): void {
    this.readyState = 3;
    this.onclose?.(new CloseEvent('close'));
  }

  close(): void {
    this.closed = true;
    this.readyState = 3;
  }
}

class FakeEventSource implements EventSourceLike {
  static instances: FakeEventSource[] = [];
  readyState = 0;
  readonly url: string;
  readonly init?: EventSourceInit;
  onopen: ((event: Event) => void) | null = null;
  onmessage: ((event: MessageEvent) => void) | null = null;
  onerror: ((event: Event) => void) | null = null;
  private listeners = new Map<string, Set<(event: MessageEvent) => void>>();
  closed = false;

  constructor(url: string, init?: EventSourceInit) {
    this.url = url;
    this.init = init;
    FakeEventSource.instances.push(this);
  }

  addEventListener(type: string, listener: (event: MessageEvent) => void): void {
    const set = this.listeners.get(type) ?? new Set();
    set.add(listener);
    this.listeners.set(type, set);
  }

  removeEventListener(type: string, listener: (event: MessageEvent) => void): void {
    this.listeners.get(type)?.delete(listener);
  }

  triggerOpen(): void {
    this.readyState = 1;
    this.onopen?.(new Event('open'));
  }

  triggerMessage(data: unknown): void {
    this.onmessage?.(new MessageEvent('message', { data: JSON.stringify(data) }));
  }

  triggerError(): void {
    this.onerror?.(new Event('error'));
  }

  close(): void {
    this.closed = true;
    this.readyState = 2;
  }
}

describe('RealtimeClient', () => {
  beforeEach(() => {
    FakeWebSocket.instances = [];
    FakeEventSource.instances = [];
    vi.useFakeTimers();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it('builds ws/wss and http/https realtime URLs with optional token', () => {
    expect(buildRealtimeUrls({ baseUrl: 'https://sync.example.com/', accessToken: 'pat_123' })).toEqual({
      wsUrl: 'wss://sync.example.com/api/v1/realtime/ws?token=pat_123',
      sseUrl: 'https://sync.example.com/api/v1/realtime/sse?token=pat_123',
    });

    expect(buildRealtimeUrls({ baseUrl: 'http://127.0.0.1:4180' })).toEqual({
      wsUrl: 'ws://127.0.0.1:4180/api/v1/realtime/ws',
      sseUrl: 'http://127.0.0.1:4180/api/v1/realtime/sse',
    });
  });

  it('parses all server LiveDeltaEvent frame variants cleanly', () => {
    expect(
      parseLiveDeltaEvent(JSON.stringify({ type: 'ops_available', latest_seq: 7, ops: [] })),
    ).toEqual({ type: 'ops_available', latest_seq: 7, ops: [] });

    expect(
      parseLiveDeltaEvent(
        JSON.stringify({
          type: 'scope_revoked',
          resource_type: 'project',
          resource_id: 'proj-1',
        }),
      ),
    ).toEqual({
      type: 'scope_revoked',
      resource_type: 'project',
      resource_id: 'proj-1',
    });

    expect(parseLiveDeltaEvent(JSON.stringify({ type: 'heartbeat', server_time_ms: 1234 }))).toEqual({
      type: 'heartbeat',
      server_time_ms: 1234,
    });

    expect(
      parseLiveDeltaEvent(JSON.stringify({ type: 'resync_required', reason: 'stream_lagged' })),
    ).toEqual({ type: 'resync_required', reason: 'stream_lagged' });

    expect(parseLiveDeltaEvent('not-json')).toBeNull();
    expect(parseLiveDeltaEvent(JSON.stringify({ type: 'unknown' }))).toBeNull();
  });

  it('automatically falls back to SSE when WebSocket fails before opening', () => {
    const events: LiveDeltaEvent[] = [];
    const states: RealtimeTransportState[] = [];
    const opens: Array<'websocket' | 'sse'> = [];

    const client = new RealtimeClient({
      WebSocket: FakeWebSocket,
      EventSource: FakeEventSource,
      backoff: { jitterRatio: 0 },
      onEvent: (e) => events.push(e),
      onTransportChange: (s) => states.push(s),
      onOpen: (t) => opens.push(t),
    });

    client.connect({ baseUrl: 'http://127.0.0.1:4180', accessToken: 'tok_abc' });
    expect(FakeWebSocket.instances).toHaveLength(1);
    expect(FakeWebSocket.instances[0].url).toBe(
      'ws://127.0.0.1:4180/api/v1/realtime/ws?token=tok_abc',
    );
    expect(client.getState()).toBe('connecting');

    // WS fails before opening -> immediate fallback to SSE
    FakeWebSocket.instances[0].triggerClose();
    expect(FakeEventSource.instances).toHaveLength(1);
    expect(FakeEventSource.instances[0].url).toBe(
      'http://127.0.0.1:4180/api/v1/realtime/sse?token=tok_abc',
    );

    FakeEventSource.instances[0].triggerOpen();
    expect(client.getState()).toBe('sse');
    expect(opens).toEqual(['sse']);

    // Receives LiveDeltaEvent over SSE fallback
    FakeEventSource.instances[0].triggerMessage({
      type: 'ops_available',
      latest_seq: 9,
      ops: [],
    });
    expect(events).toHaveLength(1);
    expect(events[0]).toEqual({ type: 'ops_available', latest_seq: 9, ops: [] });
    expect(states).toContain('sse');

    client.disconnect();
    expect(FakeEventSource.instances[0].closed).toBe(true);
    expect(client.getState()).toBe('disconnected');
  });

  it('reconnects with exponential backoff after an open WebSocket drops', () => {
    const client = new RealtimeClient({
      WebSocket: FakeWebSocket,
      EventSource: FakeEventSource,
      backoff: { baseMs: 1_000, maxMs: 30_000, jitterRatio: 0 },
      onEvent: () => undefined,
    });

    client.connect({ baseUrl: 'http://127.0.0.1:4180' });
    expect(FakeWebSocket.instances).toHaveLength(1);

    FakeWebSocket.instances[0].triggerOpen();
    expect(client.getState()).toBe('websocket');

    // Socket drops after being open -> schedules 1s reconnect
    FakeWebSocket.instances[0].triggerClose();
    expect(client.getState()).toBe('disconnected');
    expect(FakeEventSource.instances).toHaveLength(0);

    vi.advanceTimersByTime(999);
    expect(FakeWebSocket.instances).toHaveLength(1);

    vi.advanceTimersByTime(1);
    expect(FakeWebSocket.instances).toHaveLength(2);

    // If second open drops immediately after open -> attempt resets on open so next is 1s
    FakeWebSocket.instances[1].triggerOpen();
    expect(client.getState()).toBe('websocket');

    client.disconnect();
  });

  it('parses presence_update and presence_snapshot frames and supports sendJson over open WS', () => {
    const sampleEditor = {
      entity_kind: 'task',
      entity_id: 'task-1',
      user_id: 'user-1',
      display_name: 'Alice',
      client_id: 'dev-1:tab-1',
      field: 'title',
      expires_at_ms: 99_999,
    };

    expect(
      parseLiveDeltaEvent(
        JSON.stringify({
          type: 'presence_update',
          entity_kind: 'task',
          entity_id: 'task-1',
          editors: [sampleEditor],
          revision: 4,
          server_time_ms: 70_000,
        }),
      ),
    ).toEqual({
      type: 'presence_update',
      entity_kind: 'task',
      entity_id: 'task-1',
      editors: [sampleEditor],
      revision: 4,
      server_time_ms: 70_000,
    });

    expect(
      parseLiveDeltaEvent(
        JSON.stringify({
          type: 'presence_snapshot',
          entries: [sampleEditor],
          revision: 5,
          server_time_ms: 70_000,
        }),
      ),
    ).toEqual({
      type: 'presence_snapshot',
      entries: [sampleEditor],
      revision: 5,
      server_time_ms: 70_000,
    });

    // Missing revision is rejected
    expect(
      parseLiveDeltaEvent(
        JSON.stringify({
          type: 'presence_update',
          entity_kind: 'task',
          entity_id: 'task-1',
          editors: [sampleEditor],
          server_time_ms: 70_000,
        }),
      ),
    ).toBeNull();

    const client = new RealtimeClient({
      WebSocket: FakeWebSocket,
      EventSource: FakeEventSource,
      onEvent: () => undefined,
    });

    // Disconnected -> sendJson returns false
    expect(client.sendJson({ type: 'presence_heartbeat' })).toBe(false);

    client.connect({ baseUrl: 'http://127.0.0.1:4180' });
    // Still connecting -> sendJson returns false
    expect(client.sendJson({ type: 'presence_heartbeat' })).toBe(false);

    FakeWebSocket.instances[0].triggerOpen();
    expect(client.sendJson({ type: 'presence_heartbeat', entity_kind: 'task' })).toBe(true);
    expect(FakeWebSocket.instances[0].sent).toEqual([
      JSON.stringify({ type: 'presence_heartbeat', entity_kind: 'task' }),
    ]);

    client.disconnect();
    expect(client.sendJson({ type: 'presence_clear' })).toBe(false);
  });
});
